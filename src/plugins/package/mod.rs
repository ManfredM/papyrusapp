//! Pure Agent Plugin package intake and validation (DET-PAP-192).

pub mod limits;
pub mod manifest;
pub mod schema;
pub mod snapshot;

pub use manifest::{
    validate_manifest, ManifestDiagnostic, ManifestValidation, PluginAuthor, PluginManifest,
};
pub use schema::{MCP_SCHEMA_ID, PLUGIN_SCHEMA_ID};
pub use snapshot::{PackageIntake, SelectedDirectory, SnapshotError, SourceMetadata, StagedPlugin};
