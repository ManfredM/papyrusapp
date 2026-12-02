//! REQ-PAP-173 / REQ-PAP-301 / DET-PAP-295: a search owner outlives all
//! admitted writes, including queued blocking work and owned engine mergers.
use super::DocumentSearchService;
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[cfg(test)]
pub(crate) type WorkObserver = Arc<dyn Fn(&str) + Send + Sync>;

struct Registration {
    current: Weak<WorkOwner>,
    unsafe_shutdown: bool,
    closed: bool,
}
static OWNERS: OnceLock<Mutex<HashMap<PathBuf, Registration>>> = OnceLock::new();
struct State {
    closed: bool,
    generation: Arc<()>,
    active: usize,
    unsafe_shutdown: bool,
}
pub(super) struct WorkOwner {
    profile: PathBuf,
    state: Mutex<State>,
    drained: tokio::sync::Notify,
    pub(super) operation: Arc<Mutex<()>>,
    // Issue #1169: every open search service of this profile.
    services: Mutex<Vec<std::sync::Weak<DocumentSearchService>>>,
    #[cfg(test)]
    observer: Mutex<Option<WorkObserver>>,
    #[cfg(test)]
    inject_join_error: std::sync::atomic::AtomicBool,
}
pub(super) struct WorkPermit {
    owner: Arc<WorkOwner>,
}
impl WorkOwner {
    pub(super) fn new(profile: &Path) -> Arc<Self> {
        let (profile, unresolved) = profile_key(profile);
        let mut registrations = OWNERS
            .get_or_init(Default::default)
            .lock()
            .expect("search owners");
        if let Some(owner) = registrations
            .get(&profile)
            .and_then(|entry| entry.current.upgrade())
        {
            return owner;
        }
        let entry = registrations
            .entry(profile.clone())
            .or_insert(Registration {
                current: Weak::new(),
                unsafe_shutdown: unresolved,
                closed: unresolved,
            });
        let owner = Arc::new(Self {
            profile,
            state: Mutex::new(State {
                closed: entry.closed || entry.unsafe_shutdown,
                generation: Arc::new(()),
                active: 0,
                unsafe_shutdown: entry.unsafe_shutdown,
            }),
            drained: tokio::sync::Notify::new(),
            operation: Arc::new(Mutex::new(())),
            services: Mutex::new(Vec::new()),
            #[cfg(test)]
            observer: Mutex::new(None),
            #[cfg(test)]
            inject_join_error: std::sync::atomic::AtomicBool::new(false),
        });
        entry.current = Arc::downgrade(&owner);
        owner
    }
    pub(super) fn register(&self, service: &Arc<DocumentSearchService>) {
        let mut services = self.services.lock().expect("search services");
        services.retain(|known| known.strong_count() > 0);
        services.push(Arc::downgrade(service));
    }
    /// Issue #1169: let every service of this profile go of its mapped
    /// search files, so Windows can move the profile folder.
    pub(super) fn release_files(&self) {
        let services: Vec<_> = self
            .services
            .lock()
            .expect("search services")
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .collect();
        for service in services {
            service.release_files();
        }
    }
    fn mark_unsafe(&self) {
        let mut registrations = OWNERS
            .get_or_init(Default::default)
            .lock()
            .expect("search owners");
        if let Some(entry) = registrations.get_mut(&self.profile) {
            entry.unsafe_shutdown = true;
            entry.closed = true;
            if let Some(current) = entry.current.upgrade() {
                let mut state = current.state.lock().expect("search work owner");
                state.unsafe_shutdown = true;
                state.closed = true;
            }
        }
        let mut state = self.state.lock().expect("search work owner");
        state.unsafe_shutdown = true;
        state.closed = true;
    }
    pub(super) fn unsafe_shutdown(&self) -> bool {
        self.state
            .lock()
            .expect("search work owner")
            .unsafe_shutdown
    }
    pub(super) fn admit(self: &Arc<Self>) -> Result<WorkPermit, String> {
        let mut state = self.state.lock().expect("search work owner");
        if state.closed {
            return Err("Search owner is closed".into());
        }
        state.active += 1;
        Ok(WorkPermit {
            owner: self.clone(),
        })
    }
    fn begin_close(&self) -> Arc<()> {
        let mut owners = OWNERS
            .get_or_init(Default::default)
            .lock()
            .expect("search owners");
        if let Some(entry) = owners.get_mut(&self.profile) {
            if entry
                .current
                .upgrade()
                .is_some_and(|current| std::ptr::eq(current.as_ref(), self))
            {
                entry.closed = true;
            }
        }
        let mut state = self.state.lock().expect("search work owner");
        state.closed = true;
        state.generation = Arc::new(());
        state.generation.clone()
    }
    async fn drain(&self) -> Result<(), String> {
        loop {
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.state.lock().expect("search work owner");
                if state.active == 0 {
                    return if state.unsafe_shutdown {
                        Err("Search shutdown could not prove all writers stopped; restart Papyrus before changing this identity".into())
                    } else {
                        Ok(())
                    };
                }
            }
            notified.await;
        }
    }
    fn try_reopen(self: &Arc<Self>, generation: &Arc<()>) -> bool {
        // Factory ownership matters even when restoration reused the same path.
        let mut owners = OWNERS
            .get_or_init(Default::default)
            .lock()
            .expect("search owners");
        if !owners
            .get(&self.profile)
            .and_then(|entry| entry.current.upgrade())
            .is_some_and(|current| Arc::ptr_eq(&current, self))
            || !self.profile.is_dir()
        {
            return false;
        }
        let mut state = self.state.lock().expect("search work owner");
        if state.unsafe_shutdown
            || !state.closed
            || state.active != 0
            || !Arc::ptr_eq(&state.generation, generation)
        {
            return false;
        }
        state.closed = false;
        owners
            .get_mut(&self.profile)
            .expect("current registration")
            .closed = false;
        true
    }
    #[cfg(test)]
    pub(super) fn observe(&self, phase: &str) {
        let observer = self.observer.lock().expect("search observer").clone();
        if let Some(observer) = observer {
            observer(phase);
        }
    }
    #[cfg(test)]
    pub(super) fn set_observer(&self, observer: WorkObserver) {
        *self.observer.lock().expect("search observer") = Some(observer);
    }
    #[cfg(test)]
    pub(super) fn snapshot(&self) -> (bool, usize) {
        let state = self.state.lock().expect("search work owner");
        (state.closed, state.active)
    }
}
impl WorkPermit {
    pub(super) fn child(&self) -> Self {
        // Already-admitted factory cleanup may outlive its parent's call, but
        // cannot acquire new authority. The close barrier includes this child.
        self.owner.state.lock().expect("search work owner").active += 1;
        Self {
            owner: self.owner.clone(),
        }
    }
    #[cfg(test)]
    pub(super) fn owner(&self) -> &Arc<WorkOwner> {
        &self.owner
    }
}
impl Drop for WorkPermit {
    fn drop(&mut self) {
        let mut state = self.owner.state.lock().expect("search work owner");
        state.active = state.active.checked_sub(1).expect("admitted search work");
        if state.active == 0 {
            self.owner.drained.notify_waiters();
        }
    }
}

/// A cancelled live lifecycle wait may recover only this exact, current owner.
/// Registry commits disarm recovery before their irreversible root operation.
pub(crate) struct SearchClose {
    service: Option<Arc<DocumentSearchService>>,
    work: Arc<WorkOwner>,
    generation: Arc<()>,
    recover_on_drop: bool,
}
impl SearchClose {
    #[cfg(test)]
    pub(super) fn new(service: Arc<DocumentSearchService>) -> Self {
        let work = service.work.clone();
        Self::for_owner(work, Some(service))
    }
    fn for_owner(work: Arc<WorkOwner>, service: Option<Arc<DocumentSearchService>>) -> Self {
        let generation = work.begin_close();
        #[cfg(test)]
        work.observe("close");
        Self {
            service,
            work,
            generation,
            recover_on_drop: true,
        }
    }
    pub(crate) fn for_profile(profile: &Path, service: Option<Arc<DocumentSearchService>>) -> Self {
        Self::for_owner(WorkOwner::new(profile), service)
    }
    fn recover(&self) -> bool {
        recover(&self.work, self.service.as_ref(), &self.generation)
    }
    pub(crate) async fn drain(&self) -> Result<(), String> {
        #[cfg(test)]
        self.work.observe("drain");
        self.work.drain().await?;
        // Issue #1169: a drained close is where a profile folder may move; on
        // Windows its mapped search files must be let go first. Recovery
        // rebuilds them.
        self.work.release_files();
        Ok(())
    }
    pub(crate) fn keep_closed(&mut self) {
        self.recover_on_drop = false;
        #[cfg(test)]
        self.work.observe("keep-closed");
    }
    #[cfg(test)]
    pub(crate) fn observe_root_surgery(&self) {
        assert!(
            !self.recover_on_drop,
            "recovery is disarmed before root surgery"
        );
        {
            let state = self.work.state.lock().unwrap();
            assert!(state.closed);
            assert_eq!(state.active, 0);
            assert!(!state.unsafe_shutdown);
            assert!(Arc::ptr_eq(&state.generation, &self.generation));
        }
        self.work.observe("root-surgery");
    }
    pub(crate) fn resume_live(&mut self) {
        self.recover_on_drop = false;
        self.recover();
    }
}
impl Drop for SearchClose {
    fn drop(&mut self) {
        if !self.recover_on_drop {
            return;
        }
        if self.recover() {
            return;
        }
        let service = self.service.clone();
        let work = self.work.clone();
        let generation = self.generation.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if work.drain().await.is_ok() {
                    recover(&work, service.as_ref(), &generation);
                }
                #[cfg(test)]
                work.observe("cancelled-recovery-finished");
            });
        }
    }
}
impl DocumentSearchService {
    #[cfg(test)]
    pub(crate) fn close(self: &Arc<Self>) -> SearchClose {
        SearchClose::new(self.clone())
    }
    #[cfg(test)]
    pub(crate) fn test_observe_work(&self, observer: WorkObserver) {
        self.work.set_observer(observer);
    }
    #[cfg(test)]
    pub(crate) fn test_scheduled(&self) -> bool {
        self.state.lock().unwrap().scheduled
    }
    #[cfg(test)]
    pub(crate) fn test_work_state(&self) -> (bool, usize) {
        self.work.snapshot()
    }
    #[cfg(test)]
    pub(crate) fn test_inject_join_error(&self) {
        self.work
            .inject_join_error
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(test)]
    pub(crate) fn test_mark_unsafe_shutdown(&self) {
        self.work.mark_unsafe();
    }
}

// Resolve a missing leaf through its surviving canonical ancestors, so a late
// factory finds the same tombstone after root removal (including symlink aliases).
fn profile_key(profile: &Path) -> (PathBuf, bool) {
    fn resolve(profile: &Path, seen: &mut std::collections::HashSet<PathBuf>) -> (PathBuf, bool) {
        if let Ok(key) = std::fs::canonicalize(profile) {
            return (key, false);
        }
        if !seen.insert(profile.to_path_buf()) {
            return (profile.to_path_buf(), true);
        }
        if let Ok(target) = std::fs::read_link(profile) {
            let target = if target.is_absolute() {
                target
            } else {
                profile.parent().unwrap_or(Path::new(".")).join(target)
            };
            return resolve(&target, seen);
        }
        let Some(parent) = profile.parent() else {
            return (profile.to_path_buf(), true);
        };
        let Some(name) = profile.file_name() else {
            return (profile.to_path_buf(), true);
        };
        let (parent, unresolved) = resolve(parent, seen);
        (parent.join(name), unresolved)
    }
    resolve(profile, &mut Default::default())
}

fn recover(
    work: &Arc<WorkOwner>,
    service: Option<&Arc<DocumentSearchService>>,
    generation: &Arc<()>,
) -> bool {
    let reopened = work.try_reopen(generation);
    #[cfg(test)]
    work.observe(if reopened {
        "recovered"
    } else {
        "recovery-refused"
    });
    if reopened {
        if let Some(service) = service {
            service.schedule_rebuild();
        }
    }
    reopened
}
// REQ-PAP-173/355/358 / DET-PAP-158/348: captured authority is the
// original canonical registration, never a later lookup of a reusable path.
#[derive(Clone)]
pub(crate) struct ProfileAuthority(Arc<WorkOwner>);
impl ProfileAuthority {
    pub(crate) fn capture(profile: &Path) -> Self {
        Self(WorkOwner::new(profile))
    }
    pub(crate) fn admit(&self) -> Result<SearchFactory, String> {
        Ok(SearchFactory {
            _owned: self.0.admit()?,
        })
    }
    pub(crate) fn same_epoch(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub(crate) fn profile(&self) -> &Path {
        &self.0.profile
    }
    #[cfg(test)]
    pub(crate) fn observe(&self, phase: &str) {
        self.0.observe(phase);
    }
    #[cfg(test)]
    pub(crate) fn set_observer(&self, observer: WorkObserver) {
        self.0.set_observer(observer);
    }
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> (bool, usize) {
        self.0.snapshot()
    }
}
/// Acquired before foreign store/folder constructors; held through scheduling.
pub(crate) struct SearchFactory {
    _owned: WorkPermit,
}
impl SearchFactory {
    pub(crate) fn authority(&self) -> ProfileAuthority {
        ProfileAuthority(self._owned.owner.clone())
    }
    // Only an actually held permit can continue already-admitted local work.
    pub(crate) fn child(&self) -> Self {
        Self {
            _owned: self._owned.child(),
        }
    }
}
pub(crate) fn admit_factory(profile: &Path) -> Result<SearchFactory, String> {
    let work = WorkOwner::new(profile);
    let permit = work.admit()?;
    #[cfg(test)]
    work.observe("foreign-factory");
    Ok(SearchFactory { _owned: permit })
}
/// Called only by the explicit staged profile promotion, while its index gate
/// is held. No factory can enter between publication and new owner authority.
pub(crate) fn promote_profile<T, E>(
    profile: &Path,
    publish: impl FnOnce() -> Result<T, E>,
) -> Result<Result<T, E>, String> {
    let (profile, unresolved) = profile_key(profile);
    if unresolved {
        return Err("Cannot resolve search profile authority".into());
    }
    let mut owners = OWNERS
        .get_or_init(Default::default)
        .lock()
        .expect("search owners");
    if let Some(entry) = owners.get(&profile) {
        if entry.unsafe_shutdown {
            return Err(
                "Search shutdown is unproven; restart Papyrus before restoring this identity"
                    .into(),
            );
        }
        if let Some(current) = entry.current.upgrade() {
            let state = current.state.lock().expect("search work owner");
            if state.unsafe_shutdown || state.active != 0 || !state.closed {
                return Err("Search ownership is still live; cannot replace this profile".into());
            }
        }
    }
    let result = publish();
    if result.is_ok() {
        owners.insert(
            profile,
            Registration {
                current: Weak::new(),
                unsafe_shutdown: false,
                closed: false,
            },
        );
    }
    Ok(result)
}

/// Dropping a Tantivy writer alone does not join its segment merger. Retain
/// this guard inside the admitted operation through every early error exit.
pub(super) struct JoinedWriter {
    writer: Option<tantivy::IndexWriter>,
    owner: Arc<WorkOwner>,
}
impl JoinedWriter {
    pub(super) fn new(writer: tantivy::IndexWriter, owner: &Arc<WorkOwner>) -> Self {
        Self {
            writer: Some(writer),
            owner: owner.clone(),
        }
    }
    pub(super) fn finish(&mut self) -> Result<(), String> {
        let Some(writer) = self.writer.take() else {
            return Ok(());
        };
        let result = writer
            .wait_merging_threads()
            .map_err(|error| error.to_string());
        #[cfg(test)]
        let result = if self
            .owner
            .inject_join_error
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            Err("Injected engine join failure: quiescence unproven".into())
        } else {
            result
        };
        if result.is_err() {
            self.owner.mark_unsafe();
        }
        #[cfg(test)]
        self.owner.observe(if result.is_ok() {
            "engine-joined"
        } else {
            "engine-join-failed"
        });
        result
    }
}
impl Deref for JoinedWriter {
    type Target = tantivy::IndexWriter;
    fn deref(&self) -> &Self::Target {
        self.writer.as_ref().expect("active search writer")
    }
}
impl DerefMut for JoinedWriter {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.writer.as_mut().expect("active search writer")
    }
}
impl Drop for JoinedWriter {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
pub(crate) fn profile_probe(profile: &Path) -> WorkObserver {
    let owner = WorkOwner::new(profile);
    Arc::new(move |phase| owner.observe(phase))
}
