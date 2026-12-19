//! Portable multi-computer per-document Vault sync engine: index-first lazy
//! hydration planning, automatic conflict-copy generation, opt-in provider-key
//! sync filtering, and AAD-bound record encryption (REQ-PAP-446, DET-PAP-468).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::vault_crypto::{
    chunk_name, derive_chunk_keys, open_chunk, seal_chunk, VaultCryptoError,
};

/// Classification of an end-to-end encrypted per-document Store record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncRecordKind {
    Index,
    Preferences,
    Folders,
    Shield,
    #[serde(alias = "provider-keys")]
    ProviderKeys,
    DocMeta,
    DocBody,
    DocSearch,
    DocChat,
    DocAsset,
}

impl SyncRecordKind {
    /// Classify a canonical record key into its sync kind.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "index" => Some(Self::Index),
            "preferences" => Some(Self::Preferences),
            "folders" => Some(Self::Folders),
            "shield" => Some(Self::Shield),
            "provider-keys" => Some(Self::ProviderKeys),
            other if other.starts_with("doc/") => {
                if other.ends_with("/meta") {
                    Some(Self::DocMeta)
                } else if other.ends_with("/body") {
                    Some(Self::DocBody)
                } else if other.ends_with("/search") {
                    Some(Self::DocSearch)
                } else if other.ends_with("/chat") {
                    Some(Self::DocChat)
                } else if other.contains("/asset/") {
                    Some(Self::DocAsset)
                } else {
                    Some(Self::DocMeta)
                }
            }
            _ => None,
        }
    }
}

/// Controls whether encrypted hosted AI provider API keys ride inside the Vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderKeySyncPolicy {
    pub enabled: bool,
}

impl Default for ProviderKeySyncPolicy {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Remote record summary returned by `GET /v1/vaults/{account_id}/records`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRecordDescriptor {
    pub key: String,
    pub revision: String,
    pub kind: SyncRecordKind,
    pub size: u64,
    pub updated_ms: u64,
    pub updated_by: String,
    pub deleted: bool,
}

/// Action plan separating immediate lightweight index hydration from on-demand
/// document body/chat/asset fetches and deleted tombstones.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HydrationPlan {
    pub immediate_pull: Vec<String>,
    pub lazy_available: Vec<String>,
    pub local_deletes: Vec<String>,
}

/// Returns `true` when `kind` belongs in the fast initial workspace index pull.
pub fn is_index_hydration_kind(kind: SyncRecordKind, policy: ProviderKeySyncPolicy) -> bool {
    match kind {
        SyncRecordKind::Index
        | SyncRecordKind::DocMeta
        | SyncRecordKind::Preferences
        | SyncRecordKind::Folders
        | SyncRecordKind::Shield => true,
        SyncRecordKind::ProviderKeys => policy.enabled,
        SyncRecordKind::DocBody
        | SyncRecordKind::DocSearch
        | SyncRecordKind::DocChat
        | SyncRecordKind::DocAsset => false,
    }
}

/// Compute an index-first lazy hydration plan comparing remote record
/// descriptors against locally cached record revisions.
pub fn plan_index_hydration(
    remote: &[SyncRecordDescriptor],
    local_revisions: &BTreeMap<String, String>,
    policy: ProviderKeySyncPolicy,
) -> HydrationPlan {
    let mut plan = HydrationPlan::default();
    let mut seen = BTreeSet::new();

    for entry in remote {
        if !seen.insert(entry.key.clone()) {
            continue;
        }
        if entry.kind == SyncRecordKind::ProviderKeys && !policy.enabled {
            continue;
        }
        if entry.deleted {
            if local_revisions.contains_key(&entry.key) {
                plan.local_deletes.push(entry.key.clone());
            }
            continue;
        }
        let unchanged = local_revisions
            .get(&entry.key)
            .is_some_and(|local_rev| local_rev == &entry.revision);
        if unchanged {
            continue;
        }
        if is_index_hydration_kind(entry.kind, policy) {
            plan.immediate_pull.push(entry.key.clone());
        } else {
            plan.lazy_available.push(entry.key.clone());
        }
    }

    plan
}

/// Generated sibling document identity, title, and user-facing notice when two
/// offline edits collide (`412 precondition_failed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictCopySpec {
    pub doc_id: String,
    pub title: String,
    pub notice: String,
}

fn sanitize_id_fragment(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 18 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// Create a deterministic sibling conflict copy descriptor without overwriting
/// the remote document at `original_id`.
pub fn build_conflict_copy(
    original_id: &str,
    original_title: &str,
    device_label: &str,
    date_ymd: &str,
    suffix: &str,
) -> ConflictCopySpec {
    let clean_orig = sanitize_id_fragment(original_id);
    let clean_suffix = sanitize_id_fragment(suffix);
    let prefix = if clean_orig.is_empty() {
        "doc".to_string()
    } else {
        clean_orig
    };
    let tail = if clean_suffix.is_empty() {
        "copy".to_string()
    } else {
        clean_suffix
    };
    let mut doc_id = format!("{prefix}-conflict-{tail}");
    if doc_id.len() > 64 {
        doc_id.truncate(64);
        doc_id = doc_id.trim_end_matches('-').to_string();
    }
    let title_base = if original_title.trim().is_empty() {
        "Untitled document"
    } else {
        original_title.trim()
    };
    let device = if device_label.trim().is_empty() {
        "another computer"
    } else {
        device_label.trim()
    };
    let title = format!("{title_base} (conflict from {device}, {date_ymd})");
    let notice = format!(
        "Saved your changes as a conflict copy \"{title}\" because the original changed on another computer."
    );
    ConflictCopySpec {
        doc_id,
        title,
        notice,
    }
}

/// Derive the 64-character lowercase hex opaque HMAC-SHA256 slot name for `doc_id`
/// using the Vault's chunk-name subkey so Store SQLite and R2 keys never expose
/// document IDs or title slugs (issue #1966).
pub fn opaque_doc_slot(
    master_key: &[u8; 32],
    account_id: &str,
    doc_id: &str,
) -> Result<String, VaultCryptoError> {
    let keys = derive_chunk_keys(master_key, account_id.as_bytes())?;
    Ok(chunk_name(&keys.name_key, doc_id))
}

/// Canonical `(meta_key, body_key)` pair (`doc/<slot>/meta`, `doc/<slot>/body`)
/// for an encrypted document working-sync record.
pub fn opaque_doc_record_keys(
    master_key: &[u8; 32],
    account_id: &str,
    doc_id: &str,
) -> Result<(String, String), VaultCryptoError> {
    let slot = opaque_doc_slot(master_key, account_id, doc_id)?;
    Ok((format!("doc/{slot}/meta"), format!("doc/{slot}/body")))
}

/// Canonical per-document search index key (`doc/<slot>/search`) under the
/// same opaque HMAC-SHA256 slot so Store keys expose zero titles or slugs.
pub fn opaque_doc_search_key(
    master_key: &[u8; 32],
    account_id: &str,
    doc_id: &str,
) -> Result<String, VaultCryptoError> {
    let slot = opaque_doc_slot(master_key, account_id, doc_id)?;
    Ok(format!("doc/{slot}/search"))
}

pub const SYNC_RECORD_MAGIC_V3: &[u8; 4] = b"PSR3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedSyncRecord {
    pub seq: u64,
    pub plaintext: Vec<u8>,
}

fn sync_record_aad_v3(account_id: &str, record_key: &str, seq: u64) -> Vec<u8> {
    format!("papyrus-sync-record-v3\0{account_id}\0{record_key}\0{seq}").into_bytes()
}

/// Lowercase 64-character hex SHA-256 digest used to link `doc/<slot>/meta` (`body_hash`)
/// to its paired `doc/<slot>/body` payload against Store splicing/rollback.
pub fn sync_body_hash(body_bytes: &[u8]) -> String {
    let digest = Sha256::digest(body_bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Verify that an encrypted `doc/<slot>/meta` record provides a valid 64-hex `body_hash`
/// matching `body_bytes` (issue #2019).
pub fn verify_linked_body_hash(
    expected_body_hash: Option<&str>,
    body_bytes: &[u8],
) -> Result<(), String> {
    let Some(expected) = expected_body_hash
        .map(str::trim)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    else {
        return Err("missing or malformed linked body_hash in synced document metadata".into());
    };
    let actual = sync_body_hash(body_bytes);
    if actual != expected {
        return Err("synced document body hash does not match metadata body_hash".into());
    }
    Ok(())
}

pub const SYNC_RECORD_MAX_PLAINTEXT_BYTES: usize = 16 * 1024 * 1024 - 4096;
pub const SYNC_BODY_INLINE_MAX_BYTES: usize = 15 * 1024 * 1024;
pub const SYNC_BODY_CHUNK_BYTES: usize = 8 * 1024 * 1024;
pub const SYNC_BODY_CHUNK_MANIFEST_MAGIC: &[u8; 5] = b"PBC1\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBodyChunkRef {
    pub key: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBodyChunkManifest {
    pub v: u32,
    pub total_bytes: usize,
    pub body_hash: String,
    pub chunks: Vec<SyncBodyChunkRef>,
}

fn is_valid_hex_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_sync_slot(slot: &str) -> bool {
    !slot.is_empty()
        && slot.len() <= 64
        && slot
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Canonical content-addressed record key for a chunk of a large synced document body
/// (`doc/<slot>/asset/bc-<sha256_prefix32>`).
pub fn sync_body_chunk_key(slot: &str, chunk_sha256: &str) -> Result<String, String> {
    if !is_valid_sync_slot(slot) {
        return Err("invalid synced document slot".into());
    }
    let sha = chunk_sha256.trim();
    if !is_valid_hex_sha256(sha) {
        return Err("invalid chunk SHA-256 digest".into());
    }
    Ok(format!("doc/{slot}/asset/bc-{}", &sha[..32]))
}

/// Result of splitting a large document body into a chunk manifest and `(record_key, slice)` pairs.
pub type ChunkedBodySplit<'a> = (SyncBodyChunkManifest, Vec<(String, &'a [u8])>);

/// Split `body_bytes` into bounded content-addressed chunks and build a `SyncBodyChunkManifest`.
pub fn split_body_into_chunks<'a>(
    slot: &str,
    body_bytes: &'a [u8],
    chunk_size: usize,
) -> Result<ChunkedBodySplit<'a>, String> {
    if chunk_size == 0 {
        return Err("chunk_size must be positive".into());
    }
    if body_bytes.is_empty() {
        return Err("cannot chunk an empty document body".into());
    }
    if !is_valid_sync_slot(slot) {
        return Err("invalid synced document slot".into());
    }
    let body_hash = sync_body_hash(body_bytes);
    let mut chunks = Vec::new();
    let mut payloads = Vec::new();
    for slice in body_bytes.chunks(chunk_size) {
        let sha256 = sync_body_hash(slice);
        let key = sync_body_chunk_key(slot, &sha256)?;
        chunks.push(SyncBodyChunkRef {
            key: key.clone(),
            sha256,
            bytes: slice.len(),
        });
        payloads.push((key, slice));
    }
    Ok((
        SyncBodyChunkManifest {
            v: 1,
            total_bytes: body_bytes.len(),
            body_hash,
            chunks,
        },
        payloads,
    ))
}

/// Encode a `SyncBodyChunkManifest` as `"PBC1\n" || json`.
pub fn encode_chunked_body_manifest(manifest: &SyncBodyChunkManifest) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(SYNC_BODY_CHUNK_MANIFEST_MAGIC.len() + json.len());
    out.extend_from_slice(SYNC_BODY_CHUNK_MANIFEST_MAGIC);
    out.extend_from_slice(&json);
    Ok(out)
}

/// Decode and validate a `"PBC1\n"` chunked body manifest against `slot` and `expected_body_hash`.
pub fn decode_chunked_body_manifest(
    slot: &str,
    expected_body_hash: Option<&str>,
    raw: &[u8],
) -> Result<SyncBodyChunkManifest, String> {
    if !is_valid_sync_slot(slot) {
        return Err("invalid synced document slot".into());
    }
    let Some(json_bytes) = raw.strip_prefix(SYNC_BODY_CHUNK_MANIFEST_MAGIC) else {
        return Err("missing PBC1 chunked body manifest prefix".into());
    };
    let manifest: SyncBodyChunkManifest = serde_json::from_slice(json_bytes)
        .map_err(|e| format!("invalid chunked body manifest JSON: {e}"))?;
    if manifest.v != 1 {
        return Err(format!(
            "unsupported chunked body manifest version {}",
            manifest.v
        ));
    }
    if manifest.chunks.is_empty() {
        return Err("chunked body manifest contains no chunks".into());
    }
    let manifest_hash = manifest.body_hash.trim();
    if !is_valid_hex_sha256(manifest_hash) {
        return Err("invalid body_hash in chunked body manifest".into());
    }
    if let Some(expected) = expected_body_hash {
        let expected = expected.trim();
        if !is_valid_hex_sha256(expected) {
            return Err("missing or malformed linked body_hash in synced document metadata".into());
        }
        if expected != manifest_hash {
            return Err("chunked body manifest body_hash does not match metadata body_hash".into());
        }
    }
    let mut summed: usize = 0;
    for chunk in &manifest.chunks {
        if chunk.bytes == 0 {
            return Err("chunked body manifest contains zero-byte chunk".into());
        }
        if !is_valid_hex_sha256(&chunk.sha256) {
            return Err("invalid chunk SHA-256 in chunked body manifest".into());
        }
        let expected_key = sync_body_chunk_key(slot, &chunk.sha256)?;
        if chunk.key != expected_key {
            return Err("chunked body manifest chunk key does not match digest".into());
        }
        summed = summed
            .checked_add(chunk.bytes)
            .ok_or_else(|| "chunked body manifest byte total overflow".to_string())?;
    }
    if summed != manifest.total_bytes {
        return Err("chunked body manifest total_bytes disagrees with chunk sizes".into());
    }
    Ok(manifest)
}

/// Reassemble verified chunk payloads into the complete body bytes, failing closed on any mismatch.
pub fn reassemble_chunked_body(
    manifest: &SyncBodyChunkManifest,
    chunk_payloads: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    if chunk_payloads.len() != manifest.chunks.len() {
        return Err("chunk payload count does not match chunked body manifest".into());
    }
    let mut out = Vec::with_capacity(manifest.total_bytes);
    for (chunk_ref, payload) in manifest.chunks.iter().zip(chunk_payloads.iter()) {
        if payload.len() != chunk_ref.bytes {
            return Err("chunk payload length disagrees with chunked body manifest".into());
        }
        if sync_body_hash(payload) != chunk_ref.sha256 {
            return Err("chunk payload SHA-256 disagrees with chunked body manifest".into());
        }
        out.extend_from_slice(payload);
    }
    if out.len() != manifest.total_bytes {
        return Err("reassembled body length disagrees with chunked body manifest".into());
    }
    verify_linked_body_hash(Some(&manifest.body_hash), &out)?;
    Ok(out)
}

/// Encrypt a Vault sync record payload in `PSR3` format (`"PSR3" || seq:u64_be || nonce:12 || aes256gcm`)
/// bound to `account_id`, `record_key`, and monotonic sequence `seq >= 1` (issue #2019).
pub fn seal_sync_record_v3(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    seq: u64,
    nonce: &[u8; 12],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    if seq == 0 {
        return Err(VaultCryptoError::EncryptionFailed);
    }
    let keys = derive_chunk_keys(master_key, account_id.as_bytes())?;
    let aad = sync_record_aad_v3(account_id, record_key, seq);
    let sealed = seal_chunk(&keys.enc_key, nonce, &aad, plaintext)?;
    let mut out = Vec::with_capacity(24 + sealed.len());
    out.extend_from_slice(SYNC_RECORD_MAGIC_V3);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt a `PSR3` Vault sync record payload and enforce monotonic `seq >= min_seq.max(1)`.
pub fn open_sync_record_v3(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    min_seq: u64,
    blob: &[u8],
) -> Result<OpenedSyncRecord, VaultCryptoError> {
    if blob.len() < 40 || &blob[..4] != SYNC_RECORD_MAGIC_V3 {
        return Err(VaultCryptoError::DecryptionFailed);
    }
    let seq = u64::from_be_bytes(
        blob[4..12]
            .try_into()
            .map_err(|_| VaultCryptoError::DecryptionFailed)?,
    );
    if seq == 0 || seq < min_seq.max(1) {
        return Err(VaultCryptoError::DecryptionFailed);
    }
    let keys = derive_chunk_keys(master_key, account_id.as_bytes())?;
    let aad = sync_record_aad_v3(account_id, record_key, seq);
    let nonce: [u8; 12] = blob[12..24]
        .try_into()
        .map_err(|_| VaultCryptoError::DecryptionFailed)?;
    let plaintext = open_chunk(&keys.enc_key, &nonce, &aad, &blob[24..])?;
    Ok(OpenedSyncRecord { seq, plaintext })
}

/// Encrypt a Vault sync record payload at initial `seq = 1` using `PSR3`.
pub fn seal_sync_record(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    nonce: &[u8; 12],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    seal_sync_record_v3(master_key, account_id, record_key, 1, nonce, plaintext)
}

/// Decrypt an encrypted Vault sync record payload (`seq >= 1` `PSR3`).
pub fn open_sync_record(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    blob: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    open_sync_record_v3(master_key, account_id, record_key, 1, blob).map(|opened| opened.plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-446 / UT-PAP-1153
    /// COUNTEREXAMPLE: `plan_index_hydration` pulls large bodies eagerly or leaks
    /// `provider-keys` when opted out, `build_conflict_copy` overwrites
    /// `original_id`, or `open_sync_record` accepts ciphertext from another key.
    #[test]
    fn ut_pap_1153_portable_sync_hydration_conflict_and_crypto() {
        let remote = vec![
            SyncRecordDescriptor {
                key: "doc/alpha/meta".into(),
                revision: "rev-1".into(),
                kind: SyncRecordKind::DocMeta,
                size: 120,
                updated_ms: 10,
                updated_by: "dev-a".into(),
                deleted: false,
            },
            SyncRecordDescriptor {
                key: "doc/alpha/body".into(),
                revision: "rev-2".into(),
                kind: SyncRecordKind::DocBody,
                size: 65_000,
                updated_ms: 10,
                updated_by: "dev-a".into(),
                deleted: false,
            },
            SyncRecordDescriptor {
                key: "provider-keys".into(),
                revision: "rev-pk".into(),
                kind: SyncRecordKind::ProviderKeys,
                size: 256,
                updated_ms: 11,
                updated_by: "dev-a".into(),
                deleted: false,
            },
            SyncRecordDescriptor {
                key: "doc/old/meta".into(),
                revision: "rev-del".into(),
                kind: SyncRecordKind::DocMeta,
                size: 0,
                updated_ms: 12,
                updated_by: "dev-a".into(),
                deleted: true,
            },
        ];
        let mut local = BTreeMap::new();
        local.insert("doc/old/meta".into(), "rev-prev".into());

        let opt_in = plan_index_hydration(&remote, &local, ProviderKeySyncPolicy { enabled: true });
        assert_eq!(
            opt_in.immediate_pull,
            vec!["doc/alpha/meta", "provider-keys"]
        );
        assert_eq!(opt_in.lazy_available, vec!["doc/alpha/body"]);
        assert_eq!(opt_in.local_deletes, vec!["doc/old/meta"]);

        let opt_out =
            plan_index_hydration(&remote, &local, ProviderKeySyncPolicy { enabled: false });
        assert_eq!(opt_out.immediate_pull, vec!["doc/alpha/meta"]);

        let conflict = build_conflict_copy(
            "doc-alpha",
            "Quarterly Report",
            "Work Chrome",
            "2026-12-02",
            "9a3f",
        );
        assert_ne!(conflict.doc_id, "doc-alpha");
        assert_eq!(
            conflict.title,
            "Quarterly Report (conflict from Work Chrome, 2026-12-02)"
        );
        assert!(conflict.notice.contains("conflict copy"));

        let master_key = [42u8; 32];
        let nonce = [7u8; 12];
        let sealed_v1 = seal_sync_record_v3(
            &master_key,
            "acct-123",
            "doc/alpha/body",
            1,
            &nonce,
            b"<p>hello</p>",
        )
        .unwrap();
        assert_eq!(&sealed_v1[..4], SYNC_RECORD_MAGIC_V3);
        let opened =
            open_sync_record(&master_key, "acct-123", "doc/alpha/body", &sealed_v1).unwrap();
        assert_eq!(opened, b"<p>hello</p>");
        assert_eq!(
            open_sync_record(&master_key, "acct-123", "doc/beta/body", &sealed_v1),
            Err(VaultCryptoError::DecryptionFailed)
        );
        assert_eq!(
            open_sync_record(&master_key, "acct-999", "doc/alpha/body", &sealed_v1),
            Err(VaultCryptoError::DecryptionFailed)
        );

        // CONFORMANCE: REQ-PAP-446 / UT-PAP-1153 (V-08 monotonic PSR3 + linked body_hash)
        // seq=0 refused on seal; tampered seq header refused on open; rollback seq=1 < min_seq=2 refused; legacy non-PSR3 downgraded blob refused; mismatched body_hash refused.
        assert_eq!(
            seal_sync_record_v3(&master_key, "acct-123", "doc/alpha/body", 0, &nonce, b"x"),
            Err(VaultCryptoError::EncryptionFailed)
        );
        let sealed_v2 = seal_sync_record_v3(
            &master_key,
            "acct-123",
            "doc/alpha/body",
            2,
            &nonce,
            b"<p>v2</p>",
        )
        .unwrap();
        let opened_v2 =
            open_sync_record_v3(&master_key, "acct-123", "doc/alpha/body", 2, &sealed_v2).unwrap();
        assert_eq!(opened_v2.seq, 2);
        assert_eq!(opened_v2.plaintext, b"<p>v2</p>");
        assert_eq!(
            open_sync_record_v3(&master_key, "acct-123", "doc/alpha/body", 2, &sealed_v1),
            Err(VaultCryptoError::DecryptionFailed),
            "replayed seq=1 must fail once min_seq=2"
        );
        let mut tampered_seq = sealed_v1.clone();
        tampered_seq[11] = 9;
        assert_eq!(
            open_sync_record_v3(&master_key, "acct-123", "doc/alpha/body", 1, &tampered_seq),
            Err(VaultCryptoError::DecryptionFailed),
            "modifying seq header without AAD match must fail"
        );
        let legacy_keys = derive_chunk_keys(&master_key, b"acct-123").unwrap();
        let legacy_ct = seal_chunk(
            &legacy_keys.enc_key,
            &nonce,
            b"papyrus-sync-record-v2\0acct-123\0doc/alpha/body",
            b"<p>legacy</p>",
        )
        .unwrap();
        let mut legacy_blob = nonce.to_vec();
        legacy_blob.extend_from_slice(&legacy_ct);
        assert_eq!(
            open_sync_record_v3(&master_key, "acct-123", "doc/alpha/body", 1, &legacy_blob),
            Err(VaultCryptoError::DecryptionFailed),
            "legacy v2 non-PSR3 blob must fail closed"
        );
        let body_hash = sync_body_hash(b"<p>v2</p>");
        assert!(verify_linked_body_hash(Some(&body_hash), b"<p>v2</p>").is_ok());
        assert!(verify_linked_body_hash(Some(&body_hash), b"<p>v1</p>").is_err());
        assert!(verify_linked_body_hash(None, b"<p>v2</p>").is_err());
    }

    /// CONFORMANCE: REQ-PAP-446 / UT-PAP-1154
    /// COUNTEREXAMPLE: `opaque_doc_slot` leaks plaintext `doc_id`, fails to stay deterministic, or returns non-64-hex output that collides across distinct Vault accounts or documents.
    #[test]
    fn ut_pap_1154_opaque_doc_slot_is_deterministic_keyed_hex_and_account_bound() {
        let master_key = [0x11u8; 32];
        let slot_a =
            opaque_doc_slot(&master_key, "acct-vector-1", "confidential-merger-plan").unwrap();
        let slot_a_again =
            opaque_doc_slot(&master_key, "acct-vector-1", "confidential-merger-plan").unwrap();
        let slot_other_doc = opaque_doc_slot(&master_key, "acct-vector-1", "another-doc").unwrap();
        let slot_other_acct =
            opaque_doc_slot(&master_key, "acct-vector-2", "confidential-merger-plan").unwrap();
        let slot_other_key =
            opaque_doc_slot(&[0x22u8; 32], "acct-vector-1", "confidential-merger-plan").unwrap();

        assert_eq!(
            slot_a,
            "c2eaba7ae22c7f5f42691f276bb2e241522c0cf4276c5f3a5f02f43fdc17b0fd"
        );
        assert_eq!(slot_a, slot_a_again);
        assert_eq!(slot_a.len(), 64);
        assert!(slot_a
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert!(!slot_a.contains("confidential") && !slot_a.contains("merger"));
        assert_ne!(slot_a, slot_other_doc);
        assert_ne!(slot_a, slot_other_acct);
        assert_ne!(slot_a, slot_other_key);

        let (meta_key, body_key) =
            opaque_doc_record_keys(&master_key, "acct-vector-1", "confidential-merger-plan")
                .unwrap();
        let search_key =
            opaque_doc_search_key(&master_key, "acct-vector-1", "confidential-merger-plan")
                .unwrap();
        assert_eq!(meta_key, format!("doc/{slot_a}/meta"));
        assert_eq!(body_key, format!("doc/{slot_a}/body"));
        assert_eq!(search_key, format!("doc/{slot_a}/search"));
        assert_eq!(
            SyncRecordKind::from_key(&search_key),
            Some(SyncRecordKind::DocSearch)
        );
        assert!(!is_index_hydration_kind(
            SyncRecordKind::DocSearch,
            ProviderKeySyncPolicy::default()
        ));

        let rec = crate::search::build_doc_search_record(
            "doc-1",
            "Budget &amp; Plan",
            "<style>.x{color:red}</style><script>alert(1)</script><p>Revenue <strong>grew</strong>&nbsp;by 20%.</p><svg><text>hidden</text></svg>",
        );
        assert_eq!(rec.schema, 1);
        assert_eq!(rec.title, "Budget &amp; Plan");
        assert_eq!(rec.text, "Revenue grew by 20%.");
    }

    /// CONFORMANCE: REQ-PAP-446 / UT-PAP-1153
    /// COUNTEREXAMPLE: `decode_chunked_body_manifest` or `reassemble_chunked_body` accepts missing magic, unsupported version, empty chunks, mismatched `body_hash`, mismatched chunk key/digest/byte-count/total-bytes, or tampered chunk bytes.
    #[test]
    fn ut_pap_1153_chunked_body_manifest_split_reassemble_and_fail_closed() {
        let slot = "c2eaba7ae22c7f5f42691f276bb2e241522c0cf4276c5f3a5f02f43fdc17b0fd";
        let body = b"<p>Chunked document payload across multiple segments for issue #2377.</p>";
        let expected_hash = sync_body_hash(body);

        let (manifest, payloads) = split_body_into_chunks(slot, body, 19).unwrap();
        assert_eq!(manifest.v, 1);
        assert_eq!(manifest.total_bytes, body.len());
        assert_eq!(manifest.body_hash, expected_hash);
        assert_eq!(manifest.chunks.len(), body.len().div_ceil(19));
        for (c, (_, slice)) in manifest.chunks.iter().zip(payloads.iter()) {
            assert_eq!(c.key, sync_body_chunk_key(slot, &c.sha256).unwrap());
            assert_eq!(c.bytes, slice.len());
        }

        let encoded = encode_chunked_body_manifest(&manifest).unwrap();
        assert!(encoded.starts_with(SYNC_BODY_CHUNK_MANIFEST_MAGIC));

        let decoded = decode_chunked_body_manifest(slot, Some(&expected_hash), &encoded).unwrap();
        assert_eq!(decoded, manifest);

        let owned_chunks: Vec<Vec<u8>> = payloads.iter().map(|(_, s)| s.to_vec()).collect();
        let reassembled = reassemble_chunked_body(&decoded, &owned_chunks).unwrap();
        assert_eq!(reassembled, body);

        // Fail-closed checks:
        assert!(split_body_into_chunks(slot, b"", 10).is_err());
        assert!(split_body_into_chunks(slot, body, 0).is_err());
        assert!(sync_body_chunk_key("../bad", &expected_hash).is_err());
        assert!(decode_chunked_body_manifest(slot, Some(&expected_hash), b"BAD1\n{}").is_err());
        assert!(
            decode_chunked_body_manifest(slot, Some(&"0".repeat(64)), &encoded)
                .unwrap_err()
                .contains("body_hash")
        );

        let mut bad_ver = manifest.clone();
        bad_ver.v = 2;
        assert!(decode_chunked_body_manifest(
            slot,
            Some(&expected_hash),
            &encode_chunked_body_manifest(&bad_ver).unwrap(),
        )
        .is_err());

        let mut empty_chunks = manifest.clone();
        empty_chunks.chunks.clear();
        empty_chunks.total_bytes = 0;
        assert!(decode_chunked_body_manifest(
            slot,
            Some(&expected_hash),
            &encode_chunked_body_manifest(&empty_chunks).unwrap(),
        )
        .is_err());

        let mut bad_key = manifest.clone();
        bad_key.chunks[0].key = format!("doc/{slot}/asset/bc-{}", "0".repeat(32));
        assert!(decode_chunked_body_manifest(
            slot,
            Some(&expected_hash),
            &encode_chunked_body_manifest(&bad_key).unwrap(),
        )
        .is_err());

        let mut bad_total = manifest.clone();
        bad_total.total_bytes += 1;
        assert!(decode_chunked_body_manifest(
            slot,
            Some(&expected_hash),
            &encode_chunked_body_manifest(&bad_total).unwrap(),
        )
        .is_err());

        let mut tampered_chunks = owned_chunks.clone();
        tampered_chunks[0][0] ^= 0xff;
        assert!(reassemble_chunked_body(&decoded, &tampered_chunks).is_err());
        assert!(reassemble_chunked_body(&decoded, &owned_chunks[..1]).is_err());
    }
}
