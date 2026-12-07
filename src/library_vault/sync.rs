//! Desktop bridge over portable `papyrus_core::sync` multi-computer Vault
//! synchronization, conflict-copy resolution, index-first hydration, and
//! opt-in encrypted provider-key sync (REQ-PAP-446, DET-PAP-468, issue #1952).

pub use papyrus_core::sync::{
    build_conflict_copy, is_index_hydration_kind, open_sync_record, open_sync_record_v3,
    plan_index_hydration, seal_sync_record, seal_sync_record_v3, sync_body_hash,
    verify_linked_body_hash, ConflictCopySpec, HydrationPlan, OpenedSyncRecord,
    ProviderKeySyncPolicy, SyncRecordDescriptor, SyncRecordKind, SYNC_RECORD_MAGIC_V3,
};
