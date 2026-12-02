//! Independent derived work: lexical acknowledgements never clear these files.
use super::*;
use std::{
    fs, io,
    path::Path,
    sync::{OnceLock, Weak},
};
static SERVICES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<LibraryPreparation>>>> = OnceLock::new();

pub(super) fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(path.parent().ok_or("Missing preparation directory")?)
        .map_err(|e| e.to_string())?;
    // REQ-PAP-358 / issue #1008: a unique temporary per write, so two writers
    // of one target never truncate the same file or rename it from under
    // each other. Readers skip and startup removes `*.tmp` leftovers.
    let mut random = [0; 8];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let temporary = path.with_file_name(format!(
        "{}.{}.tmp",
        path.file_name()
            .ok_or("Missing preparation file name")?
            .to_string_lossy(),
        crate::store::hex(&random)
    ));
    {
        let mut file = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        use std::io::Write;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
    }
    fs::rename(temporary, path).map_err(|e| e.to_string())?;
    crate::library_fs::sync_path_unwrapped(path.parent().unwrap()).map_err(|e| e.to_string())
}
// REQ-PAP-358 / issue #1008: a write interrupted by a crash leaves only a
// temporary; it is derived data, so startup removes it before any writer runs.
fn remove_temporaries(root: &Path) {
    for directory in ["pending", "summaries", "folder-pending", "folder-summaries"] {
        let Ok(entries) = fs::read_dir(root.join(directory)) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}
pub(super) fn write_configuration(profile: &Path, value: &Configuration) -> Result<(), String> {
    crate::identities::atomic_write_owner_only(
        &profile.join("library-preparation.json"),
        &serde_json::to_vec(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
pub(super) fn write_pending(root: &Path, id: &str, value: &Pending) -> Result<(), String> {
    atomic(
        &root.join("pending").join(id),
        &serde_json::to_vec(value).map_err(|e| e.to_string())?,
    )
}
pub(super) fn read_summary(root: &Path, id: &str) -> Result<Option<Summary>, String> {
    match fs::read(root.join("summaries").join(id)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
pub(super) fn write_summary(root: &Path, id: &str, value: &Summary) -> Result<(), String> {
    atomic(
        &root.join("summaries").join(id),
        &serde_json::to_vec(value).map_err(|e| e.to_string())?,
    )
}
pub(super) fn remove_pending(root: &Path, id: &str) -> Result<(), String> {
    match fs::remove_file(root.join("pending").join(id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

impl LibraryPreparation {
    #[cfg(test)]
    pub(crate) fn open(
        profile: PathBuf,
        derived: PathBuf,
        identity: String,
        store: Arc<DocumentStore>,
        folders: Arc<crate::library_folders::FolderIndex>,
    ) -> Result<Arc<Self>, String> {
        let owned = crate::search::ProfileAuthority::capture(&profile).admit()?;
        Ok(Self::open_owned(
            profile, derived, identity, store, folders, &owned,
        ))
    }
    pub(crate) fn open_owned(
        _profile: PathBuf,
        derived: PathBuf,
        identity: String,
        store: Arc<DocumentStore>,
        folders: Arc<crate::library_folders::FolderIndex>,
        owned: &crate::search::SearchFactory,
    ) -> Arc<Self> {
        let authority = owned.authority();
        let profile = authority.profile().to_path_buf();
        let mut services = SERVICES
            .get_or_init(Default::default)
            .lock()
            .expect("preparation services");
        if let Some(service) = services.get(&profile).and_then(Weak::upgrade) {
            if service.same_epoch(&authority) {
                return service;
            }
        }
        let configuration = match crate::library_fs::read(profile.join("library-preparation.json"))
        {
            Ok(bytes) => serde_json::from_slice::<Configuration>(&bytes)
                .map_err(|_| "Library preparation settings are invalid".into())
                .and_then(|mut c| {
                    if c.enabled && c.model.is_none() {
                        Err("Library preparation settings are invalid".into())
                    } else {
                        c.language = normalize_language(&c.language)?;
                        Ok(c)
                    }
                }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Configuration::default()),
            Err(e) => Err(e.to_string()),
        };
        let root = derived.join("library-preparation-v1");
        remove_temporaries(&root);
        let mut pending = BTreeMap::new();
        let mut last_error = None;
        match fs::read_dir(root.join("pending")) {
            Ok(entries) => {
                for entry in entries {
                    match entry.and_then(|entry| {
                        let id = entry.file_name().to_string_lossy().into_owned();
                        if !crate::store::valid_id(&id) {
                            return Err(io::Error::other("Invalid preparation key"));
                        }
                        let bytes = fs::read(entry.path())?;
                        let p = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                        Ok((id, p))
                    }) {
                        Ok((id, p)) => {
                            pending.insert(id, p);
                        }
                        Err(e) => last_error = Some(e.to_string()),
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => last_error = Some(e.to_string()),
        }
        let service = Arc::new(Self {
            authority,
            profile: profile.clone(),
            root,
            identity,
            store,
            folders,
            state: Mutex::new(State {
                configuration,
                sequence: 0,
                discovering: true,
                running: false,
                cycle_active: false,
                eligible: None,
                completed_ids: Default::default(),
                eligible_ids: Default::default(),
                excluded: 0,
                pending,
                last_error,
                last_completion: None,
                started: false,
                folders: Default::default(),
            }),
            wake: tokio::sync::Notify::new(),
            settle: Mutex::new(if cfg!(test) {
                std::time::Duration::ZERO
            } else {
                SETTLE
            }),
            folder_jobs: Mutex::new(()),
            #[cfg(test)]
            folder_enrollment_checkpoint: Mutex::new(None),
        });
        services.insert(profile, Arc::downgrade(&service));
        service
    }
    pub(super) fn enroll(&self, id: &str, body: bool) -> Result<(), String> {
        let owned = self.admit()?;
        self.enroll_owned(id, body, &owned)
    }
    pub(super) fn enroll_owned(
        &self,
        id: &str,
        body: bool,
        owned: &crate::search::SearchFactory,
    ) -> Result<(), String> {
        if !self.same_epoch(&owned.authority()) {
            return Err("Preparation owner changed".into());
        }
        let mut state = self.state.lock().expect("preparation state");
        if !state
            .configuration
            .as_ref()
            .is_ok_and(|c| c.enabled && !c.paused)
        {
            return Ok(());
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let pending = Pending {
            token: crate::store::hex(&random),
            body: body || state.pending.get(id).is_some_and(|p| p.body),
            error: None,
            generation: state
                .configuration
                .as_ref()
                .map_err(Clone::clone)?
                .generation,
            prompt_version: DOCUMENT_PROMPT_VERSION,
            enrolled: Some(std::time::Instant::now()),
        };
        write_pending(&self.root, id, &pending)?;
        if body {
            state.completed_ids.remove(id);
        }
        state.pending.insert(id.into(), pending);
        state.sequence += 1;
        self.wake.notify_one();
        drop(state);
        #[cfg(test)]
        self.authority.observe("preparation-enrollment");
        Ok(())
    }
}

pub(crate) fn invalidate(path: &Path) -> io::Result<()> {
    let (document, body) = match path.file_name().and_then(|n| n.to_str()) {
        Some("document.html") => (path.parent(), true),
        Some("meta.json") => (path.parent(), false),
        _ if path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "documents") =>
        {
            (Some(path), true)
        }
        _ => return Ok(()),
    };
    let Some(document) = document else {
        return Ok(());
    };
    let Some(documents) = document
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "documents"))
    else {
        return Ok(());
    };
    let (Some(profile), Some(id)) = (
        documents.parent(),
        document.file_name().and_then(|n| n.to_str()),
    ) else {
        return Ok(());
    };
    if !crate::store::valid_id(id) {
        return Ok(());
    }
    let authority = crate::search::ProfileAuthority::capture(profile);
    let service = SERVICES
        .get_or_init(Default::default)
        .lock()
        .expect("preparation services")
        .get(authority.profile())
        .and_then(Weak::upgrade)
        .filter(|service| service.same_epoch(&authority));
    if let Some(service) = service {
        if let Err(error) = service.enroll(id, body) {
            let Ok(_owned) = service.admit() else {
                return Ok(());
            };
            let mut state = service.state.lock().expect("preparation state");
            state.discovering = true;
            state.last_error = Some(error);
            state.sequence += 1;
            service.wake.notify_one();
        }
    }
    Ok(())
}
