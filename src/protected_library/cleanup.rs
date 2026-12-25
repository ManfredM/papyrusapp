//! REQ-PAP-346 / DET-PAP-341 (issue #1733, part 2): the package keeps what
//! the kept generations reach and loses the rest.
//!
//! A save adds index nodes and objects and never removed one. This module
//! removes, from `index/` and `objects/`, the files no kept generation
//! reaches. Generation files themselves are never removed: every device
//! proves that the newest generation descends from the one it last selected
//! by reading them (`validate_selection`), however long it was away.
//!
//! Safety rests on four rules. Only the Mac that holds the write lease
//! cleans, checked before every step as a save checks it. A step runs under
//! the state lock a save holds from its lease check until HEAD has moved, and
//! first marks every generation published since the last step, because a save
//! reuses a file that already exists. Nothing younger than the grace period
//! is removed, since iCloud may deliver another Mac's new files before its
//! HEAD. And a mark that cannot read one node removes nothing at all.
#[cfg(test)]
use super::indexed::read_generation_header;
use super::{
    ancestry::CycleGuard,
    index_store::IndexStore,
    indexed::read_generation_header_cached,
    path_index::{valid_digest, PathIndex},
    *,
};
use std::collections::BTreeSet;

const DAY_MS: u128 = 24 * 60 * 60 * 1000;
/// Owner decision, 24 November 2026: every generation of the last 30 days…
pub(crate) const KEEP_MS: u128 = 30 * DAY_MS;
/// …and never fewer than the newest 20.
pub(crate) const KEEP_NEWEST: usize = 20;
/// No file younger than this is removed, whatever reaches it.
pub(crate) const GRACE_MS: u128 = 7 * DAY_MS;
/// Files per step; the storage coordinator accepts at most this many.
pub(crate) const STEP: usize = 128;
const REPORT_FILE: &str = ".papyrus-package-cleanup.json";

/// What the last cleanup on this Mac did; shown in Storage settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub finished_unix_ms: u128,
    pub kept_generations: usize,
    pub removed_nodes: usize,
    pub removed_objects: usize,
    /// False when the run ended before every removable file was removed.
    pub complete: bool,
}

/// The state of one cleanup run between its steps.
pub(crate) struct Session {
    nodes: BTreeSet<String>,
    objects: BTreeSet<String>,
    /// The generation the marks are complete up to.
    head: String,
    pub(crate) kept_generations: usize,
    /// Files to remove, in reverse order of removal.
    stale_nodes: Vec<String>,
    stale_objects: Vec<String>,
    pub(crate) removed_nodes: usize,
    pub(crate) removed_objects: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// This many files were removed; more may be left.
    Removed(usize),
    /// Nothing is left to remove.
    Finished,
    /// This Mac may not write the library now; nothing was removed.
    NotWriter,
}

/// The generations whose contents are kept, newest first: walking back from
/// `head`, the newest `KEEP_NEWEST` and every one created within `KEEP_MS`.
/// The walk ends at the first generation outside both, so its cost does not
/// grow with the length of the history.
fn kept_generations(
    package: &Path,
    local_cache: Option<&Path>,
    head: &Manifest,
    now: u128,
) -> Result<Vec<Manifest>, String> {
    let mut kept = vec![head.clone()];
    let mut guard = CycleGuard::new(&head.generation);
    while let Some(parent) = kept.last().and_then(|newest| newest.parent.clone()) {
        guard.visit(&parent)?;
        let ancestor =
            read_generation_header_cached(package, local_cache, &head.library_id, &parent)?;
        if kept.len() >= KEEP_NEWEST && now.saturating_sub(ancestor.created_unix_ms) > KEEP_MS {
            break;
        }
        kept.push(ancestor);
    }
    Ok(kept)
}

fn mark(store: &mut IndexStore, manifest: &Manifest, session: &mut Session) -> Result<(), String> {
    // A generation of the format before the path index lists its objects itself.
    session
        .objects
        .extend(manifest.entries.iter().map(|entry| entry.sha256.clone()));
    PathIndex::new(store).mark(
        manifest.index_root.as_deref(),
        &mut session.nodes,
        &mut session.objects,
    )?;
    store.visited.clear();
    Ok(())
}

/// The content-addressed files of `directory` that are not in `kept` and are
/// older than the grace period. Any other name is left alone.
fn stale(directory: &Path, kept: &BTreeSet<String>, now: u128) -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("cannot list {}: {error}", directory.display())),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_digest(&name) || kept.contains(&name) {
            continue;
        }
        let metadata = entry.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file() {
            continue;
        }
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_millis());
        // A file without a readable time, or one dated in the future, stays.
        if modified.is_some_and(|modified| modified <= now && now - modified >= GRACE_MS) {
            found.push(name);
        }
    }
    // Reverse order, so that `pop` removes in ascending order.
    found.sort_by(|a, b| b.cmp(a));
    Ok(found)
}

/// The selected generation when this Mac holds the write lease and may write
/// now: the checks a save makes before it publishes.
fn writer(state: &MutableState) -> Result<Option<Manifest>, String> {
    if state.read_only || state.unavailable_error.is_some() || state.arriving.is_some() {
        return Ok(None);
    }
    let Some(previous) = state.authority.cached_manifest.clone() else {
        return Ok(None);
    };
    if previous.schema != INDEX_SCHEMA {
        return Ok(None);
    }
    let current: Head = read_json(&state.authority.package.join("HEAD"))
        .map_err(|e| format!("cannot read writer lease: {e}"))?;
    Ok((current.library_id == previous.library_id
        && current.generation == previous.generation
        && current.lease == previous.lease
        && current.schema == previous.schema
        && current.lease.device_id == state.authority.device_id
        && current.lease.epoch == state.authority.lease_epoch)
        .then_some(previous))
}

#[derive(Serialize)]
struct Plan<'a> {
    schema: u32,
    package: &'a Path,
    index: &'a [String],
    objects: &'a [String],
}

/// Remove `index/<digest>` and `objects/<digest>` for the given digests. A
/// file that is already gone counts as removed.
fn remove(package: &Path, nodes: &[String], objects: &[String]) -> Result<(), String> {
    if cloud_path(package) {
        let plan = transfer_temporary().map_err(|e| e.to_string())?;
        let receipt = transfer_temporary().map_err(|e| e.to_string())?;
        let result = (|| {
            write_json_atomic(
                &plan,
                &Plan {
                    schema: 1,
                    package,
                    index: nodes,
                    objects,
                },
            )
            .map_err(|e| e.to_string())?;
            coordinated_transfer("prune", &plan, &receipt).map_err(|e| e.to_string())?;
            let answer: serde_json::Value = read_json(&receipt).map_err(|e| e.to_string())?;
            let done =
                answer["removed"].as_u64().unwrap_or(0) + answer["absent"].as_u64().unwrap_or(0);
            if done != (nodes.len() + objects.len()) as u64 {
                return Err("storage coordinator did not remove the complete batch".into());
            }
            Ok(())
        })();
        let _ = fs::remove_file(plan);
        let _ = fs::remove_file(receipt);
        return result;
    }
    for (directory, digests) in [("index", nodes), ("objects", objects)] {
        if digests.is_empty() {
            continue;
        }
        let directory = package.join(directory);
        for digest in digests {
            match fs::remove_file(directory.join(digest)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("cannot remove {digest}: {error}")),
            }
        }
        sync_directory(&directory).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl ProtectedLibrary {
    /// Mark what the kept generations reach and list what may be removed.
    /// Reads only; runs outside the state lock, so saves go on meanwhile.
    /// `None` when this Mac may not write the library now.
    pub(crate) fn plan_cleanup(&self, now: u128) -> Result<Option<Session>, String> {
        let (package, head) = {
            let state = self.lock_state()?;
            let Some(head) = writer(&state)? else {
                return Ok(None);
            };
            (state.authority.package.clone(), head)
        };
        let local_cache = index_cache(&self.cache, &head.library_id)?;
        let mut store = IndexStore::new(&package, &local_cache)?;
        let kept = kept_generations(&package, Some(&local_cache), &head, now)?;
        let mut session = Session {
            nodes: BTreeSet::new(),
            objects: BTreeSet::new(),
            head: head.generation.clone(),
            kept_generations: kept.len(),
            stale_nodes: Vec::new(),
            stale_objects: Vec::new(),
            removed_nodes: 0,
            removed_objects: 0,
        };
        for manifest in &kept {
            mark(&mut store, manifest, &mut session)?;
        }
        session.stale_nodes = stale(&package.join("index"), &session.nodes, now)?;
        session.stale_objects = stale(&package.join("objects"), &session.objects, now)?;
        Ok(Some(session))
    }

    /// Remove up to `limit` of the listed files, under the lock a save holds.
    pub(crate) fn clean_step(&self, session: &mut Session, limit: usize) -> Result<Step, String> {
        let state = self.lock_state()?;
        let Some(selected) = writer(&state)? else {
            return Ok(Step::NotWriter);
        };
        let package = state.authority.package.clone();
        let cache = index_cache(&self.cache, &selected.library_id)?;
        if selected.generation != session.head {
            // Saves since the last step: their generations are kept, and a
            // save reuses an existing file without writing it again.
            let mut newer = vec![selected.clone()];
            let mut guard = CycleGuard::new(&selected.generation);
            loop {
                let parent = newer
                    .last()
                    .and_then(|oldest| oldest.parent.clone())
                    .ok_or("the library's history no longer contains the generation the cleanup started from")?;
                if parent == session.head {
                    break;
                }
                guard.visit(&parent)?;
                newer.push(read_generation_header_cached(
                    &package,
                    Some(&cache),
                    &selected.library_id,
                    &parent,
                )?);
            }
            let mut store = IndexStore::new(&package, &cache)?;
            for manifest in &newer {
                mark(&mut store, manifest, session)?;
            }
            session.kept_generations += newer.len();
            session.head = selected.generation.clone();
        }
        let (mut nodes, mut objects) = (Vec::new(), Vec::new());
        while nodes.len() + objects.len() < limit {
            if let Some(digest) = session.stale_nodes.pop() {
                if !session.nodes.contains(&digest) {
                    nodes.push(digest);
                }
            } else if let Some(digest) = session.stale_objects.pop() {
                if !session.objects.contains(&digest) {
                    objects.push(digest);
                }
            } else {
                break;
            }
        }
        if nodes.is_empty() && objects.is_empty() {
            return Ok(Step::Finished);
        }
        remove(&package, &nodes, &objects)?;
        // The local cache of index nodes follows the package.
        for digest in &nodes {
            let _ = fs::remove_file(cache.join(digest));
        }
        session.removed_nodes += nodes.len();
        session.removed_objects += objects.len();
        Ok(Step::Removed(nodes.len() + objects.len()))
    }
}

impl ProtectedLibraryHandle {
    /// Once per start, in the background: remove from the package what no
    /// kept generation reaches, in steps, letting saves go first between
    /// them. `None` when there is no protected library or this Mac may not
    /// write it now. The report is kept for Storage settings.
    pub async fn clean_package(&self) -> Result<Option<CleanupReport>, String> {
        let Some(library) = self.active()? else {
            return Ok(None);
        };
        let planner = library.clone();
        let planned = tokio::task::spawn_blocking(move || planner.plan_cleanup(now_ms()))
            .await
            .map_err(|e| e.to_string())??;
        let Some(mut session) = planned else {
            return Ok(None);
        };
        let mut complete = false;
        let outcome = loop {
            let worker = library.clone();
            let (returned, step) = tokio::task::spawn_blocking(move || {
                let step = worker.clean_step(&mut session, STEP);
                (session, step)
            })
            .await
            .map_err(|e| e.to_string())?;
            session = returned;
            match step {
                Ok(Step::Removed(_)) => tokio::task::yield_now().await,
                Ok(Step::Finished) => {
                    complete = true;
                    break Ok(());
                }
                Ok(Step::NotWriter) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        let report = CleanupReport {
            finished_unix_ms: now_ms(),
            kept_generations: session.kept_generations,
            removed_nodes: session.removed_nodes,
            removed_objects: session.removed_objects,
            complete,
        };
        write_json_atomic(&library.support.join(REPORT_FILE), &report)
            .map_err(|e| e.to_string())?;
        outcome.map(|()| Some(report))
    }

    /// `clean_package`, unless a cleanup finished completely less than a day
    /// ago: marking reads every kept generation, which is not worth
    /// repeating at every start.
    pub async fn clean_package_when_due(&self) -> Result<Option<CleanupReport>, String> {
        if self.cleanup_report().is_some_and(|last| {
            last.complete && now_ms().saturating_sub(last.finished_unix_ms) < DAY_MS
        }) {
            return Ok(None);
        }
        self.clean_package().await
    }

    /// What the last cleanup on this Mac did, if one ran.
    pub fn cleanup_report(&self) -> Option<CleanupReport> {
        let library = self.active().ok()??;
        read_json(&library.support.join(REPORT_FILE)).ok()
    }
}

// The protected library is not part of the first Windows release (REQ-PAP-413,
// issue #1164); its tests need native change tracking.
#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use super::*;

    struct Fixture {
        _root: tempfile::TempDir,
        cache: PathBuf,
        support: PathBuf,
        package: PathBuf,
        library: ProtectedLibrary,
    }

    fn fixture() -> Fixture {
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
        Fixture {
            _root: root,
            cache,
            support,
            package,
            library,
        }
    }

    impl Fixture {
        /// One save: two of six files change and one new file appears.
        fn save(&self, round: usize) {
            for n in [round % 6, (round + 3) % 6] {
                crate::library_fs::write(
                    self.cache.join(format!("notes/shared-{n}.md")),
                    format!("shared {n} in round {round}"),
                )
                .unwrap();
            }
            crate::library_fs::write(
                self.cache.join(format!("notes/only-{round}.md")),
                format!("only {round}"),
            )
            .unwrap();
            self.library.commit().unwrap();
        }
        fn head(&self) -> Manifest {
            let head: Head = read_json(&self.package.join("HEAD")).unwrap();
            read_generation_header(&self.package, &head.library_id, &head.generation).unwrap()
        }
        /// Every generation, newest first, by following `parent`.
        fn chain(&self) -> Vec<Manifest> {
            let mut chain = vec![self.head()];
            while let Some(parent) = chain.last().unwrap().parent.clone() {
                chain.push(
                    read_generation_header(&self.package, &chain[0].library_id, &parent).unwrap(),
                );
            }
            chain
        }
        /// An independent walk: the nodes and objects one generation reaches.
        fn reach(&self, manifest: &Manifest) -> (BTreeSet<String>, BTreeSet<String>) {
            let scratch = tempfile::tempdir().unwrap();
            let mut store = IndexStore::new(&self.package, scratch.path()).unwrap();
            let entries = PathIndex::new(&mut store)
                .entries(manifest.index_root.as_deref())
                .unwrap();
            let mut objects: BTreeSet<String> =
                entries.into_iter().map(|entry| entry.sha256).collect();
            objects.extend(manifest.entries.iter().map(|entry| entry.sha256.clone()));
            (store.visited.keys().cloned().collect(), objects)
        }
        fn files(&self, directory: &str) -> BTreeSet<String> {
            fs::read_dir(self.package.join(directory))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        }
        /// Run every step; the number of files removed.
        fn clean(&self, now: u128) -> usize {
            let mut session = self.library.plan_cleanup(now).unwrap().expect("writer");
            let mut removed = 0;
            loop {
                match self.library.clean_step(&mut session, 7).unwrap() {
                    Step::Removed(count) => {
                        assert!(count > 0 && count <= 7);
                        removed += count;
                    }
                    Step::Finished => break,
                    Step::NotWriter => panic!("the writer lost its lease"),
                }
            }
            assert_eq!(removed, session.removed_nodes + session.removed_objects);
            removed
        }
        fn plant(&self, directory: &str, name: &str, modified_unix_ms: u128) {
            let path = self.package.join(directory).join(name);
            fs::write(&path, b"left over").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(
                    std::time::UNIX_EPOCH
                        + std::time::Duration::from_millis(modified_unix_ms as u64),
                )
                .unwrap();
        }
    }

    #[test]
    fn ut_pap_1086_cleanup_removes_exactly_what_no_kept_generation_reaches() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: a file a kept generation reaches is removed, a file
        // none reaches stays, a generation file is removed, a file younger
        // than the grace period or with another name is removed, or the
        // library no longer verifies, reopens or saves afterwards.
        let _environment = super::super::tests::environment();
        let f = fixture();
        for round in 0..34 {
            f.save(round);
        }
        let chain = f.chain();
        assert!(chain.len() >= 35, "{} generations", chain.len());
        let (generations, now) = (f.files("generations"), now_ms());
        let (all_nodes, all_objects) = (f.files("index"), f.files("objects"));

        // Today nothing is old enough: no file leaves, whatever reaches it.
        assert_eq!(f.clean(now), 0);
        // After 29 days every generation is still kept. Only what no
        // generation reaches leaves, and only if it is older than the grace.
        let later = now + 29 * DAY_MS;
        let (stray, young) = ("a".repeat(64), "b".repeat(64));
        for directory in ["index", "objects"] {
            f.plant(directory, &stray, now);
            f.plant(directory, &young, later - GRACE_MS + 60_000);
            f.plant(directory, &"c".repeat(64), later + DAY_MS);
            f.plant(directory, ".papyrus-interrupted.tmp", now);
            f.plant(directory, "notes.txt", now);
            fs::create_dir(f.package.join(directory).join("d".repeat(64))).unwrap();
        }
        assert_eq!(
            kept_generations(&f.package, None, &chain[0], later)
                .unwrap()
                .len(),
            chain.len()
        );
        assert_eq!(f.clean(later), 2, "the two old strays, nothing else");
        let extra: BTreeSet<String> = [
            young.clone(),
            "c".repeat(64),
            ".papyrus-interrupted.tmp".into(),
            "notes.txt".into(),
            "d".repeat(64),
        ]
        .into();
        let with = |files: &BTreeSet<String>| files.union(&extra).cloned().collect::<BTreeSet<_>>();
        assert_eq!(f.files("index"), with(&all_nodes));
        assert_eq!(f.files("objects"), with(&all_objects));

        // After 40 days only the newest 20 generations keep their contents.
        let much_later = now + 40 * DAY_MS;
        let kept = kept_generations(&f.package, None, &chain[0], much_later).unwrap();
        assert_eq!(kept.len(), KEEP_NEWEST);
        assert_eq!(
            kept.iter().map(|m| &m.generation).collect::<Vec<_>>(),
            chain[..KEEP_NEWEST]
                .iter()
                .map(|m| &m.generation)
                .collect::<Vec<_>>()
        );
        let (mut nodes, mut objects) = (BTreeSet::new(), BTreeSet::new());
        for manifest in &kept {
            let (n, o) = f.reach(manifest);
            nodes.extend(n);
            objects.extend(o);
        }
        // The directory entry's object is the empty file; it is named, not stored.
        let stored = |wanted: &BTreeSet<String>, present: &BTreeSet<String>| {
            wanted
                .intersection(present)
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        let (expected_nodes, expected_objects) =
            (stored(&nodes, &all_nodes), stored(&objects, &all_objects));
        assert!(
            expected_nodes.len() < all_nodes.len() && expected_objects.len() < all_objects.len()
        );
        let removable =
            all_nodes.len() - expected_nodes.len() + all_objects.len() - expected_objects.len() + 4; // the strays that were younger than the grace, or dated ahead, 11 days ago
        let future: BTreeSet<String> = extra
            .iter()
            .filter(|name| !valid_digest(name) || **name == "d".repeat(64))
            .cloned()
            .collect();
        assert_eq!(f.clean(much_later), removable);
        assert_eq!(
            f.files("index"),
            expected_nodes.union(&future).cloned().collect()
        );
        assert_eq!(
            f.files("objects"),
            expected_objects.union(&future).cloned().collect()
        );
        assert_eq!(
            f.files("generations"),
            generations,
            "every generation file stays"
        );
        assert_eq!(f.clean(much_later), 0, "a second run finds nothing");
        // The local cache of index nodes holds no removed node either.
        let cached: BTreeSet<String> =
            fs::read_dir(index_cache(&f.cache, &chain[0].library_id).unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| valid_digest(name))
                .collect();
        assert!(
            cached.is_subset(&expected_nodes),
            "{:?}",
            cached.difference(&expected_nodes)
        );

        // Every kept generation still reads completely, with every object.
        for manifest in &kept {
            let (n, o) = f.reach(manifest);
            assert!(n.is_subset(&f.files("index")));
            for object in stored(&o, &all_objects) {
                let (digest, _) = digest_file(&f.package.join("objects").join(&object)).unwrap();
                assert_eq!(digest, object);
            }
        }
        // A device that last selected the oldest generation still proves
        // that the newest descends from it: the generation files are there.
        indexed::validate_selection(&f.package, chain.last().unwrap(), &chain[0]).unwrap();
        // The library verifies, saves and reopens (without the planted names,
        // which verification rightly refuses in a package).
        for directory in ["index", "objects"] {
            fs::remove_dir(f.package.join(directory).join("d".repeat(64))).unwrap();
            for name in [".papyrus-interrupted.tmp", "notes.txt"] {
                fs::remove_file(f.package.join(directory).join(name)).unwrap();
            }
        }
        let status = f.library.verify_and_repair().unwrap();
        assert_eq!(
            (
                status.read_only,
                status.repaired_entries,
                status.quarantined_entries
            ),
            (false, 0, 0)
        );
        f.save(100);
        let Fixture {
            cache,
            support,
            package,
            library,
            _root,
        } = f;
        drop(library);
        let reopened =
            ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
                .unwrap()
                .unwrap();
        assert!(!reopened.verify_and_repair().unwrap().read_only);
        assert_eq!(
            fs::read(cache.join("notes/only-100.md")).unwrap(),
            b"only 100"
        );
        assert_eq!(fs::read(cache.join("notes/only-0.md")).unwrap(), b"only 0");
    }

    #[test]
    fn ut_pap_1086_a_save_between_two_steps_keeps_the_file_it_reuses() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: a save that brings back contents only an old
        // generation held reuses the file in the package, and the cleanup,
        // which listed that file before the save, removes it.
        let _environment = super::super::tests::environment();
        let f = fixture();
        crate::library_fs::write(f.cache.join("notes/returning.md"), b"first wording").unwrap();
        f.library.commit().unwrap();
        let wanted = path_index::bytes_digest(b"first wording");
        crate::library_fs::write(f.cache.join("notes/returning.md"), b"second wording").unwrap();
        f.library.commit().unwrap();
        for round in 0..24 {
            f.save(round);
        }
        let later = now_ms() + 40 * DAY_MS;
        let mut session = f.library.plan_cleanup(later).unwrap().unwrap();
        assert!(
            session.stale_objects.contains(&wanted),
            "listed for removal"
        );
        // The save: the first wording comes back, and the old tree with it.
        crate::library_fs::write(f.cache.join("notes/returning.md"), b"first wording").unwrap();
        f.library.commit().unwrap();
        f.save(50);
        let kept_before = session.kept_generations;
        loop {
            match f.library.clean_step(&mut session, 5).unwrap() {
                Step::Removed(_) => {}
                Step::Finished => break,
                Step::NotWriter => panic!("the writer lost its lease"),
            }
        }
        assert_eq!(session.kept_generations, kept_before + 2);
        assert_eq!(
            fs::read(f.package.join("objects").join(&wanted)).unwrap(),
            b"first wording"
        );
        let (nodes, objects) = f.reach(&f.head());
        assert!(nodes.is_subset(&f.files("index")));
        assert!(objects.contains(&wanted));
        let status = f.library.verify_and_repair().unwrap();
        assert_eq!(
            (status.repaired_entries, status.quarantined_entries),
            (0, 0)
        );
        assert!(session.removed_objects > 0, "other old objects did leave");
    }

    #[test]
    fn ut_pap_1086_only_the_writer_cleans_and_a_damaged_index_keeps_everything() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: a Mac that may not write, or that lost the lease
        // between two steps, removes files; or a mark that could not read one
        // node removes what it did not see.
        let _environment = super::super::tests::environment();
        let f = fixture();
        for round in 0..26 {
            f.save(round);
        }
        let later = now_ms() + 40 * DAY_MS;
        let before = (f.files("index"), f.files("objects"));
        // Read-only: no plan.
        f.library.lock_state().unwrap().read_only = true;
        assert!(f.library.plan_cleanup(later).unwrap().is_none());
        f.library.lock_state().unwrap().read_only = false;
        // Another Mac took the lease after the plan: the step removes nothing.
        let mut session = f.library.plan_cleanup(later).unwrap().unwrap();
        assert!(!session.stale_nodes.is_empty());
        let head_path = f.package.join("HEAD");
        let original = fs::read(&head_path).unwrap();
        let mut head: Head = serde_json::from_slice(&original).unwrap();
        head.lease.device_id = "another-mac".into();
        head.lease.epoch += 1;
        fs::write(&head_path, serde_json::to_vec(&head).unwrap()).unwrap();
        assert_eq!(
            f.library.clean_step(&mut session, 50).unwrap(),
            Step::NotWriter
        );
        assert!(f.library.plan_cleanup(later).unwrap().is_none());
        fs::write(&head_path, &original).unwrap();
        assert_eq!((f.files("index"), f.files("objects")), before);
        // A node of a kept generation is missing everywhere: nothing is removed.
        let victim = f.reach(&f.head()).0.into_iter().next().unwrap();
        let cached = index_cache(&f.cache, &f.head().library_id)
            .unwrap()
            .join(&victim);
        let (in_package, saved) = (
            f.package.join("index").join(&victim),
            fs::read(&cached).unwrap(),
        );
        fs::remove_file(&cached).unwrap();
        fs::remove_file(&in_package).unwrap();
        assert!(f.library.plan_cleanup(later).is_err());
        let mut expected = before.clone();
        expected.0.remove(&victim);
        assert_eq!((f.files("index"), f.files("objects")), expected);
        fs::write(&in_package, &saved).unwrap();
        assert!(f.clean(later) > 0);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn ut_pap_1086_the_startup_cleanup_reports_what_it_did() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: the cleanup at startup removes nothing, leaves no
        // record for Storage settings, or runs without a library to clean.
        let _environment = super::super::tests::environment();
        let f = fixture();
        for round in 0..3 {
            f.save(round);
        }
        let old = now_ms() - 8 * DAY_MS;
        f.plant("index", &"a".repeat(64), old);
        f.plant("objects", &"a".repeat(64), old);
        f.plant("objects", &"b".repeat(64), now_ms() - DAY_MS);
        let Fixture {
            cache,
            support,
            package,
            library,
            _root,
        } = f;
        let handle = ProtectedLibraryHandle::new(&cache, &support, Some(library));
        assert_eq!(handle.cleanup_report(), None);
        assert!(handle.status_json().get("package_cleanup").is_none());
        let report = handle.clean_package().await.unwrap().unwrap();
        assert_eq!(
            (
                report.removed_nodes,
                report.removed_objects,
                report.complete
            ),
            (1, 1, true)
        );
        assert!(report.kept_generations >= 4 && report.finished_unix_ms >= old);
        assert_eq!(handle.cleanup_report(), Some(report.clone()));
        // The storage status carries the record.
        let status = handle.status_json();
        assert_eq!(
            status["package_cleanup"],
            serde_json::json!({"finished_unix_ms": report.finished_unix_ms as u64, "kept_generations": report.kept_generations,
                "removed_nodes": 1, "removed_objects": 1, "complete": true})
        );
        assert!(!package.join("index").join("a".repeat(64)).exists());
        assert!(package.join("objects").join("b".repeat(64)).exists());
        let again = handle.clean_package().await.unwrap().unwrap();
        assert_eq!(
            (again.removed_nodes, again.removed_objects, again.complete),
            (0, 0, true)
        );
        // Less than a day after a complete cleanup the startup does not repeat it.
        assert_eq!(handle.clean_package_when_due().await.unwrap(), None);
        let mut earlier = again.clone();
        earlier.finished_unix_ms -= DAY_MS + 1;
        write_json_atomic(&support.join(REPORT_FILE), &earlier).unwrap();
        assert!(handle.clean_package_when_due().await.unwrap().is_some());
        let mut unfinished = again.clone();
        unfinished.complete = false;
        write_json_atomic(&support.join(REPORT_FILE), &unfinished).unwrap();
        assert!(handle.clean_package_when_due().await.unwrap().is_some());
        // Without a protected library there is nothing to clean.
        let none = ProtectedLibraryHandle::new(&cache, &support, None);
        assert_eq!(none.clean_package().await.unwrap(), None);
    }
    #[cfg(unix)]
    #[test]
    fn ut_pap_1086_a_file_put_into_the_package_is_dated_now() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: an old document that another Mac has just added
        // arrives with its old date, looks older than the grace period, and
        // is removed before the saved state that names it has arrived.
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let (source, destination) = (
            root.path().join("source"),
            root.path().join("objects/object"),
        );
        fs::write(&source, b"written long ago").unwrap();
        let long_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(400 * 24 * 3600);
        fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o400)).unwrap();
        let before = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
        copy_handed(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"written long ago");
        assert!(fs::metadata(&destination).unwrap().modified().unwrap() >= before);
        assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), long_ago);
        // And so it is not stale, although nothing reaches it yet.
        fs::rename(
            &destination,
            root.path().join("objects").join("e".repeat(64)),
        )
        .unwrap();
        assert!(
            stale(&root.path().join("objects"), &BTreeSet::new(), now_ms())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            stale(
                &root.path().join("objects"),
                &BTreeSet::new(),
                now_ms() + GRACE_MS
            )
            .unwrap(),
            vec!["e".repeat(64)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_1086_a_cloud_package_is_cleaned_through_the_storage_coordinator() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: files of an iCloud package are removed by Rust
        // directly, without coordination, or a batch the coordinator did not
        // complete is counted as removed.
        use std::os::unix::fs::PermissionsExt;
        let _environment = super::super::tests::environment();
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join(PACKAGE_NAME);
        for directory in ["index", "objects"] {
            fs::create_dir_all(package.join(directory)).unwrap();
            for letter in ["a", "b", "c"] {
                fs::write(package.join(directory).join(letter.repeat(64)), letter).unwrap();
            }
        }
        let (helper, log) = (
            root.path().join("coordinator"),
            root.path().join("operations"),
        );
        fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/env python3
import sys,json,os
op,plan,receipt=sys.argv[1:]
request=json.load(open(plan))
open({:?},'a').write(op+' '+json.dumps(request,sort_keys=True)+'\n')
assert op=='prune' and request['schema']==1
removed=0
for folder in ('index','objects'):
    for digest in request[folder]:
        if os.environ.get('SHORT') and removed: break
        os.remove(os.path.join(request['package'],folder,digest)); removed+=1
json.dump(dict(removed=removed,absent=0),open(receipt,'w'))
"#,
                log.to_str().unwrap()
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        let result = remove(
            &package,
            &["a".repeat(64)],
            &["b".repeat(64), "c".repeat(64)],
        );
        std::env::set_var("SHORT", "1");
        let short = remove(&package, &["b".repeat(64), "c".repeat(64)], &[]);
        std::env::remove_var("SHORT");
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        result.unwrap();
        assert!(short.unwrap_err().contains("complete batch"));
        let left = |directory: &str| -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(package.join(directory))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(left("index"), vec!["c".repeat(64)]);
        assert_eq!(left("objects"), vec!["a".repeat(64)]);
        let operations = fs::read_to_string(log).unwrap();
        let first: serde_json::Value = serde_json::from_str(
            operations
                .lines()
                .next()
                .unwrap()
                .strip_prefix("prune ")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            first,
            serde_json::json!({"schema":1,"package":package,"index":["a".repeat(64)],"objects":["b".repeat(64),"c".repeat(64)]})
        );
        assert_eq!(operations.lines().count(), 2);
    }

    #[test]
    fn ut_pap_1086_generation_header_cache_avoids_remote_reads_and_preserves_full_audit() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1086
        // COUNTEREXAMPLE: kept_generations spawns one coordinator subprocess per
        // generation, trusts a tampered cached header, or lets cached headers
        // hide a tampered remote manifest during explicit full verification.
        let _environment = super::super::tests::ENVIRONMENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let f = fixture();
        for round in 0..4 {
            f.save(round);
        }
        let chain = f.chain();
        let lib_id = chain[0].library_id.clone();
        let local_cache = index_cache(&f.cache, &lib_id).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("counting-coordinator");
        let log = dir.path().join("calls.log");
        fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/env python3
import os, shutil, sys
op, src, dst = sys.argv[1], sys.argv[2], sys.argv[3]
with open({:?}, 'a') as f:
    f.write(f"{{op}} {{src}}\n")
if op == 'read':
    shutil.copyfile(src, dst)
    sys.exit(0)
if op == 'verify':
    import json
    plan = json.load(open(src))
    json.dump(dict(completed=len(plan), total=len(plan)), open(dst, 'w'))
    sys.exit(0)
sys.exit(0)
"#,
                log.to_str().unwrap()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // Warm the cache on any pre-existing genesis generation (saved
            // generations are already cached by commit_indexed_attempt), then
            // confirm a full walk spawns zero coordinator reads.
            let _ = kept_generations(&f.package, Some(&local_cache), &chain[0], 10_000).unwrap();
            let _ = fs::remove_file(&log);
            let kept = kept_generations(&f.package, Some(&local_cache), &chain[0], 10_000).unwrap();
            assert!(kept.len() >= 4);
            let calls = fs::read_to_string(&log).unwrap_or_default();
            let gen_reads = calls
                .lines()
                .filter(|line| line.starts_with("read ") && line.contains("/generations/"))
                .count();
            assert_eq!(
                gen_reads, 0,
                "cached generation headers must avoid coordinator reads: {calls}"
            );

            // Corrupt a cached generation header: signature check must reject it,
            // fall back to the authentic remote manifest, and heal the cache.
            let oldest = chain.last().unwrap();
            let cached_path = local_cache
                .join("generations")
                .join(format!("{}.json", oldest.generation));
            let mut tampered = oldest.clone();
            tampered.signature = "AAAA".into();
            fs::write(&cached_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
            let _ = fs::remove_file(&log);
            let recovered =
                kept_generations(&f.package, Some(&local_cache), &chain[0], 10_000).unwrap();
            assert_eq!(recovered.last().unwrap().signature, oldest.signature);
            let calls = fs::read_to_string(&log).unwrap_or_default();
            assert!(
                calls.contains(&format!("{}.json", oldest.generation)),
                "tampered cache entry must fall back to package read: {calls}"
            );

            // Corrupt the REMOTE generation manifest while local cache stays valid:
            // explicit full verification (cache=None) must still reject it.
            let remote_path = f
                .package
                .join("generations")
                .join(format!("{}.json", chain[0].generation));
            let mut remote_tampered = chain[0].clone();
            remote_tampered.signature = "BBBB".into();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&remote_path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            fs::write(&remote_path, serde_json::to_vec(&remote_tampered).unwrap()).unwrap();
            let full_err =
                read_generation_header(&f.package, &lib_id, &chain[0].generation).unwrap_err();
            assert!(
                !full_err.is_empty(),
                "remote tamper must be rejected by uncached read_generation_header"
            );
            let audit_err = f.library.verify_and_repair().unwrap_err();
            assert!(
                !audit_err.is_empty(),
                "explicit full verify_and_repair must reject tampered remote manifest"
            );
        }));
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
        result.unwrap();
    }
}
