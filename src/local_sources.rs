//! Chat-scoped local directory capabilities and partial reads
//! (REQ-PAP-083, DET-PAP-053).

use crate::library_fs::{self as fs, File};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

use crate::store::{now_rfc3339, valid_id};

pub use crate::native_paths::{ChosenItem, ChosenKind};
pub use crate::sources::access::{
    FileReadRange, SearchDisclosure, SourceAccessDisclosure, ToolAccessResult,
};
use crate::sources::catalogue::LIBRARY_PREFIX;
pub use crate::sources::catalogue::{ChatSource, ChatSources};
use crate::sources::consent::SymlinkApproval;
pub use crate::sources::consent::{
    FolderSelectionDecision, FolderSelectionPrompt, SourceError, SourceSelectionItem,
    SourceSelectionPrompt, SymlinkConsentDecision, SymlinkConsentPrompt, SymlinkEncounter,
};
pub use crate::sources::managed_files::sniff_image_mime;
use crate::sources::managed_files::{
    hex_digest, mime_from_path, read_bytes, read_lines, safe_display_name,
};

mod clone_sources;
mod context_state;
mod folder_recovery;
mod library_folders;
mod portable;
pub mod reference_graph;
pub(crate) use context_state::content_source_dir;

pub const MAX_READ_BYTES: usize = 256 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 500;
const FOLDER_SELECTION_TTL: Duration = Duration::from_secs(5 * 60);

struct PendingConsent {
    document_id: String,
    approval: SymlinkApproval,
    sender: oneshot::Sender<SymlinkConsentDecision>,
}

struct PendingFolderSelection {
    replacement: Option<(String, String)>,
    document_id: String,
    /// Issue #1424: every canonical item one decision attaches together.
    items: Vec<ChosenItem>,
    created_at: Instant,
}

struct PendingDownloadDestination {
    document_id: String,
    path: PathBuf,
    #[allow(dead_code)]
    publication: Option<(u64, u64)>,
    created_at: Instant,
}

/// What a just-completed download wrote, held only long enough for the user to
/// answer the offer (REQ-PAP-125, DET-PAP-098). Arming reads the destination
/// back from here, so no filesystem path ever crosses the browser boundary.
struct PendingExportOffer {
    document_id: String,
    directory: PathBuf,
    file: String,
    hash: String,
    version: u64,
    created_at: Instant,
}

/// The folder and file a completed download offers to keep up to date.
#[derive(Debug, Clone)]
pub struct ExportOffer {
    pub offer_id: String,
    pub directory: String,
    pub file: String,
    pub hash: String,
    pub version: u64,
}

pub struct LocalSourceStore {
    reference_ledger: Option<std::sync::Arc<crate::ledger::Ledger>>,
    /// Issue #1434: the identity's own library folder index (SYS-PAP-082).
    library_folders: Option<std::sync::Arc<crate::library_folders::FolderIndex>>,
    documents_root: PathBuf,
    uploads: crate::model_uploads::ModelUploadStore,
    website_browser: crate::website_browser::WebsiteBrowserStore,
    illustrations: crate::illustrations::consent::IllustrationConsentStore,
    mutation_lock: Mutex<()>,
    once_approvals: Mutex<HashSet<(String, SymlinkApproval)>>,
    pending_consents: Mutex<HashMap<String, PendingConsent>>,
    pending_folder_selections: Mutex<HashMap<String, PendingFolderSelection>>,
    pending_download_destinations: Mutex<HashMap<String, PendingDownloadDestination>>,
    pending_export_offers: Mutex<HashMap<String, PendingExportOffer>>,
}

impl LocalSourceStore {
    pub fn new(documents_root: PathBuf) -> Self {
        Self {
            reference_ledger: None,
            library_folders: None,
            uploads: crate::model_uploads::ModelUploadStore::new(documents_root.clone()),
            website_browser: crate::website_browser::WebsiteBrowserStore::new(
                documents_root.clone(),
            ),
            illustrations: crate::illustrations::consent::IllustrationConsentStore::new(),
            documents_root,
            mutation_lock: Mutex::new(()),
            once_approvals: Mutex::new(HashSet::new()),
            pending_consents: Mutex::new(HashMap::new()),
            pending_folder_selections: Mutex::new(HashMap::new()),
            pending_download_destinations: Mutex::new(HashMap::new()),
            pending_export_offers: Mutex::new(HashMap::new()),
        }
    }

    pub fn uploads(&self) -> &crate::model_uploads::ModelUploadStore {
        &self.uploads
    }

    pub fn website_browser(&self) -> &crate::website_browser::WebsiteBrowserStore {
        &self.website_browser
    }

    pub fn illustrations(&self) -> &crate::illustrations::consent::IllustrationConsentStore {
        &self.illustrations
    }

    /// REQ-PAP-094: an OS-selected directory becomes a short-lived opaque
    /// capability. The browser never posts an arbitrary filesystem path.
    pub fn begin_download_destination(
        &self,
        document_id: &str,
        directory: &Path,
    ) -> Result<FolderSelectionPrompt, SourceError> {
        self.begin_download_destination_for_publication(document_id, directory, None)
    }

    pub fn begin_download_destination_for_publication(
        &self,
        document_id: &str,
        directory: &Path,
        publication: Option<(u64, u64)>,
    ) -> Result<FolderSelectionPrompt, SourceError> {
        self.document_dir(document_id)?;
        let canonical = directory.canonicalize().map_err(SourceError::Io)?;
        if !canonical.is_dir() {
            return Err(SourceError::InvalidPath(format!(
                "'{}' is not a directory",
                directory.display()
            )));
        }
        let request_id = random_id();
        let display = canonical.to_string_lossy().to_string();
        let prompt = FolderSelectionPrompt {
            request_id: request_id.clone(),
            name: canonical
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&display)
                .to_string(),
            path: display,
            // A download destination is written to, never searched, so there is
            // nothing here for a size to warn about.
            measured: crate::local_search::FolderMeasurement::default(),
        };
        let now = Instant::now();
        let mut pending = self
            .pending_download_destinations
            .lock()
            .expect("pending download destination lock poisoned");
        pending.retain(|_, destination| {
            now.duration_since(destination.created_at) < FOLDER_SELECTION_TTL
        });
        pending.insert(
            request_id,
            PendingDownloadDestination {
                document_id: document_id.to_string(),
                path: canonical,
                publication,
                created_at: now,
            },
        );
        Ok(prompt)
    }

    pub fn take_download_destination(
        &self,
        document_id: &str,
        request_id: &str,
    ) -> Result<PathBuf, SourceError> {
        Ok(self
            .take_download_destination_with_publication(document_id, request_id)?
            .0)
    }

    pub fn take_download_destination_with_publication(
        &self,
        document_id: &str,
        request_id: &str,
    ) -> Result<(PathBuf, Option<(u64, u64)>), SourceError> {
        self.document_dir(document_id)?;
        let now = Instant::now();
        let destination = {
            let mut pending = self
                .pending_download_destinations
                .lock()
                .expect("pending download destination lock poisoned");
            pending.retain(|_, destination| {
                now.duration_since(destination.created_at) < FOLDER_SELECTION_TTL
            });
            pending
                .remove(request_id)
                .ok_or(SourceError::DownloadDestinationNotFound)?
        };
        if destination.document_id != document_id {
            return Err(SourceError::DownloadDestinationNotFound);
        }
        let canonical = destination.path.canonicalize().map_err(SourceError::Io)?;
        if canonical != destination.path || !canonical.is_dir() {
            return Err(SourceError::InvalidPath(
                "download destination changed after selection".into(),
            ));
        }
        Ok((canonical, destination.publication))
    }

    /// REQ-PAP-125: a completed download becomes a short-lived opaque offer.
    /// Arming consumes it and reads the destination back from what Papyrus
    /// itself just wrote — the browser never posts a filesystem path.
    pub fn begin_export_offer(
        &self,
        document_id: &str,
        directory: &Path,
        file: &str,
        hash: &str,
        version: u64,
    ) -> Result<ExportOffer, SourceError> {
        self.document_dir(document_id)?;
        let canonical = directory.canonicalize().map_err(SourceError::Io)?;
        if !canonical.is_dir() {
            return Err(SourceError::InvalidPath(format!(
                "'{}' is not a directory",
                directory.display()
            )));
        }
        let offer_id = random_id();
        let offer = ExportOffer {
            offer_id: offer_id.clone(),
            directory: canonical.to_string_lossy().to_string(),
            file: file.to_string(),
            hash: hash.to_string(),
            version,
        };
        let now = Instant::now();
        let mut pending = self
            .pending_export_offers
            .lock()
            .expect("pending export offer lock poisoned");
        pending.retain(|_, offer| now.duration_since(offer.created_at) < FOLDER_SELECTION_TTL);
        pending.insert(
            offer_id,
            PendingExportOffer {
                document_id: document_id.to_string(),
                directory: canonical,
                file: file.to_string(),
                hash: hash.to_string(),
                version,
                created_at: now,
            },
        );
        Ok(offer)
    }

    pub fn take_export_offer(
        &self,
        document_id: &str,
        offer_id: &str,
    ) -> Result<ExportOffer, SourceError> {
        self.document_dir(document_id)?;
        let now = Instant::now();
        let offer = {
            let mut pending = self
                .pending_export_offers
                .lock()
                .expect("pending export offer lock poisoned");
            pending.retain(|_, offer| now.duration_since(offer.created_at) < FOLDER_SELECTION_TTL);
            pending
                .remove(offer_id)
                .ok_or(SourceError::ExportOfferNotFound)?
        };
        if offer.document_id != document_id {
            return Err(SourceError::ExportOfferNotFound);
        }
        let canonical = offer.directory.canonicalize().map_err(SourceError::Io)?;
        if canonical != offer.directory || !canonical.is_dir() {
            return Err(SourceError::InvalidPath(
                "the chosen folder changed after the download".into(),
            ));
        }
        Ok(ExportOffer {
            offer_id: offer_id.to_string(),
            directory: canonical.to_string_lossy().to_string(),
            file: offer.file,
            hash: offer.hash,
            version: offer.version,
        })
    }

    fn document_dir(&self, document_id: &str) -> Result<PathBuf, SourceError> {
        if !valid_id(document_id) {
            return Err(SourceError::InvalidDocument);
        }
        content_source_dir(&self.documents_root, document_id).ok_or(SourceError::DocumentNotFound)
    }

    fn sources_path(&self, document_id: &str) -> Result<PathBuf, SourceError> {
        Ok(self.document_dir(document_id)?.join("sources.json"))
    }

    fn managed_root(&self, document_id: &str) -> Result<PathBuf, SourceError> {
        Ok(self.document_dir(document_id)?.join("managed-sources"))
    }

    fn managed_content_path(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<PathBuf, SourceError> {
        if !valid_id(source_id) {
            return Err(SourceError::SourceNotFound);
        }
        Ok(self
            .managed_root(document_id)?
            .join(source_id)
            .join("content"))
    }

    fn access_path(&self, document_id: &str) -> Result<PathBuf, SourceError> {
        Ok(self.document_dir(document_id)?.join("source-access.json"))
    }

    fn approvals_path(&self, document_id: &str) -> Result<PathBuf, SourceError> {
        Ok(self
            .document_dir(document_id)?
            .join("source-symlink-consents.json"))
    }

    fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, SourceError> {
        if !path.exists() {
            return Ok(T::default());
        }
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|error| SourceError::Corrupt(format!("corrupt {}: {error}", path.display())))
    }

    fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), SourceError> {
        let raw = serde_json::to_string_pretty(value)
            .map_err(|error| SourceError::Corrupt(format!("cannot serialize state: {error}")))?;
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, raw)?;
        fs::rename(temporary, path)?;
        Ok(())
    }

    pub fn list(&self, document_id: &str) -> Result<ChatSources, SourceError> {
        let mut state = Self::read_json(&self.sources_path(document_id)?)?;
        self.project_folder_overrides(document_id, &mut state)?;
        Ok(state)
    }

    /// The chat's sources with every reference named by its **live** title
    /// (REQ-PAP-153), for the surfaces a person or a model reads: the source
    /// list and the turn's prompt.
    ///
    /// A read-time refresh, never written back — the stored title is display
    /// only, so renaming the referenced document must show through without
    /// disturbing the reference, and a document that has gone keeps the name it
    /// was attached under so its refusal still names something recognisable.
    pub fn list_labelled(&self, document_id: &str) -> Result<ChatSources, SourceError> {
        let mut state = self.list(document_id)?;
        for source in &mut state.sources {
            if source.is_document() {
                source.name = self.reference_label(source);
            }
            if source.is_library_folder() {
                // Issue #1434: the live name, and a deleted folder shown as
                // unavailable rather than as an empty one.
                let (name, exists) = self.library_folder_label(source);
                source.name = name;
                source.available = Some(exists);
                source.unavailable_reason = (!exists).then(|| "library_folder_missing".into());
            }
            source.refresh_availability();
        }
        Ok(state)
    }

    /// REQ-PAP-204 / DET-PAP-184: resolve only the already-authorized stored
    /// folder. The browser supplies opaque ids, never a filesystem path.
    pub fn reveal_folder_path(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<PathBuf, SourceError> {
        let state = self.list(document_id)?;
        let source = state
            .sources
            .iter()
            .find(|source| source.id == source_id)
            .ok_or(SourceError::SourceNotFound)?;
        if !source.is_on_disk() {
            return Err(SourceError::InvalidPath(
                "only an attached folder or file can be revealed in Finder".into(),
            ));
        }
        let path = PathBuf::from(&source.path);
        let metadata = fs::symlink_metadata(&path).map_err(|_| {
            SourceError::InvalidPath("the attached folder is no longer available".into())
        })?;
        if metadata.file_type().is_symlink() || metadata.is_dir() != source.is_folder() {
            return Err(SourceError::InvalidPath(
                "the attached folder is no longer available".into(),
            ));
        }
        Ok(path)
    }

    pub fn add(&self, document_id: &str, directory: &Path) -> Result<ChatSources, SourceError> {
        self.add_items(
            document_id,
            &[ChosenItem {
                path: directory.to_path_buf(),
                kind: ChosenKind::Directory,
            }],
        )
    }

    /// Issue #1424 / REQ-PAP-083: attach every approved folder and file in one
    /// write, or none of them. An item already attached is left as it is.
    pub fn add_items(
        &self,
        document_id: &str,
        items: &[ChosenItem],
    ) -> Result<ChatSources, SourceError> {
        let mut canonical = Vec::with_capacity(items.len());
        for item in items {
            canonical.push((item.kind, canonical_item(item)?));
        }
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        let attached = self.list(document_id)?;
        let mut added = false;
        for (kind, item) in canonical {
            let display = item.to_string_lossy().to_string();
            let present = |source: &ChatSource| {
                source.path == display
                    && match kind {
                        ChosenKind::Directory => source.is_folder(),
                        ChosenKind::File => source.is_disk_file(),
                    }
            };
            if attached.sources.iter().any(present) || state.sources.iter().any(present) {
                continue;
            }
            let name = item
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&display)
                .to_string();
            state.sources.push(match kind {
                ChosenKind::Directory => ChatSource::folder(random_id(), name, display),
                ChosenKind::File => ChatSource::disk_file(random_id(), name, display),
            });
            added = true;
        }
        if added {
            state.generation = state.generation.saturating_add(1);
            Self::write_json(&path, &state)?;
        }
        Ok(state)
    }

    /// REQ-PAP-153 / DET-PAP-134: attach another document of **this identity's**
    /// library to a chat.
    ///
    /// The referenced document is read once here — to refuse a missing or
    /// archived one before the reference exists, and to capture a title to show.
    /// Nothing of its content is captured: DD-097 resolves at every access, so a
    /// reference holds an id and a display name and nothing else.
    pub fn reference_document(
        &self,
        document_id: &str,
        referenced_id: &str,
    ) -> Result<ChatSources, SourceError> {
        if document_id == referenced_id {
            return Err(SourceError::ReferenceSelf);
        }
        let (meta, _) = self.referenced_package(referenced_id)?;
        if meta.archived {
            return Err(SourceError::ReferenceArchived);
        }
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        let key = format!("{LIBRARY_PREFIX}{referenced_id}");
        let already = state.sources.iter().any(|source| source.path == key);
        if !already {
            state.generation = state.generation.saturating_add(1);
            state.sources.push(ChatSource::document(
                random_id(),
                safe_display_name(&meta.title, "document"),
                key.clone(),
            ));
        }
        // The incoming file is written first. If it fails, a new catalogue
        // row is not saved, so the graph cannot miss a reference the user kept.
        if let Some(source) = state.sources.iter().find(|source| source.path == key) {
            self.remember_reference_identity(document_id, source)?;
        }
        self.record_incoming(document_id, referenced_id)?;
        if !already {
            Self::write_json(&path, &state)?;
        }
        Ok(state)
    }

    /// The referenced document's stored metadata and body, read from the root
    /// this store was constructed with.
    ///
    /// That root **is** the active identity's `documents` directory, and it is
    /// the only root this type holds, so a reference cannot resolve into another
    /// identity's library by construction rather than by a check some later code
    /// path could omit (SYS-PAP-082).
    fn referenced_package(
        &self,
        referenced_id: &str,
    ) -> Result<(crate::store::DocumentMeta, String), SourceError> {
        crate::store::read_document_at(&self.documents_root, referenced_id).map_err(|error| {
            match error {
                crate::store::StoreError::NotFound | crate::store::StoreError::InvalidId => {
                    SourceError::ReferenceMissing
                }
                crate::store::StoreError::Io(error)
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    SourceError::ReferenceMissing
                }
                other => SourceError::ReferenceUnreadable(other.to_string()),
            }
        })
    }

    /// A referenced document as a read or a search sees it right now: its live
    /// title and its text (DD-097, DD-098). Resolved afresh at every access —
    /// an edit made in the document's own window is visible on the next read,
    /// and a document that has gone refuses rather than answering from a copy.
    pub(crate) fn referenced_text(
        &self,
        source: &ChatSource,
    ) -> Result<(String, String), SourceError> {
        let referenced_id = source
            .referenced_document()
            .ok_or(SourceError::SourceNotFound)?;
        let (meta, body) = self.referenced_package(referenced_id)?;
        if meta.archived {
            return Err(SourceError::ReferenceArchived);
        }
        Ok((meta.title, crate::document_text::body_text(&body)))
    }

    /// The referenced document's live title, for the disclosure row and the
    /// prompt — falling back to the title captured at attach time when the
    /// document can no longer be read, so a refusal still names something the
    /// reader recognises.
    fn reference_label(&self, source: &ChatSource) -> String {
        source
            .referenced_document()
            .and_then(|id| crate::store::read_document_metadata_at(&self.documents_root, id).ok())
            .map(|meta| meta.title)
            .unwrap_or_else(|| source.name.clone())
    }

    pub fn remove(&self, document_id: &str, source_id: &str) -> Result<ChatSources, SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        let before = state.sources.len();
        let removed = state
            .sources
            .iter()
            .find(|source| source.id == source_id)
            .cloned();
        state.sources.retain(|source| source.id != source_id);
        if state.sources.len() == before {
            return Err(SourceError::SourceNotFound);
        }
        state.generation = state.generation.saturating_add(1);
        Self::write_json(&path, &state)?;
        if let Some(target) = removed
            .as_ref()
            .and_then(|source| source.referenced_document())
        {
            self.forget_incoming(document_id, target)?;
        }
        self.remove_approvals(document_id, Some(source_id))?;
        self.uploads.revoke_document(document_id);
        if removed.is_some_and(|source| source.is_managed_file()) {
            let managed = self.managed_root(document_id)?.join(source_id);
            match fs::remove_dir_all(managed) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(SourceError::Io(error)),
            }
        }
        Ok(state)
    }

    pub fn clear(&self, document_id: &str) -> Result<ChatSources, SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        if !state.sources.is_empty() {
            let referenced = state
                .sources
                .iter()
                .filter_map(|source| source.referenced_document().map(str::to_string))
                .collect::<Vec<_>>();
            state.sources.clear();
            state.generation = state.generation.saturating_add(1);
            Self::write_json(&path, &state)?;
            for target in referenced {
                self.forget_incoming(document_id, &target)?;
            }
            self.remove_approvals(document_id, None)?;
            self.uploads.revoke_document(document_id);
            let managed = self.managed_root(document_id)?;
            match fs::remove_dir_all(managed) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(SourceError::Io(error)),
            }
        }
        Ok(state)
    }

    /// REQ-PAP-086 / DET-PAP-056: exact managed bytes are promoted before
    /// their metadata becomes authoritative. Names are display-only and never
    /// participate in storage-path construction.
    pub fn ingest_managed_bytes(
        &self,
        document_id: &str,
        display_name: &str,
        mime_type: Option<&str>,
        kind: &str,
        bytes: &[u8],
    ) -> Result<ChatSources, SourceError> {
        self.ingest_managed_bytes_with_key(document_id, display_name, mime_type, kind, None, bytes)
            .map(|(state, _)| state)
    }

    /// REQ-PAP-086 / REQ-PAP-448 (issue #2414): idempotent managed-byte ingestion
    /// returning both the updated source list and the stored (or existing) source.
    pub fn ingest_managed_bytes_with_key(
        &self,
        document_id: &str,
        display_name: &str,
        mime_type: Option<&str>,
        kind: &str,
        ingestion_key: Option<&str>,
        bytes: &[u8],
    ) -> Result<(ChatSources, ChatSource), SourceError> {
        self.document_dir(document_id)?;
        if bytes.is_empty() {
            return Err(SourceError::InvalidPath("managed file is empty".into()));
        }
        if !matches!(kind, "file" | "image") {
            return Err(SourceError::InvalidPath(
                "invalid managed source kind".into(),
            ));
        }
        if let Some(key) = ingestion_key {
            let _guard = self
                .mutation_lock
                .lock()
                .expect("source mutation lock poisoned");
            let path = self.sources_path(document_id)?;
            let state: ChatSources = Self::read_json(&path)?;
            if let Some(existing) = state
                .sources
                .iter()
                .find(|s| s.ingestion_key.as_deref() == Some(key))
                .cloned()
            {
                return Ok((state, existing));
            }
        }
        let source_id = random_id();
        let root = self.managed_root(document_id)?;
        fs::create_dir_all(&root)?;
        let incoming = root.join(format!(".{source_id}.incoming"));
        let final_dir = root.join(&source_id);
        let final_path = final_dir.join("content");
        let result = (|| {
            let mut incoming_file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&incoming)?;
            use std::io::Write;
            incoming_file.write_all(bytes)?;
            incoming_file.sync_all()?;
            drop(incoming_file);
            fs::create_dir(&final_dir)?;
            fs::rename(&incoming, &final_path)?;

            let _guard = self
                .mutation_lock
                .lock()
                .expect("source mutation lock poisoned");
            let path = self.sources_path(document_id)?;
            let mut state: ChatSources = Self::read_json(&path)?;
            if let Some(key) = ingestion_key {
                if let Some(existing) = state
                    .sources
                    .iter()
                    .find(|s| s.ingestion_key.as_deref() == Some(key))
                    .cloned()
                {
                    let _ = fs::remove_dir_all(&final_dir);
                    return Ok((state, existing));
                }
            }
            let entry = ChatSource {
                id: source_id.clone(),
                name: safe_display_name(display_name, kind),
                path: format!("document://managed/{source_id}"),
                in_context: true,
                kind: kind.to_string(),
                mime_type: mime_type.map(str::to_string),
                size: Some(bytes.len() as u64),
                digest: Some(hex_digest(bytes)),
                origin: Some(
                    if ingestion_key.is_some() {
                        "companion"
                    } else if kind == "image" {
                        "clipboard"
                    } else {
                        "drop"
                    }
                    .into(),
                ),
                ingestion_key: ingestion_key.map(str::to_string),
                available: None,
                unavailable_reason: None,
            };
            state.generation = state.generation.saturating_add(1);
            state.sources.push(entry.clone());
            Self::write_json(&path, &state)?;
            Ok((state, entry))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&incoming);
            let _ = fs::remove_dir_all(&final_dir);
        }
        result
    }

    /// Streaming counterpart used by the authenticated HTTP boundary. Only a
    /// small signature prefix is retained in memory; interrupted bodies are
    /// removed before metadata can become authoritative.
    pub async fn ingest_managed_body(
        &self,
        document_id: &str,
        display_name: &str,
        mime_type: Option<&str>,
        kind: &str,
        ingestion_key: Option<&str>,
        body: axum::body::Body,
    ) -> Result<ChatSources, SourceError> {
        self.document_dir(document_id)?;
        if !matches!(kind, "file" | "image") {
            return Err(SourceError::InvalidPath(
                "invalid managed source kind".into(),
            ));
        }
        if let Some(key) = ingestion_key {
            let state = self.list(document_id)?;
            if state
                .sources
                .iter()
                .any(|source| source.ingestion_key.as_deref() == Some(key))
            {
                return Ok(state);
            }
        }
        let source_id = random_id();
        let root = self.managed_root(document_id)?;
        fs::create_dir_all(&root)?;
        let incoming = root.join(format!(".{source_id}.incoming"));
        let final_dir = root.join(&source_id);
        let final_path = final_dir.join("content");
        let result = async {
            crate::library_fs::record(&incoming)?;
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&incoming)
                .await?;
            let mut stream = body.into_data_stream();
            let mut digest = Sha256::new();
            let mut size = 0_u64;
            let mut signature = Vec::with_capacity(16);
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|error| {
                    SourceError::Corrupt(format!("attachment stream stopped: {error}"))
                })?;
                if signature.len() < 16 {
                    let take = (16 - signature.len()).min(chunk.len());
                    signature.extend_from_slice(&chunk[..take]);
                }
                size = size
                    .checked_add(chunk.len() as u64)
                    .ok_or_else(|| SourceError::InvalidPath("managed file is too large".into()))?;
                digest.update(&chunk);
                file.write_all(&chunk).await?;
            }
            if size == 0 {
                return Err(SourceError::InvalidPath("managed file is empty".into()));
            }
            if kind == "image" {
                let declared = mime_type.ok_or_else(|| {
                    SourceError::InvalidPath("pasted image is missing its media type".into())
                })?;
                let detected = sniff_image_mime(&signature).ok_or_else(|| {
                    SourceError::InvalidPath(
                        "clipboard image bytes are unreadable or unsupported".into(),
                    )
                })?;
                if declared != detected {
                    return Err(SourceError::InvalidPath(format!(
                        "clipboard image bytes are {detected}, not {declared}"
                    )));
                }
            }
            file.sync_all().await?;
            drop(file);
            fs::create_dir(&final_dir)?;
            fs::rename(&incoming, &final_path)?;

            let _guard = self
                .mutation_lock
                .lock()
                .expect("source mutation lock poisoned");
            let path = self.sources_path(document_id)?;
            let mut state: ChatSources = Self::read_json(&path)?;
            if ingestion_key.is_some_and(|key| {
                state
                    .sources
                    .iter()
                    .any(|source| source.ingestion_key.as_deref() == Some(key))
            }) {
                fs::remove_dir_all(&final_dir)?;
                return Ok(state);
            }
            state.generation = state.generation.saturating_add(1);
            state.sources.push(ChatSource {
                id: source_id.clone(),
                name: safe_display_name(display_name, kind),
                path: format!("document://managed/{source_id}"),
                in_context: true,
                kind: kind.to_string(),
                mime_type: mime_type.map(str::to_string),
                size: Some(size),
                digest: Some(
                    digest
                        .finalize()
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect(),
                ),
                origin: Some(if kind == "image" { "clipboard" } else { "drop" }.into()),
                ingestion_key: ingestion_key.map(str::to_string),
                available: None,
                unavailable_reason: None,
            });
            Self::write_json(&path, &state)?;
            Ok(state)
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(&incoming);
            let _ = fs::remove_dir_all(&final_dir);
        }
        result
    }

    pub fn managed_content(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<(ChatSource, Vec<u8>), SourceError> {
        let (_, source) = self.snapshot_source(document_id, source_id)?;
        if !source.is_managed_file() {
            return Err(SourceError::SourceNotFound);
        }
        let bytes = read_bounded_file(
            open_regular_nofollow(&self.managed_content_path(document_id, source_id)?)?,
            MAX_SOURCE_FILE_BYTES,
        )?;
        let digest = hex_digest(&bytes);
        if source.size != Some(bytes.len() as u64)
            || source.digest.as_deref() != Some(digest.as_str())
        {
            return Err(SourceError::Corrupt(
                "managed source bytes do not match their metadata".into(),
            ));
        }
        Ok((source, bytes))
    }

    pub fn disclosures(
        &self,
        document_id: &str,
    ) -> Result<Vec<SourceAccessDisclosure>, SourceError> {
        Self::read_json(&self.access_path(document_id)?)
    }

    /// Record a refusal decided before the capability layer was reached — a
    /// malformed argument, say. Takes the `SourceError` rather than a string so
    /// the code travels with the text and cannot be omitted at a call site.
    pub fn record_refusal(
        &self,
        document_id: &str,
        operation: &str,
        path: &str,
        requested: Option<String>,
        error: &SourceError,
    ) -> SourceAccessDisclosure {
        let disclosure = SourceAccessDisclosure {
            id: random_id(),
            timestamp: now_rfc3339(),
            operation: operation.to_string(),
            path: path.to_string(),
            status: "refused".into(),
            requested,
            actual: None,
            detail: Some(error.to_string()),
            detail_code: Some(error.code().to_string()),
            search: None,
        };
        self.append_disclosure(document_id, disclosure.clone())
            .unwrap_or(disclosure)
    }

    fn append_disclosure(
        &self,
        document_id: &str,
        disclosure: SourceAccessDisclosure,
    ) -> Result<SourceAccessDisclosure, SourceError> {
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.access_path(document_id)?;
        let mut disclosures: Vec<SourceAccessDisclosure> = Self::read_json(&path)?;
        disclosures.push(disclosure.clone());
        Self::write_json(&path, &disclosures)?;
        Ok(disclosure)
    }

    pub(crate) fn ensure_generation(
        &self,
        document_id: &str,
        generation: u64,
    ) -> Result<(), SourceError> {
        if self.list(document_id)?.generation == generation {
            Ok(())
        } else {
            Err(SourceError::Revoked)
        }
    }

    fn remove_approvals(
        &self,
        document_id: &str,
        source_id: Option<&str>,
    ) -> Result<(), SourceError> {
        let path = self.approvals_path(document_id)?;
        let mut approvals: Vec<SymlinkApproval> = Self::read_json(&path)?;
        approvals.retain(|approval| source_id.is_some_and(|id| approval.source_id != id));
        Self::write_json(&path, &approvals)?;
        self.once_approvals
            .lock()
            .expect("once approval lock poisoned")
            .retain(|(doc, approval)| {
                doc != document_id || source_id.is_some_and(|id| approval.source_id != id)
            });
        Ok(())
    }

    fn is_approved(
        &self,
        document_id: &str,
        approval: &SymlinkApproval,
    ) -> Result<bool, SourceError> {
        if self
            .once_approvals
            .lock()
            .expect("once approval lock poisoned")
            .contains(&(document_id.to_string(), approval.clone()))
        {
            return Ok(true);
        }
        let approvals: Vec<SymlinkApproval> = Self::read_json(&self.approvals_path(document_id)?)?;
        Ok(approvals.contains(approval))
    }

    pub(crate) fn resolve(
        &self,
        document_id: &str,
        source: &ChatSource,
        relative: &str,
        consume_once: bool,
    ) -> Result<PathBuf, SourceError> {
        let (target, _) =
            self.resolve_with_approvals(document_id, source, relative, consume_once)?;
        Ok(target)
    }

    fn resolve_with_approvals(
        &self,
        document_id: &str,
        source: &ChatSource,
        relative: &str,
        consume_once: bool,
    ) -> Result<(PathBuf, Vec<SymlinkApproval>), SourceError> {
        if source.is_library_folder() {
            // Issue #1434: a library folder has no place on disk to resolve.
            return Err(SourceError::Argument(
                "a library folder is read through its documents: list it with list_directory, then use the source_id each document carries".into(),
            ));
        }
        if source.is_managed_file() {
            if !relative.is_empty() && relative != source.name {
                return Err(SourceError::InvalidPath(
                    "managed file path must be empty or match its display name".into(),
                ));
            }
            return Ok((
                self.managed_content_path(document_id, &source.id)?,
                Vec::new(),
            ));
        }
        if source.is_disk_file() {
            // Issue #1424: the one file, never its folder; a link or anything
            // but a regular file in its place is simply no longer that file.
            if !relative.is_empty() && relative != source.name {
                return Err(SourceError::InvalidPath(
                    "an attached file's path must be empty or match its name".into(),
                ));
            }
            let path = PathBuf::from(&source.path);
            let regular = fs::symlink_metadata(&path)
                .map(|metadata| metadata.file_type().is_file())
                .unwrap_or(false);
            if !regular {
                return Err(SourceError::InvalidPath(
                    "the attached file is no longer available".into(),
                ));
            }
            return Ok((path, Vec::new()));
        }
        if relative.contains('\0') {
            return Err(SourceError::InvalidPath(
                "path contains a NUL character".into(),
            ));
        }
        // REQ-PAP-254: refuse names Windows reads as drives, devices or streams.
        // The empty path and `.` name the attached folder itself, as on macOS
        // (issue #1169).
        #[cfg(target_os = "windows")]
        if !matches!(relative, "" | ".") && !crate::platform::valid_windows_relative_path(relative)
        {
            return Err(SourceError::InvalidPath(
                "path uses a drive, device, stream or reserved Windows name".into(),
            ));
        }
        let relative_path = Path::new(relative);
        if relative_path.is_absolute()
            || relative_path
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(SourceError::InvalidPath(
                "path must stay relative to the attached folder".into(),
            ));
        }
        let root = PathBuf::from(&source.path);
        let mut component_path = root.clone();
        let mut approved_links = Vec::new();
        for component in relative_path.components() {
            match component {
                Component::CurDir => continue,
                Component::Normal(name) => component_path.push(name),
                _ => continue,
            }
            let metadata = fs::symlink_metadata(&component_path)?;
            if metadata.file_type().is_symlink() {
                let resolved_target = component_path.canonicalize()?;
                let approval = SymlinkApproval {
                    source_id: source.id.clone(),
                    link_path: component_path.to_string_lossy().to_string(),
                    target_path: resolved_target.to_string_lossy().to_string(),
                };
                if !self.is_approved(document_id, &approval)? {
                    return Err(SourceError::ConsentRequired(SymlinkEncounter {
                        approval,
                        target_kind: if resolved_target.is_dir() {
                            "directory".into()
                        } else {
                            "file".into()
                        },
                    }));
                }
                approved_links.push(approval);
            }
        }
        let target = root.join(relative_path).canonicalize()?;
        if !target.starts_with(&root) && approved_links.is_empty() {
            return Err(SourceError::InvalidPath(
                "path escapes the attached folder".into(),
            ));
        }
        if consume_once {
            let mut once = self
                .once_approvals
                .lock()
                .expect("once approval lock poisoned");
            for approval in &approved_links {
                once.remove(&(document_id.to_string(), approval.clone()));
            }
        }
        Ok((target, approved_links))
    }

    pub fn symlink_consent_required(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
    ) -> Result<Option<SymlinkEncounter>, SourceError> {
        let (_, source) = self.snapshot_source(document_id, source_id)?;
        match self.resolve(document_id, &source, relative, false) {
            Ok(_) => Ok(None),
            Err(SourceError::ConsentRequired(encounter)) => Ok(Some(encounter)),
            Err(error) => Err(error),
        }
    }

    pub fn begin_symlink_consent(
        &self,
        document_id: &str,
        encounter: SymlinkEncounter,
    ) -> (
        SymlinkConsentPrompt,
        oneshot::Receiver<SymlinkConsentDecision>,
    ) {
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        let prompt = SymlinkConsentPrompt {
            request_id: request_id.clone(),
            link_path: encounter.approval.link_path.clone(),
            target_path: encounter.approval.target_path.clone(),
            target_kind: encounter.target_kind,
        };
        self.pending_consents
            .lock()
            .expect("pending consent lock poisoned")
            .insert(
                request_id,
                PendingConsent {
                    document_id: document_id.to_string(),
                    approval: encounter.approval,
                    sender,
                },
            );
        (prompt, receiver)
    }

    pub fn decide_symlink_consent(
        &self,
        document_id: &str,
        request_id: &str,
        decision: SymlinkConsentDecision,
    ) -> Result<(), SourceError> {
        let mut pending = self
            .pending_consents
            .lock()
            .expect("pending consent lock poisoned");
        if pending
            .get(request_id)
            .is_none_or(|request| request.document_id != document_id)
        {
            return Err(SourceError::ConsentNotFound);
        }
        let request = pending.remove(request_id).expect("checked pending request");
        drop(pending);
        if !self
            .list(document_id)?
            .sources
            .iter()
            .any(|source| source.id == request.approval.source_id)
        {
            let _ = request.sender.send(SymlinkConsentDecision::Deny);
            return Err(SourceError::Revoked);
        }
        match decision {
            SymlinkConsentDecision::Deny => {}
            SymlinkConsentDecision::Once => {
                self.once_approvals
                    .lock()
                    .expect("once approval lock poisoned")
                    .insert((document_id.to_string(), request.approval.clone()));
            }
            SymlinkConsentDecision::Always => {
                let _guard = self
                    .mutation_lock
                    .lock()
                    .expect("source mutation lock poisoned");
                let path = self.approvals_path(document_id)?;
                let mut approvals: Vec<SymlinkApproval> = Self::read_json(&path)?;
                if !approvals.contains(&request.approval) {
                    approvals.push(request.approval.clone());
                    Self::write_json(&path, &approvals)?;
                }
            }
        }
        request
            .sender
            .send(decision)
            .map_err(|_| SourceError::ConsentNotFound)
    }

    pub fn cancel_symlink_consent(&self, request_id: &str) {
        self.pending_consents
            .lock()
            .expect("pending consent lock poisoned")
            .remove(request_id);
    }

    pub fn discard_once_symlink_approvals(&self, document_id: &str, source_id: &str) {
        self.once_approvals
            .lock()
            .expect("once approval lock poisoned")
            .retain(|(doc, approval)| doc != document_id || approval.source_id != source_id);
    }

    pub fn list_directory(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
    ) -> ToolAccessResult {
        self.run_access(
            document_id,
            "list_directory",
            source_id,
            relative,
            AccessAttempt::default(),
            || {
            let (generation, source) = self.snapshot_source(document_id, source_id)?;
            if source.is_library_folder() {
                let text = self.library_folder_listing(document_id, &source, relative)?;
                self.ensure_generation(document_id, generation)?;
                return Ok((text, None, None));
            }
            if source.is_document() {
                // True but useless as "path is not a directory": a referenced
                // document has no inside to list, and the model needs to be
                // told what to call instead.
                return Err(SourceError::Argument(
                    "a referenced document has no directory listing; read it with file_read, or search it with search_files".into(),
                ));
            }
            if source.is_disk_file() {
                return Err(SourceError::Argument(
                    "an attached file has no directory listing; read it with file_read, or search it with search_files".into(),
                ));
            }
            let target = self.resolve(document_id, &source, relative, true)?;
            if !target.is_dir() {
                return Err(SourceError::InvalidPath("path is not a directory".into()));
            }
            let mut entries = fs::read_dir(&target)?
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let file_type = entry.file_type().ok()?;
                    let mut object = serde_json::Map::new();
                    object.insert(
                        "name".into(),
                        serde_json::json!(entry.file_name().to_string_lossy()),
                    );
                    object.insert(
                        "type".into(),
                        serde_json::json!(if file_type.is_dir() {
                            "directory"
                        } else if file_type.is_file() {
                            "file"
                        } else {
                            "other"
                        }),
                    );
                    if file_type.is_file() {
                        if let Ok(metadata) = entry.metadata() {
                            object.insert("size".into(), serde_json::json!(metadata.len()));
                        }
                        if let Some(mime) = mime_from_path(&entry.path()) {
                            object.insert("mime_type".into(), serde_json::json!(mime));
                        }
                    }
                    Some(serde_json::Value::Object(object))
                })
                .collect::<Vec<_>>();
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            let truncated = entries.len() > MAX_DIRECTORY_ENTRIES;
            entries.truncate(MAX_DIRECTORY_ENTRIES);
            self.ensure_generation(document_id, generation)?;
            let text = serde_json::to_string(&serde_json::json!({
                "path": target,
                "entries": entries,
                "truncated": truncated,
            }))
            .expect("tool result JSON serializes");
            Ok((text, None, None))
            },
        )
    }

    pub fn file_read(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
        range: FileReadRange,
    ) -> ToolAccessResult {
        let requested = Some(range.label());
        self.run_access(
            document_id,
            "file_read",
            source_id,
            relative,
            AccessAttempt {
                requested,
                search: None,
            },
            || {
                let (generation, source) = self.snapshot_source(document_id, source_id)?;
                // REQ-PAP-153: a referenced document reads through the *same*
                // bounded range, truncation, encoding, and continuation logic a
                // file does — over a cursor into its projection rather than over
                // an open file. There is no second implementation of "a bounded
                // read" to keep in step with this one.
                let (text, actual) = if source.is_document() {
                    let (title, projected) = self.referenced_text(&source)?;
                    if !relative.is_empty() && relative != title && relative != source.name {
                        return Err(SourceError::Argument(
                            "a referenced document's path must be empty or its title".into(),
                        ));
                    }
                    let bytes = projected.into_bytes();
                    match range {
                        FileReadRange::Bytes { offset, count } => {
                            read_bytes(std::io::Cursor::new(bytes), &title, offset, count)?
                        }
                        FileReadRange::Lines { start, count } => {
                            read_lines(std::io::Cursor::new(bytes), &title, start, count)?
                        }
                    }
                } else {
                    let target = self.resolve(document_id, &source, relative, true)?;
                    if !target.is_file() {
                        return Err(SourceError::InvalidPath(
                            "path is not a regular file".into(),
                        ));
                    }
                    // A file granted on its own is named, never located: the
                    // model learns nothing about the folder it sits in.
                    let display = if source.is_disk_file() {
                        source.name.clone()
                    } else {
                        target.to_string_lossy().to_string()
                    };
                    match range {
                        FileReadRange::Bytes { offset, count } => {
                            read_bytes(File::open(&target)?, &display, offset, count)?
                        }
                        FileReadRange::Lines { start, count } => {
                            read_lines(File::open(&target)?, &display, start, count)?
                        }
                    }
                };
                self.ensure_generation(document_id, generation)?;
                Ok((text, Some(actual), None))
            },
        )
    }

    /// DET-PAP-146: the disclosed byte read behind `insert_image` — the same
    /// snapshot, resolution, containment, and per-access disclosure boundary
    /// as `file_read`, returning raw bytes for local embedding rather than
    /// text for the conversation. The disclosure stays content-free either
    /// way, and nothing here touches upload consent: the bytes move from an
    /// attached source into the local document only.
    pub fn read_for_insertion(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
    ) -> (Option<Vec<u8>>, ToolAccessResult) {
        let bytes: std::cell::RefCell<Option<Vec<u8>>> = std::cell::RefCell::new(None);
        let access = self.run_access(
            document_id,
            "insert_image",
            source_id,
            relative,
            AccessAttempt {
                requested: None,
                search: None,
            },
            || {
                let (generation, source) = self.snapshot_source(document_id, source_id)?;
                if source.is_document() {
                    return Err(SourceError::Argument(
                        "a referenced document is not a picture source".into(),
                    ));
                }
                let (name, content) = if source.is_managed_file() {
                    if !relative.is_empty() && relative != source.name {
                        return Err(SourceError::InvalidPath(
                            "managed file path must be empty or match its display name".into(),
                        ));
                    }
                    let (source, content) = self.managed_content(document_id, source_id)?;
                    (source.name, content)
                } else {
                    let (target, approved_links) =
                        self.resolve_with_approvals(document_id, &source, relative, true)?;
                    let file = open_resolved_file(&source, relative, &target, &approved_links)?;
                    let name = target
                        .file_name()
                        .map(|value| value.to_string_lossy().to_string())
                        .unwrap_or_else(|| relative.to_string());
                    (name, read_bounded_file(file, MAX_SOURCE_FILE_BYTES)?)
                };
                self.ensure_generation(document_id, generation)?;
                let size = content.len();
                *bytes.borrow_mut() = Some(content);
                Ok((
                    format!("read '{name}' for local insertion"),
                    Some(format!("{size} bytes")),
                    None,
                ))
            },
        );
        (bytes.into_inner(), access)
    }

    /// DET-PAP-156 (DD-121): the formatting view of a referenced document —
    /// its outline with deterministic ids, the #275 image handles, and the
    /// DD-098 projection's line numbers bridging a `search_files` hit to the
    /// element whose markup to read. A per-request projection over the live
    /// stored body: nothing is cached, and the referenced document is only
    /// ever read. Disclosed like every other reference access, content-free.
    pub fn reference_outline(&self, document_id: &str, source_id: &str) -> ToolAccessResult {
        self.reference_outline_after(document_id, source_id, None)
    }

    /// REQ-PAP-162 (issue #1650): one part of a referenced document's outline
    /// within the read budget; `after` continues where the last part ended.
    pub fn reference_outline_after(
        &self,
        document_id: &str,
        source_id: &str,
        after: Option<&str>,
    ) -> ToolAccessResult {
        self.run_access(
            document_id,
            "reference_outline",
            source_id,
            "",
            AccessAttempt {
                requested: None,
                search: None,
            },
            || {
                let (_, meta, body) = self.formatting_view(document_id, source_id)?;
                let annotated = crate::tools::annotate(&body);
                let items = crate::tools::outline(&annotated);
                let lines = crate::document_text::block_lines(&body);
                // DD-123: the header names what a takeover or transfer can and
                // cannot carry, before any element is read.
                let style = if crate::store::is_self_styled(&body) {
                    " — this document is self-styled: its own imported styling wins over any design, and part of any element's look lives in document-level styles that do not travel with a fragment"
                } else {
                    ""
                };
                let mut text = format!(
                    "\"{}\" uses design '{}'{style}. Elements — id <tag> [line N as file_read/search_files number it] preview:",
                    meta.title, meta.design
                );
                let part = crate::tools::outline_page(&items, after, |index, item| {
                    let indent = "  ".repeat(item.depth);
                    let line = lines
                        .get(index)
                        .copied()
                        .flatten()
                        .map(|n| format!(" [line {n}]"))
                        .unwrap_or_default();
                    format!("{indent}{} <{}>{line} {}", item.id, item.tag, item.preview)
                })
                .map_err(SourceError::Argument)?;
                if !part.is_empty() {
                    text.push('\n');
                    text.push_str(&part);
                }
                Ok((text, None, None))
            },
        )
    }

    /// DET-PAP-156: one element of a referenced document, exact HTML with
    /// Papyrus's transient annotations absent and every embedded payload
    /// riding as its REQ-PAP-162 placeholder — the `<style>` case included.
    pub fn reference_element(
        &self,
        document_id: &str,
        source_id: &str,
        element_id: &str,
    ) -> ToolAccessResult {
        self.reference_element_at(document_id, source_id, element_id, 0)
    }

    /// REQ-PAP-162 (issue #1650): one part of a referenced element within the
    /// read budget, starting at `offset` of its projected HTML.
    pub fn reference_element_at(
        &self,
        document_id: &str,
        source_id: &str,
        element_id: &str,
        offset: usize,
    ) -> ToolAccessResult {
        self.run_access(
            document_id,
            "reference_element",
            source_id,
            "",
            AccessAttempt {
                requested: Some(format!("element {element_id}")),
                search: None,
            },
            || {
                let (_, _, body) = self.formatting_view(document_id, source_id)?;
                let annotated = crate::tools::annotate(&body);
                let html = crate::tools::read_element(&annotated, element_id)
                    .map_err(|error| SourceError::Argument(error.to_string()))?;
                let part = crate::tools::element_page(
                    element_id,
                    &crate::doc_images::substitute(&html),
                    offset,
                )
                .map_err(SourceError::Argument)?;
                Ok((part, None, None))
            },
        )
    }

    /// The shared resolution behind both formatting reads: the source must be
    /// an attached reference, and the referenced document must still be live.
    fn formatting_view(
        &self,
        document_id: &str,
        source_id: &str,
    ) -> Result<(ChatSource, crate::store::DocumentMeta, String), SourceError> {
        let (_, source) = self.snapshot_source(document_id, source_id)?;
        if !source.is_document() {
            return Err(SourceError::Argument(
                "formatting can be read only from a referenced document".into(),
            ));
        }
        let referenced_id = source
            .referenced_document()
            .ok_or(SourceError::SourceNotFound)?;
        let (meta, body) = self.referenced_package(referenced_id)?;
        if meta.archived {
            return Err(SourceError::ReferenceArchived);
        }
        Ok((source, meta, body))
    }

    /// REQ-PAP-077 / REQ-PAP-383 (issues #951, #1960): inherited author locks
    /// carried by `document_id` when it is a clone; empty for originals or
    /// non-document scopes.
    pub fn inherited_locks(&self, document_id: &str) -> Vec<crate::reader_access::InheritedLock> {
        let Ok((meta, _)) = self.referenced_package(document_id) else {
            return Vec::new();
        };
        meta.inherited_locks
    }

    /// DET-PAP-156: the live bodies of this chat's referenced documents, for
    /// the widened re-inflation map. A reference that cannot be read
    /// contributes nothing — a fragment carrying its handle then refuses by
    /// name instead of resurrecting a copy.
    pub fn referenced_bodies(&self, document_id: &str) -> Vec<String> {
        let Ok(state) = self.list(document_id) else {
            return Vec::new();
        };
        state
            .sources
            .iter()
            .filter(|source| source.in_context)
            .filter_map(|source| source.referenced_document())
            .filter_map(|id| self.referenced_package(id).ok())
            .filter(|(meta, _)| !meta.archived)
            .map(|(_, body)| body)
            .collect()
    }

    /// REQ-PAP-171: each referenced document's live design name, keyed by
    /// source id, for the chat prompt's reference listing.
    pub fn reference_designs(
        &self,
        document_id: &str,
    ) -> std::collections::HashMap<String, String> {
        let Ok(state) = self.list(document_id) else {
            return std::collections::HashMap::new();
        };
        state
            .sources
            .iter()
            .filter(|source| source.in_context)
            .filter_map(|source| {
                let id = source.referenced_document()?;
                let meta =
                    crate::store::read_document_metadata_at(&self.documents_root, id).ok()?;
                Some((source.id.clone(), meta.design))
            })
            .collect()
    }

    /// REQ-PAP-152: search one attached folder. The shape is `file_read`'s —
    /// snapshot, resolve through the unchanged containment, act, re-check the
    /// generation, disclose — so search inherits the boundary rather than
    /// restating it. The engine below is handed only the resolved root.
    pub fn search_files(
        &self,
        document_id: &str,
        source_id: &str,
        request: crate::local_search::SearchRequest,
        limits: &crate::local_search::SearchLimits,
    ) -> ToolAccessResult {
        let relative = request.relative.clone();
        let attempted = search_disclosure(&request, None);
        self.run_access(
            document_id,
            "search_files",
            source_id,
            &relative,
            AccessAttempt {
                requested: None,
                search: Some(attempted),
            },
            || {
                let (generation, source) = self.snapshot_source(document_id, source_id)?;
                let mut request = request;
                // Opaque to the engine, decisive here: it binds a cursor to
                // this chat and this folder, so one cannot be replayed into
                // another.
                request.scope = format!("{document_id}\u{0}{source_id}");
                if source.is_library_folder() {
                    // Issue #1434: every document the folder reaches now, each
                    // under its derived id so a match names what to read next.
                    if !relative.is_empty() {
                        return Err(SourceError::Argument(
                            "a library folder is searched as a whole; leave path empty".into(),
                        ));
                    }
                    let texts = self.library_folder_texts(document_id, &source)?;
                    let targets = texts
                        .iter()
                        .map(|(id, _, name, text)| crate::local_search::SearchSource {
                            id,
                            content: crate::local_search::SourceContent::Text {
                                name,
                                bytes: text.as_bytes(),
                                modified: None,
                            },
                        })
                        .collect::<Vec<_>>();
                    let outcome = crate::local_search::search(&targets, &request, limits)
                        .map_err(|error| SourceError::Search(error.to_string()))?;
                    self.ensure_generation(document_id, generation)?;
                    let text = serde_json::to_string(&crate::local_search::result_json(
                        Some(source_id),
                        &relative,
                        &request,
                        &outcome,
                    ))
                    .expect("tool result JSON serializes");
                    return Ok((
                        text,
                        None,
                        Some(search_disclosure(&request, Some(&outcome))),
                    ));
                }
                // A referenced document is searched over its projection, so
                // that a line number reported here is the line `file_read`
                // returns (DD-098).
                let projected = source
                    .is_document()
                    .then(|| self.referenced_text(&source))
                    .transpose()?;
                let target = (!source.is_document())
                    .then(|| self.resolve(document_id, &source, &relative, true))
                    .transpose()?;
                let outcome = match (&projected, &target) {
                    (Some((title, text)), _) => {
                        if !relative.is_empty() {
                            return Err(SourceError::Argument(
                                "a referenced document has no path inside it; leave path empty"
                                    .into(),
                            ));
                        }
                        crate::local_search::search(
                            &[crate::local_search::SearchSource {
                                id: "",
                                content: crate::local_search::SourceContent::Text {
                                    name: title,
                                    bytes: text.as_bytes(),
                                    modified: None,
                                },
                            }],
                            &request,
                            limits,
                        )
                    }
                    (None, Some(target)) if target.is_dir() => crate::local_search::search(
                        &[crate::local_search::SearchSource {
                            id: "",
                            content: crate::local_search::SourceContent::Directory(target),
                        }],
                        &request,
                        limits,
                    ),
                    // A managed file is one file, not a tree — searchable in
                    // its own right, which it was not before sources could be
                    // plural.
                    (None, Some(target)) => crate::local_search::search(
                        &[crate::local_search::SearchSource {
                            id: "",
                            content: crate::local_search::SourceContent::File {
                                name: &source.name,
                                path: target,
                            },
                        }],
                        &request,
                        limits,
                    ),
                    (None, None) => return Err(SourceError::SourceNotFound),
                }
                .map_err(|error| SourceError::Search(error.to_string()))?;
                self.ensure_generation(document_id, generation)?;
                let text = serde_json::to_string(&crate::local_search::result_json(
                    Some(source_id),
                    &relative,
                    &request,
                    &outcome,
                ))
                .expect("tool result JSON serializes");
                Ok((
                    text,
                    None,
                    Some(search_disclosure(&request, Some(&outcome))),
                ))
            },
        )
    }

    /// REQ-PAP-153 / DD-101: search **everything** this chat can reach in one
    /// bounded run.
    ///
    /// One budget and one cursor cover the whole set, and the source id leads
    /// the walk order, so exactly-once delivery across sources is the same
    /// property DET-PAP-133 already proves within one rather than a new claim.
    /// A source that cannot be read is counted and passed over; the rest still
    /// answer.
    pub fn search_all_sources(
        &self,
        document_id: &str,
        request: crate::local_search::SearchRequest,
        limits: &crate::local_search::SearchLimits,
    ) -> ToolAccessResult {
        let attempted = search_disclosure(&request, None);
        self.run_access(
            document_id,
            "search_files",
            "",
            "",
            AccessAttempt {
                requested: None,
                search: Some(attempted),
            },
            || {
                if !request.relative.is_empty() {
                    return Err(SourceError::Argument(
                        "a search across every source takes no path; name a source_id to search inside one".into(),
                    ));
                }
                let state = self.list_model_context(document_id)?;
                if state.sources.is_empty() {
                    return Err(SourceError::SourceNotFound);
                }
                // Projections are materialized before the walk so the engine
                // stays a leaf that borrows rather than resolves. A source that
                // has gone is dropped here and counted below, exactly as an
                // unreadable folder is dropped inside the walk.
                let mut texts = Vec::new();
                let mut unreachable = 0usize;
                // Issue #1434: a document reached twice — referenced on its own
                // and inside an attached library folder, or inside two nested
                // attached folders — is searched once.
                let mut searched: HashSet<String> = state
                    .sources
                    .iter()
                    .filter_map(|source| source.referenced_document().map(str::to_string))
                    .collect();
                for source in &state.sources {
                    if source.is_document() {
                        match self.referenced_text(source) {
                            Ok((title, text)) => texts.push((source.id.clone(), title, text)),
                            Err(_) => unreachable += 1,
                        }
                    }
                }
                for source in &state.sources {
                    if !source.is_library_folder() {
                        continue;
                    }
                    match self.library_folder_texts(document_id, source) {
                        Ok(found) => {
                            for (id, referenced, name, text) in found {
                                if searched.insert(referenced) {
                                    texts.push((id, format!("{}/{name}", source.name), text));
                                }
                            }
                        }
                        Err(_) => unreachable += 1,
                    }
                }
                let mut paths = Vec::new();
                for source in &state.sources {
                    if source.is_document() || source.is_library_folder() {
                        continue;
                    }
                    match self.resolve(document_id, source, "", false) {
                        Ok(path) => paths.push((source.id.clone(), source.name.clone(), path)),
                        Err(_) => unreachable += 1,
                    }
                }
                let mut targets = Vec::new();
                for (id, title, text) in &texts {
                    targets.push(crate::local_search::SearchSource {
                        id,
                        content: crate::local_search::SourceContent::Text {
                            name: title,
                            bytes: text.as_bytes(),
                            modified: None,
                        },
                    });
                }
                for (id, name, path) in &paths {
                    targets.push(crate::local_search::SearchSource {
                        id,
                        content: if path.is_dir() {
                            crate::local_search::SourceContent::Directory(path)
                        } else {
                            crate::local_search::SourceContent::File { name, path }
                        },
                    });
                }
                let mut request = request;
                // A cross-source cursor is bound to the chat and to the set it
                // was produced over, so removing a source refuses it rather
                // than silently answering a different question.
                request.scope = format!("{document_id}\u{0}*\u{0}{}", state.generation);
                let mut outcome = crate::local_search::search(&targets, &request, limits)
                    .map_err(|error| SourceError::Search(error.to_string()))?;
                outcome.skipped.unreadable += unreachable;
                self.ensure_generation(document_id, state.generation)?;
                let text = serde_json::to_string(&crate::local_search::result_json(
                    None, "", &request, &outcome,
                ))
                .expect("tool result JSON serializes");
                Ok((
                    text,
                    None,
                    Some(search_disclosure(&request, Some(&outcome)).across(state.sources.len())),
                ))
            },
        )
    }

    pub(crate) fn run_access<F>(
        &self,
        document_id: &str,
        operation: &str,
        source_id: &str,
        relative: &str,
        attempt: AccessAttempt,
        action: F,
    ) -> ToolAccessResult
    where
        F: FnOnce() -> Result<(String, Option<String>, Option<SearchDisclosure>), SourceError>,
    {
        let display_path = self
            .snapshot_source(document_id, source_id)
            .map(|(_, source)| {
                // A referenced document is named by its **live** title. Its
                // stored identifier is Papyrus's business, and a row that
                // showed one would tell the reader nothing about what was read.
                if library_folders::split_derived_id(source_id).is_some() {
                    // Issue #1434: a library folder's document is named by
                    // where it sits: `<folder>/<subfolder…>/<title>`.
                    source.name.clone()
                } else if source.is_library_folder() {
                    let (name, _) = self.library_folder_label(&source);
                    if relative.is_empty() {
                        name
                    } else {
                        format!("{name}/{relative}")
                    }
                } else if source.is_document() {
                    self.reference_label(&source)
                } else if source.is_disk_file() {
                    source.path.clone()
                } else {
                    Path::new(&source.path)
                        .join(relative)
                        .to_string_lossy()
                        .to_string()
                }
            })
            .unwrap_or_else(|_| relative.to_string());
        let AccessAttempt { requested, search } = attempt;
        // REQ-PAP-338: never infer freshness from attachment or human preview.
        let reference_snapshots = self.reference_access_snapshots(document_id, source_id);
        let outcome = action().and_then(|result| {
            self.persist_stable_reference_access(document_id, reference_snapshots)?;
            Ok(result)
        });
        // A refused search still shows the reader what was looked for: the
        // base summary carries the mode and pattern with zero counts, and a
        // successful run replaces it with the real ones.
        let (result_text, status, actual, detail, detail_code, search) = match outcome {
            Ok((text, actual, found)) => (
                text,
                "success".to_string(),
                actual,
                None,
                None,
                found.or(search),
            ),
            Err(error) => {
                let authorized = self
                    .list_model_context(document_id)
                    .map(|state| {
                        state
                            .sources
                            .into_iter()
                            .map(|source| source.id)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                (
                    error.model_envelope(&authorized),
                    "refused".to_string(),
                    None,
                    Some(error.to_string()),
                    Some(error.code().to_string()),
                    search,
                )
            }
        };
        let disclosure = SourceAccessDisclosure {
            id: random_id(),
            timestamp: now_rfc3339(),
            operation: operation.to_string(),
            path: display_path,
            status,
            requested,
            actual,
            detail,
            detail_code,
            search,
        };
        let disclosure = self
            .append_disclosure(document_id, disclosure.clone())
            .unwrap_or(disclosure);
        ToolAccessResult {
            result_text,
            disclosure,
        }
    }
}

/// What the reader is told was *asked for*, before the outcome is known —
/// so a refusal still says what was attempted.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccessAttempt {
    pub(crate) requested: Option<String>,
    pub(crate) search: Option<SearchDisclosure>,
}

/// REQ-PAP-152: what the reader is told about a search — stable keys, counts,
/// and the model's own query, never a composed sentence. The browser writes
/// the sentence, so it comes out in the reader's language. The pattern is
/// bounded because a disclosure row is not a place for an arbitrarily long
/// string; nothing here is file content.
fn search_disclosure(
    request: &crate::local_search::SearchRequest,
    outcome: Option<&crate::local_search::SearchOutcome>,
) -> SearchDisclosure {
    const MAX_PATTERN_CHARS: usize = 120;
    let pattern = request
        .query
        .as_deref()
        .or(request.name_pattern.as_deref())
        .unwrap_or("");
    let mut shown: String = pattern.chars().take(MAX_PATTERN_CHARS).collect();
    if shown.chars().count() < pattern.chars().count() {
        shown.push('…');
    }
    SearchDisclosure {
        scope: if request.query.is_some() {
            "text".into()
        } else {
            "names".into()
        },
        mode: request.mode.label().into(),
        pattern: shown,
        matches: outcome.map_or(0, |outcome| outcome.matches.len()),
        files: outcome.map_or(0, |outcome| outcome.files_matched),
        examined: outcome.map_or(0, |outcome| outcome.files_visited),
        stopped: outcome
            .and_then(|outcome| outcome.stopped)
            .map(|reason| reason.label().to_string()),
        sources: None,
    }
}

#[derive(Debug, Clone)]
pub struct PreparedUpload {
    pub path: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub digest: [u8; 32],
    pub modified_ns: Option<u128>,
}

impl LocalSourceStore {
    /// Resolve and snapshot one upload candidate through the same capability,
    /// traversal, symlink, and revocation boundary used by file_read.
    pub fn prepare_upload(
        &self,
        document_id: &str,
        source_id: &str,
        relative: &str,
        allowed_mime_types: &[String],
        consume_symlink_once: bool,
        read_contents: bool,
    ) -> Result<PreparedUpload, SourceError> {
        let (generation, source) = self.snapshot_source(document_id, source_id)?;
        let (target, approved_links) =
            self.resolve_with_approvals(document_id, &source, relative, consume_symlink_once)?;
        let file = open_resolved_file(&source, relative, &target, &approved_links)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(SourceError::InvalidPath(
                "path is not a regular file".into(),
            ));
        }
        if metadata.len() > MAX_SOURCE_FILE_BYTES {
            return Err(SourceError::InvalidPath(format!(
                "source file exceeds the {} MiB read limit",
                MAX_SOURCE_FILE_BYTES / (1024 * 1024)
            )));
        }
        let name = if source.is_managed_file() {
            source.name.clone()
        } else {
            target
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| SourceError::InvalidPath("file name is not valid UTF-8".into()))?
                .to_string()
        };
        let mime_type = source
            .mime_type
            .as_deref()
            .or_else(|| mime_from_path(&target))
            .ok_or_else(|| {
                SourceError::InvalidPath(format!(
                    "cannot determine an allowed MIME type for '{name}'"
                ))
            })?;
        if !allowed_mime_types
            .iter()
            .any(|allowed| allowed == mime_type)
        {
            return Err(SourceError::InvalidPath(format!(
                "selected model does not accept '{mime_type}' files"
            )));
        }
        let modified_ns = metadata
            .modified()
            .ok()
            .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_nanos());
        let bytes = if read_contents {
            read_bounded_file(file, MAX_SOURCE_FILE_BYTES)?
        } else {
            Vec::new()
        };
        self.ensure_generation(document_id, generation)?;
        let digest: [u8; 32] = if read_contents {
            Sha256::digest(&bytes).into()
        } else {
            [0; 32]
        };
        Ok(PreparedUpload {
            // A managed source is a copy this document owns; its storage path
            // inside the profile is an implementation detail, and putting it in
            // a permanent user-facing record would say nothing the reader can
            // act on while exposing profile and document ids. What the user
            // attached — and what they need to see was used — is its name. A
            // folder source keeps its real path, which does tell them where the
            // file came from.
            path: if source.is_managed_file() {
                name.clone()
            } else {
                target.to_string_lossy().to_string()
            },
            name,
            mime_type: mime_type.to_string(),
            size: metadata.len(),
            bytes: std::sync::Arc::new(bytes),
            digest,
            modified_ns,
        })
    }
}

/// The canonical form of one chosen item, refused unless it is still what the
/// chooser said it was.
fn canonical_item(item: &ChosenItem) -> Result<PathBuf, SourceError> {
    let canonical = item.path.canonicalize().map_err(SourceError::Io)?;
    let matches = match item.kind {
        ChosenKind::Directory => canonical.is_dir(),
        ChosenKind::File => canonical.is_file(),
    };
    if !matches {
        return Err(SourceError::InvalidPath(format!(
            "'{}' is not a {}",
            item.path.display(),
            match item.kind {
                ChosenKind::Directory => "directory",
                ChosenKind::File => "regular file",
            }
        )));
    }
    Ok(canonical)
}

pub const MAX_SOURCE_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[cfg(unix)]
fn open_dir_nofollow(path: &Path) -> Result<std::fs::File, SourceError> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(Into::into)
}

#[cfg(unix)]
fn open_regular_nofollow(path: &Path) -> Result<std::fs::File, SourceError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(SourceError::InvalidPath(
            "path is not a regular file".into(),
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_regular_nofollow(path: &Path) -> Result<std::fs::File, SourceError> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(SourceError::InvalidPath(
            "path is not a regular file".into(),
        ));
    }
    Ok(file)
}

#[cfg(unix)]
fn openat_component(
    dir: &std::fs::File,
    name: &std::ffi::OsStr,
    dir_mode: bool,
) -> std::io::Result<std::fs::File> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};
    let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path contains a NUL character",
        )
    })?;
    let flags = if dir_mode {
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
    } else {
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC
    };
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c_name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn open_resolved_file(
    source: &ChatSource,
    relative: &str,
    target: &Path,
    approved_links: &[SymlinkApproval],
) -> Result<std::fs::File, SourceError> {
    if source.is_managed_file() || source.is_disk_file() {
        return open_regular_nofollow(target);
    }
    #[cfg(unix)]
    {
        let components: Vec<&std::ffi::OsStr> = Path::new(relative)
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        if components.is_empty() {
            return Err(SourceError::InvalidPath(
                "path is not a regular file".into(),
            ));
        }
        let mut cur_dir = open_dir_nofollow(Path::new(&source.path))?;
        let mut component_path = PathBuf::from(&source.path);
        for (index, name) in components.iter().enumerate() {
            let is_last = index + 1 == components.len();
            component_path.push(name);
            match openat_component(&cur_dir, name, !is_last) {
                Ok(opened) => {
                    if is_last {
                        if !opened.metadata()?.is_file() {
                            return Err(SourceError::InvalidPath(
                                "path is not a regular file".into(),
                            ));
                        }
                        return Ok(opened);
                    }
                    cur_dir = opened;
                }
                Err(err) => {
                    let is_symlink = err.raw_os_error() == Some(libc::ELOOP)
                        || fs::symlink_metadata(&component_path)
                            .map(|meta| meta.file_type().is_symlink())
                            .unwrap_or(false);
                    if is_symlink {
                        let link_str = component_path.to_string_lossy();
                        let resolved_target = component_path.canonicalize()?;
                        let target_str = resolved_target.to_string_lossy();
                        let approved = approved_links.iter().any(|approval| {
                            approval.source_id == source.id
                                && approval.link_path == *link_str
                                && approval.target_path == *target_str
                        });
                        if !approved {
                            return Err(SourceError::InvalidPath(
                                "unapproved symbolic link".into(),
                            ));
                        }
                        if is_last {
                            return open_regular_nofollow(&resolved_target);
                        }
                        cur_dir = open_dir_nofollow(&resolved_target)?;
                    } else {
                        return Err(err.into());
                    }
                }
            }
        }
        Err(SourceError::InvalidPath(
            "path is not a regular file".into(),
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = (relative, approved_links);
        open_regular_nofollow(target)
    }
}

fn read_bounded_file(mut file: std::fs::File, max_bytes: u64) -> Result<Vec<u8>, SourceError> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(SourceError::InvalidPath(
            "path is not a regular file".into(),
        ));
    }
    if metadata.len() > max_bytes {
        return Err(SourceError::InvalidPath(format!(
            "source file exceeds the {} MiB read limit",
            max_bytes / (1024 * 1024)
        )));
    }
    use std::io::Read;
    let mut bytes = Vec::with_capacity(metadata.len().min(max_bytes) as usize);
    (&mut file).take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(SourceError::InvalidPath(format!(
            "source file exceeds the {} MiB read limit",
            max_bytes / (1024 * 1024)
        )));
    }
    Ok(bytes)
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random number generator unavailable");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[path = "sources/tests.rs"]
mod tests;
