//! DET-PAP-341: changed-path publication and requested-byte authentication.
use super::index_store::{publish_batch, IndexStore, Transfer};
use super::path_index::{bytes_digest, PathIndex};
use super::*;

pub(super) struct IndexedReader {
    cache: PathBuf,
    support: PathBuf,
    authority: RwLock<Authority>,
    unavailable: std::sync::atomic::AtomicBool,
    recovery: Mutex<Option<(PathBuf, Vec<PathBuf>)>>,
    recovered: std::sync::atomic::AtomicUsize,
    quarantined: std::sync::atomic::AtomicUsize,
}
impl std::fmt::Debug for IndexedReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexedReader").finish_non_exhaustive()
    }
}
impl IndexedReader {
    pub(super) fn new(
        cache: &Path,
        support: &Path,
        authority: &Authority,
        unavailable: bool,
    ) -> Self {
        Self {
            cache: cache.into(),
            support: support.into(),
            authority: RwLock::new(authority.clone()),
            unavailable: std::sync::atomic::AtomicBool::new(unavailable),
            recovery: Mutex::new(None),
            recovered: Default::default(),
            quarantined: Default::default(),
        }
    }
    fn quarantine(&self, relative: &Path, authority: &Authority) -> Result<(), String> {
        let mut recovery = self.recovery.lock().map_err(|e| e.to_string())?;
        if recovery.is_none() {
            *recovery = Some((
                self.support.join("Library Recovery").join(format!(
                    "{}-{}",
                    now_ms(),
                    random_id()?
                )),
                Vec::new(),
            ));
        }
        let (root, paths) = recovery.as_mut().unwrap();
        let destination = root.join(relative);
        if destination.exists() {
            return Err("changed bytes already have a recovery copy; verification is required before replacing it".into());
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::rename(self.cache.join(relative), &destination).map_err(|e| e.to_string())?;
        sync_directory(destination.parent().unwrap()).map_err(|e| e.to_string())?;
        paths.push(relative.into());
        write_json_atomic(&root.join("report.json"), &serde_json::json!({"schema":1,"library_id":authority.library_id,"generation":authority.selected_generation,"quarantined":paths})).map_err(|e| e.to_string())?;
        self.quarantined
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }
    fn repair_counts(&self) -> (usize, usize) {
        let counts = (
            self.recovered.swap(0, std::sync::atomic::Ordering::Relaxed),
            self.quarantined
                .swap(0, std::sync::atomic::Ordering::Relaxed),
        );
        // A recovery directory is one immutable report for one reconciliation
        // pass. Once its counts have been collected, a later conflict starts a
        // new report instead of colliding with a path preserved earlier.
        if let Ok(mut recovery) = self.recovery.lock() {
            *recovery = None;
        }
        counts
    }
    pub(super) fn update(&self, authority: &Authority, unavailable: bool) {
        self.unavailable
            .store(unavailable, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut current) = self.authority.write() {
            *current = authority.clone();
        }
    }
}
impl crate::library_fs::ReadAuthority for IndexedReader {
    fn exists(&self, relative: &Path) -> io::Result<bool> {
        let authority = self
            .authority
            .read()
            .map_err(|_| io::Error::other("library read authority is poisoned"))?;
        let manifest = authority
            .cached_manifest
            .as_ref()
            .ok_or_else(|| io::Error::other("library has no authenticated read authority"))?;
        let path = normalized_relative(relative).map_err(io::Error::other)?;
        if manifest.schema == INDEX_SCHEMA {
            let mut store = IndexStore::new(
                &authority.package,
                &index_cache(&self.cache, &authority.library_id).map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
            store.remote_allowed = !self.unavailable.load(std::sync::atomic::Ordering::Relaxed);
            Ok(PathIndex::new(&mut store)
                .get(manifest.index_root.as_deref(), &path)
                .map_err(io::Error::other)?
                .is_some())
        } else {
            Ok(manifest.entries.iter().any(|entry| entry.path == path))
        }
    }

    fn reconcile(&self, relative: &Path, _local: &Path) -> io::Result<bool> {
        let authority = self
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?
            .clone();
        let manifest = authority
            .cached_manifest
            .as_ref()
            .ok_or_else(|| io::Error::other("missing authenticated generation"))?;
        let mut store = IndexStore::new(
            &authority.package,
            &index_cache(&self.cache, &authority.library_id).map_err(io::Error::other)?,
        )
        .map_err(io::Error::other)?;
        store.remote_allowed = !self.unavailable.load(std::sync::atomic::Ordering::Relaxed);
        let mut prefix = PathBuf::new();
        let mut changed = false;
        // Authenticate each ancestor before touching descendants. Never follow
        // an external symlink or inventory an unknown directory's children.
        for component in relative.components() {
            prefix.push(component);
            let text = normalized_relative(&prefix).map_err(io::Error::other)?;
            let expected = if manifest.schema == INDEX_SCHEMA {
                PathIndex::new(&mut store)
                    .get(manifest.index_root.as_deref(), &text)
                    .map_err(io::Error::other)?
            } else {
                manifest.entries.iter().find(|e| e.path == text).cloned()
            };
            let local = self.cache.join(&prefix);
            let metadata = match fs::symlink_metadata(&local) {
                Ok(m) => Some(m),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let matches = match (&expected, &metadata) {
                (Some(entry), Some(m)) if entry.role == "directory" => {
                    m.is_dir() && !m.file_type().is_symlink()
                }
                (Some(entry), Some(m)) if m.is_file() && !m.file_type().is_symlink() => {
                    digest_file(&local)
                        .map_err(io::Error::other)?
                        .eq(&(entry.sha256.clone(), entry.length))
                }
                (None, Some(m)) if m.is_dir() && !m.file_type().is_symlink() => {
                    !has_unexpected_descendant(&self.cache, &prefix)?
                }
                (None, None) => true,
                _ => false,
            };
            if !matches {
                if metadata.is_some() {
                    self.quarantine(&prefix, &authority)
                        .map_err(io::Error::other)?;
                }
                changed = true;
                if let Some(entry) = &expected {
                    if entry.role != "directory"
                        && self.unavailable.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        return Err(io::Error::other("cached content differs from the selected generation; restore its location and Retry"));
                    }
                    restore_entry(&self.cache, &authority.package, entry)
                        .map_err(io::Error::other)?;
                    self.recovered
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            if prefix != relative && expected.as_ref().is_none_or(|e| e.role != "directory") {
                if expected.is_some() {
                    return Err(io::Error::other(
                        "authenticated file cannot contain library descendants",
                    ));
                }
                return Ok(changed);
            }
        }
        Ok(changed)
    }

    fn ensure_write(&self) -> io::Result<()> {
        if self.unavailable.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the library location is unavailable; cached data is read-only",
            ));
        }
        let authority = self
            .authority
            .read()
            .map_err(|e| io::Error::other(e.to_string()))?;
        if authority
            .cached_manifest
            .as_ref()
            .is_some_and(|manifest| manifest.lease.device_id != authority.device_id)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another device owns the library; take over before writing",
            ));
        }
        Ok(())
    }
    fn read(&self, relative: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
        let authority = self
            .authority
            .read()
            .map_err(|_| io::Error::other("library read authority is poisoned"))?
            .clone();
        let manifest = authority
            .cached_manifest
            .as_ref()
            .ok_or_else(|| io::Error::other("library has no authenticated read authority"))?;
        let text = normalized_relative(relative).map_err(io::Error::other)?;
        let expected = if manifest.schema == INDEX_SCHEMA {
            let mut store = IndexStore::new(
                &authority.package,
                &index_cache(&self.cache, &authority.library_id).map_err(io::Error::other)?,
            )
            .map_err(io::Error::other)?;
            store.remote_allowed = !self.unavailable.load(std::sync::atomic::Ordering::Relaxed);
            PathIndex::new(&mut store)
                .get(manifest.index_root.as_deref(), &text)
                .map_err(io::Error::other)?
        } else {
            manifest
                .entries
                .iter()
                .find(|entry| entry.path == text)
                .cloned()
        };
        if let (Some(entry), Ok(bytes)) = (&expected, &bytes) {
            if entry.length == bytes.len() as u64 && entry.sha256 == bytes_digest(bytes) {
                return Ok(bytes.clone());
            }
        }
        let local = self.cache.join(relative);
        if fs::symlink_metadata(&local).is_ok() {
            self.quarantine(relative, &authority)
                .map_err(io::Error::other)?;
        }
        let Some(entry) = expected else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "entry is not part of the authenticated library",
            ));
        };
        if entry.role == "directory" {
            return Err(io::Error::other(
                "a library directory cannot be read as an object",
            ));
        }
        if self.unavailable.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::other("cached content does not match the last authenticated generation; restore the library location and retry"));
        }
        restore_entry(&self.cache, &authority.package, &entry).map_err(io::Error::other)?;
        self.recovered
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        fs::read(local)
    }
}

fn has_unexpected_descendant(cache: &Path, relative: &Path) -> io::Result<bool> {
    for item in fs::read_dir(cache.join(relative))? {
        let item = item?;
        let child = relative.join(item.file_name());
        if excluded(&child) {
            continue;
        }
        let metadata = fs::symlink_metadata(item.path())?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Ok(true);
        }
        if has_unexpected_descendant(cache, &child)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn quarantine(cache: &Path, support: &Path, relative: &Path) -> Result<(), String> {
    let recovery = support
        .join("Library Recovery")
        .join(format!("{}-{}", now_ms(), random_id()?))
        .join(relative);
    if let Some(parent) = recovery.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::rename(cache.join(relative), recovery)
        .map_err(|e| format!("cannot preserve changed cache bytes: {e}"))
}

pub(super) fn restore_entry(cache: &Path, package: &Path, entry: &Entry) -> Result<(), String> {
    let destination = cache.join(&entry.path);
    if entry.role == "directory" {
        return fs::create_dir_all(destination).map_err(|e| e.to_string());
    }
    let temporary = cache.join(format!(".papyrus-restore-{}.tmp", random_id()?));
    let result = (|| {
        copy_atomic(&package.join("objects").join(&entry.sha256), &temporary)
            .map_err(|e| e.to_string())?;
        let (digest, length) = digest_file(&temporary).map_err(|e| e.to_string())?;
        if digest != entry.sha256 || length != entry.length {
            return Err("requested protected object failed verification".into());
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::rename(&temporary, &destination).map_err(|e| e.to_string())?;
        sync_directory(destination.parent().expect("entry parent")).map_err(|e| e.to_string())
    })();
    let _ = fs::remove_file(temporary);
    result
}

#[cfg(test)]
thread_local! {static PUBLICATION_FAULT:std::cell::Cell<Option<&'static str>>=const{std::cell::Cell::new(None)};}
#[cfg(test)]
type PostAcknowledgementObserver = Option<Box<dyn FnOnce()>>;
#[cfg(test)]
thread_local! {static POST_ACKNOWLEDGEMENT_OBSERVER:std::cell::RefCell<PostAcknowledgementObserver>=const{std::cell::RefCell::new(None)};}
fn publication_boundary(point: &str) -> Result<(), String> {
    #[cfg(test)]
    if PUBLICATION_FAULT.with(|f| f.get() == Some(point)) {
        return Err(format!("injected publication failure: {point}"));
    }
    let _ = point;
    Ok(())
}

impl ProtectedLibrary {
    pub(super) fn prepare_indexed(
        cache: &Path,
        support: &Path,
        package: &Path,
        mut authority: Authority,
    ) -> Result<Self, String> {
        if authority.schema != PACKAGE_SCHEMA || authority.package != package {
            return Err("resolved library does not match recorded authority".into());
        }
        let previous = authority
            .cached_manifest
            .as_ref()
            .ok_or("missing cached generation")?
            .clone();
        verify_manifest_signature(&previous, Some(&authority.signer_public_key))?;
        if previous.library_id != authority.library_id
            || previous.generation != authority.selected_generation
        {
            return Err("cached authenticated generation does not match authority".into());
        }
        let head: Head = match read_json(&package.join("HEAD")) {
            Ok(head) => head,
            Err(error) => return Self::from_state(cache, support, MutableState {
                authority, repaired_entries: 0, quarantined_entries: 0, read_only: true,
                unavailable_error: Some(format!("The protected library is unavailable: {error}. Only authenticated cached content can be read.")),
                arriving: None,
            }),
        };
        if head.library_id != authority.library_id {
            // REQ-PAP-294 / DET-PAP-291 (issue #1309): the recorded package now
            // holds another library. Never adopt or write it: open the
            // authenticated cache read-only and offer the occupied choice.
            let summary = discovery::shallow_head(package)
                .and_then(|manifest| discovery::summarize(package, &manifest, cache, support))?;
            let library = Self::from_state(
                cache,
                support,
                MutableState {
                    authority,
                    repaired_entries: 0,
                    quarantined_entries: 0,
                    read_only: true,
                    unavailable_error: None,
                    arriving: None,
                },
            )?;
            *library.competing.lock().map_err(|e| e.to_string())? = Some(Discovered {
                summary: Some(summary),
                state: "occupied".into(),
                package: package.to_path_buf(),
                location_kind: location_kind_for(package).into(),
                reason: None,
            });
            return Ok(library);
        }
        if head.lease.epoch < authority.lease_epoch {
            return Err(
                "protected library identity or writer epoch does not match recorded authority"
                    .into(),
            );
        }
        // DET-PAP-291: a HEAD whose generation manifest has not arrived yet
        // keeps the last verified library read-only while iCloud delivers it.
        if head.generation != previous.generation
            && fs::symlink_metadata(
                package
                    .join("generations")
                    .join(format!("{}.json", head.generation)),
            )
            .is_err()
        {
            discovery::request_download(&package.join("HEAD"));
            return Self::from_state(
                cache,
                support,
                MutableState {
                    authority,
                    repaired_entries: 0,
                    quarantined_entries: 0,
                    read_only: true,
                    unavailable_error: None,
                    arriving: Some(
                        "iCloud is still delivering the newest library to this Mac.".into(),
                    ),
                },
            );
        }
        let local_cache = index_cache(cache, &head.library_id).ok();
        let mut manifest = if head.generation == previous.generation {
            if head.lease != previous.lease || head.schema != previous.schema {
                return Err("HEAD is inconsistent with its authenticated generation".into());
            }
            previous.clone()
        } else {
            let candidate = read_generation_header_cached(
                package,
                local_cache.as_deref(),
                &head.library_id,
                &head.generation,
            )?;
            if candidate.lease != head.lease || candidate.schema != head.schema {
                return Err("HEAD is inconsistent with its authenticated generation".into());
            }
            candidate
        };
        validate_selection_cached(package, local_cache.as_deref(), &previous, &manifest)?;
        if manifest.schema != INDEX_SCHEMA {
            return Err(
                "the selected library requires an explicit storage-format migration".into(),
            );
        }
        // REQ-PAP-346: keep the prior authenticated selection available for
        // explicit recovery; a refused barrier must not advance authority.
        let library = Self::from_state(
            cache,
            support,
            MutableState {
                authority: authority.clone(),
                repaired_entries: 0,
                quarantined_entries: 0,
                read_only: true,
                unavailable_error: None,
                arriving: None,
            },
        )?;
        // DET-PAP-290/291: a HEAD advanced by another device while this Mac
        // still holds unpublished changes keeps them as a library copy first.
        if manifest.generation != previous.generation
            && manifest.lease.device_id != authority.device_id
            && !library
                .journal
                .snapshot()
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            copies::keep_by_copy(
                support,
                cache,
                "lost-lease",
                copies::Origin::of_authority(support),
            )?;
        }
        let mut selected_authority = authority.clone();
        selected_authority.selected_generation = manifest.generation.clone();
        selected_authority.lease_epoch = manifest.lease.epoch;
        selected_authority.signer_public_key = manifest.signer_public_key.clone();
        selected_authority.cached_manifest = Some(manifest.clone());
        library.reader.update(&selected_authority, false);
        let mut repaired = 0;
        let mut quarantined = 0;
        // Issue #1575: an audit of Papyrus's own that never finished resumes
        // here like lost native history, instead of waiting for Retry.
        if library
            .journal
            .has_self_audit_refusal()
            .map_err(|e| e.to_string())?
            && manifest.lease.device_id == authority.device_id
        {
            // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
            // COUNTEREXAMPLE: a dropped native event batch strands a writable
            // library behind a manual Verify instruction, or clears the latch
            // without authenticating every selected index and payload object.
            startup::repairing();
            match library.verify_and_repair() {
                Ok(status) => {
                    repaired = status.repaired_entries;
                    quarantined = status.quarantined_entries;
                    authority = library.lock_state()?.authority.clone();
                    manifest = authority
                        .cached_manifest
                        .clone()
                        .ok_or("automatic event-history audit lost its selected generation")?;
                }
                Err(error) => {
                    let mut state = library.lock_state()?;
                    state.read_only = true;
                    state.unavailable_error = Some(format!(
                        "Automatic library verification could not finish: {error}. Open Storage and recovery and Retry."
                    ));
                    drop(state);
                    return Ok(library);
                }
            }
        }
        if library
            .journal
            .has_integrity_collision_refusal()
            .map_err(|e| e.to_string())?
            && manifest.lease.device_id == authority.device_id
        {
            startup::repairing();
            ensure_selected_head(package, &manifest)?;
            library.journal.begin_audit().map_err(|e| e.to_string())?;
            let pending = library.journal.snapshot().map_err(|e| e.to_string())?;
            let counts = library.restore_pending(&manifest, package, &pending, false)?;
            repaired += counts.0;
            quarantined += counts.1;
            library.journal.finish_audit().map_err(|e| e.to_string())?;
            ensure_selected_head(package, &manifest)?;
        }
        if let Err(error) = library.journal.external_barrier(false) {
            {
                let mut state = library.lock_state()?;
                state.unavailable_error = Some(format!("Library verification is required: {error}. Open Storage and recovery and Retry."));
            }
            return Ok(library);
        }
        let mut index = IndexStore::new(package, &index_cache(cache, &authority.library_id)?)?;
        let delta = PathIndex::new(&mut index).changes(
            previous.index_root.as_deref(),
            manifest.index_root.as_deref(),
        )?;
        for (before, after) in delta {
            let path = after
                .as_ref()
                .or(before.as_ref())
                .expect("index delta entry")
                .path
                .clone();
            let local = cache.join(&path);
            // Remote authority changes invalidate the local projection even if
            // an already hydrated cache file happens to match the new digest.
            if local
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .is_some_and(Path::is_dir)
            {
                crate::search::changes::with_source_change(&local, || Ok(()))
                    .map_err(|e| e.to_string())?;
            }
            if local.is_file() {
                let valid = after.as_ref().is_some_and(|entry| {
                    digest_file(&local).is_ok_and(|(digest, length)| {
                        digest == entry.sha256 && length == entry.length
                    })
                });
                if valid {
                    continue;
                }
                quarantine(cache, support, Path::new(&path))?;
                quarantined += 1;
            }
            if let Some(entry) = after {
                restore_entry(cache, package, &entry)?;
                repaired += usize::from(entry.role != "directory");
            } else if local.is_dir() {
                let _ = fs::remove_dir(local);
            }
        }
        let changed = manifest != previous;
        authority.selected_generation = manifest.generation.clone();
        authority.lease_epoch = manifest.lease.epoch;
        authority.signer_public_key = manifest.signer_public_key.clone();
        authority.cached_manifest = Some(manifest.clone());
        if changed {
            authority.last_verified_unix_ms = now_ms();
            write_json_atomic(&support.join(AUTHORITY_FILE), &authority)
                .map_err(|e| e.to_string())?;
        }
        let read_only = manifest.lease.device_id != authority.device_id
            && manifest.lease.expires_unix_ms > now_ms();
        {
            let mut state = library.lock_state()?;
            state.authority = authority;
            state.repaired_entries = repaired;
            state.quarantined_entries = quarantined;
            state.read_only = read_only;
        }
        let pending = library.journal.snapshot().map_err(|e| e.to_string())?;
        if !pending.is_empty() {
            let (pending_repaired, pending_quarantined) =
                library.restore_pending(&manifest, package, &pending, false)?;
            let mut state = library.lock_state()?;
            state.repaired_entries += pending_repaired;
            state.quarantined_entries += pending_quarantined;
        }
        let (reader_repaired, reader_quarantined) = library.reader.repair_counts();
        if reader_repaired != 0 || reader_quarantined != 0 {
            let mut state = library.lock_state()?;
            state.repaired_entries += reader_repaired;
            state.quarantined_entries += reader_quarantined;
        }
        library.apply_lease_rules()?;
        library.detect_competing_sibling(package)?;
        Ok(library)
    }

    /// DET-PAP-291: an expired foreign lease is taken over automatically,
    /// but only once iCloud has delivered the current HEAD and its generation
    /// is an authenticated descendant of the selection. Otherwise the library
    /// stays read-only and reports that the newest library is arriving.
    pub(super) fn apply_lease_rules(&self) -> Result<(), String> {
        let (package, manifest, device_id) = {
            let state = self.lock_state()?;
            if state.unavailable_error.is_some() {
                return Ok(());
            }
            let Some(manifest) = state.authority.cached_manifest.clone() else {
                return Ok(());
            };
            (
                state.authority.package.clone(),
                manifest,
                state.authority.device_id.clone(),
            )
        };
        if discovery::lease_state(&manifest.lease, &device_id) != "expired" {
            return Ok(());
        }
        let guard = discovery::head_delivered(&package).and_then(|_| {
            let head: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
            if head.generation != manifest.generation || head.lease != manifest.lease {
                return Err(
                    "iCloud is still delivering the newest library to this Mac.".to_string()
                );
            }
            let candidate = verified_generation(&package, &head.library_id, &head.generation, None)
                .map_err(|_| {
                    "iCloud is still delivering the newest library to this Mac.".to_string()
                })?;
            validate_selection(&package, &manifest, &candidate)
        });
        match guard {
            Ok(()) => {
                self.take_over()?;
                Ok(())
            }
            Err(reason) => {
                discovery::request_download(&package.join("HEAD"));
                let mut state = self.lock_state()?;
                state.read_only = true;
                state.arriving = Some(reason);
                Ok(())
            }
        }
    }

    /// DET-PAP-287: an iCloud duplicate of the managed package that holds a
    /// different library is presented through the occupied choice; nothing
    /// is removed.
    fn detect_competing_sibling(&self, package: &Path) -> Result<(), String> {
        let library_id = self.lock_state()?.authority.library_id.clone();
        // An unresolved iCloud conflict version of HEAD: the competing version
        // is not readable here, so the choice names the library at HEAD.
        if let Some(Ok(status)) = discovery::settled_status(package) {
            if status.conflicts {
                if let Ok(summary) = discovery::shallow_head(package).and_then(|manifest| {
                    discovery::summarize(package, &manifest, &self.cache, &self.support)
                }) {
                    *self.competing.lock().map_err(|e| e.to_string())? = Some(Discovered {
                        summary: Some(summary),
                        state: "occupied".into(),
                        package: package.to_path_buf(),
                        location_kind: location_kind_for(package).into(),
                        reason: Some(discovery::HEAD_CONFLICT_REASON.into()),
                    });
                    return Ok(());
                }
            }
        }
        if let Some(sibling) = discovery::competing_sibling(package, &library_id) {
            if let Ok(summary) = discovery::shallow_head(&sibling).and_then(|manifest| {
                discovery::summarize(&sibling, &manifest, &self.cache, &self.support)
            }) {
                *self.competing.lock().map_err(|e| e.to_string())? = Some(Discovered {
                    summary: Some(summary),
                    state: "occupied".into(),
                    package: sibling,
                    location_kind: location_kind_for(package).into(),
                    reason: None,
                });
            }
        }
        Ok(())
    }

    /// DET-PAP-291 mutation admission: reread HEAD before any edit. A HEAD
    /// advanced by another device refuses the edit and records a reload; an
    /// expired foreign lease is taken over under its guard.
    pub(crate) fn admit_mutation(&self) -> Result<(), String> {
        let (package, previous, device_id, read_only, library_id) = {
            let state = self.lock_state()?;
            if state.unavailable_error.is_some() {
                return Ok(());
            }
            let Some(previous) = state.authority.cached_manifest.clone() else {
                return Ok(());
            };
            (
                state.authority.package.clone(),
                previous,
                state.authority.device_id.clone(),
                state.read_only,
                state.authority.library_id.clone(),
            )
        };
        if previous.schema != INDEX_SCHEMA {
            return Ok(());
        }
        let Ok(head) = read_json::<Head>(&package.join("HEAD")) else {
            return Ok(());
        };
        if head.library_id != library_id {
            let mut state = self.lock_state()?;
            state.read_only = true;
            return Err("This library was replaced from another Mac. Open Storage and recovery to choose which library to use.".into());
        }
        if head.generation != previous.generation || head.lease != previous.lease {
            let message = record_reload(&self.support, &head.lease.device_name);
            let mut state = self.lock_state()?;
            state.read_only = true;
            return Err(format!("{LIBRARY_MOVED_ON_PREFIX}{message}"));
        }
        if read_only && discovery::lease_state(&previous.lease, &device_id) == "expired" {
            // The status keeps `arriving` while the guard is checked again;
            // only a successful takeover clears it (UT-PAP-794).
            self.apply_lease_rules()?;
            let state = self.lock_state()?;
            if let Some(reason) = &state.arriving {
                return Err(reason.clone());
            }
            return Ok(());
        }
        // Issue #2459 / REQ-PAP-346: when the library is writable and no local
        // mutation is pending, verify native change tracking BEFORE the route
        // handler executes. A dropped-history flag or post-sleep watcher
        // timeout/stop then self-heals cleanly before a POST mutates data/, so
        // the request succeeds on the first try without client POST replay.
        if !read_only
            && self
                .journal
                .snapshot()
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            if let Err(error) = self.journal.reconcile_external(false) {
                if self
                    .journal
                    .has_event_history_refusal()
                    .map_err(|e| e.to_string())?
                {
                    return match self.verify_and_repair() {
                        Ok(_) => Ok(()),
                        Err(repair_error) => {
                            let mut state = self.lock_state()?;
                            state.read_only = true;
                            let message = format!(
                                "Automatic library verification could not finish: {repair_error}. Open Storage and recovery and Retry."
                            );
                            state.unavailable_error = Some(message.clone());
                            Err(message)
                        }
                    };
                }
                let mut state = self.lock_state()?;
                state.read_only = true;
                state.unavailable_error = Some(error.to_string());
                return Err(error.to_string());
            }
        }
        Ok(())
    }

    pub(super) fn commit_indexed(&self) -> Result<(), String> {
        self.commit_indexed_attempt(true)
    }

    fn commit_indexed_attempt(&self, after_repair_publish: bool) -> Result<(), String> {
        if let Err(error) = self.journal.reconcile_external(false) {
            if self
                .journal
                .has_event_history_refusal()
                .map_err(|e| e.to_string())?
            {
                return match self.verify_and_repair() {
                    Ok(_) => Err(format!(
                        "{INTEGRITY_REPAIRED_PREFIX} Papyrus verified the complete selected library after native change history was interrupted and can safely repeat this change."
                    )),
                    Err(repair_error) => {
                        let mut state = self.lock_state()?;
                        state.read_only = true;
                        state.unavailable_error = Some(format!(
                            "Automatic library verification could not finish: {repair_error}. Open Storage and recovery and Retry."
                        ));
                        Err(state.unavailable_error.clone().unwrap())
                    }
                };
            }
            if error.to_string() == crate::library_fs::INTEGRITY_COLLISION_REFUSAL {
                match self.repair_integrity_collision() {
                    Ok(set_aside) if after_repair_publish => {
                        // Issue #1591 / DET-PAP-341: Papyrus's own unsaved
                        // changes survived the repair; save them now, once.
                        self.commit_indexed_attempt(false)?;
                        if set_aside == 0 {
                            return Ok(());
                        }
                        return Err(format!("{INTEGRITY_REPAIRED_PREFIX} Papyrus preserved the unexpected bytes, restored the verified library and can safely repeat this change."));
                    }
                    Ok(_)=>return Err(format!("{INTEGRITY_REPAIRED_PREFIX} Papyrus preserved the unexpected bytes, restored the verified library and can safely repeat this change.")),
                    Err(repair_error)=>{
                        let mut state=self.lock_state()?;state.read_only=true;state.unavailable_error=Some(format!("Automatic library repair could not finish: {repair_error}. Open Storage and recovery and Retry."));
                        return Err(state.unavailable_error.clone().unwrap());
                    }
                }
            }
            let mut state = self.lock_state()?;
            state.read_only = true;
            state.unavailable_error = Some(error.to_string());
            return Err(error.to_string());
        }
        let local_io = self.journal.lock_io().map_err(|e| e.to_string())?;
        self.journal
            .ensure_closed_writers()
            .map_err(|e| e.to_string())?;
        let pending = self.journal.snapshot().map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut state = self.lock_state()?;
        if state.read_only || state.unavailable_error.is_some() {
            return Err("this library is read-only".into());
        }
        let previous = state
            .authority
            .cached_manifest
            .clone()
            .ok_or("library has no authenticated generation")?;
        let package = state.authority.package.clone();
        let current: Head = read_json(&package.join("HEAD"))
            .map_err(|e| format!("cannot read writer lease: {e}"))?;
        if current.library_id != previous.library_id
            || current.generation != previous.generation
            || current.lease != previous.lease
            || current.schema != previous.schema
            || current.lease.device_id != state.authority.device_id
            || current.lease.epoch != state.authority.lease_epoch
        {
            // REQ-PAP-294 / DET-PAP-291 (issue #1309): never publish over a
            // head another device advanced. Keep the unpublished change as a
            // library copy, restore the selected generation, and load the
            // newest library through a recorded reload.
            state.read_only = true;
            drop(local_io);
            copies::keep_by_copy(
                &self.support,
                &self.cache,
                "lost-lease",
                copies::Origin::of_authority(&self.support),
            )?;
            let _ = self.restore_pending(&previous, &package, &pending, false)?;
            let computer = current.lease.device_name.clone();
            let message = record_reload(&self.support, &computer);
            return Err(format!(
                "{LIBRARY_MOVED_ON_PREFIX}{computer} owns this library now. {message}"
            ));
        }
        let local_cache = index_cache(&self.cache, &state.authority.library_id)?;
        let staging = local_cache.join(format!(".transaction-{}", random_id()?));
        fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let mut head_selected = false;
        let result = (|| {
            let mut store = IndexStore::new(&package, &local_cache)?;
            // Issue #1562: the edits of one commit run in memory; only the
            // final tree is saved and published.
            let mut nodes = path_index::Deferred::new(&mut store);
            let mut root = previous.index_root.clone();
            let mut transfers = BTreeMap::<String, Transfer>::new();
            // Deletions first also permit a deliberate case-only rename.
            let mut ordered: Vec<_> = pending.keys().collect();
            ordered.sort_by_key(|path| self.cache.join(path).exists());
            for relative in ordered {
                if excluded(relative) {
                    continue;
                }
                let text = normalized_relative(relative)?;
                let source = self.cache.join(relative);
                let entry = match fs::symlink_metadata(&source) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(format!("cannot inspect changed entry: {error}")),
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(format!(
                            "symbolic link is not valid durable library data: {text}"
                        ))
                    }
                    Ok(metadata) if metadata.is_dir() => Some(directory_entry(relative)?),
                    Ok(metadata) if metadata.is_file() => {
                        let staged = staging.join(random_id()?);
                        // Issue #1754: staging is temporary. A crash before
                        // the commit leaves the path pending and it is
                        // staged again, so the copy needs no flush.
                        fs::copy(&source, &staged).map_err(|e| e.to_string())?;
                        let (digest, length) = digest_file(&staged).map_err(|e| e.to_string())?;
                        let entry = Entry {
                            path: text.clone(),
                            role: role_for(relative),
                            length,
                            sha256: digest.clone(),
                        };
                        let old = PathIndex::new(&mut nodes).get(root.as_deref(), &text)?;
                        if old.as_ref() != Some(&entry) {
                            transfers.entry(digest.clone()).or_insert(Transfer {
                                source: staged,
                                destination: package.join("objects").join(&digest),
                                sha256: digest,
                                length,
                            });
                        }
                        Some(entry)
                    }
                    Ok(_) => {
                        return Err(
                            "changed library entry is not a regular file or directory".into()
                        )
                    }
                };
                root = PathIndex::new(&mut nodes).set(root.as_deref(), &text, entry)?;
                nodes.settle(root.as_deref())?;
            }
            nodes.persist(root.as_deref())?;
            if root == previous.index_root {
                self.journal
                    .acknowledge(&pending)
                    .map_err(|e| e.to_string())?;
                return Ok(());
            }
            let mut changed: Vec<_> = transfers.into_values().collect();
            changed.extend(store.staged.into_values());
            drop(local_io);
            publish_batch(&changed, &staging)?;
            let key = library_signing_key(&self.support)?;
            let mut manifest = Manifest {
                schema: INDEX_SCHEMA,
                library_id: previous.library_id.clone(),
                generation: random_id()?,
                parent: Some(previous.generation.clone()),
                created_unix_ms: now_ms(),
                lease: Lease {
                    expires_unix_ms: lease_expiry(),
                    ..previous.lease.clone()
                },
                entries: Vec::new(),
                index_root: root,
                signer_public_key: signer_id(&key.verifying_key()),
                signature: String::new(),
            };
            manifest.signature =
                URL_SAFE_NO_PAD.encode(key.sign(&unsigned_manifest(&manifest)?).to_bytes());
            let local_manifest = staging.join("generation.json");
            write_json_atomic(&local_manifest, &manifest).map_err(|e| e.to_string())?;
            let (digest, length) = digest_file(&local_manifest).map_err(|e| e.to_string())?;
            publish_batch(
                &[Transfer {
                    source: local_manifest,
                    destination: package
                        .join("generations")
                        .join(format!("{}.json", manifest.generation)),
                    sha256: digest,
                    length,
                }],
                &staging,
            )?;
            let head = Head {
                schema: INDEX_SCHEMA,
                library_id: manifest.library_id.clone(),
                generation: manifest.generation.clone(),
                lease: manifest.lease.clone(),
            };
            // Recheck the selected head immediately before advancing it.
            let latest: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
            if latest.generation != previous.generation || latest.lease != previous.lease {
                return Err("library writer changed during publication".into());
            }
            publication_boundary("before_head")?;
            publish_head(&package, &head).map_err(|e| e.to_string())?;
            head_selected = true;
            publication_boundary("after_head")?;
            let reopened: Head = read_json(&package.join("HEAD")).map_err(|e| e.to_string())?;
            if reopened.generation != head.generation
                || reopened.lease != head.lease
                || reopened.library_id != head.library_id
                || reopened.schema != head.schema
            {
                return Err("protected generation did not reopen as the published head".into());
            }
            let mut authority = state.authority.clone();
            authority.selected_generation = manifest.generation.clone();
            authority.last_verified_unix_ms = now_ms();
            cache_generation_header(&local_cache, &manifest);
            authority.cached_manifest = Some(manifest);
            publication_boundary("authority")?;
            write_json_atomic(&self.support.join(AUTHORITY_FILE), &authority)
                .map_err(|e| e.to_string())?;
            state.authority = authority;
            publication_boundary("acknowledgement")?;
            // REQ-PAP-292 / REQ-PAP-346 / UT-PAP-628: clean reads must see
            // this durable generation before acknowledgement drops the dirty
            // exemption. Guard cleanup happens later and cannot own this edge.
            self.reader
                .update(&state.authority, state.unavailable_error.is_some());
            self.journal
                .acknowledge(&pending)
                .map_err(|e| e.to_string())?;
            // UT-PAP-628 observes the real clean-read boundary before guard
            // cleanup, without changing the registered read authority.
            #[cfg(test)]
            POST_ACKNOWLEDGEMENT_OBSERVER.with(|observer| {
                let callback = observer.borrow_mut().take();
                if let Some(callback) = callback {
                    callback();
                }
            });
            Ok(())
        })();
        let _ = fs::remove_dir_all(staging);
        if result.is_err() {
            // publish_head can fail after its atomic selection but before its
            // final sync acknowledgement. Restore only a proven unchanged HEAD.
            let still_previous = read_json::<Head>(&package.join("HEAD")).is_ok_and(|head| {
                head.generation == previous.generation
                    && head.lease == previous.lease
                    && head.library_id == previous.library_id
                    && head.schema == previous.schema
            });
            if head_selected || !still_previous {
                state.read_only = true;
                state.unavailable_error = Some(
                    "Publication needs reconciliation. Open Storage and recovery and Retry.".into(),
                );
            } else {
                // Issue #1591: what this restoration repairs or sets aside is
                // visible in Storage and recovery, never silently dropped.
                let (repaired, quarantined) =
                    self.restore_pending(&previous, &package, &pending, false)?;
                state.repaired_entries += repaired;
                state.quarantined_entries += quarantined;
            }
        }
        result
    }

    /// Returns how many entries the repair restored or set aside.
    fn repair_integrity_collision(&self) -> Result<usize, String> {
        if !self
            .journal
            .has_integrity_collision_refusal()
            .map_err(|e| e.to_string())?
        {
            return Err("the library refusal is not a recoverable path collision".into());
        }
        let authority = self
            .state
            .lock()
            .map_err(|_| "library publisher lock is poisoned")?
            .authority
            .clone();
        let manifest = authority
            .cached_manifest
            .clone()
            .ok_or("library has no authenticated generation")?;
        if manifest.schema != INDEX_SCHEMA || manifest.lease.device_id != authority.device_id {
            return Err("the selected writer authority changed".into());
        }
        ensure_selected_head(&authority.package, &manifest)?;
        self.journal.begin_audit().map_err(|e| e.to_string())?;
        let pending = self.journal.snapshot().map_err(|e| e.to_string())?;
        // Issue #1591: only the paths that no longer hold Papyrus's own
        // state are set aside; Papyrus's other unsaved changes stay enrolled
        // and are published by the caller.
        let (mut repaired, mut quarantined) =
            self.restore_pending(&manifest, &authority.package, &pending, true)?;
        let observed = self.reader.repair_counts();
        repaired += observed.0;
        quarantined += observed.1;
        self.journal.finish_audit().map_err(|e| e.to_string())?;
        ensure_selected_head(&authority.package, &manifest)?;
        let mut state = self.lock_state()?;
        if state.authority.selected_generation != authority.selected_generation
            || state.authority.lease_epoch != authority.lease_epoch
        {
            return Err("library authority changed during repair".into());
        }
        state.repaired_entries += repaired;
        state.quarantined_entries += quarantined;
        state.read_only = false;
        state.unavailable_error = None;
        Ok(repaired + quarantined)
    }

    fn restore_pending(
        &self,
        manifest: &Manifest,
        package: &Path,
        pending: &BTreeMap<PathBuf, u64>,
        keep_own: bool,
    ) -> Result<(usize, usize), String> {
        use crate::library_fs::ReadAuthority;
        let mut authority = self
            .reader
            .authority
            .read()
            .map_err(|e| e.to_string())?
            .clone();
        authority.cached_manifest = Some(manifest.clone());
        authority.selected_generation = manifest.generation.clone();
        authority.package = package.into();
        let reader = IndexedReader::new(&self.cache, &self.support, &authority, false);
        let mut restored = BTreeMap::new();
        for (relative, version) in pending {
            if keep_own
                && self
                    .journal
                    .holds_own_state(relative)
                    .map_err(|e| e.to_string())?
            {
                continue;
            }
            restored.insert(relative.clone(), *version);
        }
        let mut paths: Vec<_> = restored.keys().collect();
        paths.sort_by_key(|p| p.components().count());
        for relative in paths {
            reader
                .reconcile(relative, &self.cache.join(relative))
                .map_err(|e| e.to_string())?;
        }
        self.journal
            .acknowledge(&restored)
            .map_err(|e| e.to_string())?;
        Ok(reader.repair_counts())
    }
}

fn ensure_selected_head(package: &Path, manifest: &Manifest) -> Result<(), String> {
    let head: Head = read_json(&package.join("HEAD"))
        .map_err(|e| format!("cannot read protected library head: {e}"))?;
    if head.library_id != manifest.library_id
        || head.generation != manifest.generation
        || head.lease != manifest.lease
        || head.schema != manifest.schema
    {
        return Err("selected protected library changed during repair".into());
    }
    Ok(())
}

pub(super) fn validate_head_selection(package: &Path, authority: &Authority) -> Result<(), String> {
    let previous = authority
        .cached_manifest
        .as_ref()
        .ok_or("missing authenticated selection")?;
    let head: Head = read_json(&package.join("HEAD"))
        .map_err(|e| format!("cannot read protected library head: {e}"))?;
    let candidate = read_generation_header(package, &head.library_id, &head.generation)?;
    if candidate.lease != head.lease || candidate.schema != head.schema {
        return Err("HEAD is inconsistent with its authenticated generation".into());
    }
    validate_selection(package, previous, &candidate)
}

/// All authority selectors share the same monotonic history boundary.
pub(super) fn validate_selection(
    package: &Path,
    previous: &Manifest,
    candidate: &Manifest,
) -> Result<(), String> {
    validate_selection_cached(package, None, previous, candidate)
}

pub(super) fn validate_selection_cached(
    package: &Path,
    local_cache: Option<&Path>,
    previous: &Manifest,
    candidate: &Manifest,
) -> Result<(), String> {
    if candidate.library_id != previous.library_id || candidate.lease.epoch < previous.lease.epoch {
        return Err("library selection does not match recorded identity or writer epoch".into());
    }
    if previous.schema == INDEX_SCHEMA && candidate.schema != INDEX_SCHEMA {
        return Err("indexed library authority cannot select a legacy generation".into());
    }
    if candidate.generation == previous.generation {
        return if candidate == previous {
            Ok(())
        } else {
            Err("selected generation changed its authenticated contents".into())
        };
    }
    // Issue #1596: no length limit; a loop is caught in constant memory.
    let mut cursor = candidate.clone();
    let mut guard = super::ancestry::CycleGuard::new(&candidate.generation);
    loop {
        let parent = cursor
            .parent
            .as_deref()
            .ok_or("new HEAD does not descend from the selected generation")?;
        if parent == previous.generation {
            if previous.lease.epoch > cursor.lease.epoch {
                return Err("generation ancestry moves to an older writer epoch".into());
            }
            break;
        }
        guard.visit(parent)?;
        let ancestor =
            read_generation_header_cached(package, local_cache, &candidate.library_id, parent)?;
        if ancestor.lease.epoch > cursor.lease.epoch {
            return Err("generation ancestry moves to an older writer epoch".into());
        }
        cursor = ancestor;
    }
    if candidate.signer_public_key != previous.signer_public_key
        && candidate.lease.epoch <= previous.lease.epoch
    {
        return Err("writer-key rotation did not advance the lease epoch".into());
    }
    Ok(())
}

fn generation_cache_path(local_cache: &Path, generation: &str) -> PathBuf {
    local_cache
        .join("generations")
        .join(format!("{generation}.json"))
}

pub(super) fn cache_generation_header(local_cache: &Path, manifest: &Manifest) {
    if !super::is_valid_generation_id(&manifest.generation) {
        return;
    }
    let path = generation_cache_path(local_cache, &manifest.generation);
    if path.exists() {
        return;
    }
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(manifest) else {
        return;
    };
    let Ok(id) = random_id() else {
        return;
    };
    // Rebuildable local cache (signature-verified on every read): write without
    // full device flushes so save flush counts stay bounded (UT-PAP-1083).
    let temporary = parent.join(format!(".papyrus-gen-{id}.tmp"));
    let written = fs::write(&temporary, bytes).and_then(|_| fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

fn verify_generation_manifest(
    manifest: &Manifest,
    library_id: &str,
    generation: &str,
) -> Result<(), String> {
    super::validate_manifest_ids(manifest)?;
    if manifest.library_id != library_id
        || manifest.generation != generation
        || !matches!(manifest.schema, PACKAGE_SCHEMA | INDEX_SCHEMA)
    {
        return Err("generation identity is invalid".into());
    }
    verify_manifest_signature(manifest, None)
}

/// Issue #2459 / REQ-PAP-346: read an immutable generation header, checking
/// `<local_cache>/generations/<generation>.json` first when provided. Every
/// cached entry is ID- and Ed25519-signature-verified on load; a missing or
/// invalid cached file is dropped and fetched from the package. Explicit full
/// verification passes `None` so remote manifests are always reopened.
pub(super) fn read_generation_header_cached(
    package: &Path,
    local_cache: Option<&Path>,
    library_id: &str,
    generation: &str,
) -> Result<Manifest, String> {
    if !super::is_valid_library_id(library_id) || !super::is_valid_generation_id(generation) {
        return Err("invalid generation address".into());
    }
    if let Some(dir) = local_cache {
        let cached_path = generation_cache_path(dir, generation);
        if let Ok(bytes) = fs::read(&cached_path) {
            if let Ok(manifest) = serde_json::from_slice::<Manifest>(&bytes) {
                if verify_generation_manifest(&manifest, library_id, generation).is_ok() {
                    return Ok(manifest);
                }
            }
            let _ = fs::remove_file(&cached_path);
        }
    }
    let manifest = read_generation_header(package, library_id, generation)?;
    if let Some(dir) = local_cache {
        cache_generation_header(dir, &manifest);
    }
    Ok(manifest)
}

pub(super) fn read_generation_header(
    package: &Path,
    library_id: &str,
    generation: &str,
) -> Result<Manifest, String> {
    if !super::is_valid_library_id(library_id) || !super::is_valid_generation_id(generation) {
        return Err("invalid generation address".into());
    }
    let manifest: Manifest = read_json(
        &package
            .join("generations")
            .join(format!("{generation}.json")),
    )
    .map_err(|e| e.to_string())?;
    verify_generation_manifest(&manifest, library_id, generation)?;
    Ok(manifest)
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct CommittedReadObservation {
        payload: Result<Vec<u8>, String>,
        cache: Result<Vec<u8>, String>,
        pending: BTreeMap<PathBuf, u64>,
        head: serde_json::Value,
        authority: serde_json::Value,
        reader_before: serde_json::Value,
        reader: serde_json::Value,
        recovered: usize,
        quarantined: usize,
        recovery_files: BTreeMap<PathBuf, Vec<u8>>,
    }

    fn recovery_files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return files,
            Err(error) => panic!("cannot inspect recovery directory: {error}"),
        };
        for entry in entries {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                files.extend(recovery_files(&entry.path()));
            } else {
                assert!(entry.file_type().unwrap().is_file());
                files.insert(entry.path(), fs::read(entry.path()).unwrap());
            }
        }
        files
    }

    fn assert_reader_publication_before_acknowledgement(replacing: bool) {
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let relative = Path::new("identities/profiles/alice/documents/doc/document.html");
        let html = cache.join(relative);
        let prior_payload = b"<html><body>Previously committed prose.</body></html>";
        let payload = b"<html><body>Newly committed prose remains exact.</body></html>";
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("unrelated"), b"unchanged unrelated content").unwrap();
        if replacing {
            fs::create_dir_all(html.parent().unwrap()).unwrap();
            fs::write(&html, prior_payload).unwrap();
        }
        let library = std::sync::Arc::new(
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap(),
        );
        let predecessor: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        let prior_objects: BTreeMap<_, _> = fs::read_dir(package.join("objects"))
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (path.clone(), fs::read(path).unwrap())
            })
            .collect();
        assert!(recovery_files(&support.join("Library Recovery")).is_empty());
        crate::library_fs::create_dir_all(html.parent().unwrap()).unwrap();
        crate::library_fs::write(&html, payload).unwrap();
        assert!(!library.journal.snapshot().unwrap().is_empty());
        assert!(library.journal.is_dirty(relative).unwrap());

        let observed = std::sync::Arc::new(Mutex::new(None));
        let captured = observed.clone();
        let active = library.clone();
        let active_html = html.clone();
        let active_support = support.clone();
        let active_package = package.clone();
        POST_ACKNOWLEDGEMENT_OBSERVER.with(|observer| {
            *observer.borrow_mut() = Some(Box::new(move || {
                let reader_before =
                    serde_json::to_value(&*active.reader.authority.read().unwrap()).unwrap();
                let reader_path = active_html.clone();
                let payload = std::thread::spawn(move || {
                    crate::library_fs::read(reader_path).map_err(|error| error.to_string())
                })
                .join()
                .unwrap();
                let observation = CommittedReadObservation {
                    payload,
                    cache: fs::read(&active_html).map_err(|error| error.to_string()),
                    pending: active.journal.snapshot().unwrap(),
                    head: read_json(&active_package.join("HEAD")).unwrap(),
                    authority: read_json(&active_support.join(AUTHORITY_FILE)).unwrap(),
                    reader_before,
                    reader: serde_json::to_value(&*active.reader.authority.read().unwrap())
                        .unwrap(),
                    recovered: active
                        .reader
                        .recovered
                        .load(std::sync::atomic::Ordering::Relaxed),
                    quarantined: active
                        .reader
                        .quarantined
                        .load(std::sync::atomic::Ordering::Relaxed),
                    recovery_files: recovery_files(&active_support.join("Library Recovery")),
                };
                *captured.lock().unwrap() = Some(observation);
            }));
        });
        library.commit().unwrap();
        let observation = observed
            .lock()
            .unwrap()
            .take()
            .expect("real post-ack observer");
        assert_eq!(
            observation.payload,
            Ok(payload.to_vec()),
            "{replacing}: committed read"
        );
        assert_eq!(
            observation.cache,
            Ok(payload.to_vec()),
            "{replacing}: retained cache"
        );
        assert!(observation.pending.is_empty());
        assert!(!library.journal.is_dirty(relative).unwrap());
        assert_eq!(observation.recovered, 0);
        assert_eq!(observation.quarantined, 0);
        assert!(observation.recovery_files.is_empty());

        let authority: Authority = read_json(&support.join(AUTHORITY_FILE)).unwrap();
        let manifest = authority.cached_manifest.as_ref().unwrap();
        verify_manifest_signature(manifest, Some(&predecessor.signer_public_key)).unwrap();
        assert_ne!(manifest.generation, predecessor.selected_generation);
        assert_eq!(
            manifest.parent.as_ref(),
            Some(&predecessor.selected_generation)
        );
        assert!(manifest.index_root.is_some());
        assert!(!manifest.signature.is_empty());
        assert_eq!(manifest.library_id, predecessor.library_id);
        assert_eq!(manifest.schema, INDEX_SCHEMA);
        assert_eq!(manifest.lease.device_id, predecessor.device_id);
        assert_eq!(manifest.lease.device_name, predecessor.device_name);
        assert_eq!(manifest.lease.epoch, predecessor.lease_epoch);
        assert_eq!(manifest.entries, Vec::<Entry>::new());
        assert_eq!(manifest.signer_public_key, predecessor.signer_public_key);
        let expected_head = serde_json::json!({
            "schema": INDEX_SCHEMA, "library_id": predecessor.library_id,
            "generation": manifest.generation, "lease": manifest.lease,
        });
        assert_eq!(observation.head, expected_head);
        let mut expected_authority = serde_json::to_value(&predecessor).unwrap();
        expected_authority["selected_generation"] = manifest.generation.clone().into();
        expected_authority["last_verified_unix_ms"] =
            serde_json::to_value(authority.last_verified_unix_ms).unwrap();
        expected_authority["cached_manifest"] = serde_json::to_value(manifest).unwrap();
        assert!(authority.last_verified_unix_ms >= predecessor.last_verified_unix_ms);
        assert_eq!(observation.authority, expected_authority);
        assert_eq!(observation.reader_before, expected_authority);
        assert_eq!(observation.reader, expected_authority);
        assert_eq!(
            serde_json::to_value(&authority).unwrap(),
            expected_authority
        );
        assert_eq!(
            serde_json::to_value(read_json::<Head>(&package.join("HEAD")).unwrap()).unwrap(),
            expected_head
        );
        assert_eq!(fs::read(&html).unwrap(), payload);
        assert_eq!(
            fs::read(cache.join("unrelated")).unwrap(),
            b"unchanged unrelated content"
        );
        for (path, bytes) in &prior_objects {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
        let current_status = library.status();
        assert_eq!(current_status.generation, manifest.generation);
        assert_eq!(current_status.repaired_entries, 0);
        assert_eq!(current_status.quarantined_entries, 0);
        assert!(!current_status.read_only);
        assert!(current_status.error.is_none());
        drop(library);

        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        assert_eq!(crate::library_fs::read(&html).unwrap(), payload);
        assert_eq!(fs::read(&html).unwrap(), payload);
        assert_eq!(
            serde_json::to_value(read_json::<Head>(&package.join("HEAD")).unwrap()).unwrap(),
            expected_head
        );
        assert_eq!(
            serde_json::to_value(read_json::<Authority>(&support.join(AUTHORITY_FILE)).unwrap())
                .unwrap(),
            expected_authority
        );
        assert_eq!(
            serde_json::to_value(&*reopened.reader.authority.read().unwrap()).unwrap(),
            expected_authority
        );
        assert_eq!(reopened.status(), current_status);
        assert!(reopened.journal.snapshot().unwrap().is_empty());
        assert_eq!(
            reopened
                .reader
                .recovered
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert_eq!(
            reopened
                .reader
                .quarantined
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(recovery_files(&support.join("Library Recovery")).is_empty());
        assert_eq!(
            fs::read(cache.join("unrelated")).unwrap(),
            b"unchanged unrelated content"
        );
        for (path, bytes) in prior_objects {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn ut_pap_628_new_html_reader_authority_precedes_dirty_acknowledgement() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-628
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: after publishing and clearing dirty state, a real
        // reader quarantines newly committed HTML against the old manifest.
        assert_reader_publication_before_acknowledgement(false);
    }

    #[test]
    fn ut_pap_628_replaced_html_reader_authority_precedes_dirty_acknowledgement() {
        // CONFORMANCE: REQ-PAP-292 / UT-PAP-628
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a clean post-commit read returns and restores the
        // predecessor HTML while durable HEAD and authority select new prose.
        assert_reader_publication_before_acknowledgement(true);
    }
    #[cfg(target_os = "macos")]
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn it_pap_258_protected_cross_identity_copy_syncs_directories() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: copying between protected profiles fails on directory
        // sync, quarantines the new package, changes its source, or loses it on relaunch.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let registry = crate::identities::IdentityRegistry::start(
            &cache,
            crate::identities::Transport::Disabled,
        )
        .await
        .unwrap();
        let source = registry.current();
        let target = registry.create("Destination").await.unwrap();
        fs::create_dir_all(
            cache
                .join("identities/profiles")
                .join(&target.fingerprint)
                .join("documents"),
        )
        .unwrap();
        let document = source.store.create("Protected copy", "plain", "").unwrap();
        source
            .store
            .update(
                &document.id,
                None,
                Some("<p>authenticated copy sentinel</p>"),
                "",
                None,
            )
            .unwrap();
        let expected = source.store.version_token(&document.id).unwrap();
        let before = source.store.read(&document.id).unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let copied = registry
            .copy_document(
                &document.id,
                &target.fingerprint,
                "123e4567-e89b-42d3-a456-426614174000",
                &expected,
                "",
            )
            .await
            .expect("protected copy");
        library.commit().unwrap();
        assert_eq!(
            source.store.read(&document.id).unwrap().body_html,
            before.body_html
        );
        assert_ne!(copied.document.id, document.id);
        assert_eq!(
            copied.document.title,
            format!("Copy of {}", before.meta.title)
        );
        let recovery = support.join("Library Recovery");
        let reports: Vec<_> = fs::read_dir(&recovery)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| fs::read_to_string(entry.path().join("report.json")))
            .collect();
        assert!(reports.is_empty(), "unexpected quarantine: {reports:?}");
        assert_eq!(library.status().quarantined_entries, 0);
        drop(registry);
        drop(source);
        drop(library);
        let library = ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
            .unwrap()
            .unwrap();
        let reopened = crate::identities::IdentityRegistry::start(
            &cache,
            crate::identities::Transport::Disabled,
        )
        .await
        .unwrap();
        let owner = reopened.document_owner(&copied.document.id).await.unwrap();
        assert_eq!(owner.runtime.fingerprint, target.fingerprint);
        assert_eq!(
            owner
                .runtime
                .store
                .read(&copied.document.id)
                .unwrap()
                .body_html,
            before.body_html
        );
        assert!(!library.status().read_only);
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: a historical directory rename requires a whole audit,
    // unknown directories survive admission, or replay copies committed bytes.
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: an interrupted publication loses its selected bytes,
    // rewrites already committed payloads, or reports a failed request writable.
    #[test]
    fn ut_pap_628_publication_boundaries_resume_selected_generation() {
        let _environment = super::super::tests::environment();
        for boundary in ["before_head", "after_head", "authority", "acknowledgement"] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let package = root.path().join(PACKAGE_NAME);
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("content"), b"original").unwrap();
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            let original = library.status().generation;
            crate::library_fs::write(cache.join("content"), b"changed").unwrap();
            PUBLICATION_FAULT.with(|f| f.set(Some(boundary)));
            assert!(library.commit().unwrap_err().contains(boundary));
            PUBLICATION_FAULT.with(|f| f.set(None));
            let selected: Head = read_json(&package.join("HEAD")).unwrap();
            if boundary == "before_head" {
                assert_eq!(selected.generation, original);
                assert_eq!(fs::read(cache.join("content")).unwrap(), b"original");
            } else {
                assert_ne!(selected.generation, original);
                assert!(library.status().read_only);
                assert_eq!(fs::read(cache.join("content")).unwrap(), b"changed");
            }
            let modified = fs::metadata(cache.join("content"))
                .unwrap()
                .modified()
                .unwrap();
            drop(library);
            WORK.with(|w| w.set(WorkCount::default()));
            let reopened =
                ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
                    .unwrap()
                    .unwrap();
            assert!(
                !reopened.status().read_only,
                "{boundary}: {:?}",
                reopened.status()
            );
            assert_eq!(reopened.status().generation, selected.generation);
            assert_eq!(WORK.with(|w| w.get()).inventory, 0);
            assert_eq!(
                fs::metadata(cache.join("content"))
                    .unwrap()
                    .modified()
                    .unwrap(),
                modified
            );
            assert!(reopened.journal.snapshot().unwrap().is_empty());
            assert_eq!(
                crate::library_fs::read(cache.join("content")).unwrap(),
                if boundary == "before_head" {
                    b"original".as_slice()
                } else {
                    b"changed".as_slice()
                }
            );
        }
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: a failed request's partial bytes are published by a
    // later request, or Retry keeps those bytes as the authenticated selection.
    #[test]
    fn ut_pap_628_failed_request_refuses_until_explicit_recovery() {
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"original").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let checkpoint = library.mutation_checkpoint().unwrap();
        library.refuse_failed_mutation(checkpoint).unwrap();
        assert!(library.permits_mutation());
        crate::library_fs::write(cache.join("content"), b"failed request").unwrap();
        library.refuse_failed_mutation(checkpoint).unwrap();
        let generation = library.status().generation;
        assert!(!library.permits_mutation());
        assert!(library.commit().is_err());
        assert!(crate::library_fs::write(cache.join("another"), b"must refuse").is_err());
        drop(library);
        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        assert!(!reopened.permits_mutation());
        reopened.verify_and_repair().unwrap();
        assert!(reopened.permits_mutation());
        assert_eq!(reopened.status().generation, generation);
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"original");
        assert!(reopened.journal.snapshot().unwrap().is_empty());
        crate::library_fs::write(cache.join("content"), b"next valid request").unwrap();
        reopened.commit().unwrap();
        assert_ne!(reopened.status().generation, generation);
    }

    #[test]
    fn ut_pap_628_exact_events_and_pending_reuse_selected_bytes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: exact-path reconciliation either inventories an
        // unrelated subtree or leaves a recoverable collision read-only.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(cache.join("known")).unwrap();
        fs::write(cache.join("known/content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        WORK.with(|w| w.set(WorkCount::default()));
        library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("known"), 0x800)].into())
            .expect("historical known directory is not an integrity failure");
        assert_eq!(WORK.with(|w| w.get()).inventory, 0);
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: a legitimate empty application directory is moved
        // to recovery, or its presence grants authority to a later file.
        fs::create_dir_all(cache.join("empty-application-directory")).unwrap();
        library
            .journal
            .test_events(
                [(
                    cache
                        .canonicalize()
                        .unwrap()
                        .join("empty-application-directory"),
                    0x100,
                )]
                .into(),
            )
            .expect("empty application structure is harmless");
        assert!(cache.join("empty-application-directory").is_dir());
        fs::write(
            cache.join("empty-application-directory/external"),
            b"foreign",
        )
        .unwrap();
        library
            .journal
            .test_events(
                [(
                    cache
                        .canonicalize()
                        .unwrap()
                        .join("empty-application-directory"),
                    0x100,
                )]
                .into(),
            )
            .unwrap();
        assert!(!cache.join("empty-application-directory").exists());
        fs::create_dir_all(cache.join("unknown/nested")).unwrap();
        fs::write(cache.join("unknown/nested/data"), b"foreign").unwrap();
        library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("unknown"), 0x100)].into())
            .unwrap();
        assert!(
            !cache.join("unknown").exists(),
            "unknown directory is never admitted"
        );
        let recovery = library
            .reader
            .recovery
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .0
            .clone();
        assert_eq!(
            fs::read(recovery.join("unknown/nested/data")).unwrap(),
            b"foreign"
        );
        library.journal.record(Path::new("known/content")).unwrap();
        let pending = library.journal.snapshot().unwrap();
        let manifest = library
            .lock_state()
            .unwrap()
            .authority
            .cached_manifest
            .clone()
            .unwrap();
        let before = fs::metadata(cache.join("known/content"))
            .unwrap()
            .modified()
            .unwrap();
        library
            .restore_pending(&manifest, &package, &pending, false)
            .unwrap();
        assert_eq!(
            fs::metadata(cache.join("known/content"))
                .unwrap()
                .modified()
                .unwrap(),
            before,
            "matching bytes are reused"
        );
        assert!(library.journal.snapshot().unwrap().is_empty());
        assert_eq!(fs::read(cache.join("known/content")).unwrap(), b"selected");
        fs::remove_dir_all(cache.join("known")).unwrap();
        library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("known"), 0x200)].into())
            .unwrap();
        assert!(cache.join("known").is_dir());
        assert!(
            !cache.join("known/content").exists(),
            "directory recovery does not hydrate children"
        );
        assert_eq!(
            crate::library_fs::read(cache.join("known/content")).unwrap(),
            b"selected"
        );
        #[cfg(unix)]
        {
            let outside = root.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("sentinel"), b"outside").unwrap();
            std::os::unix::fs::symlink(&outside, cache.join("link")).unwrap();
            library
                .journal
                .test_events([(cache.canonicalize().unwrap().join("link/sentinel"), 0x100)].into())
                .unwrap();
            assert!(!cache.join("link").exists());
            assert_eq!(fs::read(outside.join("sentinel")).unwrap(), b"outside");
        }
        crate::library_fs::write(cache.join("known/content"), b"pending").unwrap();
        fs::write(cache.join("known/content"), b"external overwrite").unwrap();
        assert!(library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("known/content"), 0x1000)].into())
            .is_err());
        assert!(library
            .commit()
            .unwrap_err()
            .starts_with(INTEGRITY_REPAIRED_PREFIX));
        assert!(library.permits_mutation());
        assert_eq!(fs::read(cache.join("known/content")).unwrap(), b"selected");
    }

    #[test]
    fn ut_pap_628_dirty_event_discrimination_and_startup_self_heal() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a provider metadata event rolls back Papyrus's own
        // pending bytes, or a real collision leaves every later mutation
        // read-only until the user discovers and operates Storage manually.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let initial = library.status().generation;
        crate::library_fs::write(cache.join("content"), b"papyrus pending").unwrap();
        library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("content"), 0x1000)].into())
            .expect("matching pending bytes are not an integrity collision");
        library.commit().unwrap();
        assert_ne!(library.status().generation, initial);
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"papyrus pending");

        crate::library_fs::write(cache.join("content"), b"second pending").unwrap();
        fs::write(cache.join("content"), b"unexpected external bytes").unwrap();
        assert!(library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("content"), 0x1000)].into())
            .is_err());
        let repaired = library.commit().unwrap_err();
        assert!(repaired.starts_with(INTEGRITY_REPAIRED_PREFIX));
        assert!(library.permits_mutation());
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"papyrus pending");
        crate::library_fs::write(cache.join("content"), b"runtime retry succeeds").unwrap();
        library.commit().unwrap();

        crate::library_fs::write(cache.join("content"), b"startup pending").unwrap();
        fs::write(cache.join("content"), b"startup external bytes").unwrap();
        assert!(library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("content"), 0x1000)].into())
            .is_err());
        drop(library);

        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
                .unwrap()
                .unwrap();
        assert!(
            reopened.permits_mutation(),
            "startup must clear a bounded recoverable collision: {:?}",
            reopened.status()
        );
        assert_eq!(
            fs::read(cache.join("content")).unwrap(),
            b"runtime retry succeeds"
        );
        let recovery = support.join("Library Recovery");
        assert!(fs::read_dir(recovery)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.path().join("report.json").is_file()));
        crate::library_fs::write(cache.join("content"), b"retry succeeds").unwrap();
        reopened.commit().unwrap();
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"retry succeeds");
    }

    fn published_entry(package: &Path, cache: &Path, path: &str) -> Option<Entry> {
        let head: Head = read_json(&package.join("HEAD")).unwrap();
        let manifest = read_generation_header(package, &head.library_id, &head.generation).unwrap();
        let mut store =
            IndexStore::new(package, &index_cache(cache, &head.library_id).unwrap()).unwrap();
        PathIndex::new(&mut store)
            .get(manifest.index_root.as_deref(), path)
            .unwrap()
    }

    fn recovery_reports(support: &Path) -> Vec<serde_json::Value> {
        let Ok(entries) = fs::read_dir(support.join("Library Recovery")) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| fs::read(entry.path().join("report.json")).ok())
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
            .collect()
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-964
    // COUNTEREXAMPLE: the repair of one colliding path moves a document that
    // Papyrus just created to Library Recovery (issue #1591), leaves it
    // unpublished, publishes the outside bytes, or a failed publication
    // restores entries that Storage and recovery does not count.
    #[test]
    fn ut_pap_964_collision_repair_keeps_own_changes() {
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let initial = library.status().generation;

        // Papyrus creates a document and changes `content`; an outside write
        // then replaces `content` only.
        crate::library_fs::create_dir_all(cache.join("created")).unwrap();
        crate::library_fs::write(cache.join("created/document.html"), b"<h1>new</h1>").unwrap();
        crate::library_fs::write(cache.join("created/meta.json"), b"{\"title\":\"new\"}").unwrap();
        crate::library_fs::write(cache.join("content"), b"papyrus pending").unwrap();
        fs::write(cache.join("content"), b"outside bytes").unwrap();
        assert!(library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("content"), 0x1000)].into())
            .is_err());
        let repaired = library.commit().unwrap_err();
        assert!(
            repaired.starts_with(INTEGRITY_REPAIRED_PREFIX),
            "{repaired}"
        );
        assert!(library.permits_mutation());
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"selected");
        assert_eq!(
            fs::read(cache.join("created/document.html")).unwrap(),
            b"<h1>new</h1>"
        );
        assert_eq!(
            fs::read(cache.join("created/meta.json")).unwrap(),
            b"{\"title\":\"new\"}"
        );
        let generation = library.status().generation;
        assert_ne!(generation, initial, "the kept changes were published");
        let head: Head = read_json(&package.join("HEAD")).unwrap();
        assert_eq!(head.generation, generation);
        for (path, bytes) in [
            ("created/document.html", b"<h1>new</h1>".as_slice()),
            ("created/meta.json", b"{\"title\":\"new\"}".as_slice()),
        ] {
            let entry = published_entry(&package, &cache, path).expect(path);
            assert_eq!(
                (entry.sha256, entry.length),
                (bytes_digest(bytes), bytes.len() as u64)
            );
        }
        let content = published_entry(&package, &cache, "content").unwrap();
        assert_eq!(content.sha256, bytes_digest(b"selected"));
        assert!(library.journal.snapshot().unwrap().is_empty());
        let quarantined: Vec<_> = recovery_reports(&support)
            .iter()
            .flat_map(|report| {
                report["quarantined"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(quarantined, vec![serde_json::json!("content")]);
        drop(library);

        // Outside bytes identical to what Papyrus wrote are no collision:
        // the change completes and nothing is set aside.
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        crate::library_fs::write(cache.join("content"), b"papyrus bytes").unwrap();
        fs::write(cache.join("content"), b"papyrus bytes").unwrap();
        library
            .journal
            .test_events([(cache.canonicalize().unwrap().join("content"), 0x1000)].into())
            .unwrap();
        library.commit().unwrap();
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"papyrus bytes");
        assert_eq!(library.status().quarantined_entries, 0);
        assert!(recovery_reports(&support).is_empty());
        drop(library);

        // A publication that fails before HEAD moves restores the selected
        // bytes and counts the repaired entry.
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"original").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        crate::library_fs::write(cache.join("content"), b"changed").unwrap();
        PUBLICATION_FAULT.with(|f| f.set(Some("before_head")));
        assert!(library.commit().is_err());
        PUBLICATION_FAULT.with(|f| f.set(None));
        assert_eq!(fs::read(cache.join("content")).unwrap(), b"original");
        let status = library.status();
        assert_eq!(
            (status.repaired_entries, status.quarantined_entries),
            (1, 1)
        );
    }

    #[test]
    fn ut_pap_1083_a_save_flushes_the_device_per_batch_not_per_file() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1083
        // COUNTEREXAMPLE: every changed file and every index node costs its
        // own full device flushes, so a save of 60 files flushes hundreds of
        // times, or a save interrupted before HEAD moves damages the
        // selected generation.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(cache.join("notes")).unwrap();
        fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let body = |round: usize, n: usize| format!("note {round} {n}").into_bytes();
        let write = |round: usize, count: usize| {
            for n in 0..count {
                crate::library_fs::write(
                    cache.join(format!("notes/{round}-{n}.md")),
                    body(round, n),
                )
                .unwrap();
            }
        };
        let flushes = || super::super::WORK.with(|w| w.get()).full_flushes;
        let save = |round: usize, count: usize| {
            write(round, count);
            let before = flushes();
            library.commit().unwrap();
            flushes() - before
        };
        let object = |round: usize, n: usize| {
            use sha2::{Digest, Sha256};
            let digest: String = Sha256::digest(body(round, n))
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            package.join("objects").join(digest)
        };
        save(0, 1);
        let few = save(1, 2);
        let many = save(2, 60);
        assert_eq!(
            many, few,
            "full device flushes do not grow with the files of a save"
        );
        assert!(
            few <= 12,
            "a save flushes a fixed, small number of times: {few}"
        );
        for n in 0..60 {
            assert_eq!(fs::read(object(2, n)).unwrap(), body(2, n));
        }
        let head = || fs::read(package.join("HEAD")).unwrap();
        let selected = head();

        // Interrupted after the batch was written and before HEAD moves: the
        // selected generation is untouched and still verifies, and the next
        // save succeeds.
        write(3, 20);
        PUBLICATION_FAULT.with(|f| f.set(Some("before_head")));
        assert!(library.commit().is_err());
        PUBLICATION_FAULT.with(|f| f.set(None));
        assert_eq!(head(), selected);
        assert!(object(3, 0).exists(), "the batch had been written");
        drop(library);
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let status = library.verify_and_repair().unwrap();
        assert!(!status.read_only, "{status:?}");
        for n in 0..60 {
            assert_eq!(
                fs::read(cache.join(format!("notes/2-{n}.md"))).unwrap(),
                body(2, n)
            );
        }
        crate::library_fs::write(cache.join("notes/4-0.md"), body(4, 0)).unwrap();
        library.commit().unwrap();
        assert_ne!(head(), selected);
        assert_eq!(fs::read(object(4, 0)).unwrap(), body(4, 0));
    }

    #[test]
    fn ut_pap_628_collision_refusal_compatibility_is_exact() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an existing library stays read-only after upgrade,
        // or broad text matching clears an unrelated integrity refusal.
        let _environment = super::super::tests::environment();
        for (value, expected) in [
            (crate::library_fs::INTEGRITY_COLLISION_REFUSAL, true),
            (
                "an external change interrupted a pending library mutation; open Storage and recovery and Retry",
                true,
            ),
            ("external directory changed; run Verify now", false),
            (
                "an external change interrupted a pending library mutation; open Storage and recovery and Retry now",
                false,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            fs::create_dir_all(&cache).unwrap();
            fs::create_dir_all(&support).unwrap();
            fs::write(support.join(".papyrus-library-event-refusal"), value).unwrap();
            let journal = crate::library_fs::Journal::open(&cache, &support).unwrap();
            assert_eq!(journal.has_integrity_collision_refusal().unwrap(), expected);
        }
    }

    #[test]
    fn ut_pap_629_incomplete_native_history_self_audits_or_stays_safe() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: native event loss leaves a healthy owning writer
        // permanently read-only, clears without a full audit, or enables
        // writes when a selected protected object is unavailable.
        let _environment = super::super::tests::environment();
        for protected_available in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let package = root.path().join(PACKAGE_NAME);
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("content"), b"authenticated").unwrap();
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            let expected = library.status();
            drop(library);
            fs::write(cache.join("content"), b"unexpected external bytes").unwrap();
            fs::write(
                support.join(".papyrus-library-event-refusal"),
                crate::library_fs::NATIVE_EVENT_HISTORY_REFUSAL,
            )
            .unwrap();
            let object = package.join("objects").join(bytes_digest(b"authenticated"));
            let saved = root.path().join("saved-object");
            if !protected_available {
                fs::rename(&object, &saved).unwrap();
            }
            let reopened = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .expect("automatic audit keeps recovery reachable")
            .unwrap();
            assert_eq!(reopened.status().generation, expected.generation);
            if protected_available {
                assert!(reopened.permits_mutation(), "{:?}", reopened.status());
                assert_eq!(fs::read(cache.join("content")).unwrap(), b"authenticated");
                assert!(!support.join(".papyrus-library-event-refusal").exists());
                assert!(reopened.status().quarantined_entries >= 1);
            } else {
                assert!(!reopened.permits_mutation());
                assert!(reopened.status().error.is_some());
                assert!(support.join(".papyrus-library-event-refusal").exists());
                fs::rename(saved, object).unwrap();
            }
        }
    }

    #[test]
    fn ut_pap_958_interrupted_audit_resumes_at_start() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-958
        // COUNTEREXAMPLE: a relaunch after an interrupted verification (an
        // identity switch, issue #1575) opens an intact library read-only
        // behind Retry, clears the marker without a full audit, or opens
        // writable while a selected protected object is unavailable.
        let _environment = super::super::tests::environment();
        for protected_available in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let package = root.path().join(PACKAGE_NAME);
            let marker = support.join(".papyrus-library-event-refusal");
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("content"), b"authenticated").unwrap();
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            let expected = library.status();
            // The real latch a verification writes when it starts; dropping
            // the library before `finish_audit` is the interruption.
            library.journal.begin_audit().unwrap();
            drop(library);
            assert_eq!(
                fs::read_to_string(&marker).unwrap(),
                crate::library_fs::AUDIT_INCOMPLETE_REFUSAL
            );
            fs::write(cache.join("content"), b"unexpected external bytes").unwrap();
            let object = package.join("objects").join(bytes_digest(b"authenticated"));
            let saved = root.path().join("saved-object");
            if !protected_available {
                fs::rename(&object, &saved).unwrap();
            }
            let reopened = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .expect("an interrupted audit keeps recovery reachable")
            .unwrap();
            let status = reopened.status();
            assert_eq!(status.generation, expected.generation);
            if protected_available {
                assert!(reopened.permits_mutation(), "{status:?}");
                assert!(!status.read_only, "{status:?}");
                assert_ne!(status.state, "unavailable", "{status:?}");
                assert_eq!(status.error, None);
                assert_eq!(fs::read(cache.join("content")).unwrap(), b"authenticated");
                assert!(status.quarantined_entries >= 1, "{status:?}");
                assert!(!marker.exists());
            } else {
                assert!(!reopened.permits_mutation());
                assert!(status.read_only);
                assert!(status.error.is_some());
                assert!(marker.exists());
                fs::rename(saved, object).unwrap();
            }
        }
        for (value, expected) in [
            (crate::library_fs::NATIVE_EVENT_HISTORY_REFUSAL, true),
            (crate::library_fs::AUDIT_INCOMPLETE_REFUSAL, true),
            (crate::library_fs::INTEGRITY_COLLISION_REFUSAL, false),
            ("external directory changed; run Verify now", false),
            (
                "library verification has not completed; run Verify now before saving.",
                false,
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            fs::create_dir_all(&cache).unwrap();
            fs::create_dir_all(&support).unwrap();
            fs::write(support.join(".papyrus-library-event-refusal"), value).unwrap();
            let journal = crate::library_fs::Journal::open(&cache, &support).unwrap();
            assert_eq!(
                journal.has_self_audit_refusal().unwrap(),
                expected,
                "{value}"
            );
        }
    }

    #[test]
    fn ut_pap_628_explicit_audit_checks_remote_index_despite_cached_copy() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a valid local node masks a corrupt or missing
        // protected index during an explicit full verification.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let manifest = verified_head(&package, None, None).unwrap();
        let node = package
            .join("index")
            .join(manifest.index_root.as_ref().unwrap());
        let original = fs::read(&node).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&node, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(&node, b"corrupt protected index").unwrap();
        assert!(
            library.verify_and_repair().is_err(),
            "cached metadata must not mask remote corruption"
        );
        assert!(library.status().read_only);
        assert_eq!(fs::read(&node).unwrap(), b"corrupt protected index");
        fs::remove_file(&node).unwrap();
        assert!(
            library.verify_and_repair().is_err(),
            "cached metadata must not mask remote loss"
        );
        fs::write(&node, &original).unwrap();
        assert!(!library.verify_and_repair().unwrap().read_only);
        assert_eq!(library.status().generation, manifest.generation);
        assert_eq!(fs::read(&node).unwrap(), original);
    }

    #[test]
    fn ut_pap_628_latched_startup_retains_read_only_recovery() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an integrity latch prevents reaching Retry, or a
        // failed audit silently reenables writes or advances cached authority.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("content"), b"verified").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let expected = library.status();
        drop(library);
        let authority = fs::read(support.join(AUTHORITY_FILE)).unwrap();
        let head = fs::read(package.join("HEAD")).unwrap();
        let refusal = support.join(".papyrus-library-event-refusal");
        fs::write(&refusal, "external directory changed; run Verify now").unwrap();
        WORK.with(|cell| cell.set(WorkCount::default()));
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .expect("recovery remains reachable")
                .unwrap();
        let work = WORK.with(|cell| cell.get());
        assert_eq!(work.inventory, 0);
        assert_eq!(work.hash_bytes, 0);
        assert!(library.status().read_only);
        assert!(library.status().error.is_some());
        assert_eq!(library.status().generation, expected.generation);
        assert_eq!(
            fs::read(&refusal).unwrap(),
            b"external directory changed; run Verify now"
        );
        assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
        assert_eq!(
            crate::library_fs::read(cache.join("content")).unwrap(),
            b"verified"
        );
        assert_eq!(
            crate::library_fs::write(cache.join("content"), b"bad")
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        let object = package.join("objects").join(bytes_digest(b"verified"));
        let saved = root.path().join("saved-object");
        fs::rename(&object, &saved).unwrap();
        assert!(library.verify_and_repair().is_err());
        assert!(library.status().read_only);
        assert!(library.status().error.is_some());
        assert!(refusal.exists());
        assert!(!library.permits_mutation());
        assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
        assert_eq!(
            crate::library_fs::write(cache.join("content"), b"bad")
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        fs::rename(saved, object).unwrap();
        let repaired = library.verify_and_repair().unwrap();
        assert!(!repaired.read_only);
        assert!(repaired.error.is_none());
        assert!(!refusal.exists());
        assert_eq!(repaired.generation, expected.generation);
        assert_eq!(fs::read(package.join("HEAD")).unwrap(), head);
        crate::library_fs::write(cache.join("content"), b"verified").unwrap();
        library.commit().unwrap();
        drop(library);
        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
                .unwrap()
                .unwrap();
        assert!(!reopened.status().read_only);
        assert_eq!(
            crate::library_fs::read(cache.join("content")).unwrap(),
            b"verified"
        );
    }

    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn it_pap_258_read_only_identity_bootstrap_preserves_optional_state() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: offline startup deletes absent staging, removes
        // abandoned staging, or creates an empty signed ledger just to read it.
        let _environment = super::super::tests::environment();
        for staged in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let package = root.path().join(PACKAGE_NAME);
            let registry = crate::identities::IdentityRegistry::start(
                &cache,
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap();
            let fingerprint = registry.list()[0].fingerprint.clone();
            drop(registry);
            let profile = cache.join("identities/profiles").join(&fingerprint);
            let staging = profile.join(".copy-staging");
            if staged {
                fs::create_dir_all(&staging).unwrap();
                fs::write(staging.join("abandoned"), b"preserved").unwrap();
            }
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            drop(library);
            fs::rename(&package, root.path().join("offline")).unwrap();
            let library =
                ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
                    .unwrap()
                    .unwrap();
            assert!(library.status().read_only);
            let reopened = crate::identities::IdentityRegistry::start(
                &cache,
                crate::identities::Transport::Disabled,
            )
            .await
            .expect("offline identity startup");
            assert_eq!(reopened.list()[0].fingerprint, fingerprint);
            let identity = std::sync::Arc::new(
                crate::ledger::identity::NodeIdentity::load_or_generate(&profile.join("node.key"))
                    .unwrap(),
            );
            let ledger =
                crate::ledger::Ledger::for_identity(profile.join("ledger.jsonl"), identity);
            assert_eq!(ledger.latest_for("unpublished").unwrap(), None);
            assert!(ledger.read_all().unwrap().is_empty());
            assert!(!profile.join("ledger.jsonl.d").exists());
            assert!(!profile.join("ledger.jsonl.selected").exists());
            assert_eq!(staging.exists(), staged);
            if staged {
                assert_eq!(fs::read(staging.join("abandoned")).unwrap(), b"preserved");
            }
            assert!(library.journal.snapshot().unwrap().is_empty());
        }
    }

    #[test]
    fn it_pap_258_external_overwrite_of_pending_path_is_not_published() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a child process changes a path already dirty in
        // Papyrus and the publisher silently authenticates those foreign bytes.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("context"), b"selected").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        crate::library_fs::write(cache.join("context"), b"pending").unwrap();
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "printf outside > \"$1\"", "writer"])
            .arg(cache.join("context"))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            library
                .journal
                .external_barrier(false)
                .unwrap_err()
                .to_string(),
            crate::library_fs::INTEGRITY_COLLISION_REFUSAL
        );
        assert!(library
            .commit()
            .unwrap_err()
            .starts_with(INTEGRITY_REPAIRED_PREFIX));
        assert!(library.permits_mutation());
        assert_eq!(fs::read(cache.join("context")).unwrap(), b"selected");
        let manifest = verified_head(&package, None, None).unwrap();
        let entry = manifest_entries(&package, &manifest, Some(&cache))
            .unwrap()
            .into_iter()
            .find(|e| e.path == "context")
            .unwrap();
        assert_eq!(entry.sha256, bytes_digest(b"selected"));
        assert!(support.join("Library Recovery").is_dir());
    }

    #[test]
    fn ut_pap_857_finish_publishes_its_own_removal_and_inflight_writes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-857
        // COUNTEREXAMPLE: Finish removes the saved listening session outside
        // the journal, or publication checks a file while Papyrus is still
        // writing it, so Papyrus's own change is treated as external and the
        // transcript just written is rolled back into Library Recovery.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(cache.join("documents/d1")).unwrap();
        fs::write(cache.join("documents/d1/document.html"), b"before").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let session = cache.join("ambient-sessions/d1.json");
        let saved = crate::ambient::session::Core::new("s".into(), "d1".into(), 0).saved();
        crate::ambient::session::persist(&session, &saved).unwrap();
        library.commit().unwrap();
        crate::ambient::session::persist(&session, &saved).unwrap();
        crate::library_fs::write(cache.join("documents/d1/document.html"), b"transcript").unwrap();
        crate::ambient::session::remove(&session).unwrap();
        library.commit().unwrap();
        assert_eq!(
            fs::read(cache.join("documents/d1/document.html")).unwrap(),
            b"transcript"
        );
        assert!(!session.exists());
        assert_eq!(library.status().quarantined_entries, 0);

        // A background save holds the journal's I/O lock from its write until
        // it records the new expected state; publication must wait for it.
        let library = std::sync::Arc::new(library);
        crate::library_fs::write(cache.join("documents/d1/document.html"), b"saved").unwrap();
        let in_flight = library.journal.lock_io().unwrap();
        fs::write(cache.join("documents/d1/document.html"), b"half-written").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let checking = library.clone();
        let check = std::thread::spawn(move || {
            sender
                .send(
                    checking
                        .journal
                        .external_barrier(false)
                        .map_err(|e| e.to_string()),
                )
                .unwrap();
        });
        // Absence check: the barrier must still be waiting on the writer.
        assert_eq!(
            receiver.recv_timeout(std::time::Duration::from_millis(500)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        fs::write(cache.join("documents/d1/document.html"), b"saved").unwrap();
        drop(in_flight);
        assert_eq!(receiver.recv().unwrap(), Ok(()));
        check.join().unwrap();
        library.commit().unwrap();
        assert_eq!(library.status().quarantined_entries, 0);
    }

    #[test]
    fn ut_pap_1209_private_atomic_writers_enroll_in_protected_library() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1209
        // COUNTEREXAMPLE: private_fs::write_owner_only_atomic or shield::store::write_atomically
        // bypasses library_fs via std::fs, so a protected-library read quarantines Papyrus's own
        // write and a second write/read fails with "changed bytes already have a recovery copy;
        // verification is required before replacing it" or writes into a read-only library.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let profile = cache.join("identities/profiles/p1");
        let peers_path = profile.join("peers.json");
        let choices_path = profile.join("privacy-shield/choices.json");
        let entry_dir = profile.join("entry-times");
        fs::create_dir_all(choices_path.parent().unwrap()).unwrap();
        fs::write(&peers_path, br#"{"seed":0}"#).unwrap();
        fs::write(&choices_path, br#"{"seed":"as_written"}"#).unwrap();

        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let initial_recovery = recovery_files(&support.join("Library Recovery"));

        // Double write + read on p2p (via private_fs::write_owner_only_atomic)
        // must update the expected state each time instead of colliding in Library Recovery.
        crate::p2p::write_json_atomic(&peers_path, &serde_json::json!({"a": 1})).unwrap();
        let read1: serde_json::Value =
            serde_json::from_slice(&crate::library_fs::read(&peers_path).unwrap()).unwrap();
        assert_eq!(read1, serde_json::json!({"a": 1}));

        crate::p2p::write_json_atomic(&peers_path, &serde_json::json!({"a": 2})).unwrap();
        let read2: serde_json::Value =
            serde_json::from_slice(&crate::library_fs::read(&peers_path).unwrap()).unwrap();
        assert_eq!(read2, serde_json::json!({"a": 2}));

        // Double write + read on document_state::entered (via private_fs::write_owner_only_atomic).
        let mut times = crate::document_state::entered::EntryTimes::default();
        times.record(&["body".to_string()], 100, Some("op-1".to_string()));
        crate::document_state::entered::save_file(&entry_dir, "doc-1", &times).unwrap();
        let entered_path = crate::document_state::entered::file_path(&entry_dir, "doc-1");
        let _ = crate::library_fs::read(&entered_path).unwrap();
        times.record(&["body".to_string()], 200, Some("op-2".to_string()));
        crate::document_state::entered::save_file(&entry_dir, "doc-1", &times).unwrap();
        assert_eq!(
            crate::document_state::entered::load_file(&entry_dir, "doc-1"),
            times
        );

        // Double write + read on ConsentStore (via private_fs::write_owner_only_atomic).
        let consent = crate::consent::ConsentStore::new(profile.clone()).unwrap();
        let peer_fp = "a".repeat(64);
        consent
            .grant(&peer_fp, crate::consent::ConsentOrigin::Request)
            .unwrap();
        consent.set_receive_suspended(&peer_fp, true).unwrap();
        let consent_views = consent.list_consent().unwrap();
        assert_eq!(consent_views.len(), 1);
        assert!(consent_views[0].receive_suspended);

        // Double write + read on shield::store::write_atomically.
        crate::shield::store::write_atomically(&choices_path, br#"{"d1":"replace_all"}"#).unwrap();
        assert_eq!(
            crate::library_fs::read_to_string(&choices_path).unwrap(),
            r#"{"d1":"replace_all"}"#
        );
        crate::shield::store::write_atomically(&choices_path, br#"{"d1":"keep_names"}"#).unwrap();
        assert_eq!(
            crate::library_fs::read_to_string(&choices_path).unwrap(),
            r#"{"d1":"keep_names"}"#
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&peers_path, &choices_path, &entered_path] {
                assert_eq!(
                    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                assert!(crate::private_fs::is_owner_only(path).unwrap());
            }
        }

        library.commit().unwrap();
        assert_eq!(library.status().quarantined_entries, 0);
        assert_eq!(library.status().repaired_entries, 0);
        assert!(recovery_reports(&support).is_empty());
        assert_eq!(
            recovery_files(&support.join("Library Recovery")),
            initial_recovery
        );

        // Post-commit write + read + commit must keep working with zero quarantine.
        crate::p2p::write_json_atomic(&peers_path, &serde_json::json!({"a": 3})).unwrap();
        let read3: serde_json::Value =
            serde_json::from_slice(&crate::library_fs::read(&peers_path).unwrap()).unwrap();
        assert_eq!(read3, serde_json::json!({"a": 3}));
        crate::shield::store::write_atomically(&choices_path, br#"{"d1":"as_written"}"#).unwrap();
        assert_eq!(
            crate::library_fs::read_to_string(&choices_path).unwrap(),
            r#"{"d1":"as_written"}"#
        );
        library.commit().unwrap();
        assert_eq!(library.status().quarantined_entries, 0);
        assert_eq!(library.status().repaired_entries, 0);
        assert!(recovery_reports(&support).is_empty());
        assert_eq!(
            recovery_files(&support.join("Library Recovery")),
            initial_recovery
        );

        // Persistence across reopen.
        drop(library);
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let reopened_peers: serde_json::Value =
            serde_json::from_slice(&crate::library_fs::read(&peers_path).unwrap()).unwrap();
        assert_eq!(reopened_peers, serde_json::json!({"a": 3}));
        assert_eq!(
            crate::library_fs::read_to_string(&choices_path).unwrap(),
            r#"{"d1":"as_written"}"#
        );
        assert_eq!(
            crate::document_state::entered::load_file(&entry_dir, "doc-1"),
            times
        );
        assert_eq!(library.status().quarantined_entries, 0);
        assert_eq!(library.status().repaired_entries, 0);
        assert!(recovery_reports(&support).is_empty());
        assert_eq!(
            recovery_files(&support.join("Library Recovery")),
            initial_recovery
        );

        // Read-only protected library must refuse atomic private writes before creating temp files.
        drop(library);
        fs::write(
            support.join(".papyrus-library-event-refusal"),
            "external directory changed; run Verify now",
        )
        .unwrap();
        let library = ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
            .unwrap()
            .unwrap();
        assert!(library.status().read_only);

        let err = crate::private_fs::write_owner_only_atomic(&peers_path, br#"{"bad":true}"#)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let shield_err =
            crate::shield::store::write_atomically(&choices_path, br#"{"d1":"replace_all"}"#)
                .unwrap_err();
        assert!(
            shield_err.to_ascii_lowercase().contains("read-only")
                || shield_err
                    .to_ascii_lowercase()
                    .contains("permission denied"),
            "unexpected shield error: {shield_err}"
        );
        let persisted_peers: serde_json::Value =
            serde_json::from_slice(&crate::library_fs::read(&peers_path).unwrap()).unwrap();
        assert_eq!(persisted_peers, serde_json::json!({"a": 3}));
        assert_eq!(
            crate::library_fs::read_to_string(&choices_path).unwrap(),
            r#"{"d1":"as_written"}"#
        );
        for dir in [&profile, &choices_path.parent().unwrap().to_path_buf()] {
            let tmps: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.ends_with(".tmp"))
                })
                .collect();
            assert!(tmps.is_empty(), "leftover temp files in {dir:?}: {tmps:?}");
        }
    }

    #[test]
    fn it_pap_258_publication_enrolls_only_new_ledger_objects() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a new publication hashes/uploads all prior signed
        // history, mutates an old record, or is lost after protected relaunch.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        let identity = std::sync::Arc::new(
            crate::ledger::identity::NodeIdentity::load_or_generate(&cache.join("node.key"))
                .unwrap(),
        );
        let ledger =
            crate::ledger::Ledger::for_identity(cache.join("ledger.jsonl"), identity.clone());
        let mut original = Vec::new();
        for index in 0..16 {
            original.push(
                ledger
                    .record(&identity, &format!("doc-{index}"), b"prior", "t".into())
                    .unwrap(),
            );
        }
        let old_objects = fs::read_dir(cache.join("ledger.jsonl.d/objects"))
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let bytes = fs::read(&path).unwrap();
                (path, bytes)
            })
            .collect::<Vec<_>>();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let head_before = fs::read(package.join("HEAD")).unwrap();
        WORK.with(|cell| cell.set(WorkCount::default()));
        let entry = ledger
            .record(&identity, "doc-0", b"next", "next time".into())
            .unwrap();
        library.commit().unwrap();
        let work = WORK.with(|cell| cell.get());
        assert_eq!(work.inventory, 0, "{work:?}");
        assert!(work.hash_bytes < 128 * 1024, "{work:?}");
        assert_ne!(fs::read(package.join("HEAD")).unwrap(), head_before);
        assert!(!cache.join("ledger.jsonl").exists());
        for (path, bytes) in old_objects {
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert_eq!(
            fs::read_dir(cache.join("ledger.jsonl.d/objects"))
                .unwrap()
                .count(),
            17
        );
        drop(ledger);
        drop(library);
        let library = ProtectedLibrary::prepare_declared(&cache, &support, Some(package), "custom")
            .unwrap()
            .unwrap();
        let reopened = crate::ledger::Ledger::for_identity(cache.join("ledger.jsonl"), identity);
        assert_eq!(reopened.latest_for("doc-0").unwrap(), Some(entry.clone()));
        assert_eq!(entry.index, 16);
        assert_eq!(entry.document_version, Some(1));
        original.push(entry);
        assert_eq!(reopened.read_all().unwrap(), original);
        drop(library);
    }

    #[test]
    fn it_pap_258_read_only_legacy_ledger_migration_is_refused() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a read-only reader signs a new ledger head or changes
        // the legacy proof while another device owns the protected library.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        fs::create_dir_all(&cache).unwrap();
        let identity = std::sync::Arc::new(
            crate::ledger::identity::NodeIdentity::load_or_generate(&cache.join("node.key"))
                .unwrap(),
        );
        let original = crate::ledger::Ledger::new(cache.join("ledger.jsonl"));
        let entry = original
            .record(&identity, "doc", b"body", "t".into())
            .unwrap();
        let legacy = serde_json::to_vec(&entry).unwrap();
        fs::write(cache.join("ledger.jsonl"), &legacy).unwrap();
        fs::remove_dir_all(cache.join("ledger.jsonl.d")).unwrap();
        // Construct the exact pre-index format; it has no selection marker.
        fs::remove_file(cache.join("ledger.jsonl.selected")).unwrap();
        let _owner =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let other_cache = root.path().join("other-cache");
        let other_support = root.path().join("other-support");
        // Issue #1309: a second device with an empty library joins at startup.
        let other = super::super::tests::join_at_startup(&other_cache, &other_support, &package);
        assert!(other.status().read_only);
        let reader =
            crate::ledger::Ledger::for_identity(other_cache.join("ledger.jsonl"), identity);
        let error = reader.latest_for("doc").unwrap_err();
        assert!(
            matches!(error, crate::ledger::LedgerError::Io(ref error) if error.kind() == io::ErrorKind::PermissionDenied),
            "{error}"
        );
        assert_eq!(fs::read(other_cache.join("ledger.jsonl")).unwrap(), legacy);
        assert!(!other_cache.join("ledger.jsonl.d").exists());
    }

    #[test]
    fn ut_pap_948_a_commit_of_thousands_of_paths_is_complete() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-948
        // COUNTEREXAMPLE: a commit that changes thousands of paths at once
        // (issue #1562) loses, keeps or mixes up a path, publishes a tree the
        // package cannot serve, or fails a complete audit after a restart.
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let path = |n: usize| cache.join(format!("folder-{}/part-{}/file-{n}", n % 7, n % 31));
        for n in 0..3000 {
            fs::create_dir_all(path(n).parent().unwrap()).unwrap();
            fs::write(path(n), format!("original {n}")).unwrap();
        }
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        // One uncommitted run: 1,000 rewritten, 500 removed, 1,500 added.
        for n in 0..1000 {
            crate::library_fs::write(path(n), format!("rewritten {n}")).unwrap();
        }
        for n in 1000..1500 {
            crate::library_fs::remove_file(path(n)).unwrap();
        }
        for n in 3000..4500 {
            crate::library_fs::create_dir_all(path(n).parent().unwrap()).unwrap();
            crate::library_fs::write(path(n), format!("added {n}")).unwrap();
        }
        WORK.with(|cell| cell.set(WorkCount::default()));
        library.commit().unwrap();
        let work = WORK.with(|cell| cell.get());
        // 3,000 changed paths in pages of 32: the final tree, not one
        // root-to-page rewrite for each path.
        assert!(work.index_writes < 1000, "{work:?}");
        drop(library);
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        // The complete audit reads every index node and object from the package.
        let status = library.verify_and_repair().unwrap();
        assert!(
            !status.read_only && status.error.is_none(),
            "{:?}",
            status.error
        );
        assert_eq!(
            (status.repaired_entries, status.quarantined_entries),
            (0, 0)
        );
        let expected = |n: usize| match n {
            0..1000 => Some(format!("rewritten {n}")),
            1000..1500 => None,
            1500..3000 => Some(format!("original {n}")),
            _ => Some(format!("added {n}")),
        };
        for n in 0..4500 {
            match expected(n) {
                Some(text) => {
                    assert_eq!(
                        crate::library_fs::read(path(n)).unwrap(),
                        text.as_bytes(),
                        "{n}"
                    )
                }
                None => assert!(!crate::library_fs::exists(path(n)).unwrap(), "{n}"),
            }
        }
        // An outside change to any committed path is answered from the library.
        fs::write(path(4499), b"outside").unwrap();
        assert_eq!(crate::library_fs::read(path(4499)).unwrap(), b"added 4499");
    }

    #[test]
    fn it_pap_258_changed_path_commit_and_restart_do_not_scan_library() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: one Parking update inventories or hashes unrelated payloads,
        // rewrites HEAD for unchanged content, or an unchanged restart walks the index.
        let _environment = super::super::tests::environment();
        for count in [8, 256] {
            let root = tempfile::tempdir().unwrap();
            let cache = root.path().join("cache");
            let support = root.path().join("support");
            let package = root.path().join(PACKAGE_NAME);
            fs::create_dir_all(&cache).unwrap();
            for i in 0..count {
                fs::write(cache.join(format!("unrelated-{i}")), vec![i as u8; 65536]).unwrap();
            }
            super::super::tests::external_changes(
                &[(&cache.join("preferences.json"), b"context")],
                &[],
            );
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            let before = library.status().generation;
            crate::library_fs::write(cache.join("preferences.json"), b"parking").unwrap();
            WORK.with(|cell| cell.set(WorkCount::default()));
            library.commit().unwrap();
            let work = WORK.with(|cell| cell.get());
            assert_eq!(work.inventory, 0, "{work:?}");
            assert!(work.hash_bytes < 65536, "{work:?}");
            assert!(
                work.index_reads <= 514 && work.index_writes <= 257,
                "{work:?}"
            );
            assert_ne!(library.status().generation, before);
            let head = fs::read(package.join("HEAD")).unwrap();
            let authority = fs::read(support.join(AUTHORITY_FILE)).unwrap();
            crate::library_fs::write(cache.join("preferences.json"), b"parking").unwrap();
            library.commit().unwrap();
            assert_eq!(fs::read(package.join("HEAD")).unwrap(), head);
            assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
            drop(library);
            WORK.with(|cell| cell.set(WorkCount::default()));
            let library = ProtectedLibrary::prepare_declared(
                &cache,
                &support,
                Some(package.clone()),
                "custom",
            )
            .unwrap()
            .unwrap();
            let work = WORK.with(|cell| cell.get());
            // Native history may still contain the single previously committed path.
            // Reconciliation follows only that path; unrelated library bytes are untouched.
            assert_eq!((work.inventory, work.index_writes), (0, 0), "{work:?}");
            assert!(
                work.hash_bytes <= b"parking".len() as u64,
                "only the one path named by native history may be authenticated: {work:?}"
            );
            assert!(
                work.index_reads <= 257,
                "one changed path exceeds the index depth bound: {work:?}"
            );
            assert_eq!(fs::read(support.join(AUTHORITY_FILE)).unwrap(), authority);
            assert_eq!(
                crate::library_fs::read(cache.join("preferences.json")).unwrap(),
                b"parking"
            );
            fs::write(cache.join("preferences.json"), b"outside-change").unwrap();
            assert_eq!(
                crate::library_fs::read(cache.join("preferences.json")).unwrap(),
                b"parking"
            );
            assert_eq!(fs::read(package.join("HEAD")).unwrap(), head);
            drop(library);
        }
    }

    #[test]
    fn ut_pap_1288_pre_mutation_heals_dropped_event_history_for_post() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1288
        // COUNTEREXAMPLE: a dropped FSEvents flag only surfaces after a POST
        // handler writes data/, causing verify_and_repair() to wipe the write
        // and return HTTP 409 library_integrity_repaired.
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let doc = cache.join("identities/profiles/alice/documents/doc/document.html");
        fs::create_dir_all(doc.parent().unwrap()).unwrap();
        fs::write(&doc, b"<html><body>Initial</body></html>").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        let head_before = fs::read(package.join("HEAD")).unwrap();

        library
            .journal
            .latch(crate::library_fs::NATIVE_EVENT_HISTORY_REFUSAL)
            .unwrap();
        assert!(library.journal.has_event_history_refusal().unwrap());
        assert!(library.permits_mutation());

        // Pre-mutation admission self-heals before the handler runs.
        library
            .admit_mutation()
            .expect("admit_mutation heals dropped event history before POST runs");
        assert!(!library.journal.has_event_history_refusal().unwrap());
        assert!(library.permits_mutation());

        // Handler write + commit now succeeds on the first try.
        let new_doc = cache.join("identities/profiles/alice/documents/new/document.html");
        crate::library_fs::create_dir_all(new_doc.parent().unwrap()).unwrap();
        crate::library_fs::write(&new_doc, b"<html><body>Created post-wake</body></html>").unwrap();
        library.commit().expect("POST commit succeeds without 409");
        assert_ne!(fs::read(package.join("HEAD")).unwrap(), head_before);
        assert_eq!(
            crate::library_fs::read(&new_doc).unwrap(),
            b"<html><body>Created post-wake</body></html>"
        );
    }

    #[test]
    fn ut_pap_1288_watch_drain_timeout_recovers_via_self_audit() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1288
        // COUNTEREXAMPLE: a post-hibernation Watch::drain() timeout permanently
        // latches read_only instead of opening a fresh FSEvents watcher via
        // verify_and_repair().
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let support = root.path().join("support");
        let package = root.path().join(PACKAGE_NAME);
        let doc = cache.join("identities/profiles/alice/documents/doc/document.html");
        fs::create_dir_all(doc.parent().unwrap()).unwrap();
        fs::write(&doc, b"<html><body>Initial</body></html>").unwrap();
        let library =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();

        crate::library_fs::inject_watch_drain_error(
            crate::library_fs::NATIVE_WATCH_TIMEOUT_REFUSAL,
        );
        let err = library.journal.reconcile_external(false).unwrap_err();
        assert_eq!(
            err.to_string(),
            crate::library_fs::NATIVE_WATCH_TIMEOUT_REFUSAL
        );
        assert!(library.journal.has_event_history_refusal().unwrap());
        assert!(library.journal.has_self_audit_refusal().unwrap());

        library
            .admit_mutation()
            .expect("watcher timeout self-heals by opening a fresh watcher");
        assert!(!library.journal.has_event_history_refusal().unwrap());
        assert!(library.permits_mutation());

        crate::library_fs::write(&doc, b"<html><body>Saved after timeout</body></html>").unwrap();
        library.commit().expect("commit succeeds after self-heal");
        assert_eq!(
            crate::library_fs::read(&doc).unwrap(),
            b"<html><body>Saved after timeout</body></html>"
        );
    }
}
