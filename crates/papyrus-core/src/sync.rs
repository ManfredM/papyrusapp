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
}
