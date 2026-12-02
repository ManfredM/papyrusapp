//! Canonical identity-local style content and persistence adapters.
pub(crate) mod builtins;
pub(crate) mod content;
pub(crate) mod content_tools;
mod model;
mod source;
pub mod specimen;
mod store;
mod validation;
pub use model::{ComposerDrafts, Envelope, ModelSelection, DEFAULT_SAMPLE_HTML};
pub use source::{
    CompiledComponent, ComponentDefinition, Foundation, ItemContent, StyleItem, StyleSource,
    Variant,
};
pub(crate) use store::ContentPreferenceChanges;
pub use store::{
    Destination, PreviewOrigin, RegisterPreview, SelectPreview, StyleWorkspaceError,
    StyleWorkspaceStore,
};
