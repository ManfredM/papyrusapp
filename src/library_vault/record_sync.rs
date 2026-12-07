//! Bidirectional per-document and folder synchronization between Desktop
//! (`DocumentStore`, `FolderIndex`) and the Store `/v1/vaults/{id}/records/*`
//! endpoints shared with Papyrus Web (REQ-PAP-446, DET-PAP-468, issue #1964).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use papyrus_core::search::build_doc_search_record;
use papyrus_core::stores::{CoreFolderIndex, CoreFolderRecord};
use papyrus_core::sync::{
    build_conflict_copy, opaque_doc_slot, open_sync_record_v3, seal_sync_record_v3, sync_body_hash,
    verify_linked_body_hash, SyncRecordDescriptor,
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
}

fn serialize_synced_meta(meta: &DocumentMeta, body_hash: &str) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&SyncedDocMeta { meta, body_hash }).map_err(|e| e.to_string())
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
) -> Result<(DocumentMeta, String, Option<String>), String> {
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
    if plaintext.len() >= MAX_RECORD_BODY_BYTES {
        return Err(format!(
            "record '{record_key}' exceeds maximum sync record size"
        ));
    }
    let sealed = seal_record_payload(vault_key, &session.account_id, record_key, seq, plaintext)?;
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

fn scan_local_docs(runtime: &IdentityRuntime) -> Result<BTreeMap<String, LocalDoc>, String> {
    let metas = runtime.store.list().map_err(|e| e.to_string())?;
    let mut out = BTreeMap::new();
    for meta in metas {
        let Ok(doc) = runtime.store.read(&meta.id) else {
            continue;
        };
        let body_hash = sync_body_hash(doc.body_html.as_bytes());
        let meta_bytes = serialize_synced_meta(&doc.meta, &body_hash)?;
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
) -> (String, String) {
    if let Ok(doc) = runtime.store.read(doc_id) {
        let body_hash = sync_body_hash(doc.body_html.as_bytes());
        let meta_bytes = serialize_synced_meta(&doc.meta, &body_hash).unwrap_or_default();
        return (sha256_hex(&meta_bytes), body_hash);
    }
    let body_hash = sync_body_hash(fallback_body.as_bytes());
    let meta_bytes = serialize_synced_meta(fallback_meta, &body_hash).unwrap_or_default();
    (sha256_hex(&meta_bytes), body_hash)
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
    let (meta, css, remote_body_hash) =
        normalize_remote_meta(&doc_id, &meta_plain, &runtime.fingerprint, designs)?;
    let body_min_seq = min_seq_for(sync_state, &body_key);
    let (body_html, body_rev, body_seq) = if has_remote_body {
        match pull_decrypted_record(client, session, vault_key, &body_key, body_min_seq).await? {
            Some((body_plain, rev, seq)) => (
                String::from_utf8_lossy(&body_plain).into_owned(),
                Some(rev),
                Some(seq),
            ),
            None => (
                existing_local
                    .map(|l| l.body_html.clone())
                    .unwrap_or_default(),
                None,
                None,
            ),
        }
    } else {
        (
            existing_local
                .map(|l| l.body_html.clone())
                .unwrap_or_default(),
            None,
            None,
        )
    };
    verify_linked_body_hash(remote_body_hash.as_deref(), body_html.as_bytes())?;
    runtime
        .store
        .upsert_synced(&meta, &body_html, &css)
        .map_err(|e| e.to_string())?;
    runtime.document_search.schedule_upsert(doc_id.clone());
    let (meta_hash, body_hash) = doc_hashes_for_stored(runtime, &doc_id, &meta, &body_html);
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
    sync_state: &mut RecordSyncState,
    summary: &mut SyncSummary,
) -> Result<(), String> {
    let meta_key = format!("doc/{slot}/meta");
    let body_key = format!("doc/{slot}/body");
    let meta_min_seq = min_seq_for(sync_state, &meta_key);
    let Some((remote_meta_bytes, remote_meta_rev, remote_meta_seq)) =
        pull_decrypted_record(client, session, vault_key, &meta_key, meta_min_seq).await?
    else {
        return Ok(());
    };
    let (remote_meta, remote_css, remote_body_hash) =
        normalize_remote_meta(doc_id, &remote_meta_bytes, &runtime.fingerprint, designs)?;
    let body_min_seq = min_seq_for(sync_state, &body_key);
    let (remote_body, remote_body_rev, remote_body_seq) = if has_remote_body {
        match pull_decrypted_record(client, session, vault_key, &body_key, body_min_seq).await? {
            Some((b, r, seq)) => (String::from_utf8_lossy(&b).into_owned(), Some(r), Some(seq)),
            None => (String::new(), None, None),
        }
    } else {
        (String::new(), None, None)
    };
    verify_linked_body_hash(remote_body_hash.as_deref(), remote_body.as_bytes())?;

    let same_content = remote_meta.title == local.meta.title
        && remote_meta.design == local.meta.design
        && remote_meta.archived == local.meta.archived
        && remote_body == local.body_html;
    if same_content {
        runtime
            .store
            .upsert_synced(&remote_meta, &remote_body, &remote_css)
            .map_err(|e| e.to_string())?;
        let (mh, bh) = doc_hashes_for_stored(runtime, doc_id, &remote_meta, &remote_body);
        record_seq_observed(sync_state, &meta_key, remote_meta_seq);
        sync_state
            .revisions
            .insert(meta_key.clone(), remote_meta_rev);
        sync_state.local_hashes.insert(meta_key, mh);
        if let Some(br) = remote_body_rev {
            if let Some(bs) = remote_body_seq {
                record_seq_observed(sync_state, &body_key, bs);
            }
            sync_state.revisions.insert(body_key.clone(), br);
            sync_state.local_hashes.insert(body_key, bh);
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
    runtime
        .store
        .upsert_synced(&conflict_meta, &local.body_html, &local_css)
        .map_err(|e| e.to_string())?;
    runtime
        .document_search
        .schedule_upsert(conflict_meta.id.clone());

    let conflict_body_hash = sync_body_hash(local.body_html.as_bytes());
    let conflict_meta_bytes = serialize_synced_meta(&conflict_meta, &conflict_body_hash)?;
    let conflict_slot = opaque_doc_slot(vault_key.expose(), &session.account_id, &conflict_meta.id)
        .map_err(|e| e.to_string())?;
    let c_meta_key = format!("doc/{conflict_slot}/meta");
    let c_body_key = format!("doc/{conflict_slot}/body");
    let c_meta_seq = next_seq_for(sync_state, &c_meta_key);
    let c_body_seq = next_seq_for(sync_state, &c_body_key);
    sync_state
        .slot_to_doc_id
        .insert(conflict_slot.clone(), conflict_meta.id.clone());
    if let Ok(RecordPutResult::Ok { revision, .. }) = push_encrypted_record(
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
        sync_state.revisions.insert(c_meta_key.clone(), revision);
    }
    if let Ok(RecordPutResult::Ok { revision, .. }) = push_encrypted_record(
        client,
        session,
        vault_key,
        &c_body_key,
        c_body_seq,
        local.body_html.as_bytes(),
        None,
    )
    .await
    {
        record_seq_observed(sync_state, &c_body_key, c_body_seq);
        sync_state.revisions.insert(c_body_key.clone(), revision);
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
    let (cmh, cbh) =
        doc_hashes_for_stored(runtime, &conflict_meta.id, &conflict_meta, &local.body_html);
    sync_state.local_hashes.insert(c_meta_key, cmh);
    sync_state.local_hashes.insert(c_body_key, cbh);

    runtime
        .store
        .upsert_synced(&remote_meta, &remote_body, &remote_css)
        .map_err(|e| e.to_string())?;
    runtime.document_search.schedule_upsert(doc_id.to_string());
    let (rmh, rbh) = doc_hashes_for_stored(runtime, doc_id, &remote_meta, &remote_body);
    record_seq_observed(sync_state, &meta_key, remote_meta_seq);
    sync_state
        .revisions
        .insert(meta_key.clone(), remote_meta_rev);
    sync_state.local_hashes.insert(meta_key, rmh);
    if let Some(br) = remote_body_rev {
        if let Some(bs) = remote_body_seq {
            record_seq_observed(sync_state, &body_key, bs);
        }
        sync_state.revisions.insert(body_key.clone(), br);
        sync_state.local_hashes.insert(body_key, rbh);
    }
    summary.conflicts += 1;
    summary.pulled += 1;
    summary.pushed += 1;
    Ok(())
}

async fn sync_folders_record(
    client: &StoreClient,
    session: &VaultSession,
    vault_key: &VaultKey,
    runtime: &IdentityRuntime,
    remote_map: &BTreeMap<String, SyncRecordDescriptor>,
    sync_state: &mut RecordSyncState,
    summary: &mut SyncSummary,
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
                if runtime
                    .folders
                    .apply_synced(&remote_folders, &remote_idx.assignments)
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
            if runtime
                .folders
                .apply_synced(&merged_vec, &merged_assign)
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

    let local_docs = scan_local_docs(runtime)?;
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

    for slot in all_slots {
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
            || r_body.is_some_and(|r| {
                !r.deleted && prev_body_rev.as_deref() != Some(r.revision.as_str())
            });

        let local_doc_id = slot_to_local_id.get(&slot).cloned();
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
                    sync_state.revisions.remove(&meta_key);
                    sync_state.revisions.remove(&body_key);
                    sync_state.revisions.remove(&search_key);
                    sync_state.local_hashes.remove(&meta_key);
                    sync_state.local_hashes.remove(&body_key);
                    sync_state.local_hashes.remove(&search_key);
                    sync_state.slot_to_doc_id.remove(&slot);
                    summary.deleted += 1;
                } else if has_live_meta {
                    if pull_and_write_remote_doc(
                        client,
                        session,
                        vault_key,
                        runtime,
                        designs,
                        &slot,
                        None,
                        has_live_body,
                        &mut sync_state,
                    )
                    .await?
                    {
                        if remote_search_rev.is_none() {
                            if let Some(pulled_id) = sync_state.slot_to_doc_id.get(&slot).cloned() {
                                if let Ok(pulled_doc) = runtime.store.read(&pulled_id) {
                                    let _ = push_doc_search_record(
                                        client,
                                        session,
                                        vault_key,
                                        &slot,
                                        &pulled_doc.meta.id,
                                        &pulled_doc.meta.title,
                                        &pulled_doc.body_html,
                                        None,
                                        &mut sync_state,
                                    )
                                    .await;
                                }
                            }
                        }
                        summary.pulled += 1;
                    }
                } else {
                    sync_state.revisions.remove(&meta_key);
                    sync_state.revisions.remove(&body_key);
                    sync_state.revisions.remove(&search_key);
                    sync_state.local_hashes.remove(&meta_key);
                    sync_state.local_hashes.remove(&body_key);
                    sync_state.local_hashes.remove(&search_key);
                    sync_state.slot_to_doc_id.remove(&slot);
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
                    let _ = runtime.store.delete_synced(&doc_id);
                    let _ = runtime.folders.remove_document(&doc_id);
                    runtime.document_search.schedule_delete(doc_id.clone());
                    if let Some(rev) = remote_search_rev {
                        let _ = client
                            .delete_vault_record(session, &search_key, Some(rev))
                            .await;
                    }
                    sync_state.revisions.remove(&meta_key);
                    sync_state.revisions.remove(&body_key);
                    sync_state.revisions.remove(&search_key);
                    sync_state.local_hashes.remove(&meta_key);
                    sync_state.local_hashes.remove(&body_key);
                    sync_state.local_hashes.remove(&search_key);
                    sync_state.slot_to_doc_id.remove(&slot);
                    summary.deleted += 1;
                } else if !has_live_meta {
                    let meta_seq = next_seq_for(&sync_state, &meta_key);
                    let body_seq = next_seq_for(&sync_state, &body_key);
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
                    let body_put = push_encrypted_record(
                        client,
                        session,
                        vault_key,
                        &body_key,
                        body_seq,
                        local.body_html.as_bytes(),
                        if has_live_body {
                            r_body.map(|r| r.revision.as_str())
                        } else {
                            None
                        },
                    )
                    .await?;
                    if let (
                        RecordPutResult::Ok { revision: mrev, .. },
                        RecordPutResult::Ok { revision: brev, .. },
                    ) = (meta_put, body_put)
                    {
                        record_seq_observed(&mut sync_state, &meta_key, meta_seq);
                        record_seq_observed(&mut sync_state, &body_key, body_seq);
                        sync_state.revisions.insert(meta_key.clone(), mrev);
                        sync_state.revisions.insert(body_key.clone(), brev);
                        sync_state
                            .local_hashes
                            .insert(meta_key, local.meta_hash.clone());
                        sync_state
                            .local_hashes
                            .insert(body_key, local.body_hash.clone());
                        push_doc_search_record(
                            client,
                            session,
                            vault_key,
                            &slot,
                            &doc_id,
                            &local.meta.title,
                            &local.body_html,
                            remote_search_rev,
                            &mut sync_state,
                        )
                        .await?;
                        summary.pushed += 1;
                    } else {
                        resolve_conflict_and_save(
                            client,
                            session,
                            vault_key,
                            runtime,
                            designs,
                            &slot,
                            &doc_id,
                            local,
                            true,
                            &mut sync_state,
                            &mut summary,
                        )
                        .await?;
                    }
                } else if !local_changed && !remote_changed {
                    if remote_search_rev.is_none() {
                        push_doc_search_record(
                            client,
                            session,
                            vault_key,
                            &slot,
                            &doc_id,
                            &local.meta.title,
                            &local.body_html,
                            None,
                            &mut sync_state,
                        )
                        .await?;
                    }
                    continue;
                } else if !local_changed && remote_changed {
                    if pull_and_write_remote_doc(
                        client,
                        session,
                        vault_key,
                        runtime,
                        designs,
                        &slot,
                        Some(local),
                        has_live_body,
                        &mut sync_state,
                    )
                    .await?
                    {
                        if remote_search_rev.is_none() {
                            if let Ok(pulled_doc) = runtime.store.read(&doc_id) {
                                let _ = push_doc_search_record(
                                    client,
                                    session,
                                    vault_key,
                                    &slot,
                                    &pulled_doc.meta.id,
                                    &pulled_doc.meta.title,
                                    &pulled_doc.body_html,
                                    None,
                                    &mut sync_state,
                                )
                                .await;
                            }
                        }
                        summary.pulled += 1;
                    }
                } else if local_changed && !remote_changed {
                    let meta_expected = r_meta.filter(|r| !r.deleted).map(|r| r.revision.as_str());
                    let body_expected = r_body.filter(|r| !r.deleted).map(|r| r.revision.as_str());
                    let meta_seq = next_seq_for(&sync_state, &meta_key);
                    let body_seq = next_seq_for(&sync_state, &body_key);
                    let meta_pushed = meta_dirty;
                    let body_pushed = body_dirty || !has_live_body;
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
                    let body_put = if body_pushed {
                        push_encrypted_record(
                            client,
                            session,
                            vault_key,
                            &body_key,
                            body_seq,
                            local.body_html.as_bytes(),
                            body_expected,
                        )
                        .await?
                    } else {
                        RecordPutResult::Ok {
                            revision: body_expected.unwrap_or_default().to_string(),
                            updated_ms: 0,
                        }
                    };
                    match (meta_put, body_put) {
                        (
                            RecordPutResult::Ok { revision: mrev, .. },
                            RecordPutResult::Ok { revision: brev, .. },
                        ) => {
                            if meta_pushed {
                                record_seq_observed(&mut sync_state, &meta_key, meta_seq);
                            }
                            if body_pushed {
                                record_seq_observed(&mut sync_state, &body_key, body_seq);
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
                            push_doc_search_record(
                                client,
                                session,
                                vault_key,
                                &slot,
                                &doc_id,
                                &local.meta.title,
                                &local.body_html,
                                remote_search_rev,
                                &mut sync_state,
                            )
                            .await?;
                            summary.pushed += 1;
                        }
                        _ => {
                            resolve_conflict_and_save(
                                client,
                                session,
                                vault_key,
                                runtime,
                                designs,
                                &slot,
                                &doc_id,
                                local,
                                has_live_body,
                                &mut sync_state,
                                &mut summary,
                            )
                            .await?;
                        }
                    }
                } else {
                    resolve_conflict_and_save(
                        client,
                        session,
                        vault_key,
                        runtime,
                        designs,
                        &slot,
                        &doc_id,
                        local,
                        has_live_body,
                        &mut sync_state,
                        &mut summary,
                    )
                    .await?;
                }
            }
        }
    }

    sync_folders_record(
        client,
        session,
        vault_key,
        runtime,
        &remote_map,
        &mut sync_state,
        &mut summary,
    )
    .await?;

    save_state(support, &sync_state)?;
    Ok(summary)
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
        let (parsed_with_locks, _, _) = normalize_remote_meta(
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
        let (parsed_legacy, _, _) = normalize_remote_meta(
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
}
