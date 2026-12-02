//! Local-source consent and failure contracts (REQ-PAP-083, REQ-PAP-109).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub(crate) struct SymlinkApproval {
    pub(crate) source_id: String,
    pub(crate) link_path: String,
    pub(crate) target_path: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SymlinkConsentPrompt {
    pub request_id: String,
    pub link_path: String,
    pub target_path: String,
    pub target_kind: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SymlinkConsentDecision {
    Deny,
    Once,
    Always,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FolderSelectionPrompt {
    pub request_id: String,
    pub name: String,
    pub path: String,
    /// DD-131: what a search of this folder would have to walk, measured before
    /// the author approves it. Papyrus passes no judgment on which directories
    /// are worth entering — it states the size and leaves the choice where it
    /// belongs, with the person who knows what they are looking for.
    #[serde(default)]
    pub measured: crate::local_search::FolderMeasurement,
}

/// Issue #1424: one chosen folder or file, named for the confirmation.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceSelectionItem {
    pub name: String,
    pub path: String,
    /// `folder` or `file`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<crate::local_search::FolderMeasurement>,
}

/// Issue #1424 / REQ-PAP-083: a pending selection of folders and files that
/// one decision attaches together or not at all.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SourceSelectionPrompt {
    pub request_id: String,
    pub items: Vec<SourceSelectionItem>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FolderSelectionDecision {
    Allow,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct SymlinkEncounter {
    pub(crate) approval: SymlinkApproval,
    pub(crate) target_kind: String,
}

#[derive(Debug)]
pub enum SourceError {
    InvalidDocument,
    DocumentNotFound,
    SourceNotFound,
    InvalidPath(String),
    InvalidRange(String),
    /// REQ-PAP-152: a search argument or pattern the tool cannot honour. Its
    /// message is written for the model, which has to fix the call.
    Search(String),
    /// A tool argument the model got wrong, decided before any capability is
    /// touched. Distinct from `InvalidPath` because nothing was resolved.
    Argument(String),
    /// The user answered the symbolic-link question with **Don't allow**. Not a
    /// failure: a decision, and the record should read like one.
    SymlinkDeclined,
    /// The symbolic-link question went unanswered — dismissed, or timed out.
    /// Fails closed, and says which of the two it was rather than implying the
    /// user refused.
    SymlinkUnanswered,
    ConsentRequired(SymlinkEncounter),
    ConsentNotFound,
    FolderSelectionNotFound,
    DownloadDestinationNotFound,
    ExportOfferNotFound,
    Revoked,
    /// REQ-PAP-153: a referenced document is gone. Decided at every access
    /// rather than once, because DD-097 makes a reference a live pointer — so
    /// the honest answer to "read it" is that it is no longer there, never a
    /// stale copy.
    ReferenceMissing,
    /// The referenced document was put away after the reference was made
    /// (DD-100). Distinguished from missing because it is recoverable and the
    /// reader can be told how.
    ReferenceArchived,
    /// The referenced document's package cannot be read or is not intelligible.
    ReferenceUnreadable(String),
    /// Referencing the chat's own document, refused at attach time: the chat
    /// already reads that document through `get_outline`, and a second,
    /// disagreeing view of it helps nobody.
    ReferenceSelf,
    /// Issue #1424: the original's sources changed after the author was asked
    /// what a copy may keep, so the answer no longer covers what is there.
    SourcesChanged,
    /// Issue #1434: the library folder a source names no longer exists, or
    /// this store was given no folder index to resolve it with.
    LibraryFolderMissing,
    Io(std::io::Error),
    Corrupt(String),
    Picker(String),
}

impl SourceError {
    /// REQ-PAP-109 / DET-PAP-078: the stable name of this condition, so the
    /// reader is told what happened in their own language while the English
    /// stays the durable record and the fallback.
    ///
    /// Deliberately a total match with no wildcard arm: a new variant then
    /// cannot compile without someone deciding what the user should be told,
    /// which is the compiler doing work that review habit would otherwise have
    /// to do every time.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidDocument => "invalid_document",
            Self::DocumentNotFound => "document_not_found",
            Self::SourceNotFound => "source_not_attached",
            // The three message-carrying variants say different things at
            // different call sites, so their own text is the only accurate
            // wording. The code marks them as such rather than pretending a
            // single sentence covers each — REQ-PAP-109's explicit provision
            // for a condition whose detail is inherently dynamic.
            Self::InvalidPath(_) => "invalid_path",
            Self::InvalidRange(_) => "invalid_range",
            Self::Search(_) => "search_argument",
            Self::Argument(_) => "invalid_argument",
            Self::SymlinkDeclined => "symlink_declined",
            Self::SymlinkUnanswered => "symlink_unanswered",
            Self::ConsentRequired(_) => "consent_required",
            Self::ConsentNotFound => "consent_not_pending",
            Self::FolderSelectionNotFound => "folder_selection_not_pending",
            Self::DownloadDestinationNotFound => "download_destination_not_pending",
            Self::ExportOfferNotFound => "export_offer_not_pending",
            Self::Revoked => "revoked_mid_read",
            Self::ReferenceMissing => "reference_missing",
            Self::ReferenceArchived => "reference_archived",
            Self::ReferenceUnreadable(_) => "reference_unreadable",
            Self::ReferenceSelf => "reference_self",
            Self::SourcesChanged => "sources_changed",
            Self::LibraryFolderMissing => "library_folder_missing",
            Self::Io(_) => "local_file_error",
            Self::Corrupt(_) => "corrupt",
            Self::Picker(_) => "picker",
        }
    }

    /// DET-PAP-300: model-visible recovery envelope. Human disclosure still
    /// uses Display. Authorized next steps never name sources outside scope.
    pub fn model_envelope(&self, authorized: &[String]) -> String {
        let retryable = matches!(
            self,
            Self::SourceNotFound
                | Self::InvalidPath(_)
                | Self::InvalidRange(_)
                | Self::Search(_)
                | Self::Argument(_)
        );
        let refresh_scope = matches!(self, Self::Revoked | Self::SourceNotFound);
        let compact: Vec<&String> = authorized.iter().take(32).collect();
        let next = match self {
            Self::SourceNotFound if !compact.is_empty() => {
                "use a source id from authorized".to_string()
            }
            Self::SourceNotFound => {
                "this needs a change in the chat sources before retrying".to_string()
            }
            _ => self.to_string(),
        };
        let mut payload = serde_json::json!({
            "v": 1,
            "reason": self.code(),
            "retryable": retryable,
            "refresh_scope": refresh_scope,
            "next": next,
        });
        if retryable && !compact.is_empty() {
            payload["authorized"] = serde_json::json!(compact);
        }
        format!("error: {payload}")
    }
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDocument => write!(f, "invalid document id"),
            Self::DocumentNotFound => write!(f, "document not found"),
            Self::SourceNotFound => write!(f, "source is not attached to this chat"),
            Self::InvalidPath(message)
            | Self::InvalidRange(message)
            | Self::Search(message)
            | Self::Argument(message)
            | Self::Corrupt(message) => f.write_str(message),
            Self::SymlinkDeclined => write!(f, "user declined symbolic-link access"),
            Self::SymlinkUnanswered => {
                write!(f, "symbolic-link consent timed out or was dismissed")
            }
            Self::ConsentRequired(encounter) => write!(
                f,
                "symbolic link requires user approval: {} -> {}",
                encounter.approval.link_path, encounter.approval.target_path
            ),
            Self::ConsentNotFound => write!(f, "symlink consent request is no longer pending"),
            Self::FolderSelectionNotFound => {
                write!(f, "folder selection request is no longer pending")
            }
            Self::DownloadDestinationNotFound => {
                write!(f, "download destination is no longer pending")
            }
            Self::ExportOfferNotFound => write!(f, "the folder offer is no longer pending"),
            Self::Revoked => write!(f, "folder access was removed before the read completed"),
            Self::ReferenceMissing => write!(
                f,
                "the referenced document no longer exists in this library"
            ),
            Self::ReferenceArchived => write!(
                f,
                "the referenced document has been archived and is no longer readable from this chat"
            ),
            Self::ReferenceUnreadable(message) => {
                write!(f, "the referenced document cannot be read: {message}")
            }
            Self::ReferenceSelf => write!(
                f,
                "this chat's own document cannot be referenced; it is already open here"
            ),
            Self::SourcesChanged => write!(
                f,
                "this document's folders and files changed while the copy was being prepared"
            ),
            Self::LibraryFolderMissing => write!(f, "that folder is no longer in the library"),
            Self::Io(error) => write!(f, "local file error: {error}"),
            Self::Picker(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SourceError {}

impl From<std::io::Error> for SourceError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
