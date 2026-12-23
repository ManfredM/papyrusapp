//! Authoring dialog service (SYS-PAP-010, DET-PAP-014): turns dialog into
//! document. Prompt assembly and the DD-007 document-in-markers protocol —
//! pure, unit-testable functions; the chat route (DET-PAP-015) wires them
//! to the LLM trait and the store.

mod call_path;
pub(crate) mod content;
pub(crate) mod delivery_plan;
pub(crate) mod guides;
mod history;
pub mod insights;
pub(crate) mod local_tools;
#[path = "authoring/tools/mod.rs"]
pub(crate) mod model_tools;
pub(crate) mod persistence;
pub(crate) mod prompt;
pub mod questions;
mod script_bridge;
mod tool_loop;
pub(crate) mod turn;
#[cfg(test)]
use model_tools::run_cut_and_paste;
use model_tools::{
    arg_str, await_symlink_consent, file_read_range, normalize_handle, outline_part,
    run_apply_design, run_attach_library_source, run_create_document, run_create_version,
    run_cut_and_paste_guarded, run_find_library_documents, run_generate_illustration_guarded,
    run_insert_image, run_insert_image_from_url_guarded, run_open_document, run_rename_document,
    run_set_document_state, search_request,
};
pub use model_tools::{
    compose_tool_specs, cut_and_paste_tool_spec, generate_illustration_tool_spec,
    helper_tool_specs, helper_tool_specs_with_capabilities,
    helper_tool_specs_with_native_capabilities, unique_tool_specs,
};
pub use model_tools::{dispatch, dispatch_with_images, ToolOutcome};
pub use model_tools::{
    inspection_tool_specs, read_report_tool_spec, screenshot_document_tool_spec, tool_specs,
    upload_tool_spec, view_image_tool_spec,
};
#[allow(unused_imports)]
pub(crate) use model_tools::{
    AttachLibrarySourcesRequest, CreatedDocumentRequest, OpenDocumentMode, OpenDocumentRequest,
};
pub use prompt::{
    build_request, extract_document, extract_reply, integrations_prompt_section,
    skills_prompt_section, source_prompt_section, tool_system_prompt, DOC_CLOSE, DOC_OPEN,
};
use std::time::SystemTime;
pub(crate) use tool_loop::live_document_mutation_effect;
use tool_loop::{
    changes_for, elide_oldest_exchanges, is_write_tool, monitored_exit, record_usage_call,
    ToolLoopMonitor,
};
#[cfg(test)]
use tool_loop::{message_chars, ELISION_NOTE};
pub use tool_loop::{run_tool_loop, ToolLoopResult};
pub use turn::{
    run_tool_loop_with_sources, run_tool_loop_with_sources_and_browser, ActiveVersionView,
    BrowserContext, InspectContext, UploadContext,
};
pub(crate) use turn::{IllustrationContext, LoopContinuationContext};

use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;

use crate::config::ToolLoopConfig;
use crate::designs::Component;
use crate::llm::{
    ChainState, LlmClient, LlmError, TokenUsage, ToolCall, ToolChatResponse, ToolChatStep,
    ToolMessage, ToolSpec, TurnUsage,
};
use crate::local_search::{MatchMode, SearchLimits, SearchRequest};
use crate::local_sources::{
    FileReadRange, LocalSourceStore, PreparedUpload, SymlinkConsentDecision, ToolAccessResult,
};
use crate::model_uploads::{new_disclosure_for, UploadConsentDecision, UploadConsentPrompt};
use crate::plugins::authoring::PluginAuthoringSnapshot;
use crate::store::ChatTurn;
use crate::tools::{self, EditOp};

/// The honesty-guard reply shown when an attempted edit changed nothing
/// (REQ-PAP-021).
pub const UNAPPLIED_REPLY: &str = "I wasn't able to apply that change to the document — it is unchanged. Please try rephrasing what you'd like edited.";
/// The reply for a turn that stopped on a failed model call after edits had
/// already landed (DET-PAP-020 4a, DD-132). It says what the author sees — the
/// answer stopped, the work so far is in the document — and never what went
/// wrong technically; the provider's own words go to the event and the log.
pub const INTERRUPTED_REPLY: &str = "The answer stopped before it was finished, so it may be incomplete. What I had already written into the document has been kept — ask me to continue when you're ready.";

#[cfg(test)]
#[path = "authoring/tests.rs"]
mod tests;

#[cfg(test)]
mod content_loop_tests;

#[cfg(test)]
#[path = "authoring/script_bridge_tests.rs"]
mod script_bridge_tests;

#[cfg(test)]
#[path = "authoring/script_measurement_tests.rs"]
mod script_measurement_tests;
