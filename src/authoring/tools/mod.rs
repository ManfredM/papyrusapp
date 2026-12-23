//! Provider-neutral model-tool contracts owned by authoring capabilities.

mod catalogue;
pub(crate) mod execution;
pub(crate) mod listening;
mod source_contract;

pub(crate) const FILE_READ_VALID_ARGUMENTS: &str = r#"use {"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"bytes","offset":0,"count":262144} or {"source_id":"SOURCE_ID","path":"relative/file.txt","range_mode":"lines","offset":1,"count":200}; byte offsets are zero-based, line offsets are one-based, and count must be positive"#;

pub use catalogue::{
    compose_tool_specs, configure_skill_tool_specs, cut_and_paste_tool_spec,
    generate_illustration_tool_spec, helper_tool_specs, helper_tool_specs_with_capabilities,
    helper_tool_specs_with_native_capabilities, inspection_tool_specs, listening_tool_spec,
    read_report_tool_spec, screenshot_document_tool_spec, tool_specs, unique_tool_specs,
    upload_tool_spec, view_image_tool_spec, website_tool_specs,
};
#[cfg(test)]
pub(crate) use execution::run_cut_and_paste;
pub(crate) use execution::{
    arg_str, await_symlink_consent, file_read_range, normalize_handle, outline_part,
    run_apply_design, run_attach_library_source, run_create_document, run_create_version,
    run_cut_and_paste_guarded, run_find_library_documents, run_generate_illustration_guarded,
    run_insert_image, run_insert_image_from_url_guarded, run_open_document, run_rename_document,
    run_set_document_state, search_request, AttachLibrarySourcesRequest, CreatedDocumentRequest,
    OpenDocumentMode, OpenDocumentRequest,
};
pub use execution::{dispatch, dispatch_with_images, ToolOutcome};
#[cfg(test)]
pub use source_contract::take_recent_source_diagnostics;
pub use source_contract::{
    classify_source_id, configure_local_source_tool_specs, configure_source_tool_specs,
    record_source_call_diagnostic, SourceCallDiagnostic, SourceIdMatch,
};

pub(crate) mod library;
pub(crate) mod summary;
