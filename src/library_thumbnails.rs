//! REQ-PAP-360 / DET-PAP-353: disposable first-page pixels, independent of source writes.
mod renderer;

/// A card picture of any standalone page, as the Library's cards are drawn
/// (424×600 PNG): the Store's Offer draws the exact published version it
/// sends (issue #1697, DET-PAP-422). Tests install a picture source because
/// the renderer helper exists only beside the bundled app.
pub(crate) async fn render_picture(html: &str) -> Result<Vec<u8>, String> {
    if let Some(source) = PICTURE_SOURCE.get() {
        return source(html);
    }
    renderer::render(html).await
}

type PictureSource = fn(&str) -> Result<Vec<u8>, String>;
static PICTURE_SOURCE: std::sync::OnceLock<PictureSource> = std::sync::OnceLock::new();

/// Replace the renderer for this process (tests only).
#[doc(hidden)]
pub fn install_picture_source(source: PictureSource) {
    let _ = PICTURE_SOURCE.set(source);
}
#[cfg(test)]
mod tests;
use crate::store::{DocumentMeta, DocumentStore, StoreError, VersionToken};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

// REQ-PAP-360 / DET-PAP-353: invalidate host-dependent pixels without touching
// authoritative source versions; discovery regenerates successful older records.
// On Windows the WebView2 renderer draws different pixels, so a stored macOS
// image is drawn again rather than reused (issue #1158).
#[cfg(not(windows))]
const RENDERER: &str = "wk-first-page-v2-light";
#[cfg(windows)]
const RENDERER: &str = "webview2-first-page-v1-light";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    identity: String,
    document_id: String,
    revision: String,
    render_key: String,
    renderer: String,
    source_modified: String,
    width: u32,
    height: u32,
    completed_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    token: String,
    error: Option<String>,
}
#[derive(Clone, Copy)]
struct RenderedSource<'a> {
    meta: &'a DocumentMeta,
    html: &'a str,
    revision: &'a str,
    key: &'a str,
}
struct State {
    pending: BTreeMap<String, Job>,
    discovering: bool,
    closed: bool,
    error: Option<String>,
}
pub struct LibraryThumbnails {
    profile: PathBuf,
    root: PathBuf,
    identity: String,
    store: Arc<DocumentStore>,
    state: Mutex<State>,
    worker: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    wake: Arc<tokio::sync::Notify>,
}

impl Drop for LibraryThumbnails {
    fn drop(&mut self) {
        if let Some(task) = self.worker.get_mut().take() {
            task.abort();
        }
    }
}
static SERVICES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<LibraryThumbnails>>>> = OnceLock::new();
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::identities::atomic_write_owner_only(path, bytes).map_err(|e| e.to_string())
}
fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
impl LibraryThumbnails {
    pub(crate) fn open(
        profile: PathBuf,
        derived: PathBuf,
        identity: String,
        store: Arc<DocumentStore>,
    ) -> Arc<Self> {
        let mut services = SERVICES
            .get_or_init(Default::default)
            .lock()
            .expect("thumbnail services");
        if let Some(service) = services
            .get(&profile)
            .and_then(Weak::upgrade)
            .filter(|service| !service.state.lock().expect("thumbnail state").closed)
        {
            return service;
        }
        let root = derived.join("library-thumbnails-v1");
        let mut pending = BTreeMap::new();
        let mut error = None;
        match std::fs::read_dir(root.join("pending")) {
            Ok(entries) => {
                for entry in entries {
                    match entry.map_err(|e| e.to_string()).and_then(|entry| {
                        let id = entry.file_name().to_string_lossy().into_owned();
                        if !crate::store::valid_id(&id) {
                            return Err("Invalid thumbnail key".into());
                        }
                        let job: Job = read(&entry.path())?.ok_or("Missing thumbnail job")?;
                        Ok((id, job))
                    }) {
                        Ok((id, mut job)) => {
                            // Issue #1307: a renderer that stopped before answering
                            // gets one new attempt per start; reported failures keep
                            // their explicit Retry boundary.
                            if job
                                .error
                                .as_deref()
                                .is_some_and(renderer::stopped_before_answering)
                            {
                                job.error = None;
                            }
                            pending.insert(id, job);
                        }
                        Err(e) => error = Some(e),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => error = Some(e.to_string()),
        }
        let service = Arc::new(Self {
            profile: profile.clone(),
            root,
            identity,
            store,
            state: Mutex::new(State {
                pending,
                discovering: true,
                closed: false,
                error,
            }),
            worker: tokio::sync::Mutex::new(None),
            wake: Arc::new(tokio::sync::Notify::new()),
        });
        services.insert(profile, Arc::downgrade(&service));
        service
    }
    fn record(&self, id: &str) -> Result<Option<Record>, String> {
        read(&self.root.join("records").join(id))
    }
    fn image_path(&self, id: &str, key: &str) -> PathBuf {
        self.root.join("images").join(format!("{id}-{key}.png"))
    }
    fn current(&self, meta: &DocumentMeta, record: &Record) -> bool {
        record.schema == 1
            && record.identity == self.identity
            && record.document_id == meta.id
            && record.source_modified == meta.modified
            && record.renderer == RENDERER
            && record.width == 424
            && record.height == 600
            && crate::document_store::model::is_digest(&record.revision)
            && crate::document_store::model::is_digest(&record.render_key)
    }
    pub(crate) fn metadata(&self, meta: &DocumentMeta) -> Value {
        let state = self.state.lock().expect("thumbnail state");
        if state.closed {
            return json!({"state":"missing","revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":null});
        }
        let record = self.record(&meta.id).ok().flatten();
        let job = state.pending.get(&meta.id);
        let ready = job.is_none()
            && record.as_ref().is_some_and(|r| {
                self.current(meta, r) && self.image_path(&meta.id, &r.render_key).is_file()
            });
        let error = job
            .and_then(|j| j.error.clone())
            .or_else(|| state.error.clone());
        let phase = if ready {
            "current"
        } else if error.is_some() {
            "failed"
        } else if job.is_some() {
            "pending"
        } else {
            "missing"
        };
        if ready {
            let r = record.unwrap();
            json!({"state":phase,"revision":r.revision,"render_key":r.render_key,"url":format!("/api/documents/{}/thumbnail/{}",meta.id,r.render_key),"width":r.width,"height":r.height,"error":null})
        } else {
            json!({"state":phase,"revision":null,"render_key":null,"url":null,"width":null,"height":null,"error":error})
        }
    }
    pub(crate) fn image(&self, id: &str, key: &str) -> Result<Vec<u8>, StoreError> {
        if !crate::document_store::model::is_digest(key) {
            return Err(StoreError::InvalidId);
        }
        let lock = self.store.lock_doc(id);
        let _held = lock
            .lock()
            .map_err(|e| StoreError::InvalidState(e.to_string()))?;
        let meta = self.store.read_meta(id)?;
        let projection = self.metadata(&meta);
        if projection["state"] != "current" || projection["render_key"] != key {
            return Err(StoreError::NotFound);
        }
        let bytes = std::fs::read(self.image_path(id, key)).map_err(StoreError::Io)?;
        renderer::validate_png(&bytes).map_err(StoreError::Corrupt)?;
        Ok(bytes)
    }
    fn enroll(&self, id: &str) -> Result<(), String> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
        let job = Job {
            token: crate::store::hex(&bytes),
            error: None,
        };
        let mut state = self.state.lock().expect("thumbnail state");
        if state.closed {
            return Err("Thumbnail owner is closed".into());
        }
        // Even an unwritable cache must hide old pixels before source bytes change.
        state.pending.insert(id.into(), job.clone());
        state.error = None;
        let result = atomic(
            &self.root.join("pending").join(id),
            &serde_json::to_vec(&job).map_err(|e| e.to_string())?,
        );
        if let Err(error) = &result {
            state.error = Some(error.clone());
            state.discovering = true;
        }
        self.wake.notify_one();
        result
    }
    pub(crate) fn retry(&self, id: &str) -> Result<Value, String> {
        let meta = self.store.read_meta(id).map_err(|e| e.to_string())?;
        self.enroll(id)?;
        Ok(self.metadata(&meta))
    }
    pub(crate) async fn start(self: &Arc<Self>) {
        let mut worker = self.worker.lock().await;
        if worker.is_some() || self.state.lock().expect("thumbnail state").closed {
            return;
        }
        *worker = Some(self.spawn_worker());
    }
    // REQ-PAP-173 / REQ-PAP-360 / DET-PAP-353: no cache writer survives
    // the profile's rename/removal. Keep the handle across await so cancellation
    // of the lifecycle caller cannot lose the next caller's join barrier.
    pub(crate) async fn stop(&self) {
        let mut worker = self.worker.lock().await;
        self.state.lock().expect("thumbnail state").closed = true;
        if let Some(task) = worker.as_mut() {
            task.abort();
            let _ = task.await;
        }
        worker.take();
    }
    pub(crate) async fn resume(self: &Arc<Self>) {
        let mut worker = self.worker.lock().await;
        debug_assert!(
            worker.is_none(),
            "resume follows the completed stop barrier"
        );
        {
            let mut state = self.state.lock().expect("thumbnail state");
            state.closed = false;
            state.discovering = true;
        }
        *worker = Some(self.spawn_worker());
    }
    fn spawn_worker(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(service) = weak.upgrade() else {
                    break;
                };
                if !service.profile.is_dir()
                    || service.state.lock().expect("thumbnail state").closed
                {
                    break;
                }
                if let Err(error) = service.step().await {
                    service.state.lock().expect("thumbnail state").error = Some(error);
                } else if service
                    .state
                    .lock()
                    .expect("thumbnail state")
                    .pending
                    .values()
                    .any(|job| job.error.is_none())
                {
                    // Successful queue work continues immediately; failures/idle remain paced.
                    tokio::task::yield_now().await;
                    continue;
                }
                let wake = service.wake.clone();
                drop(service);
                tokio::select! {_=wake.notified()=>(),_=tokio::time::sleep(std::time::Duration::from_secs(2))=>()}
            }
        })
    }
    fn discover(&self) -> Result<(), String> {
        let discovering = {
            let state = self.state.lock().expect("thumbnail state");
            state.discovering && !state.closed
        };
        if discovering {
            for meta in self.store.list().map_err(|e| e.to_string())? {
                let queued = self
                    .state
                    .lock()
                    .expect("thumbnail state")
                    .pending
                    .get(&meta.id)
                    .cloned();
                // REQ-PAP-360 / DET-PAP-353: old versions could read the HTML
                // before metadata publication. A listed, now-complete package
                // can recover that exact failure; real renderer/cache faults
                // retain their explicit Retry boundary.
                let creation_race = queued.as_ref().and_then(|job| job.error.as_deref())
                    == Some(format!("corrupt document state: document '{}' has a document.html but no meta.json", meta.id).as_str());
                if creation_race
                    || (queued.is_none()
                        && !self
                            .record(&meta.id)
                            .ok()
                            .flatten()
                            .as_ref()
                            .is_some_and(|r| {
                                self.current(&meta, r)
                                    && self.image_path(&meta.id, &r.render_key).is_file()
                            }))
                {
                    self.enroll(&meta.id)?;
                }
            }
            self.state.lock().expect("thumbnail state").discovering = false;
        }
        Ok(())
    }
    async fn step(self: &Arc<Self>) -> Result<(), String> {
        if self.state.lock().expect("thumbnail state").closed {
            return Ok(());
        }
        self.discover()?;
        let selected = self
            .state
            .lock()
            .expect("thumbnail state")
            .pending
            .iter()
            .find(|(_, j)| j.error.is_none())
            .map(|(id, job)| (id.clone(), job.clone()));
        let Some((id, job)) = selected else {
            return Ok(());
        };
        let snapshot = {
            let lock = self.store.lock_doc(&id);
            let _held = lock.lock().map_err(|e| e.to_string())?;
            match self.store.read(&id) {
                Ok(doc) => {
                    let html = self.store.standalone_html(&id).map_err(|e| e.to_string())?;
                    let revision = VersionToken::derive(&doc.meta, &doc.body_html).body;
                    let key = VersionToken::digest(
                        &json!([self.identity, id, RENDERER, html]).to_string(),
                    );
                    Some((doc.meta, html, revision, key))
                }
                Err(StoreError::NotFound) => None,
                Err(e) => return self.fail(&id, &job.token, e.to_string()),
            }
        };
        let Some((meta, html, revision, key)) = snapshot else {
            self.purge(&id)?;
            return Ok(());
        };
        if self.record(&id).ok().flatten().as_ref().is_some_and(|r| {
            r.identity == self.identity
                && r.document_id == id
                && r.renderer == RENDERER
                && r.render_key == key
                && self.image_path(&id, &key).is_file()
        }) {
            if let Ok(bytes) = std::fs::read(self.image_path(&id, &key)) {
                if renderer::validate_png(&bytes).is_ok() {
                    self.publish(
                        &id,
                        &job.token,
                        RenderedSource {
                            meta: &meta,
                            html: &html,
                            revision: &revision,
                            key: &key,
                        },
                        &bytes,
                    )?;
                    return Ok(());
                }
            }
        }
        match renderer::render(&html).await {
            Ok(bytes) => {
                self.publish(
                    &id,
                    &job.token,
                    RenderedSource {
                        meta: &meta,
                        html: &html,
                        revision: &revision,
                        key: &key,
                    },
                    &bytes,
                )?;
            }
            Err(error) => self.fail(&id, &job.token, error)?,
        }
        Ok(())
    }
    fn fail(&self, id: &str, token: &str, error: String) -> Result<(), String> {
        let mut state = self.state.lock().expect("thumbnail state");
        if state.closed {
            return Ok(());
        }
        if let Some(job) = state.pending.get_mut(id).filter(|j| j.token == token) {
            job.error = Some(error);
            atomic(
                &self.root.join("pending").join(id),
                &serde_json::to_vec(job).map_err(|e| e.to_string())?,
            )?;
        }
        Ok(())
    }
    fn publish(
        &self,
        id: &str,
        token: &str,
        source: RenderedSource<'_>,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let RenderedSource {
            meta,
            html,
            revision,
            key,
        } = source;
        renderer::validate_png(bytes)?;
        let lock = self.store.lock_doc(id);
        let _held = lock.lock().map_err(|e| e.to_string())?;
        let document = match self.store.read(id) {
            Ok(document) => document,
            Err(StoreError::NotFound) => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        let current = &document.meta;
        if !self.profile.is_dir()
            || *current != *meta
            || VersionToken::derive(current, &document.body_html).body != revision
            || self.store.standalone_html(id).map_err(|e| e.to_string())? != html
            || key != VersionToken::digest(&json!([self.identity, id, RENDERER, html]).to_string())
        {
            return Ok(false);
        }
        let mut state = self.state.lock().expect("thumbnail state");
        if state.closed || !state.pending.get(id).is_some_and(|j| j.token == token) {
            return Ok(false);
        }
        let record = Record {
            schema: 1,
            identity: self.identity.clone(),
            document_id: id.into(),
            revision: revision.into(),
            render_key: key.into(),
            renderer: RENDERER.into(),
            source_modified: meta.modified.clone(),
            width: 424,
            height: 600,
            completed_at: crate::store::now_rfc3339(),
        };
        atomic(&self.image_path(id, key), bytes)?;
        atomic(
            &self.root.join("records").join(id),
            &serde_json::to_vec(&record).map_err(|e| e.to_string())?,
        )?;
        remove(&self.root.join("pending").join(id))?;
        state.pending.remove(id);
        state.error = None;
        // Obsolete owned blobs are rebuildable and never exposed by the API.
        if let Ok(entries) = std::fs::read_dir(self.root.join("images")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&format!("{id}-")) && entry.path() != self.image_path(id, key) {
                    let _ = remove(&entry.path());
                }
            }
        }
        Ok(true)
    }
    fn purge(&self, id: &str) -> Result<(), String> {
        let mut state = self.state.lock().expect("thumbnail state");
        if state.closed {
            return Ok(());
        }
        remove(&self.root.join("records").join(id))?;
        remove(&self.root.join("pending").join(id))?;
        if let Ok(entries) = std::fs::read_dir(self.root.join("images")) {
            for entry in entries.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{id}-"))
                {
                    remove(&entry.path())?;
                }
            }
        }
        state.pending.remove(id);
        Ok(())
    }
}
pub(crate) fn invalidate(path: &Path) {
    let document = match path.file_name().and_then(|n| n.to_str()) {
        Some("document.html" | "meta.json") => path.parent(),
        _ if path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "documents") =>
        {
            Some(path)
        }
        _ => None,
    };
    let Some(document) = document else {
        return;
    };
    let Some(documents) = document
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "documents"))
    else {
        return;
    };
    let (Some(profile), Some(id)) = (
        documents.parent(),
        document.file_name().and_then(|n| n.to_str()),
    ) else {
        return;
    };
    if !crate::store::valid_id(id) {
        return;
    }
    let service = SERVICES
        .get_or_init(Default::default)
        .lock()
        .expect("thumbnail services")
        .get(profile)
        .and_then(Weak::upgrade);
    if let Some(service) = service {
        let _ = service.enroll(id);
    }
}
