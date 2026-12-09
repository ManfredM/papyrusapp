use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// REQ-PAP-006 (issue #337): the largest document body Papyrus accepts.
///
/// The same bound a peer enforces on an artifact it receives, because a
/// document that cannot be sent is of little use — and one number is one
/// thing to keep true. The shareable rendering adds a bounded envelope (the
/// design stylesheet, the proof block, the banner), so the largest *sendable*
/// body is marginally smaller than the largest savable one; that residue is
/// refused honestly by the send path rather than truncated anywhere.
pub const MAX_DOCUMENT_BYTES: usize = crate::store::MAX_DOCUMENT_BYTES;
const _: () = assert!(MAX_DOCUMENT_BYTES == crate::p2p::MAX_ARTIFACT_BYTES);

use crate::authoring;
use crate::designs::DesignCatalog;
use crate::ledger;
use crate::library_folders::{FolderError, FolderRecord};
use crate::llm::{LlmClient, LlmError, ToolMessage};
use crate::local_sources::{LocalSourceStore, SourceError};
use crate::model_uploads::UploadConsentDecision;
use crate::native_paths::choose_download_directory;
use crate::reviews::{
    new_envelope_payload, source_from_meta, ReceivedCommentDecisionState, ReviewActionJournal,
    ReviewActionProposal, ReviewActionProposalDraft, ReviewActionScope, ReviewDeliveryState,
    ReviewError, SignedReviewEnvelope,
};
use crate::security::{require_local_host_for_port, require_local_origin_for_port, require_token, SessionToken};
use crate::store::{ChatTurn, DocumentMeta, DocumentStore, StoreError, VersionToken};

pub use crate::http::error::ApiError;
use crate::http::document_scope::DocumentState;

// REQ-PAP-096 / DET-PAP-066: immutable server build identity. This is
// intentionally compile-derived rather than an environment or browser flag.
const fn classify_build(debug_assertions: bool, development_build: bool) -> &'static str {
    if debug_assertions || development_build {
        "development"
    } else {
        "release"
    }
}

pub(crate) const BUILD_KIND: &str =
    classify_build(cfg!(debug_assertions), cfg!(feature = "development-build"));

#[cfg(any(debug_assertions, feature = "development-build"))]
pub(crate) const DEVELOPMENT_BRANCH: Option<&str> = Some(env!("PAPYRUS_BUILD_BRANCH"));
#[cfg(not(any(debug_assertions, feature = "development-build")))]
pub(crate) const DEVELOPMENT_BRANCH: Option<&str> = None;

pub use crate::model_registry::{ModelEntry, ModelRegistry};

#[derive(Clone)]
pub struct AppState {
    /// The identity-profile collection (SYS-PAP-042/DET-PAP-060). Every
    /// identity-scoped handle — document store, ledger, key, peers, inbox,
    /// reviews, known authors, chat sources — is resolved through one
    /// immutable per-operation snapshot of the document owner, or the selected
    /// profile for collection operations.
    pub identities: Arc<crate::identities::IdentityRegistry>,
    /// REQ-PAP-090: fixed owner for a document-addressed operation and its workers.
    pub document_owner: Option<Arc<crate::identities::DocumentOwner>>,
    /// Captured owner for a non-document content conversation.
    pub conversation_identity: Option<Arc<crate::identities::IdentityRuntime>>,
    pub designs: Arc<DesignCatalog>,
    /// The sole Agent Plugins lifecycle, projection, and runtime coordinator.
    pub plugins: Arc<crate::plugins::service::PluginService>,
    pub token: Arc<SessionToken>,
    /// The model registry (REQ-PAP-040/064); entry zero is the default.
    pub models: Arc<ModelRegistry>,
    /// Enable the strict structural editing guard (DD-012). Default false.
    pub strict_html: bool,
    /// Ceilings every local-source search runs under (REQ-PAP-152).
    pub search: Arc<crate::local_search::SearchLimits>,
    /// SYS-PAP-052: inspections awaiting a reply from the document canvas.
    pub canvas_inspect: Arc<crate::canvas_inspect::CanvasInspectStore>,
    /// SYS-PAP-241: native screenshot hosts and pending canvas captures.
    pub document_screenshot: Arc<crate::document_screenshot::DocumentScreenshotStore>,
    /// REQ-PAP-021 / issue #448: one-shot decisions that wake a tool loop
    /// paused inside its original response future.
    pub loop_continuations: Arc<crate::tool_loop_continuation::LoopContinuationStore>,
    /// REQ-PAP-458 / issue #2186: one-shot clarifying-question waiters that
    /// pause an in-flight `ask_user` call without timeout.
    pub user_questions: Arc<crate::authoring::questions::UserQuestionStore>,
    /// The speech-model lifecycle status the acquirer maintains
    /// (SYS-PAP-088, DET-PAP-151). Read-only here: the resource reports it.
    pub speech: crate::speech::acquire::SharedSpeechState,
    /// The speech resident (DET-PAP-152, DD-119) — its own admission,
    /// never the chat engine's.
    pub speech_engine: Arc<crate::llm::speech::SpeechEngine>,
    /// Single-use dictation tickets (DET-PAP-154, DD-116): the WebSocket's
    /// companion to the bearer check it cannot carry.
    pub dictation_tickets: Arc<crate::security::DictationTickets>,
    /// DET-PAP-219: `--first-open-guide` presents the walkthrough on this process.
    pub force_first_open_guide: bool,
    /// Set by complete so a reload of this process stays quiet after Skip/Done.
    pub first_open_session_done: Arc<std::sync::atomic::AtomicBool>,
    /// SYS-PAP-130: per-document helper jobs, events, and fill tasks.
    pub helpers: crate::helpers::HelperOrchestrator,
    /// SYS-PAP-168: optional only for non-packaged/developer server launches.
    /// A packaged host with a recorded authority must resolve this before the
    /// identity registry is allowed to open.
    pub protected_library: Option<Arc<crate::protected_library::ProtectedLibraryHandle>>,
}

impl AppState {
    pub(crate) fn provider_host(&self) -> crate::provider_runtime::ProviderHost {
        crate::provider_runtime::ProviderHost {
            models: self.models.clone(),
            identities: self.identities.clone(),
        }
    }

    pub fn presented_first_open_guide(&self) -> crate::identities::first_open::FirstOpenGuide {
        crate::identities::first_open::present(
            self.identities.first_open_guide(),
            self.force_first_open_guide
                && !self
                    .first_open_session_done
                    .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// One immutable identity snapshot per operation (DD-053): the handler
    /// captures it once and never consults mutable global state midway.
    pub fn identity_runtime(&self) -> Arc<crate::identities::IdentityRuntime> {
        self.document_owner.as_ref().map(|owner| owner.runtime.clone())
            .or_else(|| self.conversation_identity.clone())
            .unwrap_or_else(|| self.identities.current())
    }
}
