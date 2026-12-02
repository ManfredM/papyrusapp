//! Issue #1309 / DET-PAP-365: library copies keep a complete library that this
//! Mac stops using. They live outside the cache, every package, the native
//! integrity stream and the derived roots, and Papyrus never deletes them.
use super::*;

pub(super) const COPIES_DIR: &str = "Library Copies";
pub(super) const REASONS: [&str; 6] = [
    "before-joining-icloud",
    "before-using-another-library",
    "before-restoring-a-copy",
    "lost-lease",
    "before-replacing-a-library",
    // Issue #1461 / DD-177: a library restored from the Papyrus Vault.
    "from-the-vault",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryCopy {
    pub schema: u32,
    pub id: String,
    pub created_unix_ms: u128,
    pub reason: String,
    pub size_bytes: u64,
    pub identities: usize,
    pub documents: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_location: Option<String>,
}

/// Where a copy came from, recorded in `copy.json` when known.
#[derive(Debug, Clone, Default)]
pub(super) struct Origin {
    pub library_id: Option<String>,
    pub generation: Option<String>,
    pub source_location: Option<String>,
}

impl Origin {
    pub(super) fn of_authority(support: &Path) -> Self {
        match read_json::<Authority>(&support.join(AUTHORITY_FILE)) {
            Ok(authority) => Self {
                library_id: Some(authority.library_id),
                generation: Some(authority.selected_generation),
                source_location: Some(authority.package.display().to_string()),
            },
            Err(_) => Self::default(),
        }
    }
}

pub(super) fn root(support: &Path) -> PathBuf {
    support.join(COPIES_DIR)
}

#[cfg(test)]
thread_local! { pub(super) static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) }; }

fn fault(point: &'static str) -> Result<(), String> {
    #[cfg(test)]
    if FAULT.with(|f| f.get() == Some(point)) {
        return Err(format!("injected library copy failure: {point}"));
    }
    let _ = point;
    Ok(())
}

fn new_directory(support: &Path) -> Result<(String, PathBuf), String> {
    let root = root(support);
    fs::create_dir_all(&root)
        .map_err(|e| format!("cannot create the library copies folder: {e}"))?;
    owner_directory(&root).map_err(|e| e.to_string())?;
    let id = format!("{}-{}", now_ms(), random_id()?);
    let directory = root.join(&id);
    fs::create_dir(&directory).map_err(|e| format!("cannot create a library copy: {e}"))?;
    owner_directory(&directory).map_err(|e| e.to_string())?;
    Ok((id, directory))
}

/// Size of every regular file below `root`, reporting the walk as found items
/// (DET-PAP-341).
fn measure(root: &Path) -> Result<u64, String> {
    fn walk(directory: &Path, total: &mut u64) -> Result<(), String> {
        let Ok(entries) = fs::read_dir(directory) else {
            return Ok(());
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            if metadata.is_dir() {
                walk(&entry.path(), total)?;
            } else if metadata.is_file() {
                *total = total.saturating_add(metadata.len());
                progress::seen(1);
            }
        }
        Ok(())
    }
    let mut total = 0;
    walk(root, &mut total)?;
    progress::flush_seen();
    Ok(total)
}

fn finish(
    support: &Path,
    id: String,
    directory: &Path,
    reason: &str,
    origin: Origin,
    counted: &Path,
) -> Result<LibraryCopy, String> {
    debug_assert!(REASONS.contains(&reason));
    let (identities, documents) = discovery::count_library(counted);
    let copy = LibraryCopy {
        schema: 1,
        id,
        created_unix_ms: now_ms(),
        reason: reason.into(),
        size_bytes: measure(&directory.join("data"))?
            .saturating_add(measure(&directory.join("package"))?),
        identities,
        documents,
        library_id: origin.library_id,
        generation: origin.generation,
        source_location: origin.source_location,
    };
    // copy.json is written last: a directory without it is incomplete.
    write_json_atomic(&directory.join("copy.json"), &copy).map_err(|e| e.to_string())?;
    sync_directory(directory).map_err(|e| e.to_string())?;
    sync_directory(&root(support)).map_err(|e| e.to_string())?;
    Ok(copy)
}

fn copy_authority(support: &Path, directory: &Path) -> Result<(), String> {
    let authority = support.join(AUTHORITY_FILE);
    if authority.exists() {
        copy_atomic(&authority, &directory.join("authority.json"))
            .map_err(|e| format!("cannot keep the library authority record: {e}"))?;
    }
    Ok(())
}

/// Keep at startup, before stores open: rename the working tree into the copy
/// (same volume, no byte copy). A missing cache keeps nothing.
pub(super) fn keep_by_rename(
    support: &Path,
    cache: &Path,
    reason: &str,
    origin: Origin,
) -> Result<Option<LibraryCopy>, String> {
    if !cache.exists() {
        return Ok(None);
    }
    let (id, directory) = new_directory(support)?;
    copy_authority(support, &directory)?;
    fault("before_keep_rename")?;
    fs::rename(cache, directory.join("data"))
        .map_err(|e| format!("cannot keep this Mac's library as a copy: {e}"))?;
    if let Some(parent) = cache.parent() {
        sync_directory(parent).map_err(|e| e.to_string())?;
    }
    finish(
        support,
        id,
        &directory,
        reason,
        origin,
        &directory.join("data"),
    )
    .map(Some)
}

/// Keep while running (a lost lease): the cache stays in place and every file
/// is copied with `copy_atomic` and its digest verified.
pub(super) fn keep_by_copy(
    support: &Path,
    cache: &Path,
    reason: &str,
    origin: Origin,
) -> Result<LibraryCopy, String> {
    let (id, directory) = new_directory(support)?;
    copy_authority(support, &directory)?;
    let data = directory.join("data");
    fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    owner_directory(&data).map_err(|e| e.to_string())?;
    fn walk(source_root: &Path, target_root: &Path, directory: &Path) -> Result<(), String> {
        let Ok(entries) = fs::read_dir(directory) else {
            return Ok(());
        };
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let relative = path.strip_prefix(source_root).map_err(|e| e.to_string())?;
            let target = target_root.join(relative);
            let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if metadata.is_dir() {
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                walk(source_root, target_root, &path)?;
            } else if metadata.is_file() {
                copy_atomic(&path, &target).map_err(|e| e.to_string())?;
                let expected = digest_file(&path).map_err(|e| e.to_string())?;
                if digest_file(&target).map_err(|e| e.to_string())? != expected {
                    return Err(format!(
                        "the library copy of {} failed verification",
                        relative.display()
                    ));
                }
            } else if metadata.file_type().is_symlink() {
                #[cfg(unix)]
                std::os::unix::fs::symlink(
                    fs::read_link(&path).map_err(|e| e.to_string())?,
                    &target,
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
    walk(cache, &data, cache)?;
    finish(support, id, &directory, reason, origin, &data)
}

/// Keep a destination library before Replace: copy its verified generation
/// into `package/` exactly as `retain_local_recovery` does, and require it to
/// reopen at the same generation.
pub(super) fn keep_package(
    support: &Path,
    package: &Path,
    manifest: &Manifest,
    reason: &str,
) -> Result<LibraryCopy, String> {
    let (id, directory) = new_directory(support)?;
    let target = directory.join("package");
    let staging = directory.join(format!(".papyrus-copy-{}.tmp", random_id()?));
    let entries = manifest_entries(package, manifest, None)?;
    progress::begin("verifying", entries.len());
    initialize_package(&staging, &manifest.library_id)?;
    for entry in &entries {
        copy_atomic(
            &package.join("objects").join(&entry.sha256),
            &staging.join("objects").join(&entry.sha256),
        )
        .map_err(|error| format!("cannot keep library object {}: {error}", entry.sha256))?;
        progress::advance_by(1);
    }
    if manifest.schema == INDEX_SCHEMA {
        let local = std::env::temp_dir().join(format!("papyrus-index-{}", manifest.library_id));
        let mut index = index_store::IndexStore::new(package, &local)?;
        path_index::PathIndex::new(&mut index).entries(manifest.index_root.as_deref())?;
        for (digest, source) in &index.visited {
            copy_atomic(source, &staging.join("index").join(digest)).map_err(|e| e.to_string())?;
        }
    }
    let name = format!("{}.json", manifest.generation);
    copy_atomic(
        &package.join("generations").join(&name),
        &staging.join("generations").join(&name),
    )
    .map_err(|error| format!("cannot keep the library manifest: {error}"))?;
    copy_atomic(&package.join("HEAD"), &staging.join("HEAD"))
        .map_err(|error| format!("cannot keep the library head: {error}"))?;
    let reopened = verified_head(
        &staging,
        Some(&manifest.library_id),
        Some(&manifest.signer_public_key),
    )?;
    if reopened.generation != manifest.generation {
        return Err("the kept library reopened at a different generation".into());
    }
    fs::rename(&staging, &target).map_err(|e| e.to_string())?;
    let reopened = verified_head(
        &target,
        Some(&manifest.library_id),
        Some(&manifest.signer_public_key),
    )?;
    if reopened.generation != manifest.generation {
        return Err("the kept library reopened at a different generation".into());
    }
    let (identities, documents) = {
        let entries = manifest_entries_with_directories(&target, manifest, None)?;
        let mut identities = BTreeSet::new();
        let mut documents = BTreeSet::new();
        for entry in &entries {
            let parts: Vec<_> = entry.path.split('/').collect();
            if parts.len() >= 3 && parts[0] == "identities" && parts[1] == "profiles" {
                identities.insert(parts[2].to_string());
            }
            if parts.len() >= 5 && parts[0] == "identities" && parts[3] == "documents" {
                documents.insert((
                    parts[1].to_string(),
                    parts[2].to_string(),
                    parts[4].to_string(),
                ));
            }
        }
        (identities.len(), documents.len())
    };
    let copy = LibraryCopy {
        schema: 1,
        id,
        created_unix_ms: now_ms(),
        reason: reason.into(),
        size_bytes: measure(&target)?,
        identities,
        documents,
        library_id: Some(manifest.library_id.clone()),
        generation: Some(manifest.generation.clone()),
        source_location: Some(package.display().to_string()),
    };
    write_json_atomic(&directory.join("copy.json"), &copy).map_err(|e| e.to_string())?;
    sync_directory(&directory).map_err(|e| e.to_string())?;
    sync_directory(&root(support)).map_err(|e| e.to_string())?;
    Ok(copy)
}

/// Issue #1461 / DET-PAP-372: a new, empty copy whose `data/` the Vault
/// restore fills. Without `copy.json` it is incomplete and never listed.
pub(super) fn vault_directory(support: &Path) -> Result<(String, PathBuf), String> {
    let (id, directory) = new_directory(support)?;
    let data = directory.join("data");
    fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    owner_directory(&data).map_err(|e| e.to_string())?;
    Ok((id, directory))
}

/// Complete a filled Vault copy: `copy.json` with reason `from-the-vault`,
/// its counts and its size, written last.
pub(super) fn finish_vault(
    support: &Path,
    id: String,
    directory: &Path,
) -> Result<LibraryCopy, String> {
    finish(
        support,
        id,
        directory,
        "from-the-vault",
        Origin::default(),
        &directory.join("data"),
    )
}

/// Complete copies, newest first. Incomplete directories, restored copies,
/// `Library Recovery` folders and `Verified-*` packages are not listed.
pub fn list(support: &Path) -> Vec<LibraryCopy> {
    let mut copies: Vec<LibraryCopy> = fs::read_dir(root(support))
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    !entry.file_name().to_string_lossy().ends_with(".restored")
                        && entry.path().is_dir()
                })
                .filter_map(|entry| read_json::<LibraryCopy>(&entry.path().join("copy.json")).ok())
                .filter(|copy| {
                    copy.schema == 1
                        && REASONS.contains(&copy.reason.as_str())
                        && root(support).join(&copy.id).is_dir()
                })
                .collect()
        })
        .unwrap_or_default();
    copies.sort_by(|a, b| {
        b.created_unix_ms
            .cmp(&a.created_unix_ms)
            .then(b.id.cmp(&a.id))
    });
    copies
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Discard the device-local derived root so search indexes rebuild for the
/// library that becomes active.
pub(super) fn discard_derived(support: &Path) -> Result<(), String> {
    let derived = support.join("Derived");
    match fs::remove_dir_all(&derived) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot reset the search indexes: {error}")),
    }
}

/// DET-PAP-365 Restore, at startup from a `restore` request. `declined` names
/// the iCloud library generation present at that moment, if any.
pub(super) fn restore(
    support: &Path,
    cache: &Path,
    id: &str,
    declined: Option<(String, String)>,
) -> Result<(), String> {
    if !valid_id(id) {
        return Err("The library copy name is invalid.".into());
    }
    let directory = root(support).join(id);
    let copy: LibraryCopy = read_json(&directory.join("copy.json"))
        .map_err(|_| "That library copy no longer exists or is incomplete.".to_string())?;
    if copy.id != id {
        return Err("That library copy is damaged.".into());
    }
    let data = directory.join("data");
    let package = directory.join("package");
    if !data.is_dir() && !package.is_dir() {
        return Err("That library copy holds no library.".into());
    }
    // A package-only copy is materialized into a staging cache first.
    let staged = if data.is_dir() {
        None
    } else {
        let manifest = verified_head(&package, None, None)?;
        let staging = staging_path(cache, "restoring")?;
        materialize_fresh(&staging, &package, &manifest, None)?;
        Some(staging)
    };
    let kept = keep_by_rename(
        support,
        cache,
        "before-restoring-a-copy",
        Origin::of_authority(support),
    );
    let kept = match kept {
        Ok(kept) => kept,
        Err(error) => {
            if let Some(staging) = staged {
                let _ = fs::remove_dir_all(staging);
            }
            return Err(error);
        }
    };
    let result = (|| {
        fault("before_restore_rename")?;
        let source = staged.clone().unwrap_or_else(|| data.clone());
        fs::rename(&source, cache).map_err(|e| format!("cannot restore the library copy: {e}"))?;
        Ok::<(), String>(())
    })();
    if let Err(error) = result {
        // Move the previous cache back from the copy just made.
        if let Some(kept) = kept {
            let previous = root(support).join(&kept.id).join("data");
            if fs::rename(&previous, cache).is_ok() {
                let _ = fs::remove_file(root(support).join(&kept.id).join("copy.json"));
                let _ = fs::remove_file(root(support).join(&kept.id).join("authority.json"));
                let _ = fs::remove_dir(root(support).join(&kept.id));
            }
        }
        if let Some(staging) = staged {
            let _ = fs::remove_dir_all(staging);
        }
        return Err(error);
    }
    let authority = support.join(AUTHORITY_FILE);
    if authority.exists() {
        fs::remove_file(&authority)
            .map_err(|e| format!("cannot store the restored library on this Mac: {e}"))?;
        sync_directory(support).map_err(|e| e.to_string())?;
    }
    discard_derived(support)?;
    if let Some((library_id, generation)) = declined {
        discovery::write_declined(support, &library_id, &generation)?;
    }
    fs::rename(&directory, root(support).join(format!("{id}.restored")))
        .map_err(|e| format!("cannot mark the library copy as restored: {e}"))?;
    sync_directory(&root(support)).map_err(|e| e.to_string())?;
    Ok(())
}

/// After the working tree was replaced at startup, the change journal and the
/// native event cursor describe the tree that was set aside. Start them anew
/// for the library that is now in place (the old pending paths are in its copy).
pub(super) fn reset_journal(support: &Path) {
    for name in [
        ".papyrus-library-changes.jsonl",
        ".papyrus-library-event-cursor",
        ".papyrus-library-event-refusal",
    ] {
        let _ = fs::remove_file(support.join(name));
    }
    let _ = sync_directory(support);
}

/// A sibling of the cache on the same volume, so the final swap is a rename.
pub(super) fn staging_path(cache: &Path, purpose: &str) -> Result<PathBuf, String> {
    let name = cache
        .file_name()
        .ok_or("the working library has no name")?
        .to_string_lossy()
        .into_owned();
    Ok(cache.with_file_name(format!("{name}.{purpose}-{}", random_id()?)))
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::super::choice_tests::{snapshot, write_document, write_identity};
    use super::*;

    fn authority_for(package: &Path) -> Authority {
        Authority {
            schema: PACKAGE_SCHEMA,
            library_id: "a".repeat(32),
            package: package.into(),
            location_kind: "icloud".into(),
            selected_generation: "b".repeat(32),
            last_verified_unix_ms: 1,
            device_id: "c".repeat(32),
            device_name: "This Mac".into(),
            lease_epoch: 1,
            signer_public_key: String::new(),
            cached_manifest: None,
        }
    }

    #[test]
    fn ut_pap_793_library_copies_keep_list_and_restore() {
        // CONFORMANCE: REQ-PAP-293 / UT-PAP-793; REQ-PAP-295 / UT-PAP-793
        // COUNTEREXAMPLE: A copy omits plugin data or the authority record, a
        // failed Restore leaves no working cache, or Restore rewrites or
        // deletes the iCloud package.
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temporary = tempfile::tempdir().unwrap();
        let support = temporary.path().join("support");
        let cache = support.join("data");
        write_identity(&cache, "one");
        write_identity(&cache, "two");
        write_document(&cache, "one", "a", b"<p>a</p>");
        write_document(&cache, "one", "b", b"<p>b</p>");
        write_document(&cache, "two", "c", b"<p>c</p>");
        fs::create_dir_all(cache.join("plugin-data/p/servers/s/cache")).unwrap();
        fs::write(
            cache.join("plugin-data/p/servers/s/cache/runtime.bin"),
            b"runtime",
        )
        .unwrap();
        fs::write(cache.join("plugin-data/p/state.json"), b"{\"plugin\":1}").unwrap();
        let package = temporary.path().join("iCloud").join(PACKAGE_NAME);
        write_json_atomic(&support.join(AUTHORITY_FILE), &authority_for(&package)).unwrap();
        let authority_bytes = fs::read(support.join(AUTHORITY_FILE)).unwrap();
        let original = snapshot(&cache);
        let total: u64 = original.values().map(|(_, length)| length).sum();

        // Keep at startup: the working tree moves into the copy.
        let kept = keep_by_rename(
            &support,
            &cache,
            "before-joining-icloud",
            Origin::of_authority(&support),
        )
        .unwrap()
        .unwrap();
        assert!(!cache.exists());
        let directory = root(&support).join(&kept.id);
        assert_eq!(snapshot(&directory.join("data")), original);
        assert_eq!(
            fs::read(directory.join("authority.json")).unwrap(),
            authority_bytes
        );
        let recorded: LibraryCopy = read_json(&directory.join("copy.json")).unwrap();
        assert_eq!(recorded, kept);
        assert_eq!(
            (
                kept.schema,
                kept.reason.as_str(),
                kept.size_bytes,
                kept.identities,
                kept.documents,
                kept.library_id.clone(),
                kept.generation.clone(),
                kept.source_location.clone()
            ),
            (
                1,
                "before-joining-icloud",
                total,
                2,
                3,
                Some("a".repeat(32)),
                Some("b".repeat(32)),
                Some(package.display().to_string())
            )
        );

        // Keep while running (a lost lease): the cache stays; bytes identical.
        let running = support.join("running");
        write_document(&running, "one", "live", b"<p>unpublished</p>");
        let running_before = snapshot(&running);
        std::thread::sleep(Duration::from_millis(2));
        let lost = keep_by_copy(&support, &running, "lost-lease", Origin::default()).unwrap();
        assert_eq!(snapshot(&running), running_before);
        assert_eq!(
            snapshot(&root(&support).join(&lost.id).join("data")),
            running_before
        );

        // Listing: newest first, complete copies only.
        let incomplete = root(&support).join("1-incomplete");
        fs::create_dir_all(incomplete.join("data")).unwrap();
        fs::create_dir_all(support.join("Library Recovery/123-abc")).unwrap();
        fs::create_dir_all(support.join("Library Recovery/Verified-x.papyruslibrary")).unwrap();
        assert_eq!(list(&support), vec![lost.clone(), kept.clone()]);
        assert!(incomplete.exists());

        // Restore: keep the current state first, never touch the package.
        fs::rename(&running, &cache).unwrap();
        let current = snapshot(&cache);
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("HEAD"), b"{\"fixture\":true}").unwrap();
        let package_before = snapshot(&package);
        restore(
            &support,
            &cache,
            &kept.id,
            Some(("d".repeat(32), "e".repeat(32))),
        )
        .unwrap();
        assert_eq!(snapshot(&cache), original);
        assert!(!support.join(AUTHORITY_FILE).exists());
        let declined = discovery::read_declined(&support).unwrap().unwrap();
        assert_eq!(
            (declined.library_id, declined.generation),
            ("d".repeat(32), "e".repeat(32))
        );
        assert_eq!(snapshot(&package), package_before);
        assert!(root(&support)
            .join(format!("{}.restored", kept.id))
            .is_dir());
        let listed = list(&support);
        assert!(listed.iter().all(|copy| copy.id != kept.id));
        let before_restoring = listed
            .iter()
            .find(|copy| copy.reason == "before-restoring-a-copy")
            .expect("the current state is kept first");
        assert_eq!(
            snapshot(&root(&support).join(&before_restoring.id).join("data")),
            current
        );

        // A failure before the final rename puts the previous cache back.
        let active = snapshot(&cache);
        FAULT.with(|fault| fault.set(Some("before_restore_rename")));
        let error = restore(&support, &cache, &lost.id, None).unwrap_err();
        FAULT.with(|fault| fault.set(None));
        assert!(error.contains("injected"), "{error}");
        assert_eq!(snapshot(&cache), active);
        assert!(list(&support).iter().any(|copy| copy.id == lost.id));
        assert!(restore(&support, &cache, "missing-copy", None).is_err());
        assert_eq!(snapshot(&cache), active);
    }
}
