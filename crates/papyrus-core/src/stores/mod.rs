//! Portable, instance-scoped domain stores parameterized over `Arc<dyn BlobStore>`
//! with zero process-wide statics (REQ-PAP-442, DET-PAP-460).

pub mod documents;
pub mod json_blob;
pub mod preferences;
pub mod profile;

pub use documents::{BlobDocument, BlobDocumentMeta, BlobDocumentStore, CoreChatTurn};
pub use json_blob::{CoreStoreError, JsonBlob, Versioned};
pub use preferences::{
    BlobFolderStore, BlobShieldChoicesStore, BlobToolSettingsStore, BlobUiPreferencesStore,
    CoreCloudUploadSettings, CoreFolderIndex, CoreFolderRecord, CoreIllustrationProvider,
    CoreIllustrationSettings, CoreLibrarySearchSettings, CoreSearchScope, CoreShieldChoice,
    CoreToolSettings,
};
pub use profile::{BlobProfileStore, CoreIdentityIndex, CoreIdentityRecord, CoreProfileRecord};
