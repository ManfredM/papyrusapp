//! Bidirectional per-document and folder synchronization between Desktop
//! (`DocumentStore`, `FolderIndex`) and the Store `/v1/vaults/{id}/records/*`
//! endpoints shared with Papyrus Web (REQ-PAP-446, DET-PAP-468, issue #1964).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use papyrus_core::search::build_doc_search_record;
use papyrus_core::stores::{CoreFolderIndex, CoreFolderRecord};
use papyrus_core::sync::{
    build_conflict_copy, decode_chunked_body_manifest, encode_chunked_body_manifest,
    opaque_doc_slot, open_sync_record_v3, reassemble_chunked_body, seal_sync_record_v3,
    split_body_into_chunks, sync_body_hash, verify_linked_body_hash, SyncRecordDescriptor,
    SYNC_BODY_CHUNK_BYTES, SYNC_BODY_INLINE_MAX_BYTES, SYNC_RECORD_MAX_PLAINTEXT_BYTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::chunks::hex;
use super::keys::VaultKey;
use super::state;
use crate::designs::DesignCatalog;
use crate::handover::HandoverStatement;
use crate::identities::IdentityRuntime;
use crate::library_folders::FolderRecord;
use crate::reader_access::InheritedLock;
use crate::store::{DocumentMeta, DocumentPedigree};
use crate::store_client::{RecordPutResult, StoreClient, VaultSession};

const STATE_FILE: &str = "record-sync.json";
const MAX_RECORD_BODY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncSummary {
    pub pushed: usize,
    pub pulled: usize,
    pub deleted: usize,
    pub conflicts: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RecordSyncState {
    account_id: String,
    #[serde(default)]
    revisions: BTreeMap<String, String>,
    #[serde(default)]
    local_hashes: BTreeMap<String, String>,
    #[serde(default)]
    slot_to_doc_id: BTreeMap<String, String>,
    #[serde(default)]
    sequences: BTreeMap<String, u64>,
}

#[derive(Serialize)]
struct SyncedDocMeta<'a> {
    #[serde(flatten)]
    meta: &'a DocumentMeta,
    body_hash: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    body_chunked: bool,
}

fn serialize_synced_meta(
    meta: &DocumentMeta,
    body_hash: &str,
    body_chunked: bool,
) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&SyncedDocMeta {
        meta,
        body_hash,
        body_chunked,
    })
    .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
struct RemoteDocMeta {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    design: Option<String>,
    #[serde(default)]
    created: Option<String>,
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    immutable: bool,
    #[serde(default)]
    pedigree: Option<DocumentPedigree>,
    #[serde(default)]
    handovers: Vec<HandoverStatement>,
    #[serde(default)]
    inherited_locks: Vec<InheritedLock>,
    #[serde(default)]
    body_hash: Option<String>,
    #[serde(default)]
    body_chunked: bool,
}

fn state_path(support: &Path) -> PathBuf {
    state::directory(support).join(STATE_FILE)
}

fn load_state(support: &Path, account_id: &str) -> RecordSyncState {
    let loaded: RecordSyncState = std::fs::read(state_path(support))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    if loaded.account_id == account_id {
        loaded
    } else {
        RecordSyncState {
            account_id: account_id.to_string(),
            ..Default::default()
        }
    }
}

fn save_state(support: &Path, value: &RecordSyncState) -> Result<(), String> {
    let dir = state::directory(support);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("cannot prepare Vault sync directory: {e}"))?;
    let mut rand_bytes = [0u8; 8];
    let _ = getrandom::fill(&mut rand_bytes);
    let tmp = dir.join(format!(
        ".record-sync-{}-{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(rand_bytes)
    ));
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("cannot save Vault sync state: {e}"))?;
    std::io::Write::write_all(&mut file, &bytes)
        .map_err(|e| format!("cannot save Vault sync state: {e}"))?;
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, state_path(support)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot commit Vault sync state: {e}"));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn design_css_for(designs: &DesignCatalog, design_name: &str) -> (String, String) {
    if let Ok(css) = designs.css(design_name) {
        return (design_name.to_string(), css.to_string());
    }
    let fallback = designs.css("plain").unwrap_or_default().to_string();
    ("plain".to_string(), fallback)
}

fn normalize_remote_meta(
    doc_id: &str,
    raw: &[u8],
    fallback_node: &str,
    designs: &DesignCatalog,
) -> Result<(DocumentMeta, String, Option<String>, bool), String> {
    let parsed: RemoteDocMeta =
        serde_json::from_slice(raw).map_err(|e| format!("invalid synced document meta: {e}"))?;
    if let Some(id) = parsed.id.as_deref() {
        if id != doc_id {
            return Err(format!("mismatched synced meta id '{id}' for '{doc_id}'"));
        }
    }
    let now = crate::store::now_rfc3339();
    let node = parsed
        .node
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "web")
        .unwrap_or(fallback_node)
        .to_string();
    let raw_design = parsed
        .design
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("plain");
    let (design, css) = design_css_for(designs, raw_design);
    let created = parsed
        .created
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| now.clone());
    let modified = parsed
        .modified
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| created.clone());
    let title = parsed
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Untitled document".to_string());
    let body_hash = parsed
        .body_hash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((
        DocumentMeta {
            id: doc_id.to_string(),
            node,
            title,
            design,
            created,
            modified,
            archived: parsed.archived,
            immutable: parsed.immutable,
            pedigree: parsed.pedigree,
            handovers: parsed.handovers,
            inherited_locks: parsed.inherited_locks,
            waiting_drop: None,
            returned_drop: None,
        },
        css,
        body_hash,
        parsed.body_chunked,
    ))
}

fn min_seq_for(sync_state: &RecordSyncState, record_key: &str) -> u64 {
    sync_state
        .sequences
        .get(record_key)
        .copied()
        .unwrap_or(1)
        .max(1)
}

fn next_seq_for(sync_state: &RecordSyncState, record_key: &str) -> u64 {
    sync_state
        .sequences
        .get(record_key)
        .copied()
        .unwrap_or(0)
        .saturating_add(1)
}

fn record_seq_observed(sync_state: &mut RecordSyncState, record_key: &str, seq: u64) {
    let entry = sync_state
        .sequences
        .entry(record_key.to_string())
        .or_insert(0);
    *entry = (*entry).max(seq);
}

fn seal_record_payload(
    vault_key: &VaultKey,
    account_id: &str,
    record_key: &str,
    seq: u64,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| format!("random source failed: {e}"))?;
    seal_sync_record_v3(
        vault_key.expose(),
        account_id,
        record_key,
        seq,
        &nonce,
        plaintext,
    )
    .map_err(|e| format!("failed to encrypt sync record '{record_key}': {e}"))
}

async fn pull_decrypted_record(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    record_key: &str,
    min_seq: u64,
) -> Result<Option<(Vec<u8>, String, u64)>, String> {
    let fetched = client
        .get_vault_record(session, record_key)
        .await
        .map_err(|e| e.message)?;
    let Some((blob, rev, _updated_ms)) = fetched else {
        return Ok(None);
    };
    let opened = open_sync_record_v3(
        vault_key.expose(),
        &session.account_id,
        record_key,
        min_seq,
        &blob,
    )
    .map_err(|e| format!("failed to decrypt sync record '{record_key}': {e}"))?;
    Ok(Some((opened.plaintext, rev, opened.seq)))
}

async fn push_encrypted_record(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    record_key: &str,
    seq: u64,
    plaintext: &[u8],
    expected_revision: Option<&str>,
) -> Result<RecordPutResult, String> {
    if plaintext.len() > SYNC_RECORD_MAX_PLAINTEXT_BYTES {
        return Err(format!(
            "record '{record_key}' exceeds maximum sync record size"
        ));
    }
    let sealed = seal_record_payload(vault_key, &session.account_id, record_key, seq, plaintext)?;
    if sealed.len() >= MAX_RECORD_BODY_BYTES {
        return Err(format!(
            "record '{record_key}' exceeds maximum sync record size"
        ));
    }
    client
        .put_vault_record(session, record_key, sealed, expected_revision)
        .await
        .map_err(|e| e.message)
}

struct LocalDoc {
    meta: DocumentMeta,
    body_html: String,
    meta_bytes: Vec<u8>,
    meta_hash: String,
    body_hash: String,
}

fn scan_local_docs(
    runtime: &IdentityRuntime,
    inline_max_bytes: usize,
) -> Result<BTreeMap<String, LocalDoc>, String> {
    let metas = runtime.store.list().map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for meta in metas {
        let Ok(doc) = runtime.store.read(&meta.id) else {
            continue;
        };
        let body_hash = sync_body_hash(doc.body_html.as_bytes());
        let body_chunked = doc.body_html.len() > inline_max_bytes;
        let meta_bytes = serialize_synced_meta(&doc.meta, &body_hash, body_chunked)?;
        let meta_hash = sha256_hex(&meta_bytes);
        out.insert(
            meta.id.clone(),
            LocalDoc {
                meta: doc.meta,
                body_html: doc.body_html,
                meta_bytes,
                meta_hash,
                body_hash,
            },
        );
    }
    Ok(out)
}

fn doc_hashes_for_stored(
    runtime: &IdentityRuntime,
    doc_id: &str,
    fallback_meta: &DocumentMeta,
    fallback_body: &str,
    inline_max_bytes: usize,
) -> (String, String) {
    if let Ok(doc) = runtime.store.read(doc_id) {
        let body_hash = sync_body_hash(doc.body_html.as_bytes());
        let body_chunked = doc.body_html.len() > inline_max_bytes;
        let meta_bytes =
            serialize_synced_meta(&doc.meta, &body_hash, body_chunked).unwrap_or_default();
        return (sha256_hex(&meta_bytes), body_hash);
    }
    let body_hash = sync_body_hash(fallback_body.as_bytes());
    let body_chunked = fallback_body.len() > inline_max_bytes;
    let meta_bytes =
        serialize_synced_meta(fallback_meta, &body_hash, body_chunked).unwrap_or_default();
    (sha256_hex(&meta_bytes), body_hash)
}

fn local_matches_remote(
    local_meta: &DocumentMeta,
    local_body: &str,
    remote_meta: &DocumentMeta,
    remote_body: &str,
) -> bool {
    remote_meta.title == local_meta.title
        && remote_meta.design == local_meta.design
        && remote_meta.archived == local_meta.archived
        && remote_meta.immutable == local_meta.immutable
        && remote_meta.inherited_locks == local_meta.inherited_locks
        && remote_meta.pedigree == local_meta.pedigree
        && remote_meta.handovers == local_meta.handovers
        && remote_body == local_body
}

fn remote_chunk_keys_for_slot(
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    slot: &str,
) -> Vec<(String, String)> {
    let prefix = format!("doc/{slot}/asset/bc-");
    remote_map
        .iter()
        .filter(|(k, r)| !r.deleted && k.starts_with(&prefix))
        .map(|(k, r)| (k.clone(), r.revision.clone()))
        .collect()
}

fn clear_slot_chunk_state(sync_state: &mut RecordSyncState, slot: &str) {
    let prefix = format!("doc/{slot}/asset/bc-");
    sync_state.revisions.retain(|k, _| !k.starts_with(&prefix));
    sync_state
        .local_hashes
        .retain(|k, _| !k.starts_with(&prefix));
}

async fn cleanup_stale_body_chunks(
    client: &StoreClient,
    session: &VaultSession,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    slot: &str,
    keep_keys: &BTreeSet<String>,
    sync_state: &mut RecordSyncState,
) {
    for (key, rev) in remote_chunk_keys_for_slot(remote_map, slot) {
        if keep_keys.contains(&key) {
            continue;
        }
        let _ = client.delete_vault_record(session, &key, Some(&rev)).await;
        sync_state.revisions.remove(&key);
        sync_state.local_hashes.remove(&key);
    }
}

#[allow(clippy::too_many_arguments)]
async fn push_doc_body(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    slot: &str,
    body_key: &str,
    body_html: &str,
    expected_body_rev: Option<&str>,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    sync_state: &mut RecordSyncState,
    inline_max_bytes: usize,
    chunk_bytes: usize,
) -> Result<(RecordPutResult, u64, bool, BTreeSet<String>), String> {
    if body_html.len() <= inline_max_bytes {
        let body_seq = next_seq_for(sync_state, body_key);
        let put = push_encrypted_record(
            client,
            session,
            vault_key,
            body_key,
            body_seq,
            body_html.as_bytes(),
            expected_body_rev,
        )
        .await?;
        return Ok((put, body_seq, false, BTreeSet::new()));
    }
    let (manifest, payloads) = split_body_into_chunks(slot, body_html.as_bytes(), chunk_bytes)?;
    let mut keep_keys = BTreeSet::new();
    for (chunk_key, slice) in payloads {
        keep_keys.insert(chunk_key.clone());
        if remote_map.get(&chunk_key).is_some_and(|r| !r.deleted) {
            continue;
        }
        let chunk_seq = next_seq_for(sync_state, &chunk_key);
        match push_encrypted_record(
            client, session, vault_key, &chunk_key, chunk_seq, slice, None,
        )
        .await?
        {
            RecordPutResult::Ok { revision, .. } => {
                record_seq_observed(sync_state, &chunk_key, chunk_seq);
                sync_state.revisions.insert(chunk_key, revision);
            }
            RecordPutResult::Conflict {
                current_revision, ..
            } => {
                if let Some(rev) = current_revision {
                    sync_state.revisions.insert(chunk_key, rev);
                }
            }
        }
    }
    let manifest_bytes = encode_chunked_body_manifest(&manifest)?;
    let body_seq = next_seq_for(sync_state, body_key);
    let put = push_encrypted_record(
        client,
        session,
        vault_key,
        body_key,
        body_seq,
        &manifest_bytes,
        expected_body_rev,
    )
    .await?;
    Ok((put, body_seq, true, keep_keys))
}

#[allow(clippy::too_many_arguments)]
async fn pull_doc_body(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    slot: &str,
    body_key: &str,
    remote_body_hash: Option<&str>,
    remote_body_chunked: bool,
    sync_state: &mut RecordSyncState,
) -> Result<Option<(String, String, u64)>, String> {
    let body_min_seq = min_seq_for(sync_state, body_key);
    let Some((body_plain, body_rev, body_seq)) =
        pull_decrypted_record(client, session, vault_key, body_key, body_min_seq).await?
    else {
        return Ok(None);
    };
    if !remote_body_chunked {
        verify_linked_body_hash(remote_body_hash, &body_plain)?;
        let body_html = String::from_utf8_lossy(&body_plain).into_owned();
        return Ok(Some((body_html, body_rev, body_seq)));
    }
    let manifest = decode_chunked_body_manifest(slot, remote_body_hash, &body_plain)?;
    let mut payloads = Vec::with_capacity(manifest.chunks.len());
    let mut observed_chunks = Vec::with_capacity(manifest.chunks.len());
    for chunk in &manifest.chunks {
        let min_seq = min_seq_for(sync_state, &chunk.key);
        let Some((chunk_plain, chunk_rev, chunk_seq)) =
            pull_decrypted_record(client, session, vault_key, &chunk.key, min_seq).await?
        else {
            return Err(format!("missing synced body chunk '{}'", chunk.key));
        };
        payloads.push(chunk_plain);
        observed_chunks.push((chunk.key.clone(), chunk_rev, chunk_seq));
    }
    let assembled = reassemble_chunked_body(&manifest, &payloads)?;
    for (chunk_key, chunk_rev, chunk_seq) in observed_chunks {
        record_seq_observed(sync_state, &chunk_key, chunk_seq);
        if !chunk_rev.is_empty() {
            sync_state.revisions.insert(chunk_key, chunk_rev);
        }
    }
    let body_html = String::from_utf8_lossy(&assembled).into_owned();
    Ok(Some((body_html, body_rev, body_seq)))
}

fn parse_doc_slot_from_key(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("doc/")?;
    let (slot, suffix) = rest.split_once('/')?;
    if matches!(suffix, "meta" | "body" | "search") && crate::store::valid_id(slot) {
        Some(slot)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
async fn push_doc_search_record(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    slot: &str,
    doc_id: &str,
    title: &str,
    body_html: &str,
    remote_search_rev: Option<&str>,
    sync_state: &mut RecordSyncState,
) -> Result<(), String> {
    let search_key = format!("doc/{slot}/search");
    let record = build_doc_search_record(doc_id, title, body_html);
    let search_bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
    if search_bytes.len() > SYNC_RECORD_MAX_PLAINTEXT_BYTES {
        return Ok(());
    }
    let search_hash = sha256_hex(&search_bytes);
    let already_synced = remote_search_rev.is_some()
        && sync_state
            .local_hashes
            .get(&search_key)
            .is_some_and(|h| h == &search_hash);
    if already_synced {
        return Ok(());
    }
    let next_seq = next_seq_for(sync_state, &search_key);
    let first = push_encrypted_record(
        client,
        session,
        vault_key,
        &search_key,
        next_seq,
        &search_bytes,
        remote_search_rev,
    )
    .await?;
    let final_res = match first {
        RecordPutResult::Ok { .. } => first,
        RecordPutResult::Conflict {
            current_revision: Some(cur),
            ..
        } => {
            push_encrypted_record(
                client,
                session,
                vault_key,
                &search_key,
                next_seq,
                &search_bytes,
                Some(&cur),
            )
            .await?
        }
        other => other,
    };
    if let RecordPutResult::Ok { revision, .. } = final_res {
        record_seq_observed(sync_state, &search_key, next_seq);
        sync_state.revisions.insert(search_key.clone(), revision);
        sync_state.local_hashes.insert(search_key, search_hash);
    }
    Ok(())
}

fn resolve_remote_doc_id(
    vault_key: &VaultKey,
    account_id: &str,
    slot: &str,
    meta_bytes: &[u8],
) -> Result<String, String> {
    let parsed: RemoteDocMeta = serde_json::from_slice(meta_bytes)
        .map_err(|e| format!("invalid synced document meta: {e}"))?;
    let doc_id = match parsed
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => {
            if !crate::store::valid_id(id) {
                return Err(format!("invalid synced meta id '{id}'"));
            }
            let expected_slot =
                opaque_doc_slot(vault_key.expose(), account_id, id).map_err(|e| e.to_string())?;
            if slot != expected_slot && slot != id {
                return Err(format!(
                    "mismatched opaque slot '{slot}' for meta id '{id}'"
                ));
            }
            id.to_string()
        }
        None => {
            if !crate::store::valid_id(slot) {
                return Err(format!("invalid synced slot '{slot}'"));
            }
            slot.to_string()
        }
    };
    Ok(doc_id)
}

type LocalFoldersSnapshot = (Vec<FolderRecord>, BTreeMap<String, String>, Vec<u8>, String);

fn serialize_local_folders(runtime: &IdentityRuntime) -> Result<LocalFoldersSnapshot, String> {
    let (folders, assignments) = runtime
        .folders
        .export_snapshot()
        .map_err(|e| e.to_string())?;
    let core_folders: Vec<CoreFolderRecord> = folders
        .iter()
        .map(|f| CoreFolderRecord {
            id: f.id.clone(),
            parent_id: f.parent_id.clone(),
            name: f.name.clone(),
        })
        .collect();
    let payload = CoreFolderIndex {
        schema: 1,
        folders: core_folders,
        assignments: assignments.clone(),
    };
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let hash = sha256_hex(&bytes);
    Ok((folders, assignments, bytes, hash))
}

/// Issue #2459 / REQ-PAP-446: serialize a local Vault sync write/delete under
/// the protected library's mutation gate and commit it immediately, without
/// holding the gate across any remote HTTP call.
pub(crate) async fn apply_local_protected_mutation<T, F>(
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
    work: F,
) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String>,
{
    let Some(handle) = protected else {
        return work();
    };
    let _gate = handle.lock_mutation().await;
    let Some(library) = handle.active()? else {
        return work();
    };
    if !library.permits_mutation() {
        return Err("protected library is read-only".into());
    }
    let checkpoint = library.mutation_checkpoint()?;
    match work() {
        Ok(value) => {
            tokio::task::spawn_blocking(move || library.commit())
                .await
                .map_err(|e| format!("protected sync commit stopped: {e}"))??;
            Ok(value)
        }
        Err(error) => {
            let _ = library.refuse_failed_mutation(checkpoint);
            Err(error)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn pull_and_write_remote_doc(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
    slot: &str,
    existing_local: Option<&LocalDoc>,
    has_remote_body: bool,
    sync_state: &mut RecordSyncState,
    inline_max_bytes: usize,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<bool, String> {
    let meta_key = format!("doc/{slot}/meta");
    let body_key = format!("doc/{slot}/body");
    let meta_min_seq = min_seq_for(sync_state, &meta_key);
    let Some((meta_plain, meta_rev, meta_seq)) =
        pull_decrypted_record(client, session, vault_key, &meta_key, meta_min_seq).await?
    else {
        return Ok(false);
    };
    let doc_id = resolve_remote_doc_id(vault_key, &session.account_id, slot, &meta_plain)?;
    let (meta, css, remote_body_hash, remote_body_chunked) =
        normalize_remote_meta(&doc_id, &meta_plain, &runtime.fingerprint, designs)?;
    let (body_html, body_rev, body_seq) = if has_remote_body {
        match pull_doc_body(
            client,
            session,
            vault_key,
            slot,
            &body_key,
            remote_body_hash.as_deref(),
            remote_body_chunked,
            sync_state,
        )
        .await?
        {
            Some((body_html, rev, seq)) => (body_html, Some(rev), Some(seq)),
            None => {
                let fallback = existing_local
                    .map(|l| l.body_html.clone())
                    .unwrap_or_default();
                verify_linked_body_hash(remote_body_hash.as_deref(), fallback.as_bytes())?;
                (fallback, None, None)
            }
        }
    } else {
        let fallback = existing_local
            .map(|l| l.body_html.clone())
            .unwrap_or_default();
        verify_linked_body_hash(remote_body_hash.as_deref(), fallback.as_bytes())?;
        (fallback, None, None)
    };
    let unchanged = existing_local
        .is_some_and(|l| local_matches_remote(&l.meta, &l.body_html, &meta, &body_html));
    if !unchanged {
        apply_local_protected_mutation(protected, || {
            runtime
                .store
                .upsert_synced(&meta, &body_html, &css)
                .map_err(|e| e.to_string())
        })
        .await?;
        runtime.document_search.schedule_upsert(doc_id.clone());
    }
    let (meta_hash, body_hash) =
        doc_hashes_for_stored(runtime, &doc_id, &meta, &body_html, inline_max_bytes);
    sync_state.slot_to_doc_id.insert(slot.to_string(), doc_id);
    record_seq_observed(sync_state, &meta_key, meta_seq);
    sync_state.revisions.insert(meta_key.clone(), meta_rev);
    sync_state.local_hashes.insert(meta_key, meta_hash);
    if let Some(rev) = body_rev {
        if let Some(seq) = body_seq {
            record_seq_observed(sync_state, &body_key, seq);
        }
        sync_state.revisions.insert(body_key.clone(), rev);
        sync_state.local_hashes.insert(body_key, body_hash);
    } else {
        sync_state.revisions.remove(&body_key);
        sync_state.local_hashes.insert(body_key, body_hash);
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_conflict_and_save(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
    slot: &str,
    doc_id: &str,
    local: &LocalDoc,
    has_remote_body: bool,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    remote_search_rev: Option<&str>,
    sync_state: &mut RecordSyncState,
    summary: &mut SyncSummary,
    inline_max_bytes: usize,
    chunk_bytes: usize,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<(), String> {
    let meta_key = format!("doc/{slot}/meta");
    let body_key = format!("doc/{slot}/body");
    let meta_min_seq = min_seq_for(sync_state, &meta_key);
    let Some((remote_meta_bytes, remote_meta_rev, remote_meta_seq)) =
        pull_decrypted_record(client, session, vault_key, &meta_key, meta_min_seq).await?
    else {
        return Ok(());
    };
    let (remote_meta, remote_css, remote_body_hash, remote_body_chunked) =
        normalize_remote_meta(doc_id, &remote_meta_bytes, &runtime.fingerprint, designs)?;
    if !has_remote_body {
        // Heal an orphaned remote meta (e.g. from an older interrupted upload)
        // only if its linked body_hash matches the exact local body bytes.
        if verify_linked_body_hash(remote_body_hash.as_deref(), local.body_html.as_bytes()).is_ok()
        {
            if !local_matches_remote(
                &local.meta,
                &local.body_html,
                &remote_meta,
                &local.body_html,
            ) {
                apply_local_protected_mutation(protected, || {
                    runtime
                        .store
                        .upsert_synced(&remote_meta, &local.body_html, &remote_css)
                        .map_err(|e| e.to_string())
                })
                .await?;
                runtime.document_search.schedule_upsert(doc_id.to_string());
            }
            let (body_put, body_seq, uploaded_chunked, keep_keys) = push_doc_body(
                client,
                session,
                vault_key,
                slot,
                &body_key,
                &local.body_html,
                None,
                remote_map,
                sync_state,
                inline_max_bytes,
                chunk_bytes,
            )
            .await?;
            if let RecordPutResult::Ok { revision: brev, .. } = body_put {
                record_seq_observed(sync_state, &body_key, body_seq);
                sync_state.revisions.insert(body_key.clone(), brev);
                if remote_body_chunked != uploaded_chunked {
                    let stored_meta = runtime
                        .store
                        .read(doc_id)
                        .map(|d| d.meta)
                        .unwrap_or_else(|_| remote_meta.clone());
                    let healed_meta_bytes =
                        serialize_synced_meta(&stored_meta, &local.body_hash, uploaded_chunked)?;
                    let meta_seq =
                        next_seq_for(sync_state, &meta_key).max(remote_meta_seq.saturating_add(1));
                    if let RecordPutResult::Ok { revision: mrev, .. } = push_encrypted_record(
                        client,
                        session,
                        vault_key,
                        &meta_key,
                        meta_seq,
                        &healed_meta_bytes,
                        Some(&remote_meta_rev),
                    )
                    .await?
                    {
                        record_seq_observed(sync_state, &meta_key, meta_seq);
                        sync_state.revisions.insert(meta_key.clone(), mrev);
                    }
                } else {
                    record_seq_observed(sync_state, &meta_key, remote_meta_seq);
                    sync_state
                        .revisions
                        .insert(meta_key.clone(), remote_meta_rev);
                }
                let (mh, bh) = doc_hashes_for_stored(
                    runtime,
                    doc_id,
                    &remote_meta,
                    &local.body_html,
                    inline_max_bytes,
                );
                sync_state.local_hashes.insert(meta_key, mh);
                sync_state.local_hashes.insert(body_key, bh);
                cleanup_stale_body_chunks(
                    client, session, remote_map, slot, &keep_keys, sync_state,
                )
                .await;
                if remote_search_rev.is_none() {
                    let _ = push_doc_search_record(
                        client,
                        session,
                        vault_key,
                        slot,
                        doc_id,
                        &remote_meta.title,
                        &local.body_html,
                        None,
                        sync_state,
                    )
                    .await;
                }
                summary.pushed += 1;
            }
            return Ok(());
        }
        verify_linked_body_hash(remote_body_hash.as_deref(), b"")?;
        return Ok(());
    }
    let Some((remote_body, remote_body_rev, remote_body_seq)) = pull_doc_body(
        client,
        session,
        vault_key,
        slot,
        &body_key,
        remote_body_hash.as_deref(),
        remote_body_chunked,
        sync_state,
    )
    .await?
    else {
        return Ok(());
    };

    let same_content = remote_meta.title == local.meta.title
        && remote_meta.design == local.meta.design
        && remote_meta.archived == local.meta.archived
        && remote_body == local.body_html;
    if same_content {
        if !local_matches_remote(&local.meta, &local.body_html, &remote_meta, &remote_body) {
            apply_local_protected_mutation(protected, || {
                runtime
                    .store
                    .upsert_synced(&remote_meta, &remote_body, &remote_css)
                    .map_err(|e| e.to_string())
            })
            .await?;
        }
        let (mh, bh) = doc_hashes_for_stored(
            runtime,
            doc_id,
            &remote_meta,
            &remote_body,
            inline_max_bytes,
        );
        record_seq_observed(sync_state, &meta_key, remote_meta_seq);
        sync_state
            .revisions
            .insert(meta_key.clone(), remote_meta_rev);
        sync_state.local_hashes.insert(meta_key, mh);
        record_seq_observed(sync_state, &body_key, remote_body_seq);
        sync_state
            .revisions
            .insert(body_key.clone(), remote_body_rev);
        sync_state.local_hashes.insert(body_key, bh);
        if remote_search_rev.is_none() {
            let _ = push_doc_search_record(
                client,
                session,
                vault_key,
                slot,
                doc_id,
                &remote_meta.title,
                &remote_body,
                None,
                sync_state,
            )
            .await;
        }
        return Ok(());
    }

    let mut suffix_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut suffix_bytes);
    let now = crate::store::now_rfc3339();
    let date_ymd = &now[..10];
    let spec = build_conflict_copy(
        doc_id,
        &local.meta.title,
        "this computer",
        date_ymd,
        &hex(&suffix_bytes),
    );
    let conflict_meta = DocumentMeta {
        id: spec.doc_id.clone(),
        node: runtime.fingerprint.clone(),
        title: spec.title,
        design: local.meta.design.clone(),
        created: now.clone(),
        modified: now,
        archived: false,
        immutable: false,
        pedigree: local.meta.pedigree.clone(),
        handovers: local.meta.handovers.clone(),
        inherited_locks: local.meta.inherited_locks.clone(),
        waiting_drop: None,
        returned_drop: None,
    };
    let (_d, local_css) = design_css_for(designs, &conflict_meta.design);
    apply_local_protected_mutation(protected, || {
        runtime
            .store
            .upsert_synced(&conflict_meta, &local.body_html, &local_css)
            .map_err(|e| e.to_string())
    })
    .await?;
    runtime
        .document_search
        .schedule_upsert(conflict_meta.id.clone());

    let conflict_body_hash = sync_body_hash(local.body_html.as_bytes());
    let conflict_slot = opaque_doc_slot(vault_key.expose(), &session.account_id, &conflict_meta.id)
        .map_err(|e| e.to_string())?;
    let c_meta_key = format!("doc/{conflict_slot}/meta");
    let c_body_key = format!("doc/{conflict_slot}/body");
    sync_state
        .slot_to_doc_id
        .insert(conflict_slot.clone(), conflict_meta.id.clone());
    if let Ok((RecordPutResult::Ok { revision: brev, .. }, c_body_seq, c_body_chunked, _)) =
        push_doc_body(
            client,
            session,
            vault_key,
            &conflict_slot,
            &c_body_key,
            &local.body_html,
            None,
            remote_map,
            sync_state,
            inline_max_bytes,
            chunk_bytes,
        )
        .await
    {
        record_seq_observed(sync_state, &c_body_key, c_body_seq);
        sync_state.revisions.insert(c_body_key.clone(), brev);
        let conflict_meta_bytes =
            serialize_synced_meta(&conflict_meta, &conflict_body_hash, c_body_chunked)?;
        let c_meta_seq = next_seq_for(sync_state, &c_meta_key);
        if let Ok(RecordPutResult::Ok { revision: mrev, .. }) = push_encrypted_record(
            client,
            session,
            vault_key,
            &c_meta_key,
            c_meta_seq,
            &conflict_meta_bytes,
            None,
        )
        .await
        {
            record_seq_observed(sync_state, &c_meta_key, c_meta_seq);
            sync_state.revisions.insert(c_meta_key.clone(), mrev);
            let (cmh, cbh) = doc_hashes_for_stored(
                runtime,
                &conflict_meta.id,
                &conflict_meta,
                &local.body_html,
                inline_max_bytes,
            );
            sync_state.local_hashes.insert(c_meta_key, cmh);
            sync_state.local_hashes.insert(c_body_key, cbh);
        }
        let _ = push_doc_search_record(
            client,
            session,
            vault_key,
            &conflict_slot,
            &conflict_meta.id,
            &conflict_meta.title,
            &local.body_html,
            None,
            sync_state,
        )
        .await;
    }

    apply_local_protected_mutation(protected, || {
        runtime
            .store
            .upsert_synced(&remote_meta, &remote_body, &remote_css)
            .map_err(|e| e.to_string())
    })
    .await?;
    runtime.document_search.schedule_upsert(doc_id.to_string());
    let (rmh, rbh) = doc_hashes_for_stored(
        runtime,
        doc_id,
        &remote_meta,
        &remote_body,
        inline_max_bytes,
    );
    record_seq_observed(sync_state, &meta_key, remote_meta_seq);
    sync_state
        .revisions
        .insert(meta_key.clone(), remote_meta_rev);
    sync_state.local_hashes.insert(meta_key, rmh);
    record_seq_observed(sync_state, &body_key, remote_body_seq);
    sync_state
        .revisions
        .insert(body_key.clone(), remote_body_rev);
    sync_state.local_hashes.insert(body_key, rbh);
    summary.conflicts += 1;
    summary.pulled += 1;
    summary.pushed += 1;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn sync_folders_record(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    sync_state: &mut RecordSyncState,
    summary: &mut SyncSummary,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<(), String> {
    let key = "folders";
    let (local_folders, local_assignments, local_bytes, local_hash) =
        serialize_local_folders(runtime)?;
    let remote = remote_map.get(key).filter(|r| !r.deleted);
    let prev_rev = sync_state.revisions.get(key).cloned();
    let local_changed = sync_state
        .local_hashes
        .get(key)
        .is_none_or(|h| h != &local_hash);

    match remote {
        None => {
            if !local_folders.is_empty() || !local_assignments.is_empty() || local_changed {
                let next_seq = next_seq_for(sync_state, key);
                if let RecordPutResult::Ok { revision, .. } = push_encrypted_record(
                    client,
                    session,
                    vault_key,
                    key,
                    next_seq,
                    &local_bytes,
                    None,
                )
                .await?
                {
                    record_seq_observed(sync_state, key, next_seq);
                    sync_state.revisions.insert(key.to_string(), revision);
                    sync_state.local_hashes.insert(key.to_string(), local_hash);
                    summary.pushed += 1;
                }
            }
        }
        Some(rem) => {
            let remote_changed = prev_rev.as_deref() != Some(rem.revision.as_str());
            if !remote_changed && !local_changed {
                return Ok(());
            }
            if !remote_changed && local_changed {
                let next_seq = next_seq_for(sync_state, key);
                match push_encrypted_record(
                    client,
                    session,
                    vault_key,
                    key,
                    next_seq,
                    &local_bytes,
                    prev_rev.as_deref(),
                )
                .await?
                {
                    RecordPutResult::Ok { revision, .. } => {
                        record_seq_observed(sync_state, key, next_seq);
                        sync_state.revisions.insert(key.to_string(), revision);
                        sync_state.local_hashes.insert(key.to_string(), local_hash);
                        summary.pushed += 1;
                        return Ok(());
                    }
                    RecordPutResult::Conflict { .. } => {}
                }
            }
            let min_seq = min_seq_for(sync_state, key);
            let Some((remote_plain, remote_rev, remote_seq)) =
                pull_decrypted_record(client, session, vault_key, key, min_seq).await?
            else {
                return Ok(());
            };
            let remote_idx: CoreFolderIndex = serde_json::from_slice(&remote_plain)
                .map_err(|e| format!("invalid synced folders record: {e}"))?;
            let remote_folders: Vec<FolderRecord> = remote_idx
                .folders
                .into_iter()
                .map(|f| FolderRecord {
                    id: f.id,
                    parent_id: f.parent_id,
                    name: f.name,
                })
                .collect();

            if !local_changed || (local_folders.is_empty() && local_assignments.is_empty()) {
                if apply_local_protected_mutation(protected, || {
                    runtime
                        .folders
                        .apply_synced(&remote_folders, &remote_idx.assignments)
                        .map_err(|e| e.to_string())
                })
                .await
                .is_ok()
                {
                    runtime.document_search.schedule_folder_refresh();
                    let (_, _, _, updated_hash) = serialize_local_folders(runtime)?;
                    record_seq_observed(sync_state, key, remote_seq);
                    sync_state.revisions.insert(key.to_string(), remote_rev);
                    sync_state
                        .local_hashes
                        .insert(key.to_string(), updated_hash);
                    summary.pulled += 1;
                }
                return Ok(());
            }

            // Concurrent folder edits: union by folder id + merge assignments, then push.
            let mut merged_folders = BTreeMap::new();
            for f in &local_folders {
                merged_folders.insert(f.id.clone(), f.clone());
            }
            for f in &remote_folders {
                merged_folders.insert(f.id.clone(), f.clone());
            }
            let merged_vec: Vec<FolderRecord> = merged_folders.into_values().collect();
            let mut merged_assign = local_assignments.clone();
            for (d, fid) in &remote_idx.assignments {
                merged_assign.insert(d.clone(), fid.clone());
            }
            if apply_local_protected_mutation(protected, || {
                runtime
                    .folders
                    .apply_synced(&merged_vec, &merged_assign)
                    .map_err(|e| e.to_string())
            })
            .await
            .is_ok()
            {
                runtime.document_search.schedule_folder_refresh();
                let (_, _, merged_bytes, merged_hash) = serialize_local_folders(runtime)?;
                let merged_seq = remote_seq
                    .max(min_seq_for(sync_state, key))
                    .saturating_add(1);
                if let RecordPutResult::Ok { revision, .. } = push_encrypted_record(
                    client,
                    session,
                    vault_key,
                    key,
                    merged_seq,
                    &merged_bytes,
                    Some(&remote_rev),
                )
                .await?
                {
                    record_seq_observed(sync_state, key, merged_seq);
                    sync_state.revisions.insert(key.to_string(), revision);
                    sync_state.local_hashes.insert(key.to_string(), merged_hash);
                    summary.pulled += 1;
                    summary.pushed += 1;
                } else {
                    record_seq_observed(sync_state, key, remote_seq);
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn sync_single_slot(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
    slot: &str,
    local_docs: &BTreeMap<String, LocalDoc>,
    slot_to_local_id: &BTreeMap<String, String>,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    sync_state: &mut RecordSyncState,
    summary: &mut SyncSummary,
    inline_max_bytes: usize,
    chunk_bytes: usize,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<bool, String> {
    let meta_key = format!("doc/{slot}/meta");
    let body_key = format!("doc/{slot}/body");
    let search_key = format!("doc/{slot}/search");
    let r_meta = remote_map.get(&meta_key);
    let r_body = remote_map.get(&body_key);
    let r_search = remote_map.get(&search_key);
    let has_live_meta = r_meta.is_some_and(|r| !r.deleted);
    let has_live_body = r_body.is_some_and(|r| !r.deleted);
    let remote_search_rev = r_search.filter(|r| !r.deleted).map(|r| r.revision.as_str());
    let remote_tombstoned = r_meta.is_some_and(|r| r.deleted);
    let prev_meta_rev = sync_state.revisions.get(&meta_key).cloned();
    let prev_body_rev = sync_state.revisions.get(&body_key).cloned();
    let remote_changed = r_meta
        .is_some_and(|r| !r.deleted && prev_meta_rev.as_deref() != Some(r.revision.as_str()))
        || r_body
            .is_some_and(|r| !r.deleted && prev_body_rev.as_deref() != Some(r.revision.as_str()));

    let local_doc_id = slot_to_local_id.get(slot).cloned();
    match local_doc_id.as_deref().and_then(|id| local_docs.get(id)) {
        None => {
            let previously_synced = prev_meta_rev.is_some() || prev_body_rev.is_some();
            if previously_synced && !remote_changed && (has_live_meta || has_live_body) {
                if let Some(rev) = r_meta.filter(|r| !r.deleted).map(|r| r.revision.as_str()) {
                    let _ = client
                        .delete_vault_record(session, &meta_key, Some(rev))
                        .await;
                }
                if let Some(rev) = r_body.filter(|r| !r.deleted).map(|r| r.revision.as_str()) {
                    let _ = client
                        .delete_vault_record(session, &body_key, Some(rev))
                        .await;
                }
                if let Some(rev) = remote_search_rev {
                    let _ = client
                        .delete_vault_record(session, &search_key, Some(rev))
                        .await;
                }
                cleanup_stale_body_chunks(
                    client,
                    session,
                    remote_map,
                    slot,
                    &BTreeSet::new(),
                    sync_state,
                )
                .await;
                sync_state.revisions.remove(&meta_key);
                sync_state.revisions.remove(&body_key);
                sync_state.revisions.remove(&search_key);
                sync_state.local_hashes.remove(&meta_key);
                sync_state.local_hashes.remove(&body_key);
                sync_state.local_hashes.remove(&search_key);
                clear_slot_chunk_state(sync_state, slot);
                sync_state.slot_to_doc_id.remove(slot);
                summary.deleted += 1;
                Ok(true)
            } else if has_live_meta {
                if pull_and_write_remote_doc(
                    client,
                    session,
                    vault_key,
                    runtime,
                    designs,
                    slot,
                    None,
                    has_live_body,
                    sync_state,
                    inline_max_bytes,
                    protected,
                )
                .await?
                {
                    if remote_search_rev.is_none() {
                        if let Some(pulled_id) = sync_state.slot_to_doc_id.get(slot).cloned() {
                            if let Ok(pulled_doc) = runtime.store.read(&pulled_id) {
                                let _ = push_doc_search_record(
                                    client,
                                    session,
                                    vault_key,
                                    slot,
                                    &pulled_doc.meta.id,
                                    &pulled_doc.meta.title,
                                    &pulled_doc.body_html,
                                    None,
                                    sync_state,
                                )
                                .await;
                            }
                        }
                    }
                    summary.pulled += 1;
                    Ok(true)
                } else {
                    Ok(false)
                }
            } else {
                sync_state.revisions.remove(&meta_key);
                sync_state.revisions.remove(&body_key);
                sync_state.revisions.remove(&search_key);
                sync_state.local_hashes.remove(&meta_key);
                sync_state.local_hashes.remove(&body_key);
                sync_state.local_hashes.remove(&search_key);
                clear_slot_chunk_state(sync_state, slot);
                sync_state.slot_to_doc_id.remove(slot);
                Ok(false)
            }
        }
        Some(local) => {
            let doc_id = local.meta.id.clone();
            let meta_dirty = sync_state
                .local_hashes
                .get(&meta_key)
                .is_none_or(|h| h != &local.meta_hash);
            let body_dirty = sync_state
                .local_hashes
                .get(&body_key)
                .is_none_or(|h| h != &local.body_hash);
            let local_changed = meta_dirty || body_dirty;

            if remote_tombstoned && prev_meta_rev.is_some() && !local_changed {
                let _ = apply_local_protected_mutation(protected, || {
                    let _ = runtime.store.delete_synced(&doc_id);
                    let _ = runtime.folders.remove_document(&doc_id);
                    Ok(())
                })
                .await;
                runtime.document_search.schedule_delete(doc_id.clone());
                if let Some(rev) = remote_search_rev {
                    let _ = client
                        .delete_vault_record(session, &search_key, Some(rev))
                        .await;
                }
                cleanup_stale_body_chunks(
                    client,
                    session,
                    remote_map,
                    slot,
                    &BTreeSet::new(),
                    sync_state,
                )
                .await;
                sync_state.revisions.remove(&meta_key);
                sync_state.revisions.remove(&body_key);
                sync_state.revisions.remove(&search_key);
                sync_state.local_hashes.remove(&meta_key);
                sync_state.local_hashes.remove(&body_key);
                sync_state.local_hashes.remove(&search_key);
                clear_slot_chunk_state(sync_state, slot);
                sync_state.slot_to_doc_id.remove(slot);
                summary.deleted += 1;
                Ok(true)
            } else if !has_live_meta {
                // Always upload body/chunks before meta so a failed body upload
                // never leaves an orphaned remote meta without a body.
                let body_expected = r_body.filter(|r| !r.deleted).map(|r| r.revision.as_str());
                let (body_put, body_seq, _body_chunked, keep_keys) = push_doc_body(
                    client,
                    session,
                    vault_key,
                    slot,
                    &body_key,
                    &local.body_html,
                    body_expected,
                    remote_map,
                    sync_state,
                    inline_max_bytes,
                    chunk_bytes,
                )
                .await?;
                let RecordPutResult::Ok { revision: brev, .. } = body_put else {
                    resolve_conflict_and_save(
                        client,
                        session,
                        vault_key,
                        runtime,
                        designs,
                        slot,
                        &doc_id,
                        local,
                        true,
                        remote_map,
                        remote_search_rev,
                        sync_state,
                        summary,
                        inline_max_bytes,
                        chunk_bytes,
                        protected,
                    )
                    .await?;
                    return Ok(true);
                };
                record_seq_observed(sync_state, &body_key, body_seq);
                sync_state.revisions.insert(body_key.clone(), brev);
                let meta_seq = next_seq_for(sync_state, &meta_key);
                let meta_put = push_encrypted_record(
                    client,
                    session,
                    vault_key,
                    &meta_key,
                    meta_seq,
                    &local.meta_bytes,
                    None,
                )
                .await?;
                if let RecordPutResult::Ok { revision: mrev, .. } = meta_put {
                    record_seq_observed(sync_state, &meta_key, meta_seq);
                    sync_state.revisions.insert(meta_key.clone(), mrev);
                    sync_state
                        .local_hashes
                        .insert(meta_key, local.meta_hash.clone());
                    sync_state
                        .local_hashes
                        .insert(body_key, local.body_hash.clone());
                    cleanup_stale_body_chunks(
                        client, session, remote_map, slot, &keep_keys, sync_state,
                    )
                    .await;
                    let _ = push_doc_search_record(
                        client,
                        session,
                        vault_key,
                        slot,
                        &doc_id,
                        &local.meta.title,
                        &local.body_html,
                        remote_search_rev,
                        sync_state,
                    )
                    .await;
                    summary.pushed += 1;
                } else {
                    resolve_conflict_and_save(
                        client,
                        session,
                        vault_key,
                        runtime,
                        designs,
                        slot,
                        &doc_id,
                        local,
                        true,
                        remote_map,
                        remote_search_rev,
                        sync_state,
                        summary,
                        inline_max_bytes,
                        chunk_bytes,
                        protected,
                    )
                    .await?;
                }
                Ok(true)
            } else if !local_changed && !remote_changed {
                if remote_search_rev.is_none() {
                    let _ = push_doc_search_record(
                        client,
                        session,
                        vault_key,
                        slot,
                        &doc_id,
                        &local.meta.title,
                        &local.body_html,
                        None,
                        sync_state,
                    )
                    .await;
                    return Ok(true);
                }
                Ok(false)
            } else if !local_changed && remote_changed {
                if pull_and_write_remote_doc(
                    client,
                    session,
                    vault_key,
                    runtime,
                    designs,
                    slot,
                    Some(local),
                    has_live_body,
                    sync_state,
                    inline_max_bytes,
                    protected,
                )
                .await?
                {
                    if remote_search_rev.is_none() {
                        if let Ok(pulled_doc) = runtime.store.read(&doc_id) {
                            let _ = push_doc_search_record(
                                client,
                                session,
                                vault_key,
                                slot,
                                &pulled_doc.meta.id,
                                &pulled_doc.meta.title,
                                &pulled_doc.body_html,
                                None,
                                sync_state,
                            )
                            .await;
                        }
                    }
                    summary.pulled += 1;
                    Ok(true)
                } else {
                    Ok(false)
                }
            } else if local_changed && !remote_changed {
                let meta_expected = r_meta.filter(|r| !r.deleted).map(|r| r.revision.as_str());
                let body_expected = r_body.filter(|r| !r.deleted).map(|r| r.revision.as_str());
                let meta_pushed = meta_dirty;
                let body_pushed = body_dirty || !has_live_body;
                let mut body_seq = 0u64;
                let mut keep_keys = BTreeSet::new();
                let mut sync_keep_chunks = false;
                let body_put = if body_pushed {
                    let (put, seq, _chunked, keys) = push_doc_body(
                        client,
                        session,
                        vault_key,
                        slot,
                        &body_key,
                        &local.body_html,
                        body_expected,
                        remote_map,
                        sync_state,
                        inline_max_bytes,
                        chunk_bytes,
                    )
                    .await?;
                    body_seq = seq;
                    keep_keys = keys;
                    sync_keep_chunks = true;
                    put
                } else {
                    RecordPutResult::Ok {
                        revision: body_expected.unwrap_or_default().to_string(),
                        updated_ms: 0,
                    }
                };
                if let RecordPutResult::Ok { revision: brev, .. } = body_put {
                    let meta_seq = next_seq_for(sync_state, &meta_key);
                    let meta_put = if meta_pushed {
                        push_encrypted_record(
                            client,
                            session,
                            vault_key,
                            &meta_key,
                            meta_seq,
                            &local.meta_bytes,
                            meta_expected,
                        )
                        .await?
                    } else {
                        RecordPutResult::Ok {
                            revision: meta_expected.unwrap_or_default().to_string(),
                            updated_ms: 0,
                        }
                    };
                    if let RecordPutResult::Ok { revision: mrev, .. } = meta_put {
                        if meta_pushed {
                            record_seq_observed(sync_state, &meta_key, meta_seq);
                        }
                        if body_pushed {
                            record_seq_observed(sync_state, &body_key, body_seq);
                        }
                        if !mrev.is_empty() {
                            sync_state.revisions.insert(meta_key.clone(), mrev);
                        }
                        if !brev.is_empty() {
                            sync_state.revisions.insert(body_key.clone(), brev);
                        }
                        sync_state
                            .local_hashes
                            .insert(meta_key, local.meta_hash.clone());
                        sync_state
                            .local_hashes
                            .insert(body_key, local.body_hash.clone());
                        if sync_keep_chunks {
                            cleanup_stale_body_chunks(
                                client, session, remote_map, slot, &keep_keys, sync_state,
                            )
                            .await;
                        }
                        let _ = push_doc_search_record(
                            client,
                            session,
                            vault_key,
                            slot,
                            &doc_id,
                            &local.meta.title,
                            &local.body_html,
                            remote_search_rev,
                            sync_state,
                        )
                        .await;
                        summary.pushed += 1;
                        return Ok(true);
                    }
                }
                resolve_conflict_and_save(
                    client,
                    session,
                    vault_key,
                    runtime,
                    designs,
                    slot,
                    &doc_id,
                    local,
                    has_live_body,
                    remote_map,
                    remote_search_rev,
                    sync_state,
                    summary,
                    inline_max_bytes,
                    chunk_bytes,
                    protected,
                )
                .await?;
                Ok(true)
            } else {
                resolve_conflict_and_save(
                    client,
                    session,
                    vault_key,
                    runtime,
                    designs,
                    slot,
                    &doc_id,
                    local,
                    has_live_body,
                    remote_map,
                    remote_search_rev,
                    sync_state,
                    summary,
                    inline_max_bytes,
                    chunk_bytes,
                    protected,
                )
                .await?;
                Ok(true)
            }
        }
    }
}

/// Reconcile local documents and folders with the Vault's encrypted `/records/*`
/// index and blobs. Safe to call repeatedly; serializes its own state file.
pub async fn sync_profile_records(
    support: &Path,
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
) -> Result<SyncSummary, String> {
    sync_profile_records_protected(support, client, session, vault_key, runtime, designs, None)
        .await
}

/// Same as [`sync_profile_records`], coordinating local writes and deletes
/// through `protected` when a protected library is active (issue #2459).
pub async fn sync_profile_records_protected(
    support: &Path,
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<SyncSummary, String> {
    sync_profile_records_with_limits(
        support,
        client,
        session,
        vault_key,
        runtime,
        designs,
        SYNC_BODY_INLINE_MAX_BYTES,
        SYNC_BODY_CHUNK_BYTES,
        protected,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn sync_profile_records_with_limits(
    support: &Path,
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    designs: &DesignCatalog,
    inline_max_bytes: usize,
    chunk_bytes: usize,
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
) -> Result<SyncSummary, String> {
    let mut summary = SyncSummary::default();
    let mut sync_state = load_state(support, &session.account_id);

    let remote_list = client
        .list_vault_records(session, 0, None)
        .await
        .map_err(|e| e.message)?;
    let remote_map: BTreeMap<String, SyncRecordDescriptor> = remote_list
        .into_iter()
        .map(|r| (r.key.clone(), r))
        .collect();

    let local_docs = scan_local_docs(runtime, inline_max_bytes)?;
    let mut slot_to_local_id = BTreeMap::new();
    let mut all_slots = BTreeSet::new();
    for id in local_docs.keys() {
        let slot = opaque_doc_slot(vault_key.expose(), &session.account_id, id)
            .map_err(|e| e.to_string())?;
        sync_state.slot_to_doc_id.insert(slot.clone(), id.clone());
        slot_to_local_id.insert(slot.clone(), id.clone());
        all_slots.insert(slot);
    }
    for k in remote_map.keys() {
        if let Some(slot) = parse_doc_slot_from_key(k) {
            all_slots.insert(slot.to_string());
        }
    }
    for k in sync_state.revisions.keys() {
        if let Some(slot) = parse_doc_slot_from_key(k) {
            all_slots.insert(slot.to_string());
        }
    }

    let mut first_error: Option<String> = None;
    let mut unsaved_mutations: usize = 0;
    for slot in all_slots {
        match sync_single_slot(
            client,
            session,
            vault_key,
            runtime,
            designs,
            &slot,
            &local_docs,
            &slot_to_local_id,
            &remote_map,
            &mut sync_state,
            &mut summary,
            inline_max_bytes,
            chunk_bytes,
            protected,
        )
        .await
        {
            Ok(mutated) => {
                if mutated {
                    unsaved_mutations += 1;
                    if unsaved_mutations >= 10 {
                        let _ = save_state(support, &sync_state);
                        unsaved_mutations = 0;
                    }
                }
            }
            Err(err) => {
                eprintln!("[papyrus] Vault record sync failed for slot {slot}: {err}");
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    if let Err(err) = sync_folders_record(
        client,
        session,
        vault_key,
        runtime,
        &remote_map,
        &mut sync_state,
        &mut summary,
        protected,
    )
    .await
    {
        eprintln!("[papyrus] Vault folder sync failed: {err}");
        if first_error.is_none() {
            first_error = Some(err);
        }
    }

    save_state(support, &sync_state)?;
    match first_error {
        Some(err) => Err(err),
        None => Ok(summary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::designs::DesignCatalog;
    use crate::identities::{IdentityRegistry, Transport};
    use crate::library_vault::fake_store::FakeStore;
    use papyrus_core::search::DocSearchRecord;
    use papyrus_core::sync::{opaque_doc_record_keys, opaque_doc_search_key, seal_sync_record};
    use std::sync::Arc;

    fn test_designs() -> DesignCatalog {
        DesignCatalog::load(Path::new("designs")).expect("bundled designs load")
    }

    #[test]
    fn ut_pap_1170_test_designs_loads_from_runtime_path() {
        // CONFORMANCE: REQ-PAP-075 / UT-PAP-1170
        // COUNTEREXAMPLE: using env!(compile-time manifest dir) in src/library_vault/record_sync.rs bakes the compiling checkout path into shared-cache artifacts and fails website/tests/test_build_cache_location_independence.py.
        assert!(test_designs().css("plain").is_ok());
        let src = std::fs::read_to_string(Path::new("src/library_vault/record_sync.rs"))
            .expect("read record_sync.rs from runtime package root");
        assert!(
            !src.contains(concat!("CARGO_MANIFEST_", "DIR")),
            "record_sync.rs must not reference the compile-time manifest directory macro"
        );
    }

    #[tokio::test]
    async fn ut_pap_1154_desktop_bidirectional_record_sync_with_web_format() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: Desktop does not publish documents and folders into /records/*, fails to pull Web-created docs/deletions/folders, or overwrites conflicting offline edits instead of creating a conflict copy.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&support).unwrap();

        let designs = test_designs();
        let identities = Arc::new(
            IdentityRegistry::start(&data, Transport::Disabled)
                .await
                .unwrap(),
        );
        let runtime = identities.current();
        let client = StoreClient::with_origin(&fake.origin);
        fake.allow(&runtime.fingerprint, 1 << 30);

        let vault_key = VaultKey::generate().unwrap();
        client.connect(&runtime.identity, "Desktop").await.unwrap();
        let (account_id, _) = client
            .create_vault(&runtime.fingerprint, "acct000000000000000001", "pk", "{}")
            .await
            .unwrap();
        let desktop_session = client.open_session(&runtime.fingerprint).await.unwrap();
        assert_eq!(desktop_session.account_id, account_id);

        // Desktop creates a folder + document locally and syncs to FakeStore.
        let folder = runtime.folders.create(None, "Notes").unwrap();
        let plain_css = designs.css("plain").unwrap();
        let d_meta = runtime
            .store
            .create("Desktop Draft", "plain", plain_css)
            .unwrap();
        runtime
            .store
            .update(
                &d_meta.id,
                None,
                Some("<p>Desktop text</p>"),
                plain_css,
                None,
            )
            .unwrap();
        runtime
            .folders
            .assign(&d_meta.id, Some(&folder.id))
            .unwrap();

        let s1 = sync_profile_records(
            &support,
            &client,
            &desktop_session,
            &vault_key,
            &runtime,
            &designs,
        )
        .await
        .unwrap();
        assert_eq!(s1.pushed, 2, "1 doc + folders record pushed");

        // Also verify Store's hyphenated "provider-keys" record descriptor deserializes cleanly.
        let mut web_nonce = [7u8; 12];
        let sealed_pks = seal_sync_record(
            vault_key.expose(),
            &account_id,
            "provider-keys",
            &web_nonce,
            b"{\"openai\":\"sk-test\"}",
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(&desktop_session, "provider-keys", sealed_pks, None)
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));

        // Second device ("Web") pushes a new document, assigns it to Notes, and concurrently modifies d_meta.
        let web_doc_id = "web-1122334455667788";
        let (web_meta_key, web_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, web_doc_id).unwrap();
        let (d_meta_key, d_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &d_meta.id).unwrap();
        let d_search_key =
            opaque_doc_search_key(vault_key.expose(), &account_id, &d_meta.id).unwrap();
        let initial_revs = client
            .list_vault_records(&desktop_session, 0, None)
            .await
            .unwrap();
        assert!(initial_revs.iter().any(|r| r.key == d_meta_key));
        assert!(initial_revs.iter().any(|r| r.key == d_body_key));
        assert!(initial_revs.iter().any(|r| r.key == d_search_key));
        let (d_search_plain, _, _) =
            pull_decrypted_record(&client, &desktop_session, &vault_key, &d_search_key, 1)
                .await
                .unwrap()
                .expect("Desktop pushes encrypted doc search index record");
        let parsed_search: DocSearchRecord = serde_json::from_slice(&d_search_plain).unwrap();
        assert_eq!(parsed_search.schema, 1);
        assert_eq!(parsed_search.id, d_meta.id);
        assert_eq!(parsed_search.title, "Desktop Draft");
        assert_eq!(parsed_search.text, "Desktop text");
        assert!(
            initial_revs
                .iter()
                .all(|r| !r.key.contains(&d_meta.id) && !r.key.contains("desktop")),
            "Store record keys must use opaque HMAC slots with no plaintext doc id or title slug"
        );
        let web_body_bytes = b"<p>Written in Chrome</p>";
        let web_meta = serde_json::json!({
            "id": web_doc_id,
            "node": "web",
            "title": "Web Created Note",
            "design": "plain",
            "created": "2026-12-02T20:00:00Z",
            "modified": "2026-12-02T20:00:00Z",
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(web_body_bytes),
        });
        let sealed_w_meta = seal_sync_record(
            vault_key.expose(),
            &account_id,
            &web_meta_key,
            &web_nonce,
            serde_json::to_string(&web_meta).unwrap().as_bytes(),
        )
        .unwrap();
        web_nonce[0] += 1;
        let sealed_w_body = seal_sync_record(
            vault_key.expose(),
            &account_id,
            &web_body_key,
            &web_nonce,
            web_body_bytes,
        )
        .unwrap();
        let web_put_m = client
            .put_vault_record(&desktop_session, &web_meta_key, sealed_w_meta, None)
            .await
            .unwrap();
        assert!(matches!(web_put_m, RecordPutResult::Ok { .. }));
        let web_put_b = client
            .put_vault_record(&desktop_session, &web_body_key, sealed_w_body, None)
            .await
            .unwrap();
        assert!(matches!(web_put_b, RecordPutResult::Ok { .. }));

        // Also simulate concurrent edit on Desktop Draft from Web side + local side:
        let remote_revs: Vec<_> = client
            .list_vault_records(&desktop_session, 0, None)
            .await
            .unwrap();
        let d_meta_rev = remote_revs
            .iter()
            .find(|r| r.key == d_meta_key)
            .unwrap()
            .revision
            .clone();
        let d_body_rev = remote_revs
            .iter()
            .find(|r| r.key == d_body_key)
            .unwrap()
            .revision
            .clone();
        let conflict_remote_body = b"<p>Edited in Safari</p>";
        let conflict_remote_meta = serde_json::json!({
            "id": d_meta.id,
            "node": "web",
            "title": "Desktop Draft",
            "design": "plain",
            "created": d_meta.created,
            "modified": "2026-12-02T20:05:00Z",
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(conflict_remote_body),
        });
        web_nonce[0] += 1;
        let sealed_conflict_meta = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &d_meta_key,
            2,
            &web_nonce,
            serde_json::to_string(&conflict_remote_meta)
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(
                    &desktop_session,
                    &d_meta_key,
                    sealed_conflict_meta,
                    Some(&d_meta_rev),
                )
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));
        web_nonce[0] += 1;
        let sealed_conflict_body = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &d_body_key,
            2,
            &web_nonce,
            conflict_remote_body,
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(
                    &desktop_session,
                    &d_body_key,
                    sealed_conflict_body,
                    Some(&d_body_rev),
                )
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));
        runtime
            .store
            .update(
                &d_meta.id,
                None,
                Some("<p>Edited on Desktop</p>"),
                plain_css,
                None,
            )
            .unwrap();

        let s2 = sync_profile_records(
            &support,
            &client,
            &desktop_session,
            &vault_key,
            &runtime,
            &designs,
        )
        .await
        .unwrap();
        assert_eq!(s2.conflicts, 1);
        assert!(s2.pulled >= 2, "pulled new Web doc + resolved conflict");

        let all_local = runtime.store.list().unwrap();
        assert!(
            all_local
                .iter()
                .any(|m| m.id == web_doc_id && m.title == "Web Created Note"),
            "Web-created doc hydrated into Desktop"
        );
        assert!(
            all_local
                .iter()
                .any(|m| m.title.contains("(conflict from this computer")),
            "concurrent offline edit preserved as sibling conflict copy"
        );
        let kept_remote = runtime.store.read(&d_meta.id).unwrap();
        assert!(kept_remote.body_html.contains("Edited in Safari"));
        // Pulling web_doc_id (pushed without doc/*/search) automatically backfills doc/<slot>/search.
        let web_search_key =
            opaque_doc_search_key(vault_key.expose(), &account_id, web_doc_id).unwrap();
        let (backfilled_plain, _, _) =
            pull_decrypted_record(&client, &desktop_session, &vault_key, &web_search_key, 1)
                .await
                .unwrap()
                .expect("Desktop automatically backfills missing doc/<slot>/search");
        let backfilled_rec: DocSearchRecord = serde_json::from_slice(&backfilled_plain).unwrap();
        assert_eq!(backfilled_rec.id, web_doc_id);
        assert_eq!(backfilled_rec.text, "Written in Chrome");

        // Deleting Web doc remotely removes it from Desktop cleanly.
        let latest_revs = client
            .list_vault_records(&desktop_session, 0, None)
            .await
            .unwrap();
        let web_m_rev = latest_revs
            .iter()
            .find(|r| r.key == web_meta_key)
            .unwrap()
            .revision
            .clone();
        client
            .delete_vault_record(&desktop_session, &web_meta_key, Some(&web_m_rev))
            .await
            .unwrap();

        let s3 = sync_profile_records(
            &support,
            &client,
            &desktop_session,
            &vault_key,
            &runtime,
            &designs,
        )
        .await
        .unwrap();
        assert_eq!(s3.deleted, 1);
        assert!(!runtime
            .store
            .list()
            .unwrap()
            .iter()
            .any(|m| m.id == web_doc_id));
    }

    #[tokio::test]
    async fn ut_pap_1165_record_sync_preserves_inherited_locks() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1165
        // COUNTEREXAMPLE: Vault record sync or conflict-copy creation silently drops DocumentMeta.inherited_locks.
        let designs = test_designs();
        let clone_initial_body =
            "<section data-papyrus-locked=\"\">Locked clause</section><p>Editable part</p>";
        let extracted = crate::reader_access::extract_inherited_locks(clone_initial_body, &[]);
        assert_eq!(extracted.len(), 1);
        let expected_lock = extracted[0].clone();
        let with_locks_json = serde_json::json!({
            "id": "node0001-doc1",
            "title": "Locked Clone",
            "design": "plain",
            "created": "2026-12-03T10:00:00Z",
            "modified": "2026-12-03T10:05:00Z",
            "archived": false,
            "immutable": false,
            "inherited_locks": [expected_lock],
        });
        let (parsed_with_locks, _, _, _) = normalize_remote_meta(
            "node0001-doc1",
            serde_json::to_vec(&with_locks_json).unwrap().as_slice(),
            "node0001",
            &designs,
        )
        .unwrap();
        assert_eq!(
            parsed_with_locks.inherited_locks,
            vec![expected_lock.clone()]
        );

        let without_locks_json = serde_json::json!({
            "id": "node0001-doc0",
            "title": "Legacy Synced Note",
            "design": "plain",
            "created": "2026-12-03T10:00:00Z",
            "modified": "2026-12-03T10:05:00Z",
            "archived": false,
            "immutable": false,
        });
        let (parsed_legacy, _, _, _) = normalize_remote_meta(
            "node0001-doc0",
            serde_json::to_vec(&without_locks_json).unwrap().as_slice(),
            "node0001",
            &designs,
        )
        .unwrap();
        assert!(parsed_legacy.inherited_locks.is_empty());

        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&support).unwrap();

        let identities = Arc::new(
            IdentityRegistry::start(&data, Transport::Disabled)
                .await
                .unwrap(),
        );
        let runtime = identities.current();
        let client = StoreClient::with_origin(&fake.origin);
        fake.allow(&runtime.fingerprint, 1 << 30);

        let vault_key = VaultKey::generate().unwrap();
        client.connect(&runtime.identity, "Desktop").await.unwrap();
        let (account_id, _) = client
            .create_vault(&runtime.fingerprint, "acct000000000000000002", "pk", "{}")
            .await
            .unwrap();
        let session = client.open_session(&runtime.fingerprint).await.unwrap();
        assert_eq!(session.account_id, account_id);

        let plain_css = designs.css("plain").unwrap();
        let mut clone_meta = runtime
            .store
            .create("Locked Clone", "plain", plain_css)
            .unwrap();
        clone_meta.inherited_locks = vec![expected_lock.clone()];
        runtime
            .store
            .upsert_synced(&clone_meta, clone_initial_body, plain_css)
            .unwrap();

        sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
            .await
            .unwrap();

        let (d_meta_key, d_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &clone_meta.id).unwrap();
        let revs = client.list_vault_records(&session, 0, None).await.unwrap();
        let d_meta_rev = revs
            .iter()
            .find(|r| r.key == d_meta_key)
            .unwrap()
            .revision
            .clone();
        let d_body_rev = revs
            .iter()
            .find(|r| r.key == d_body_key)
            .unwrap()
            .revision
            .clone();

        let mut nonce = [9u8; 12];
        let remote_edit_body = b"<p>Remote edit</p>";
        let d_remote_meta = serde_json::json!({
            "id": clone_meta.id,
            "node": "web",
            "title": "Locked Clone",
            "design": "plain",
            "created": clone_meta.created,
            "modified": "2026-12-03T10:08:00Z",
            "archived": false,
            "immutable": false,
            "inherited_locks": [expected_lock],
            "body_hash": sync_body_hash(remote_edit_body),
        });
        let sealed_d_remote_meta = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &d_meta_key,
            2,
            &nonce,
            serde_json::to_string(&d_remote_meta).unwrap().as_bytes(),
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(
                    &session,
                    &d_meta_key,
                    sealed_d_remote_meta,
                    Some(&d_meta_rev)
                )
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));
        nonce[0] += 1;
        let sealed_remote_body = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &d_body_key,
            2,
            &nonce,
            remote_edit_body,
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(&session, &d_body_key, sealed_remote_body, Some(&d_body_rev))
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));

        let remote_lock = InheritedLock {
            anchor: None,
            tag: "style".to_string(),
            digest: "b".repeat(64),
        };
        let web_doc_id = "web00002-locks1";
        let (web_meta_key, web_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, web_doc_id).unwrap();
        let web_body_bytes = b"<p>Remote body</p>";
        let web_meta = serde_json::json!({
            "id": web_doc_id,
            "node": "web",
            "title": "Remote Locked Clone",
            "design": "plain",
            "created": "2026-12-03T10:10:00Z",
            "modified": "2026-12-03T10:10:00Z",
            "archived": false,
            "immutable": false,
            "inherited_locks": [remote_lock],
            "body_hash": sync_body_hash(web_body_bytes),
        });
        nonce[0] += 1;
        let sealed_web_meta = seal_sync_record(
            vault_key.expose(),
            &account_id,
            &web_meta_key,
            &nonce,
            serde_json::to_string(&web_meta).unwrap().as_bytes(),
        )
        .unwrap();
        nonce[0] += 1;
        let sealed_web_body = seal_sync_record(
            vault_key.expose(),
            &account_id,
            &web_body_key,
            &nonce,
            web_body_bytes,
        )
        .unwrap();
        assert!(matches!(
            client
                .put_vault_record(&session, &web_meta_key, sealed_web_meta, None)
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));
        assert!(matches!(
            client
                .put_vault_record(&session, &web_body_key, sealed_web_body, None)
                .await
                .unwrap(),
            RecordPutResult::Ok { .. }
        ));

        runtime
            .store
            .update(
                &clone_meta.id,
                None,
                Some(
                    "<section data-papyrus-locked=\"\">Locked clause</section><p>Offline edit</p>",
                ),
                plain_css,
                None,
            )
            .unwrap();

        let summary =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap();
        assert_eq!(summary.conflicts, 1);

        let all_local = runtime.store.list().unwrap();
        let conflict = all_local
            .iter()
            .find(|m| m.title.contains("(conflict from this computer"))
            .expect("conflict copy created");
        assert_eq!(conflict.inherited_locks, vec![expected_lock]);

        let pulled_remote = runtime.store.read(web_doc_id).unwrap();
        assert_eq!(pulled_remote.meta.inherited_locks, vec![remote_lock]);
    }

    #[tokio::test]
    async fn ut_pap_1154_rejects_sync_record_rollback_downgrade_and_body_splice() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
        // COUNTEREXAMPLE: sync_profile_records accepts a replayed record with lower seq, or hydrates a mismatched meta/body splice where meta.body_hash disagrees with doc/<slot>/body.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&support).unwrap();

        let designs = test_designs();
        let identities = Arc::new(
            IdentityRegistry::start(&data, Transport::Disabled)
                .await
                .unwrap(),
        );
        let runtime = identities.current();
        let client = StoreClient::with_origin(&fake.origin);
        fake.allow(&runtime.fingerprint, 1 << 30);

        let vault_key = VaultKey::generate().unwrap();
        client.connect(&runtime.identity, "Desktop").await.unwrap();
        let (account_id, _) = client
            .create_vault(&runtime.fingerprint, "acct000000000000000003", "pk", "{}")
            .await
            .unwrap();
        let session = client.open_session(&runtime.fingerprint).await.unwrap();

        let doc_id = "web-splice-test-1";
        let (meta_key, body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, doc_id).unwrap();
        let body_v1 = b"<p>Body V1</p>";
        let body_v2 = b"<p>Body V2</p>";
        let mut nonce = [0x44u8; 12];
        let meta_v1 = serde_json::json!({
            "id": doc_id,
            "node": "web",
            "title": "Sync Integrity Test",
            "design": "plain",
            "created": "2026-12-05T10:00:00Z",
            "modified": "2026-12-05T10:00:00Z",
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(body_v1),
        });
        let sealed_meta_v1 = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &meta_key,
            1,
            &nonce,
            serde_json::to_string(&meta_v1).unwrap().as_bytes(),
        )
        .unwrap();
        nonce[0] += 1;
        let sealed_body_v1 = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &body_key,
            1,
            &nonce,
            body_v1,
        )
        .unwrap();
        client
            .put_vault_record(&session, &meta_key, sealed_meta_v1.clone(), None)
            .await
            .unwrap();
        client
            .put_vault_record(&session, &body_key, sealed_body_v1.clone(), None)
            .await
            .unwrap();

        // Sync #1 succeeds at seq=1.
        let s1 = sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
            .await
            .unwrap();
        assert_eq!(s1.pulled, 1);

        // Now advance both meta & body to seq=2 cleanly.
        let revs = client.list_vault_records(&session, 0, None).await.unwrap();
        let m_rev1 = revs
            .iter()
            .find(|r| r.key == meta_key)
            .unwrap()
            .revision
            .clone();
        let b_rev1 = revs
            .iter()
            .find(|r| r.key == body_key)
            .unwrap()
            .revision
            .clone();
        let meta_v2 = serde_json::json!({
            "id": doc_id,
            "node": "web",
            "title": "Sync Integrity Test V2",
            "design": "plain",
            "created": "2026-12-05T10:00:00Z",
            "modified": "2026-12-05T10:02:00Z",
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(body_v2),
        });
        nonce[0] += 1;
        let sealed_meta_v2 = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &meta_key,
            2,
            &nonce,
            serde_json::to_string(&meta_v2).unwrap().as_bytes(),
        )
        .unwrap();
        nonce[0] += 1;
        let sealed_body_v2 = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &body_key,
            2,
            &nonce,
            body_v2,
        )
        .unwrap();
        client
            .put_vault_record(&session, &meta_key, sealed_meta_v2.clone(), Some(&m_rev1))
            .await
            .unwrap();
        client
            .put_vault_record(&session, &body_key, sealed_body_v2.clone(), Some(&b_rev1))
            .await
            .unwrap();
        let s2 = sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
            .await
            .unwrap();
        assert_eq!(s2.pulled, 1);

        // Attack 1: Compromised Store replays seq=1 sealed_body_v1 paired with a fresh revision -> min_seq=2 rejects it!
        let revs2 = client.list_vault_records(&session, 0, None).await.unwrap();
        let b_rev2 = revs2
            .iter()
            .find(|r| r.key == body_key)
            .unwrap()
            .revision
            .clone();
        client
            .put_vault_record(&session, &body_key, sealed_body_v1, Some(&b_rev2))
            .await
            .unwrap();
        let err_replay =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap_err();
        assert!(
            err_replay.contains("failed to decrypt sync record"),
            "{err_replay}"
        );
        assert!(runtime
            .store
            .read(doc_id)
            .unwrap()
            .body_html
            .contains("Body V2"));

        // Attack 2: Compromised Store puts a fresh seq=3 meta claiming body_v1 hash while leaving body_v2 (splice mismatch)!
        let m_rev2 = revs2
            .iter()
            .find(|r| r.key == meta_key)
            .unwrap()
            .revision
            .clone();
        let revs3 = client.list_vault_records(&session, 0, None).await.unwrap();
        let b_rev3 = revs3
            .iter()
            .find(|r| r.key == body_key)
            .unwrap()
            .revision
            .clone();
        client
            .put_vault_record(&session, &body_key, sealed_body_v2, Some(&b_rev3))
            .await
            .unwrap();
        nonce[0] += 1;
        let spliced_meta_v3 = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &meta_key,
            3,
            &nonce,
            serde_json::to_string(&meta_v1).unwrap().as_bytes(),
        )
        .unwrap();
        client
            .put_vault_record(&session, &meta_key, spliced_meta_v3, Some(&m_rev2))
            .await
            .unwrap();
        let err_splice =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap_err();
        assert!(err_splice.contains("body hash"), "{err_splice}");
        assert_eq!(
            runtime.store.read(doc_id).unwrap().meta.title,
            "Sync Integrity Test V2",
            "mismatched splice must not overwrite local document metadata"
        );
    }

    #[tokio::test]
    async fn ut_pap_1259_issue_2377_large_chunked_body_no_rewrite_isolation_and_orphan_recovery() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1259
        // COUNTEREXAMPLE: >16 MiB document bodies fail record sync or leave an orphaned remote meta without body, same_content reconciliation rewrites local document.html/meta.json on disk, a single failing slot prevents other slots and folders from syncing and saving record-sync.json, or matching orphaned meta fails to heal without rewriting local files.
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&support).unwrap();

        let designs = test_designs();
        let identities = Arc::new(
            IdentityRegistry::start(&data, Transport::Disabled)
                .await
                .unwrap(),
        );
        let runtime = identities.current();
        let client = StoreClient::with_origin(&fake.origin);
        fake.allow(&runtime.fingerprint, 1 << 30);

        let vault_key = VaultKey::generate().unwrap();
        client.connect(&runtime.identity, "Desktop").await.unwrap();
        let (account_id, _) = client
            .create_vault(&runtime.fingerprint, "acct000000000000002377", "pk", "{}")
            .await
            .unwrap();
        let session = client.open_session(&runtime.fingerprint).await.unwrap();
        let plain_css = designs.css("plain").unwrap();

        // 1. Create a normal doc, a >16 MiB doc (17 MiB), and another normal doc, plus a folder.
        let doc_a = runtime
            .store
            .create("Alpha Doc", "plain", plain_css)
            .unwrap();
        runtime
            .store
            .update(&doc_a.id, None, Some("<p>Alpha body</p>"), plain_css, None)
            .unwrap();
        let doc_big = runtime.store.create("Big Doc", "plain", plain_css).unwrap();
        let big_body = format!("<p>{}</p>", "X".repeat(17 * 1024 * 1024));
        runtime
            .store
            .update(&doc_big.id, None, Some(&big_body), plain_css, None)
            .unwrap();
        let doc_b = runtime
            .store
            .create("Beta Doc", "plain", plain_css)
            .unwrap();
        runtime
            .store
            .update(&doc_b.id, None, Some("<p>Beta body</p>"), plain_css, None)
            .unwrap();
        let folder = runtime.folders.create(None, "Case Folder").unwrap();
        runtime.folders.assign(&doc_a.id, Some(&folder.id)).unwrap();

        // Initial sync must succeed across all docs including the 17 MiB body and persist record-sync.json.
        let summary =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap();
        assert_eq!(summary.pushed, 4, "3 docs + folders should push");
        assert!(state_path(&support).exists(), "record-sync.json must exist");

        // Verify the big doc's remote body is a PBC1 manifest and its chunks exist under doc/<slot>/asset/bc-*.
        let (big_meta_key, big_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &doc_big.id).unwrap();
        let records = client.list_vault_records(&session, 0, None).await.unwrap();
        let chunk_keys: Vec<_> = records
            .iter()
            .filter(|r| !r.deleted && r.key.contains("/asset/bc-"))
            .map(|r| r.key.clone())
            .collect();
        assert!(
            chunk_keys.len() >= 3,
            "17 MiB body at 8 MiB chunks should produce >= 3 chunks, got {:?}",
            chunk_keys
        );
        let (meta_plain, _, _) =
            pull_decrypted_record(&client, &session, &vault_key, &big_meta_key, 1)
                .await
                .unwrap()
                .unwrap();
        let meta_val: serde_json::Value = serde_json::from_slice(&meta_plain).unwrap();
        assert_eq!(meta_val["body_chunked"], serde_json::json!(true));
        let (body_plain, _, _) =
            pull_decrypted_record(&client, &session, &vault_key, &big_body_key, 1)
                .await
                .unwrap()
                .unwrap();
        assert!(body_plain.starts_with(b"PBC1\n"));

        // 2. Pull onto a second fresh identity store and verify the 17 MiB body reassembles identically.
        let dir2 = tempfile::tempdir().unwrap();
        let data2 = dir2.path().join("data");
        let support2 = dir2.path().join("support");
        std::fs::create_dir_all(&data2).unwrap();
        std::fs::create_dir_all(&support2).unwrap();
        let id2 = Arc::new(
            IdentityRegistry::start(&data2, Transport::Disabled)
                .await
                .unwrap(),
        );
        let rt2 = id2.current();
        let s2 = sync_profile_records(&support2, &client, &session, &vault_key, &rt2, &designs)
            .await
            .unwrap();
        assert_eq!(s2.pulled, 4);
        let stored_big_body = runtime.store.read(&doc_big.id).unwrap().body_html;
        let pulled_big_body = rt2.store.read(&doc_big.id).unwrap().body_html;
        assert!(
            pulled_big_body == stored_big_body,
            "reassembled 17 MiB body length {} != expected {}",
            pulled_big_body.len(),
            stored_big_body.len()
        );

        // 3. Reconciling when record-sync.json is deleted (same_content) must NOT rewrite document.html or meta.json on disk.
        std::fs::remove_file(state_path(&support)).unwrap();
        let html_path_a = runtime.store.dir(&doc_a.id).join("document.html");
        let meta_path_a = runtime.store.dir(&doc_a.id).join("meta.json");
        let before_html_meta = std::fs::metadata(&html_path_a).unwrap();
        let before_meta_meta = std::fs::metadata(&meta_path_a).unwrap();
        let s_noop =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap();
        assert_eq!(s_noop.conflicts, 0);
        let after_html_meta = std::fs::metadata(&html_path_a).unwrap();
        let after_meta_meta = std::fs::metadata(&meta_path_a).unwrap();
        assert_eq!(
            after_html_meta.modified().unwrap(),
            before_html_meta.modified().unwrap(),
            "same_content reconciliation must not rewrite document.html"
        );
        assert_eq!(
            after_meta_meta.modified().unwrap(),
            before_meta_meta.modified().unwrap(),
            "same_content reconciliation must not rewrite meta.json"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                after_html_meta.ino(),
                before_html_meta.ino(),
                "same_content reconciliation must not atomically replace document.html"
            );
            assert_eq!(
                after_meta_meta.ino(),
                before_meta_meta.ino(),
                "same_content reconciliation must not atomically replace meta.json"
            );
        }

        // 4. Orphaned remote meta whose body_hash matches local body heals cleanly (including >16 MiB chunked meta upgrade) without rewriting local files, while mismatched orphaned meta fails closed.
        let (a_meta_key, a_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &doc_a.id).unwrap();
        let cur_revs = client.list_vault_records(&session, 0, None).await.unwrap();
        let a_body_rev = cur_revs
            .iter()
            .find(|r| r.key == a_body_key)
            .unwrap()
            .revision
            .clone();
        client
            .delete_vault_record(&session, &a_body_key, Some(&a_body_rev))
            .await
            .unwrap();
        // Also turn doc_big into an orphaned legacy meta (body_chunked omitted/false, no body record).
        let big_body_rev = cur_revs
            .iter()
            .find(|r| r.key == big_body_key)
            .unwrap()
            .revision
            .clone();
        let big_meta_rev = cur_revs
            .iter()
            .find(|r| r.key == big_meta_key)
            .unwrap()
            .revision
            .clone();
        client
            .delete_vault_record(&session, &big_body_key, Some(&big_body_rev))
            .await
            .unwrap();
        let big_meta_doc = runtime.store.read(&doc_big.id).unwrap().meta;
        let legacy_big_meta = serialize_synced_meta(
            &big_meta_doc,
            &sync_body_hash(stored_big_body.as_bytes()),
            false,
        )
        .unwrap();
        let sealed_legacy_big_meta = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &big_meta_key,
            99,
            &[0x55u8; 12],
            &legacy_big_meta,
        )
        .unwrap();
        client
            .put_vault_record(
                &session,
                &big_meta_key,
                sealed_legacy_big_meta,
                Some(&big_meta_rev),
            )
            .await
            .unwrap();
        let html_path_big = runtime.store.dir(&doc_big.id).join("document.html");
        let before_big_meta = std::fs::metadata(&html_path_big).unwrap();
        std::fs::remove_file(state_path(&support)).unwrap();
        let s_heal =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap();
        assert!(
            s_heal.pushed >= 2,
            "both orphaned remote metas should heal by uploading body"
        );
        let after_big_meta = std::fs::metadata(&html_path_big).unwrap();
        assert_eq!(
            after_big_meta.modified().unwrap(),
            before_big_meta.modified().unwrap(),
            "healing orphaned chunked meta must not rewrite local document.html"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::metadata(&html_path_a).unwrap().ino(),
                before_html_meta.ino(),
                "healing orphaned meta must not rewrite local document.html"
            );
            assert_eq!(
                after_big_meta.ino(),
                before_big_meta.ino(),
                "healing orphaned chunked meta must not rewrite local document.html"
            );
        }
        let healed_recs = client.list_vault_records(&session, 0, None).await.unwrap();
        assert!(
            healed_recs
                .iter()
                .any(|r| r.key == a_body_key && !r.deleted),
            "healed inline body record must exist remotely"
        );
        assert!(
            healed_recs
                .iter()
                .any(|r| r.key == big_body_key && !r.deleted),
            "healed chunked body manifest must exist remotely"
        );
        let (healed_big_meta_plain, _, _) =
            pull_decrypted_record(&client, &session, &vault_key, &big_meta_key, 1)
                .await
                .unwrap()
                .unwrap();
        let healed_big_meta_val: serde_json::Value =
            serde_json::from_slice(&healed_big_meta_plain).unwrap();
        assert_eq!(
            healed_big_meta_val["body_chunked"],
            serde_json::json!(true),
            "healing orphaned >16 MiB meta must upgrade body_chunked to true"
        );

        // Mismatched orphaned remote meta (no body, wrong body_hash) must still fail closed.
        let orphan_mismatch_doc = runtime
            .store
            .create("Mismatch Orphan", "plain", plain_css)
            .unwrap();
        let (mm_meta_key, _) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &orphan_mismatch_doc.id)
                .unwrap();
        let mm_meta = serde_json::json!({
            "id": orphan_mismatch_doc.id,
            "node": "web",
            "title": "Mismatch Orphan",
            "design": "plain",
            "created": orphan_mismatch_doc.created,
            "modified": orphan_mismatch_doc.modified,
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(b"<p>Different remote content</p>"),
        });
        let sealed_mm_meta = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &mm_meta_key,
            1,
            &[0x66u8; 12],
            serde_json::to_string(&mm_meta).unwrap().as_bytes(),
        )
        .unwrap();
        client
            .put_vault_record(&session, &mm_meta_key, sealed_mm_meta, None)
            .await
            .unwrap();
        let mm_err =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap_err();
        assert!(mm_err.contains("body hash"), "{mm_err}");
        let mm_rev = client
            .list_vault_records(&session, 0, None)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.key == mm_meta_key)
            .unwrap()
            .revision;
        client
            .delete_vault_record(&session, &mm_meta_key, Some(&mm_rev))
            .await
            .unwrap();
        runtime
            .store
            .delete_synced(&orphan_mismatch_doc.id)
            .unwrap();
        sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
            .await
            .unwrap();

        // 5. Updating big doc to small doc deletes stale chunks, and one failing slot does not block remaining slots or state save.
        runtime
            .store
            .update(
                &doc_big.id,
                None,
                Some("<p>Shrunk body</p>"),
                plain_css,
                None,
            )
            .unwrap();
        // Inject a bad spliced remote doc so one slot fails while doc_big & doc_b & folders still sync.
        let bad_id = "bad-spliced-slot-2377";
        let (bad_meta_key, bad_body_key) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, bad_id).unwrap();
        let mut nonce = [0x71u8; 12];
        let bad_meta = serde_json::json!({
            "id": bad_id,
            "node": "web",
            "title": "Bad",
            "design": "plain",
            "created": "2026-12-17T10:00:00Z",
            "modified": "2026-12-17T10:00:00Z",
            "archived": false,
            "immutable": false,
            "body_hash": sync_body_hash(b"<p>Expected</p>"),
        });
        let sealed_bad_meta = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &bad_meta_key,
            1,
            &nonce,
            serde_json::to_string(&bad_meta).unwrap().as_bytes(),
        )
        .unwrap();
        nonce[0] += 1;
        let sealed_bad_body = seal_sync_record_v3(
            vault_key.expose(),
            &account_id,
            &bad_body_key,
            1,
            &nonce,
            b"<p>Wrong</p>",
        )
        .unwrap();
        client
            .put_vault_record(&session, &bad_meta_key, sealed_bad_meta, None)
            .await
            .unwrap();
        client
            .put_vault_record(&session, &bad_body_key, sealed_bad_body, None)
            .await
            .unwrap();
        // Update doc_b after bad_id so we also prove slots after a failure still sync and save state.
        runtime
            .store
            .update(
                &doc_b.id,
                None,
                Some("<p>Beta updated</p>"),
                plain_css,
                None,
            )
            .unwrap();
        let err = sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
            .await
            .unwrap_err();
        assert!(err.contains("body hash"), "{err}");
        // Even though bad_id failed, doc_big shrunk (stale chunks deleted) and doc_b pushed, and record-sync.json was saved!
        let recs_after = client.list_vault_records(&session, 0, None).await.unwrap();
        assert!(
            !recs_after
                .iter()
                .any(|r| !r.deleted && r.key.contains("/asset/bc-")),
            "stale bc-* chunks should be deleted once big doc shrinks"
        );
        // Clean up bad_id remotely, and verify the next sync succeeds with 0 pushes needed for doc_b (its state was saved!).
        let bad_m_rev = recs_after
            .iter()
            .find(|r| r.key == bad_meta_key)
            .unwrap()
            .revision
            .clone();
        let bad_b_rev = recs_after
            .iter()
            .find(|r| r.key == bad_body_key)
            .unwrap()
            .revision
            .clone();
        client
            .delete_vault_record(&session, &bad_meta_key, Some(&bad_m_rev))
            .await
            .unwrap();
        client
            .delete_vault_record(&session, &bad_body_key, Some(&bad_b_rev))
            .await
            .unwrap();
        let s_clean =
            sync_profile_records(&support, &client, &session, &vault_key, &runtime, &designs)
                .await
                .unwrap();
        assert_eq!(
            s_clean.pushed, 0,
            "doc_b and doc_big progress must already be saved in record-sync.json"
        );

        // 6. Verify a failed body upload on a brand-new doc never orphans doc/<slot>/meta.
        let doc_fail = runtime
            .store
            .create("Too Big Unchunked", "plain", plain_css)
            .unwrap();
        let (fail_meta_key, _) =
            opaque_doc_record_keys(vault_key.expose(), &account_id, &doc_fail.id).unwrap();
        runtime
            .store
            .update(&doc_fail.id, None, Some(&big_body), plain_css, None)
            .unwrap();
        let fail_err = sync_profile_records_with_limits(
            &support,
            &client,
            &session,
            &vault_key,
            &runtime,
            &designs,
            32 * 1024 * 1024,
            8 * 1024 * 1024,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            fail_err.contains("exceeds maximum sync record size"),
            "{fail_err}"
        );
        assert!(
            !client
                .list_vault_records(&session, 0, None)
                .await
                .unwrap()
                .iter()
                .any(|r| r.key == fail_meta_key && !r.deleted),
            "failed body upload must never leave an orphaned remote meta record"
        );
        let _ = a_meta_key;
    }

    #[test]
    fn ut_pap_1153_vault_record_sync_respects_protected_library_boundary() {
        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1153
        // COUNTEREXAMPLE: background Vault record sync writes to a read-only
        // protected library or leaves uncommitted files in the change journal.
        let _env = crate::protected_library::test_environment_lock();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let root = tempfile::tempdir().unwrap();
                let cache = root.path().join("cache");
                let support = root.path().join("support");
                let package = root.path().join(".Papyrus Library.papyruslibrary");
                let doc = cache.join("identities/profiles/alice/documents/doc/document.html");
                std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
                std::fs::write(&doc, b"<html><body>Initial</body></html>").unwrap();

                let library = Arc::new(
                    crate::protected_library::ProtectedLibrary::prepare_declared(
                        &cache,
                        &support,
                        Some(package.clone()),
                        "custom",
                    )
                    .unwrap()
                    .unwrap(),
                );
                let handle =
                    crate::protected_library::ProtectedLibraryHandle::for_test(library.clone());
                let head_before = std::fs::read(package.join("HEAD")).unwrap();

                // 1. Writable protected library: local write commits cleanly with zero
                // uncommitted journal entries left behind.
                apply_local_protected_mutation(Some(&handle), || {
                    crate::library_fs::write(&doc, b"<html><body>Synced</body></html>")
                        .map_err(|e| e.to_string())
                })
                .await
                .expect("writable protected sync mutation commits");
                assert_ne!(std::fs::read(package.join("HEAD")).unwrap(), head_before);
                assert_eq!(
                    crate::library_fs::read(&doc).unwrap(),
                    b"<html><body>Synced</body></html>"
                );
                assert!(!library.has_pending_changes());

                // 2. Read-only protected library: local write is refused without mutating bytes.
                library.force_read_only_for_test();
                let err = apply_local_protected_mutation(Some(&handle), || {
                    crate::library_fs::write(&doc, b"<html><body>Should not write</body></html>")
                        .map_err(|e| e.to_string())
                })
                .await
                .unwrap_err();
                assert!(err.contains("read-only"), "{err}");
                assert_eq!(
                    std::fs::read(&doc).unwrap(),
                    b"<html><body>Synced</body></html>"
                );
            });
    }
}
