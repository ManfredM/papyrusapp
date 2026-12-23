//! Papyrus — universal HTML document editor, local server core.
//! Library crate so integration tests (tests/api.rs) can drive the router
//! in-process; the binary in main.rs is a thin bootstrap around this.

pub mod api;
pub mod authoring;
pub mod authors;
pub mod canvas_inspect;
pub mod companion;
pub mod config;
pub mod connection_state;
pub mod consent;
pub mod conversation_live;
pub mod custom_themes;
pub mod deliveries;
pub mod designs;
pub mod doc_images;
pub mod document_diff;
pub mod document_events;
pub mod document_insights;
pub mod document_screenshot;
pub(crate) mod document_state;
pub(crate) mod document_store;
pub mod document_text;
pub mod document_versions;
pub mod drops;
pub mod email_format;
pub mod exports;
pub mod handover;
pub mod helpers;
pub(crate) mod http;
pub mod http_client;
pub mod identities;
pub mod illustrations;
pub mod image_drop;
pub mod inline_edit;
pub(crate) mod javascript_state;
pub mod key_leases;
pub mod ledger;
pub mod library_conversation;
pub mod library_folders;
pub mod library_fs;
pub mod library_preparation;
pub mod library_thumbnails;
pub mod library_vault;
pub mod llm;
pub mod local_search;
pub mod local_sources;
pub mod macos_keychain;
pub mod model_uploads;
pub mod native_engine;
pub(crate) mod native_paths;
pub mod oauth_core;
pub mod openai_oauth;
pub mod p2p;
pub mod parallel_passages;
pub(crate) mod pdf_renderer;
pub(crate) mod peer_transport;
pub mod platform;
pub mod plugins;
pub mod private_fs;
pub mod protected_library;
pub mod reader_access;
pub(crate) mod reader_entries;
pub(crate) mod record_index;
pub mod remote_images;
pub mod reviews;
pub mod runtime_session;
pub mod script_tool;
pub mod search;
pub mod secrets;
pub mod security;
pub mod share;
pub mod shares;
pub mod shield;
pub(crate) mod sources;
pub mod space;
pub mod speech;
pub mod store;
pub mod store_client;
pub mod style_workspace;
pub mod tool_loop_continuation;
pub mod tools;
pub mod turn_stop;
pub mod update_handoff;
pub mod website_browser;
pub mod whats_new;
pub(crate) mod windows_credentials;

/// Temporary diagnostic aid: set `PAPYRUS_DEBUG=1` to print `[papyrus-debug]`
/// lines on stderr tracing a dialog turn through the chat pipeline.
pub fn debug_enabled() -> bool {
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PAPYRUS_DEBUG").is_ok())
}

pub mod model_registry;
pub mod model_selection;
pub mod provider_runtime;

pub(crate) mod ambient;
pub(crate) mod function_model;
pub(crate) mod library_search;
pub(crate) mod tool_controls;
pub(crate) mod ui_preferences;
pub mod web_fonts;

pub mod portable_references;

#[cfg(test)]
mod core_parity_tests;
