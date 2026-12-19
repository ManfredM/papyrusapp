//! Shared HTTP error translation (issue #418).

use axum::{
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

use crate::authors::AuthorError;
use crate::designs::DesignError;
use crate::ledger::identity::IdentityError;
use crate::ledger::LedgerError;
use crate::library_folders::FolderError;
use crate::llm::LlmError;
use crate::local_sources::SourceError;
use crate::model_uploads::UploadError;
use crate::reviews::ReviewError;
use crate::store::StoreError;

/// Error mapping per the system design's "Error Handling Strategy".
pub enum ApiError {
    Store(StoreError),
    Folders(FolderError),
    Design(DesignError),
    Llm(LlmError),
    Ledger(LedgerError),
    /// Publication refused because the artifact could never be verified.
    Proof(crate::ledger::proof::ProofError),
    P2p(crate::p2p::P2pError),
    /// Connection-consent errors (DET-PAP-118).
    Consent(crate::consent::ConsentError),
    Author(AuthorError),
    Review(ReviewError),
    Source(SourceError),
    Upload(UploadError),
    Identity(IdentityError),
    /// Multi-identity profile collection errors (DET-PAP-060).
    Identities(crate::identities::IdentitiesError),
    ImageDrop(crate::image_drop::DropError),
    Plugin(crate::plugins::service::PluginServiceError),
    Version(crate::document_versions::VersionError),
    ModelUnavailable {
        reference: Option<String>,
        reason: String,
    },
    BadRequest(String),
    /// REQ-PAP-098: a guarded write arrived without its `If-Match` expectation.
    PreconditionRequired(String),
    /// REQ-PAP-176: a write carrying more than the bound allows. A stated
    /// refusal, never a truncated save.
    PayloadTooLarge(String),
    /// Issue #2380 / REQ-PAP-471 / DET-PAP-495: a delegated handoff targeted a
    /// document that already has an active conversation turn.
    TurnActive,
}

impl From<crate::identities::IdentitiesError> for ApiError {
    fn from(e: crate::identities::IdentitiesError) -> Self {
        ApiError::Identities(e)
    }
}

impl From<crate::identities::CopyError> for ApiError {
    fn from(error: crate::identities::CopyError) -> Self {
        match error {
            crate::identities::CopyError::Identity(error) => Self::Identities(error),
            crate::identities::CopyError::Store(error) => Self::Store(error),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        ApiError::Store(e)
    }
}

impl From<FolderError> for ApiError {
    fn from(error: FolderError) -> Self {
        ApiError::Folders(error)
    }
}

impl From<DesignError> for ApiError {
    fn from(e: DesignError) -> Self {
        ApiError::Design(e)
    }
}

impl From<IdentityError> for ApiError {
    fn from(error: IdentityError) -> Self {
        ApiError::Identity(error)
    }
}

impl From<AuthorError> for ApiError {
    fn from(error: AuthorError) -> Self {
        ApiError::Author(error)
    }
}

impl From<ReviewError> for ApiError {
    fn from(error: ReviewError) -> Self {
        ApiError::Review(error)
    }
}

impl From<SourceError> for ApiError {
    fn from(error: SourceError) -> Self {
        ApiError::Source(error)
    }
}

impl From<UploadError> for ApiError {
    fn from(error: UploadError) -> Self {
        Self::Upload(error)
    }
}

impl From<crate::plugins::service::PluginServiceError> for ApiError {
    fn from(error: crate::plugins::service::PluginServiceError) -> Self {
        Self::Plugin(error)
    }
}

impl From<crate::document_versions::VersionError> for ApiError {
    fn from(error: crate::document_versions::VersionError) -> Self {
        Self::Version(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // DET-PAP-068: a refusal carries the document's current token, so the
        // client recovers without a second request. Read before the match
        // consumes `self`.
        let etag = match &self {
            ApiError::Store(StoreError::VersionMismatch { current }) => Some(current.encode()),
            _ => None,
        };
        let (status, code, message) = match self {
            ApiError::Store(StoreError::NotFound) => (
                StatusCode::NOT_FOUND,
                "not_found",
                "document not found".to_string(),
            ),
            ApiError::Store(StoreError::NotArchived(id)) => (
                StatusCode::CONFLICT,
                "not_archived",
                format!("document '{id}' is not archived — archive it before deleting"),
            ),
            ApiError::Store(StoreError::Immutable(id)) => (
                StatusCode::CONFLICT,
                "immutable_document",
                format!("document '{id}' is immutable — clone it before editing"),
            ),
            ApiError::Store(StoreError::WaitingForDrop(_)) => (
                StatusCode::CONFLICT,
                "waiting_for_drop",
                "This document is locked while waiting for a fill-in response. Revoke the fill-in link first.".to_string(),
            ),
            ApiError::Store(StoreError::LockedContent(reason)) => {
                (StatusCode::CONFLICT, "locked_content", reason)
            }
            ApiError::Store(StoreError::HistoryUnavailable(direction)) => (
                StatusCode::CONFLICT,
                if direction == "undo" {
                    "undo_unavailable"
                } else {
                    "redo_unavailable"
                },
                format!("no {direction} operation is available"),
            ),
            ApiError::Store(StoreError::InvalidState(reason)) => {
                (StatusCode::BAD_REQUEST, "bad_request", reason)
            }
            ApiError::Store(
                error @ (StoreError::StateTooLarge { .. } | StoreError::DocumentTooLarge { .. }),
            ) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                error.to_string(),
            ),
            ApiError::Store(StoreError::InvalidId) => (
                StatusCode::BAD_REQUEST,
                "invalid_id",
                "document id must match [a-z0-9-]{1,64}".to_string(),
            ),
            // REQ-PAP-098: refused because a field this write touches changed
            // since the caller last read the document.
            ApiError::Store(StoreError::VersionMismatch { .. }) => (
                StatusCode::PRECONDITION_FAILED,
                "stale_document",
                "the document changed elsewhere since it was last read".to_string(),
            ),
            ApiError::Store(StoreError::Corrupt(what)) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "corrupt", what)
            }
            ApiError::Store(StoreError::Io(e)) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
            }
            ApiError::Folders(FolderError::NotFound) => (
                StatusCode::NOT_FOUND,
                "folder_not_found",
                "folder not found".to_string(),
            ),
            ApiError::Folders(FolderError::InvalidName) => (
                StatusCode::BAD_REQUEST,
                "folder_invalid_name",
                "folder name must contain 1 to 255 UTF-8 bytes".to_string(),
            ),
            ApiError::Folders(FolderError::DuplicateName) => (
                StatusCode::CONFLICT,
                "folder_name_conflict",
                "a folder with that name already exists here".to_string(),
            ),
            ApiError::Folders(FolderError::NotEmpty) => (
                StatusCode::CONFLICT,
                "folder_not_empty",
                "folder is not empty — move its contents before deleting it".to_string(),
            ),
            ApiError::Folders(FolderError::NoOp) => (
                StatusCode::CONFLICT,
                "folder_no_change",
                "the document is already in that folder".to_string(),
            ),
            ApiError::Folders(FolderError::TooDeep) => (
                StatusCode::CONFLICT,
                "folder_too_deep",
                FolderError::TooDeep.to_string(),
            ),
            ApiError::Folders(FolderError::Cycle) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "folder_cycle",
                "folder hierarchy contains a cycle".to_string(),
            ),
            ApiError::Folders(FolderError::Corrupt(message)) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "folder_corrupt", message)
            }
            ApiError::Folders(FolderError::Json(error)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "folder_corrupt",
                error.to_string(),
            ),
            ApiError::Folders(FolderError::Io(error)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "folder_io_error",
                error.to_string(),
            ),
            ApiError::Plugin(crate::plugins::service::PluginServiceError::ReviewNotFound(
                message,
            )) => (
                StatusCode::NOT_FOUND,
                "plugin_review_not_found",
                format!("plugin review '{message}' was not found"),
            ),
            ApiError::Plugin(
                crate::plugins::service::PluginServiceError::InstallationNotFound(message),
            ) => (
                StatusCode::NOT_FOUND,
                "plugin_not_found",
                format!("plugin installation '{message}' was not found"),
            ),
            ApiError::Plugin(crate::plugins::service::PluginServiceError::ComponentNotFound(
                message,
            )) => (
                StatusCode::NOT_FOUND,
                "plugin_component_not_found",
                format!("plugin component '{message}' was not found"),
            ),
            ApiError::Plugin(crate::plugins::service::PluginServiceError::NotInstallable) => (
                StatusCode::CONFLICT,
                "plugin_not_installable",
                "plugin review is not installable".into(),
            ),
            ApiError::Plugin(crate::plugins::service::PluginServiceError::InvalidState(
                message,
            )) => (StatusCode::CONFLICT, "plugin_invalid_state", message),
            ApiError::Plugin(crate::plugins::service::PluginServiceError::Package(message)) => {
                (StatusCode::BAD_REQUEST, "plugin_validation", message)
            }
            ApiError::Plugin(crate::plugins::service::PluginServiceError::Credential(message)) => {
                (StatusCode::CONFLICT, "plugin_credential", message)
            }
            ApiError::Plugin(crate::plugins::service::PluginServiceError::Storage(message)) => {
                (StatusCode::CONFLICT, "plugin_storage", message)
            }
            ApiError::Proof(e) => (StatusCode::CONFLICT, "unpublishable", e.to_string()),
            ApiError::P2p(crate::p2p::P2pError::Network(e)) => {
                (StatusCode::BAD_GATEWAY, "peer_unreachable", e)
            }
            ApiError::P2p(crate::p2p::P2pError::Invalid(e)) => {
                (StatusCode::BAD_REQUEST, "peer_invalid", e)
            }
            ApiError::P2p(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "peer_error",
                e.to_string(),
            ),
            ApiError::Consent(crate::consent::ConsentError::Invalid(e)) => {
                (StatusCode::BAD_REQUEST, "connection_invalid", e)
            }
            ApiError::Consent(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "connection_error",
                e.to_string(),
            ),
            ApiError::Author(AuthorError::Conflict(message)) => {
                (StatusCode::CONFLICT, "author_label_conflict", message)
            }
            ApiError::Author(AuthorError::Invalid(message)) => {
                (StatusCode::BAD_REQUEST, "author_invalid", message)
            }
            ApiError::Author(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "author_store_error",
                error.to_string(),
            ),
            ApiError::Review(ReviewError::Invalid(message)) => {
                (StatusCode::BAD_REQUEST, "review_invalid", message)
            }
            ApiError::Review(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "review_store_error",
                error.to_string(),
            ),
            ApiError::Source(SourceError::InvalidDocument) => (
                StatusCode::BAD_REQUEST,
                "source_invalid",
                "invalid document id".into(),
            ),
            ApiError::Source(SourceError::InvalidPath(message))
            | ApiError::Source(SourceError::InvalidRange(message)) => {
                (StatusCode::BAD_REQUEST, "source_invalid", message)
            }
            ApiError::Source(SourceError::DocumentNotFound) => (
                StatusCode::NOT_FOUND,
                "not_found",
                "document not found".into(),
            ),
            ApiError::Source(SourceError::SourceNotFound) => (
                StatusCode::NOT_FOUND,
                "source_not_found",
                "source is not attached to this chat".into(),
            ),
            ApiError::Source(SourceError::ConsentNotFound) => (
                StatusCode::NOT_FOUND,
                "source_consent_not_found",
                "symlink consent request is no longer pending".into(),
            ),
            ApiError::Source(SourceError::FolderSelectionNotFound) => (
                StatusCode::NOT_FOUND,
                "folder_selection_not_found",
                "folder selection request is no longer pending".into(),
            ),
            ApiError::Source(SourceError::DownloadDestinationNotFound) => (
                StatusCode::NOT_FOUND,
                "download_destination_not_found",
                "download destination is no longer pending".into(),
            ),
            ApiError::Source(SourceError::ExportOfferNotFound) => (
                StatusCode::NOT_FOUND,
                "export_offer_not_found",
                "the folder offer is no longer pending".into(),
            ),
            ApiError::Source(SourceError::Picker(message)) => {
                (StatusCode::BAD_REQUEST, "folder_picker", message)
            }
            // REQ-PAP-153: attaching a reference can fail for reasons the user
            // caused and can act on, so each gets its own stable code rather
            // than a server error the client can only report verbatim.
            ApiError::Source(error @ SourceError::ReferenceMissing) => (
                StatusCode::NOT_FOUND,
                "reference_missing",
                error.to_string(),
            ),
            ApiError::Source(error @ SourceError::ReferenceArchived) => (
                StatusCode::CONFLICT,
                "reference_archived",
                error.to_string(),
            ),
            ApiError::Source(error @ SourceError::ReferenceSelf) => {
                (StatusCode::BAD_REQUEST, "reference_self", error.to_string())
            }
            ApiError::Source(error @ SourceError::LibraryFolderMissing) => (
                StatusCode::NOT_FOUND,
                "library_folder_missing",
                error.to_string(),
            ),
            ApiError::Source(error @ SourceError::SourcesChanged) => {
                (StatusCode::CONFLICT, "sources_changed", error.to_string())
            }
            ApiError::Source(error @ SourceError::ReferenceUnreadable(_)) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "reference_unreadable",
                error.to_string(),
            ),
            ApiError::Source(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "source_error",
                error.to_string(),
            ),
            ApiError::Upload(UploadError::ConsentNotFound) => (
                StatusCode::NOT_FOUND,
                "upload_consent_not_found",
                "file-upload consent request is no longer pending".into(),
            ),
            ApiError::Upload(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "upload_error",
                error.to_string(),
            ),
            ApiError::Identity(IdentityError::Confirmation(message)) => {
                (StatusCode::BAD_REQUEST, "identity_confirmation", message)
            }
            ApiError::Identity(IdentityError::Crypto(message)) => {
                (StatusCode::BAD_REQUEST, "identity_backup_invalid", message)
            }
            ApiError::Identities(error) => {
                use crate::identities::IdentitiesError as E;
                match error {
                    E::Busy(message) => (StatusCode::CONFLICT, "identity_busy", message),
                    E::NotFound(fingerprint) => (
                        StatusCode::NOT_FOUND,
                        "identity_not_found",
                        format!("no identity has the fingerprint {fingerprint}"),
                    ),
                    E::Conflict(message) => (StatusCode::CONFLICT, "identity_conflict", message),
                    E::Confirmation(message) => {
                        (StatusCode::BAD_REQUEST, "identity_confirmation", message)
                    }
                    E::Invalid(message) => (StatusCode::BAD_REQUEST, "identity_invalid", message),
                    E::Identity(IdentityError::Crypto(message)) => {
                        (StatusCode::BAD_REQUEST, "identity_backup_invalid", message)
                    }
                    E::Identity(IdentityError::Confirmation(message)) => {
                        (StatusCode::BAD_REQUEST, "identity_confirmation", message)
                    }
                    error => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "identity_profile_error",
                        error.to_string(),
                    ),
                }
            }
            ApiError::Identity(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "identity_error",
                error.to_string(),
            ),
            ApiError::ImageDrop(error) => (
                if error == crate::image_drop::DropError::TooLarge {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::UNPROCESSABLE_ENTITY
                },
                error.code(),
                error.message().to_string(),
            ),
            ApiError::Design(DesignError::UnknownDesign(name)) => (
                StatusCode::BAD_REQUEST,
                "unknown_design",
                format!("unknown design '{name}'"),
            ),
            ApiError::Design(DesignError::InvalidInspection(message)) => (
                StatusCode::BAD_REQUEST,
                "invalid_style_inspection",
                message.clone(),
            ),
            // Load errors abort startup (DET-PAP-007); surfacing here would
            // mean a catalogue bug — report it as such, never mask it.
            ApiError::Design(DesignError::Load(msg)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "design_load_error",
                msg.clone(),
            ),
            ApiError::Llm(e) => (StatusCode::BAD_GATEWAY, "llm_unavailable", e.to_string()),
            ApiError::ModelUnavailable { reference, reason } => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": "model_unavailable",
                        "reference": reference,
                        "reason": reason,
                        "message": reason,
                    })),
                )
                    .into_response();
            }
            ApiError::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            ApiError::PreconditionRequired(message) => (
                StatusCode::PRECONDITION_REQUIRED,
                "version_required",
                message,
            ),
            ApiError::PayloadTooLarge(message) => {
                (StatusCode::PAYLOAD_TOO_LARGE, "too_large", message)
            }
            ApiError::Version(err) => {
                use crate::document_versions::VersionError as V;
                match err {
                    V::NotFound(msg) => (StatusCode::NOT_FOUND, "version_not_found", msg),
                    V::Corrupt(msg) => (StatusCode::CONFLICT, "version_corrupt", msg),
                    V::BadRequest(msg) => (StatusCode::BAD_REQUEST, "bad_request", msg),
                    V::Store(store_err) => return ApiError::Store(store_err).into_response(),
                    V::Ledger(ledger_err) => return ApiError::Ledger(ledger_err).into_response(),
                }
            }
            ApiError::Ledger(LedgerError::NotRecorded) => (
                StatusCode::NOT_FOUND,
                "not_recorded",
                "document has no ledger record".to_string(),
            ),
            ApiError::Ledger(LedgerError::DocumentVersionMismatch { current }) => (
                StatusCode::CONFLICT,
                "publication_changed",
                current
                    .map(|version| {
                        format!("the document was already published as version {version}")
                    })
                    .unwrap_or_else(|| "the document publication changed".to_string()),
            ),
            ApiError::Ledger(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "ledger_error",
                e.to_string(),
            ),
            ApiError::TurnActive => (
                StatusCode::CONFLICT,
                "turn_active",
                "That document already has an active conversation turn.".to_string(),
            ),
        };
        let mut response =
            (status, Json(json!({ "error": code, "message": message }))).into_response();
        if let Some(tag) = etag {
            if let Ok(value) = tag.parse() {
                response.headers_mut().insert(header::ETAG, value);
            }
        }
        response
    }
}
