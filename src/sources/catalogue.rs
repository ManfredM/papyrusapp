//! Persisted chat-source catalogue contracts (REQ-PAP-083, DET-PAP-053).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatSource {
    pub id: String,
    pub name: String,
    pub path: String,
    /// REQ-PAP-083: attached does not imply model authority. Older packages
    /// and newly attached sources begin active; parking persists false.
    #[serde(default = "default_in_context")]
    pub in_context: bool,
    #[serde(default = "folder_source_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingestion_key: Option<String>,
    /// Read-time filesystem projection for folder sources (REQ-PAP-205).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

pub(crate) fn folder_source_kind() -> String {
    "folder".into()
}

pub(crate) const fn default_in_context() -> bool {
    true
}

/// REQ-PAP-153: the scheme-tagged form a referenced library document is
/// recorded under. The stable identifier of this source, exactly as an absolute
/// path is a folder's — which is also what makes the existing duplicate check
/// refuse referencing one document twice.
pub(crate) const LIBRARY_PREFIX: &str = "document://library/";

/// Issue #1434 / REQ-PAP-153: the scheme-tagged form a library folder of the
/// same identity is recorded under. Its id is stored; its name is display only.
pub(crate) const LIBRARY_FOLDER_PREFIX: &str = "folder://library/";

impl ChatSource {
    pub(crate) fn folder(id: String, name: String, path: String) -> Self {
        Self {
            id,
            name,
            path,
            in_context: true,
            kind: folder_source_kind(),
            mime_type: None,
            size: None,
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        }
    }

    pub(crate) fn document(id: String, name: String, path: String) -> Self {
        Self {
            id,
            name,
            path,
            in_context: true,
            kind: "document".into(),
            mime_type: None,
            size: None,
            digest: None,
            origin: Some("library".into()),
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        }
    }

    /// Issue #1424 / REQ-PAP-083: one regular file on disk, read in place.
    /// `path` holds its canonical path, exactly as a folder's holds its root.
    pub(crate) fn disk_file(id: String, name: String, path: String) -> Self {
        Self {
            kind: "disk_file".into(),
            origin: Some("disk".into()),
            ..Self::folder(id, name, path)
        }
    }

    /// Issue #1434 / REQ-PAP-153: a folder of the same identity's library,
    /// whose documents are read live through derived ids (DD-173).
    pub(crate) fn library_folder(id: String, name: String, folder_id: &str) -> Self {
        Self {
            kind: "library_folder".into(),
            origin: Some("library".into()),
            ..Self::folder(id, name, format!("{LIBRARY_FOLDER_PREFIX}{folder_id}"))
        }
    }

    pub fn is_library_folder(&self) -> bool {
        self.kind == "library_folder"
    }

    /// The library folder's id, for a source that is a library folder.
    pub fn referenced_library_folder(&self) -> Option<&str> {
        self.is_library_folder()
            .then(|| self.path.strip_prefix(LIBRARY_FOLDER_PREFIX))
            .flatten()
    }

    pub fn is_folder(&self) -> bool {
        self.kind == "folder"
    }

    pub fn is_disk_file(&self) -> bool {
        self.kind == "disk_file"
    }

    /// A folder or a file the author granted from disk: the sources whose
    /// authority is consent given to this chat alone (DD-172).
    pub fn is_on_disk(&self) -> bool {
        self.is_folder() || self.is_disk_file()
    }

    /// REQ-PAP-205 / DET-PAP-185: current presentation state only; callers
    /// persist the catalogue before this read-time projection is applied.
    pub fn refresh_availability(&mut self) {
        if self.is_folder() {
            let available = crate::library_fs::metadata(&self.path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            self.available = Some(available);
            self.unavailable_reason = (!available).then(|| "folder_missing".into());
        } else if self.is_disk_file() {
            match std::fs::symlink_metadata(&self.path) {
                Ok(metadata) if metadata.file_type().is_file() => {
                    self.available = Some(true);
                    self.unavailable_reason = None;
                    self.size = Some(metadata.len());
                    if self.mime_type.is_none() {
                        self.mime_type = crate::sources::managed_files::mime_from_path(
                            std::path::Path::new(&self.path),
                        )
                        .map(str::to_owned);
                    }
                }
                _ => {
                    self.available = Some(false);
                    self.unavailable_reason = Some("file_missing".into());
                }
            }
        }
    }

    pub fn is_managed_file(&self) -> bool {
        self.kind == "file" || self.kind == "image"
    }

    /// Returns true when this standalone attached source is a known binary
    /// file (such as a PDF or non-SVG image) that plain-text readers cannot
    /// meaningfully read.
    pub fn is_known_binary_file(&self) -> bool {
        if !(self.is_managed_file() || self.is_disk_file()) {
            return false;
        }
        let mime = self.mime_type.as_deref().or_else(|| {
            crate::sources::managed_files::mime_from_path(std::path::Path::new(&self.name))
        });
        match mime {
            Some(mime) => crate::sources::managed_files::is_known_binary_mime(mime),
            None => self.kind == "image",
        }
    }

    /// REQ-PAP-153: a reference to another document of the same identity's
    /// library.
    pub fn is_document(&self) -> bool {
        self.kind == "document"
    }

    /// The referenced document's id, for a source that is a reference.
    ///
    /// The id is what is stored, and the title only what is shown: a title is
    /// the author's and changes, so keying on it would break every reference on
    /// a rename and would leave two documents of one name indistinguishable.
    pub fn referenced_document(&self) -> Option<&str> {
        self.is_document()
            .then(|| self.path.strip_prefix(LIBRARY_PREFIX))
            .flatten()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ChatSources {
    pub generation: u64,
    pub sources: Vec<ChatSource>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ut_pap_061_context_state_defaults_active_and_round_trips() {
        // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
        // COUNTEREXAMPLE: opening an older document parks its sources, or a
        // parked source is serialized without the state needed after restart.
        let legacy: ChatSource = serde_json::from_value(json!({
            "id": "legacy",
            "name": "Legacy",
            "path": "/tmp/legacy"
        }))
        .unwrap();
        assert!(legacy.in_context);

        let mut parked = legacy;
        parked.in_context = false;
        let encoded = serde_json::to_value(&parked).unwrap();
        assert_eq!(encoded["in_context"], false);
        let decoded: ChatSource = serde_json::from_value(encoded).unwrap();
        assert!(!decoded.in_context);
    }

    fn source(kind: &str, path: &str) -> ChatSource {
        ChatSource {
            id: "source-1".into(),
            name: "Reference".into(),
            path: path.into(),
            in_context: true,
            kind: kind.into(),
            mime_type: None,
            size: None,
            digest: None,
            origin: None,
            ingestion_key: None,
            available: None,
            unavailable_reason: None,
        }
    }

    #[test]
    fn ut_pap_229_source_catalogue_contract_is_field_complete_and_compatible() {
        // CONFORMANCE: REQ-PAP-202 / UT-PAP-229
        // COUNTEREXAMPLE: extraction changes a persisted field/default, classifies an
        // ordinary path as a document reference, or exposes a second incompatible type.
        let complete = ChatSources {
            generation: 7,
            sources: vec![ChatSource {
                id: "source-1".into(),
                name: "Picture".into(),
                path: "managed/source-1".into(),
                in_context: true,
                kind: "image".into(),
                mime_type: Some("image/png".into()),
                size: Some(42),
                digest: Some("sha256".into()),
                origin: Some("paste".into()),
                ingestion_key: Some("deduplicate".into()),
                available: None,
                unavailable_reason: None,
            }],
        };
        assert_eq!(
            serde_json::to_value(&complete).unwrap(),
            json!({
                "generation": 7,
                "sources": [{
                    "id": "source-1",
                    "name": "Picture",
                    "path": "managed/source-1",
                    "in_context": true,
                    "kind": "image",
                    "mime_type": "image/png",
                    "size": 42,
                    "digest": "sha256",
                    "origin": "paste",
                    "ingestion_key": "deduplicate"
                }]
            })
        );

        let legacy: ChatSources = serde_json::from_value(json!({
            "generation": 2,
            "sources": [{"id": "old", "name": "Folder", "path": "/tmp/source"}]
        }))
        .unwrap();
        assert_eq!(legacy.sources[0].kind, "folder");
        assert_eq!(
            serde_json::to_value(&legacy.sources[0]).unwrap(),
            json!({"id": "old", "name": "Folder", "path": "/tmp/source", "in_context": true, "kind": "folder"})
        );

        assert!(!source("folder", "/tmp/source").is_managed_file());
        assert!(source("file", "managed/file").is_managed_file());
        assert!(source("image", "managed/image").is_managed_file());
        assert!(!source("document", "document://library/doc-7").is_managed_file());
        assert!(!source("file", "managed/file").is_document());
        let document = source("document", "document://library/doc-7");
        assert!(document.is_document());
        assert_eq!(document.referenced_document(), Some("doc-7"));
        assert_eq!(source("document", "/tmp/doc-7").referenced_document(), None);
        assert_eq!(
            source("folder", "document://library/doc-7").referenced_document(),
            None
        );

        fn accepts_compatibility_type(_: crate::local_sources::ChatSource) {}
        accepts_compatibility_type(document);
    }
}
