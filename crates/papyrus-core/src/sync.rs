//! Portable multi-computer per-document Vault sync engine: index-first lazy
//! hydration planning, automatic conflict-copy generation, opt-in provider-key
//! sync filtering, and AAD-bound record encryption (REQ-PAP-446, DET-PAP-468).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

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

fn sync_record_aad(account_id: &str, record_key: &str) -> Vec<u8> {
    format!("papyrus-sync-record-v2\0{account_id}\0{record_key}").into_bytes()
}

/// Encrypt a Vault sync record payload with AES-256-GCM bound to `account_id`
/// and `record_key` so blobs cannot be swapped across records or Vaults.
pub fn seal_sync_record(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    nonce: &[u8; 12],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    let keys = derive_chunk_keys(master_key, account_id.as_bytes())?;
    let aad = sync_record_aad(account_id, record_key);
    let sealed = seal_chunk(&keys.enc_key, nonce, &aad, plaintext)?;
    let mut out = Vec::with_capacity(12 + sealed.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt an encrypted Vault sync record payload created by `seal_sync_record`.
pub fn open_sync_record(
    master_key: &[u8; 32],
    account_id: &str,
    record_key: &str,
    blob: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    if blob.len() < 12 {
        return Err(VaultCryptoError::DecryptionFailed);
    }
    let keys = derive_chunk_keys(master_key, account_id.as_bytes())?;
    let aad = sync_record_aad(account_id, record_key);
    let nonce: [u8; 12] = blob[..12]
        .try_into()
        .map_err(|_| VaultCryptoError::DecryptionFailed)?;
    open_chunk(&keys.enc_key, &nonce, &aad, &blob[12..])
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
        let sealed = seal_sync_record(
            &master_key,
            "acct-123",
            "doc/alpha/body",
            &nonce,
            b"<p>hello</p>",
        )
        .unwrap();
        let opened = open_sync_record(&master_key, "acct-123", "doc/alpha/body", &sealed).unwrap();
        assert_eq!(opened, b"<p>hello</p>");
        assert_eq!(
            open_sync_record(&master_key, "acct-123", "doc/beta/body", &sealed),
            Err(VaultCryptoError::DecryptionFailed)
        );
        assert_eq!(
            open_sync_record(&master_key, "acct-999", "doc/alpha/body", &sealed),
            Err(VaultCryptoError::DecryptionFailed)
        );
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
