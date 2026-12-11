//! Issue #1434 / REQ-PAP-153 / DET-PAP-134 / DD-173: a folder of the same
//! identity's library as a chat source.
//!
//! Only the folder id is stored. Every access walks the folder's current tree
//! and its documents' current membership, so a document added later is
//! reached and one moved out, archived or deleted is not. Each document is
//! addressed by a derived id, `<folder source id>/<document id>`, which
//! resolves into an ordinary document source and therefore reads through the
//! one referenced-document path that already exists.
use super::*;
use crate::sources::catalogue::LIBRARY_FOLDER_PREFIX;
use std::sync::Arc;

/// One document a library-folder source reaches right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderDocument {
    pub(crate) document_id: String,
    pub(crate) title: String,
    /// Folder names from the attached folder down to the one holding the
    /// document, the attached folder's own name excluded.
    pub(crate) folders: Vec<String>,
}

impl FolderDocument {
    /// The document's name below the attached folder, e.g. `Interviews/Title`.
    pub(crate) fn relative_name(&self) -> String {
        let mut parts = self.folders.clone();
        parts.push(self.title.clone());
        parts.join("/")
    }
}

/// The separator between a library-folder source id and a document id.
const DERIVED_SEPARATOR: char = '/';

pub(crate) fn derived_id(folder_source: &str, document_id: &str) -> String {
    format!("{folder_source}{DERIVED_SEPARATOR}{document_id}")
}

/// `(folder source id, document id)` for an id of the derived form.
pub(crate) fn split_derived_id(source_id: &str) -> Option<(&str, &str)> {
    let (folder, document) = source_id.split_once(DERIVED_SEPARATOR)?;
    (valid_id(folder) && valid_id(document)).then_some((folder, document))
}

impl LocalSourceStore {
    /// The identity runtime hands the store its own folder index, the only one
    /// a library-folder source is ever resolved through (SYS-PAP-082).
    pub fn with_folders(mut self, folders: Arc<crate::library_folders::FolderIndex>) -> Self {
        self.library_folders = Some(folders);
        self
    }

    fn folder_index(&self) -> Result<&crate::library_folders::FolderIndex, SourceError> {
        self.library_folders
            .as_deref()
            .ok_or(SourceError::LibraryFolderMissing)
    }

    fn library_folder_record(
        &self,
        folder_id: &str,
    ) -> Result<crate::library_folders::FolderRecord, SourceError> {
        self.folder_index()?
            .folder(folder_id)
            .map_err(|error| SourceError::Corrupt(error.to_string()))?
            .ok_or(SourceError::LibraryFolderMissing)
    }

    /// Attach a library folder to a chat. An already attached folder is left
    /// as it is; an unknown one refuses before anything is written.
    pub fn reference_library_folder(
        &self,
        document_id: &str,
        folder_id: &str,
    ) -> Result<ChatSources, SourceError> {
        let folder = self.library_folder_record(folder_id)?;
        let _guard = self
            .mutation_lock
            .lock()
            .expect("source mutation lock poisoned");
        let path = self.sources_path(document_id)?;
        let mut state: ChatSources = Self::read_json(&path)?;
        let key = format!("{LIBRARY_FOLDER_PREFIX}{folder_id}");
        if !state.sources.iter().any(|source| source.path == key) {
            state.generation = state.generation.saturating_add(1);
            state.sources.push(ChatSource::library_folder(
                random_id(),
                safe_display_name(&folder.name, "folder"),
                folder_id,
            ));
            Self::write_json(&path, &state)?;
        }
        Ok(state)
    }

    /// The live name of a library-folder source and whether the folder still
    /// exists. A folder that has gone keeps the name it was attached under.
    pub(crate) fn library_folder_label(&self, source: &ChatSource) -> (String, bool) {
        match source
            .referenced_library_folder()
            .map(|id| self.library_folder_record(id))
        {
            Some(Ok(folder)) => (folder.name, true),
            _ => (source.name.clone(), false),
        }
    }

    /// Live presentation of a library-folder source for graph and UI surfaces:
    /// `(live_name, ancestor_path, exists)`.
    pub(crate) fn library_folder_projection(
        &self,
        source: &ChatSource,
    ) -> (String, Option<String>, bool) {
        let Some(folder_id) = source.referenced_library_folder() else {
            return (source.name.clone(), None, false);
        };
        let Ok(folder) = self.library_folder_record(folder_id) else {
            return (source.name.clone(), None, false);
        };
        let ancestors = self
            .folder_index()
            .ok()
            .and_then(|index| index.ancestors_including(folder.parent_id.as_deref()).ok())
            .unwrap_or_default();
        let path = (!ancestors.is_empty()).then(|| {
            ancestors
                .into_iter()
                .map(|ancestor| ancestor.name)
                .collect::<Vec<_>>()
                .join(" / ")
        });
        (folder.name, path, true)
    }

    /// Every document the folder source reaches now: the folder and each
    /// folder below it, documents in index order within a folder and folders in
    /// name order. Archived documents, documents whose metadata no longer
    /// reads, and the chat's own document are left out.
    pub(crate) fn library_folder_documents(
        &self,
        owner: &str,
        source: &ChatSource,
    ) -> Result<Vec<FolderDocument>, SourceError> {
        let folder_id = source
            .referenced_library_folder()
            .ok_or(SourceError::SourceNotFound)?;
        self.library_folder_record(folder_id)?;
        let index = self.folder_index()?;
        let corrupt =
            |error: crate::library_folders::FolderError| SourceError::Corrupt(error.to_string());
        let mut found = Vec::new();
        let mut pending = vec![(folder_id.to_string(), Vec::<String>::new())];
        while let Some((folder, names)) = pending.pop() {
            for document_id in index.documents_in(&folder).map_err(corrupt)? {
                if let Some(title) = self.reachable_title(owner, &document_id) {
                    found.push(FolderDocument {
                        document_id,
                        title,
                        folders: names.clone(),
                    });
                }
            }
            // Pushed in reverse so the walk visits children in name order.
            for child in index
                .children(Some(&folder))
                .map_err(corrupt)?
                .into_iter()
                .rev()
            {
                let mut below = names.clone();
                below.push(child.name.clone());
                pending.push((child.id, below));
            }
        }
        Ok(found)
    }

    /// The live title of a document a folder may hand out, or `None` when it
    /// is the chat's own, archived, or no longer readable.
    fn reachable_title(&self, owner: &str, document_id: &str) -> Option<String> {
        if document_id == owner {
            return None;
        }
        let meta =
            crate::store::read_document_metadata_at(&self.documents_root, document_id).ok()?;
        (!meta.archived).then_some(meta.title)
    }

    /// Resolve `<folder source>/<document>` into a document source equivalent
    /// to a direct reference, checked afresh: the folder source must exist and
    /// the document must currently sit in its tree and be reachable. The
    /// derived source inherits the folder's `in_context`, so parking the folder
    /// parks its documents.
    pub(crate) fn derived_document_source(
        &self,
        owner: &str,
        folder_source: &ChatSource,
        document_id: &str,
    ) -> Result<ChatSource, SourceError> {
        let folder_id = folder_source
            .referenced_library_folder()
            .ok_or(SourceError::SourceNotFound)?;
        let (folder_name, exists) = self.library_folder_label(folder_source);
        if !exists {
            return Err(SourceError::LibraryFolderMissing);
        }
        let index = self.folder_index()?;
        let holder = index
            .folder_for(document_id)
            .map_err(|error| SourceError::Corrupt(error.to_string()))?
            .ok_or(SourceError::SourceNotFound)?;
        let chain = index
            .ancestors_including(Some(&holder))
            .map_err(|error| SourceError::Corrupt(error.to_string()))?;
        let at = chain
            .iter()
            .position(|folder| folder.id == folder_id)
            .ok_or(SourceError::SourceNotFound)?;
        let title = self
            .reachable_title(owner, document_id)
            .ok_or(SourceError::SourceNotFound)?;
        let mut display = vec![folder_name];
        display.extend(chain[at + 1..].iter().map(|folder| folder.name.clone()));
        display.push(title);
        let mut source = ChatSource::document(
            derived_id(&folder_source.id, document_id),
            display.join("/"),
            format!("{LIBRARY_PREFIX}{document_id}"),
        );
        source.in_context = folder_source.in_context;
        Ok(source)
    }

    /// `list_directory` on a library folder: the subfolders and documents at a
    /// `/`-joined path of subfolder names, each document with its derived id.
    pub(crate) fn library_folder_listing(
        &self,
        owner: &str,
        source: &ChatSource,
        relative: &str,
    ) -> Result<String, SourceError> {
        let folder_id = source
            .referenced_library_folder()
            .ok_or(SourceError::SourceNotFound)?;
        let attached = self.library_folder_record(folder_id)?;
        let index = self.folder_index()?;
        let corrupt =
            |error: crate::library_folders::FolderError| SourceError::Corrupt(error.to_string());
        let mut current = attached.id.clone();
        let mut shown = vec![attached.name.clone()];
        for segment in relative.split('/').filter(|segment| !segment.is_empty()) {
            let child = index
                .children(Some(&current))
                .map_err(corrupt)?
                .into_iter()
                .find(|child| child.name == segment)
                .ok_or_else(|| {
                    SourceError::InvalidPath(format!(
                        "there is no folder named '{segment}' in '{}'",
                        shown.join("/")
                    ))
                })?;
            current = child.id;
            shown.push(child.name);
        }
        let mut entries = Vec::new();
        for child in index.children(Some(&current)).map_err(corrupt)? {
            entries.push(serde_json::json!({ "name": child.name, "type": "directory" }));
        }
        for document_id in index.documents_in(&current).map_err(corrupt)? {
            if let Some(title) = self.reachable_title(owner, &document_id) {
                entries.push(serde_json::json!({
                    "name": title,
                    "type": "document",
                    "source_id": derived_id(&source.id, &document_id),
                }));
            }
        }
        entries.sort_by(|a, b| {
            a["name"]
                .as_str()
                .cmp(&b["name"].as_str())
                .then(a["source_id"].as_str().cmp(&b["source_id"].as_str()))
        });
        let truncated = entries.len() > MAX_DIRECTORY_ENTRIES;
        entries.truncate(MAX_DIRECTORY_ENTRIES);
        Ok(serde_json::to_string(&serde_json::json!({
            "path": shown.join("/"),
            "entries": entries,
            "truncated": truncated,
        }))
        .expect("tool result JSON serializes"))
    }

    /// The live text of every document the folder reaches, keyed by derived
    /// id and named below the folder, for a search over the folder.
    pub(crate) fn library_folder_texts(
        &self,
        owner: &str,
        source: &ChatSource,
    ) -> Result<Vec<(String, String, String, String)>, SourceError> {
        let mut texts = Vec::new();
        for document in self.library_folder_documents(owner, source)? {
            let derived = ChatSource::document(
                derived_id(&source.id, &document.document_id),
                document.title.clone(),
                format!("{LIBRARY_PREFIX}{}", document.document_id),
            );
            if let Ok((_, text)) = self.referenced_text(&derived) {
                texts.push((
                    derived.id,
                    document.document_id.clone(),
                    document.relative_name(),
                    text,
                ));
            }
        }
        Ok(texts)
    }
}
