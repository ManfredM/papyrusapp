//! Desktop peer AI API key lending domain, 2-of-2 split-key custody, hybrid-signed sealed
//! grants, SSRF endpoint validation, and identity-scoped local persistence
//! (REQ-PAP-463, SYS-PAP-260, DET-PAP-487, issue #2336).
//!
//! Domain-only module: never imports `axum::`. `local_note` is persisted solely inside
//! `<profile_dir>/key_leases.json` and is never placed into `KeyLeaseGrantV2` or Store payloads.
//! Raw API keys and `Share_Cloud` are never written to borrower disk. Borrowers hold only
//! `Share_P2P` (useless ciphertext without `Share_Cloud`), and `SanitizedBorrowedKeyLease`
//! guarantees even `Share_P2P` is never exposed in HTTP API or UI views.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, VerifyingKey};
use papyrus_proof::{
    hex_decode, verify_pq_payload, ProofSuite, ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub use papyrus_core::key_lease_crypto::{
    derive_identity_xwing_public_key, derive_identity_xwing_seed, lease_context_aad_v2,
    reconstruct_api_key, seal_share_p2p_for_borrower, split_api_key, unseal_share_p2p_for_borrower,
    LeaseAadContext, SealedShareP2p, ShareP2p, KEY_LEASE_ENCAPS_SEED_BYTES,
    KEY_LEASE_SEAL_SUITE_XWING_V1, LEASE_IV_BYTES, SHARE_CLOUD_BYTES,
};

use crate::ledger::identity::NodeIdentity;

pub const KEY_LEASE_GRANT_SCHEMA_V2: u32 = 2;
pub const KEY_LEASE_GRANT_ALG: &str = "ed25519+ml-dsa-65";
pub const KEY_LEASE_GRANT_PREFIX: &str = "pklease2.";
const KEY_LEASE_GRANT_DOMAIN_V2: &[u8] = b"papyrus-key-lease-grant-v2\0";
const KEY_LEASE_GRANT_PQ_CTX: &[u8] = b"papyrus-key-lease-grant-v2";
pub const MAX_LEASE_TURNS: u32 = 1000;
pub const MAX_LEASE_EXPIRY_DAYS: u32 = 90;
pub const DEFAULT_LEASE_EXPIRY_DAYS: u32 = 14;
pub const DEFAULT_LEASE_TURNS: u32 = 20;

#[derive(Debug)]
pub enum KeyLeaseError {
    InvalidInput(String),
    PolicyViolation(String),
    SignatureInvalid(String),
    Crypto(String),
    Io(std::io::Error),
    Json(serde_json::Error),
    NotFound(String),
}

impl fmt::Display for KeyLeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg)
            | Self::PolicyViolation(msg)
            | Self::SignatureInvalid(msg)
            | Self::Crypto(msg) => write!(f, "{msg}"),
            Self::Io(err) => write!(f, "key-lease storage failed: {err}"),
            Self::Json(err) => write!(f, "key-lease data is malformed: {err}"),
            Self::NotFound(id) => write!(f, "key lease '{id}' was not found"),
        }
    }
}

impl std::error::Error for KeyLeaseError {}

impl From<std::io::Error> for KeyLeaseError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for KeyLeaseError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<papyrus_core::key_lease_crypto::KeyLeaseCryptoError> for KeyLeaseError {
    fn from(value: papyrus_core::key_lease_crypto::KeyLeaseCryptoError) -> Self {
        Self::Crypto(value.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyLeaseStatus {
    Active,
    Exhausted,
    Expired,
    Revoked,
}

impl KeyLeaseStatus {
    pub fn from_store_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Self::Active,
            "exhausted" => Self::Exhausted,
            "expired" => Self::Expired,
            _ => Self::Revoked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LentKeyLease {
    pub lease_id: String,
    pub lender_fingerprint: String,
    pub lender_name: String,
    pub borrower_fingerprint: String,
    pub borrower_name: String,
    pub provider: String,
    pub endpoint: String,
    pub endpoint_host: String,
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    pub allowed_models: Vec<String>,
    pub max_turns: u32,
    pub turns_used: u32,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub status: KeyLeaseStatus,
    pub created_ms: u64,
    pub expires_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_status: Option<String>,
    /// Strictly local-only lender note; never transmitted to Store or peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_note: Option<String>,
    /// Signed opaque grant token retained while active for offline fallback copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerBorrowerTotals {
    pub borrower_fingerprint: String,
    pub borrower_name: String,
    pub total_turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub active_leases: u32,
    pub total_leases: u32,
}

pub fn aggregate_per_borrower_totals(lent: &[LentKeyLease]) -> Vec<PerBorrowerTotals> {
    let mut map: BTreeMap<String, PerBorrowerTotals> = BTreeMap::new();
    for lease in lent {
        let key = lease.borrower_fingerprint.to_ascii_lowercase();
        let entry = map.entry(key.clone()).or_insert_with(|| PerBorrowerTotals {
            borrower_fingerprint: key,
            borrower_name: lease.borrower_name.clone(),
            total_turns: 0,
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            active_leases: 0,
            total_leases: 0,
        });
        if entry.borrower_name.is_empty() && !lease.borrower_name.is_empty() {
            entry.borrower_name = lease.borrower_name.clone();
        }
        entry.total_turns = entry
            .total_turns
            .saturating_add(u64::from(lease.turns_used));
        entry.input_tokens = entry.input_tokens.saturating_add(lease.input_tokens);
        entry.output_tokens = entry.output_tokens.saturating_add(lease.output_tokens);
        entry.total_tokens = entry.total_tokens.saturating_add(lease.total_tokens);
        entry.total_leases = entry.total_leases.saturating_add(1);
        if lease.status == KeyLeaseStatus::Active {
            entry.active_leases = entry.active_leases.saturating_add(1);
        }
    }
    map.into_values().collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorrowedKeyLease {
    pub lease_id: String,
    pub lender_fingerprint: String,
    pub lender_name: String,
    pub borrower_fingerprint: String,
    pub provider: String,
    pub endpoint: String,
    pub endpoint_host: String,
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    pub allowed_models: Vec<String>,
    pub max_turns: u32,
    pub turns_used: u32,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub status: KeyLeaseStatus,
    pub accepted_at_ms: u64,
    pub expires_ms: u64,
    pub store_origin: String,
    pub disclosure_acknowledged: bool,
    /// `Share_P2P` unwrapping ciphertext, stored only in `<profile_dir>/key_leases.json`
    /// and never emitted in any HTTP API DTO (`SanitizedBorrowedKeyLease`) or UI view.
    /// Wiped atomically on revocation, exhaustion, or expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_p2p: Option<ShareP2p>,
    #[serde(default)]
    pub received_via_p2p: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SanitizedBorrowedKeyLease {
    pub lease_id: String,
    pub lender_fingerprint: String,
    pub lender_name: String,
    pub borrower_fingerprint: String,
    pub provider: String,
    pub endpoint: String,
    pub endpoint_host: String,
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    pub allowed_models: Vec<String>,
    pub max_turns: u32,
    pub turns_used: u32,
    pub turns_remaining: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub status: KeyLeaseStatus,
    pub accepted_at_ms: u64,
    pub expires_ms: u64,
    pub store_origin: String,
    pub disclosure_acknowledged: bool,
    pub received_via_p2p: bool,
    pub has_share_p2p: bool,
}

impl BorrowedKeyLease {
    pub fn turns_remaining(&self) -> u32 {
        self.max_turns.saturating_sub(self.turns_used)
    }

    pub fn is_usable(&self, now_ms: u64) -> bool {
        self.disclosure_acknowledged
            && self.status == KeyLeaseStatus::Active
            && self.turns_remaining() > 0
            && now_ms < self.expires_ms
            && self.share_p2p.is_some()
    }

    pub fn aad_bytes(&self) -> Vec<u8> {
        lease_context_aad_v2(&LeaseAadContext {
            lease_id: &self.lease_id,
            lender_fingerprint: &self.lender_fingerprint,
            borrower_fingerprint: &self.borrower_fingerprint,
            provider: &self.provider,
            endpoint: &self.endpoint,
            allowed_models: &self.allowed_models,
            allow_web_search: self.allow_web_search,
            allow_file_uploads: self.allow_file_uploads,
            max_output_tokens: self.max_output_tokens,
            inference_geo: self.inference_geo.as_deref(),
        })
    }

    pub fn sanitized(&self) -> SanitizedBorrowedKeyLease {
        SanitizedBorrowedKeyLease {
            lease_id: self.lease_id.clone(),
            lender_fingerprint: self.lender_fingerprint.clone(),
            lender_name: self.lender_name.clone(),
            borrower_fingerprint: self.borrower_fingerprint.clone(),
            provider: self.provider.clone(),
            endpoint: self.endpoint.clone(),
            endpoint_host: self.endpoint_host.clone(),
            custom_endpoint: self.custom_endpoint,
            inference_geo: self.inference_geo.clone(),
            allowed_models: self.allowed_models.clone(),
            max_turns: self.max_turns,
            turns_used: self.turns_used,
            turns_remaining: self.turns_remaining(),
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            total_tokens: self.total_tokens,
            allow_web_search: self.allow_web_search,
            allow_file_uploads: self.allow_file_uploads,
            max_output_tokens: self.max_output_tokens,
            status: self.status,
            accepted_at_ms: self.accepted_at_ms,
            expires_ms: self.expires_ms,
            store_origin: self.store_origin.clone(),
            disclosure_acknowledged: self.disclosure_acknowledged,
            received_via_p2p: self.received_via_p2p,
            has_share_p2p: self.share_p2p.is_some(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyLeaseGrantPayload {
    pub schema: u32,
    pub alg: String,
    pub lease_id: String,
    pub lender_fingerprint: String,
    pub lender_name: String,
    pub lender_pq_public_key_b64: String,
    pub borrower_fingerprint: String,
    pub provider: String,
    pub endpoint: String,
    pub custom_endpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_geo: Option<String>,
    pub allowed_models: Vec<String>,
    pub max_turns: u32,
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    pub expires_ms: u64,
    pub store_origin: String,
    pub sealed_share_p2p: SealedShareP2p,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyLeaseGrantV2 {
    pub payload: KeyLeaseGrantPayload,
    pub signature_b64: String,
    pub pq_signature_b64: String,
}

pub fn aad_bytes_for_grant(p: &KeyLeaseGrantPayload) -> Vec<u8> {
    lease_context_aad_v2(&LeaseAadContext {
        lease_id: &p.lease_id,
        lender_fingerprint: &p.lender_fingerprint,
        borrower_fingerprint: &p.borrower_fingerprint,
        provider: &p.provider,
        endpoint: &p.endpoint,
        allowed_models: &p.allowed_models,
        allow_web_search: p.allow_web_search,
        allow_file_uploads: p.allow_file_uploads,
        max_output_tokens: p.max_output_tokens,
        inference_geo: p.inference_geo.as_deref(),
    })
}

pub struct CreatedSplitGrant {
    pub share_cloud_b64: Zeroizing<String>,
    pub grant_token: String,
    pub payload: KeyLeaseGrantPayload,
}

#[allow(clippy::too_many_arguments)]
pub fn create_split_and_sealed_grant(
    lender_identity: &NodeIdentity,
    lease_id: &str,
    lender_name: &str,
    borrower_fingerprint: &str,
    borrower_xwing_public_key_b64u: &str,
    provider: &str,
    endpoint: &str,
    custom_endpoint: bool,
    inference_geo: Option<String>,
    allowed_models: Vec<String>,
    max_turns: u32,
    allow_web_search: bool,
    allow_file_uploads: bool,
    max_output_tokens: Option<u32>,
    expires_ms: u64,
    store_origin: &str,
    raw_api_key: &str,
) -> Result<CreatedSplitGrant, KeyLeaseError> {
    let clean_geo = validate_inference_geo(provider, inference_geo.as_deref())?;
    let borrower_fp = borrower_fingerprint.trim().to_ascii_lowercase();
    let borrower_pk_bytes = hex_decode(&borrower_fp)
        .map_err(|_| KeyLeaseError::InvalidInput("Invalid borrower fingerprint.".into()))?;
    let _borrower_pk_arr: [u8; 32] = borrower_pk_bytes
        .try_into()
        .map_err(|_| KeyLeaseError::InvalidInput("Invalid borrower public key length.".into()))?;

    let aad = lease_context_aad_v2(&LeaseAadContext {
        lease_id,
        lender_fingerprint: &lender_identity.fingerprint(),
        borrower_fingerprint: &borrower_fp,
        provider,
        endpoint,
        allowed_models: &allowed_models,
        allow_web_search,
        allow_file_uploads,
        max_output_tokens,
        inference_geo: clean_geo.as_deref(),
    });

    let mut share_cloud_raw = Zeroizing::new([0u8; SHARE_CLOUD_BYTES]);
    let mut iv_split = [0u8; LEASE_IV_BYTES];
    let mut encaps_seed = Zeroizing::new([0u8; KEY_LEASE_ENCAPS_SEED_BYTES]);
    let mut iv_seal = [0u8; LEASE_IV_BYTES];
    getrandom::fill(share_cloud_raw.as_mut())
        .map_err(|e| KeyLeaseError::Crypto(format!("RNG failed: {e}")))?;
    getrandom::fill(&mut iv_split)
        .map_err(|e| KeyLeaseError::Crypto(format!("RNG failed: {e}")))?;
    getrandom::fill(encaps_seed.as_mut())
        .map_err(|e| KeyLeaseError::Crypto(format!("RNG failed: {e}")))?;
    getrandom::fill(&mut iv_seal).map_err(|e| KeyLeaseError::Crypto(format!("RNG failed: {e}")))?;

    let (share_cloud, share_p2p) =
        split_api_key(raw_api_key, lease_id, &aad, *share_cloud_raw, iv_split)?;
    let sealed_share_p2p = seal_share_p2p_for_borrower(
        &share_p2p,
        borrower_xwing_public_key_b64u,
        &aad,
        *encaps_seed,
        iv_seal,
    )?;

    let pq_pk_b64 = URL_SAFE_NO_PAD.encode(lender_identity.ml_dsa_65_public_key_bytes());
    let payload = KeyLeaseGrantPayload {
        schema: KEY_LEASE_GRANT_SCHEMA_V2,
        alg: KEY_LEASE_GRANT_ALG.to_string(),
        lease_id: lease_id.to_string(),
        lender_fingerprint: lender_identity.fingerprint(),
        lender_name: lender_name.to_string(),
        lender_pq_public_key_b64: pq_pk_b64,
        borrower_fingerprint: borrower_fp,
        provider: provider.to_string(),
        endpoint: endpoint.to_string(),
        custom_endpoint,
        inference_geo: clean_geo,
        allowed_models,
        max_turns,
        allow_web_search,
        allow_file_uploads,
        max_output_tokens,
        expires_ms,
        store_origin: store_origin.to_string(),
        sealed_share_p2p,
    };
    let grant_token = sign_key_lease_grant(lender_identity, payload.clone())?;
    let share_cloud_b64 = Zeroizing::new(URL_SAFE_NO_PAD.encode(share_cloud.as_ref()));
    Ok(CreatedSplitGrant {
        share_cloud_b64,
        grant_token,
        payload,
    })
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct KeyLeaseFile {
    #[serde(default)]
    lent: Vec<LentKeyLease>,
    #[serde(default)]
    borrowed: Vec<BorrowedKeyLease>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn is_id22(value: &str) -> bool {
    value.len() == 22
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn new_lease_id() -> Result<String, KeyLeaseError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| KeyLeaseError::InvalidInput(format!("random id failed: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn allowed_origins_for_provider(provider: &str) -> Vec<&'static str> {
    let clean = provider.trim().to_ascii_lowercase();
    let canonical = match clean.as_str() {
        "google" => "gemini",
        other => other,
    };
    let options = crate::llm::endpoints::options_for(canonical);
    if !options.is_empty() {
        let mut origins: Vec<&'static str> = Vec::new();
        for opt in options {
            if !origins.contains(&opt.base_url) {
                origins.push(opt.base_url);
            }
        }
        return origins;
    }
    match canonical {
        "gemini" => vec!["https://generativelanguage.googleapis.com"],
        "deepseek" => vec!["https://api.deepseek.com"],
        "ollama-cloud" => vec!["https://ollama.com"],
        _ => Vec::new(),
    }
}

pub fn allowed_origin_for_provider(provider: &str) -> Option<&'static str> {
    allowed_origins_for_provider(provider).into_iter().next()
}

pub fn allowed_paths_for_provider(provider: &str) -> &'static [&'static str] {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" | "xai" => &["/v1/chat/completions", "/v1/responses"],
        "anthropic" => &["/v1/messages"],
        "google" | "gemini" => &["/v1beta/openai/chat/completions"],
        "moonshot" | "ollama-cloud" => &["/v1/chat/completions"],
        "deepseek" => &["/chat/completions", "/v1/chat/completions"],
        _ => &[],
    }
}

pub fn default_endpoint_for_provider(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => Some("https://api.openai.com/v1/chat/completions"),
        "anthropic" => Some("https://api.anthropic.com/v1/messages"),
        "google" | "gemini" => {
            Some("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions")
        }
        "xai" => Some("https://api.x.ai/v1/chat/completions"),
        "moonshot" => Some("https://api.moonshot.ai/v1/chat/completions"),
        "deepseek" => Some("https://api.deepseek.com/chat/completions"),
        "ollama-cloud" => Some("https://ollama.com/v1/chat/completions"),
        _ => None,
    }
}

pub fn endpoint_for_region_option(
    provider: &str,
    opt: &crate::llm::endpoints::EndpointOption,
) -> Option<String> {
    let default_endpoint = default_endpoint_for_provider(provider)?;
    let parsed = reqwest::Url::parse(default_endpoint).ok()?;
    Some(format!(
        "{}{}",
        opt.base_url.trim_end_matches('/'),
        parsed.path()
    ))
}

pub fn validate_inference_geo(
    provider: &str,
    raw_geo: Option<&str>,
) -> Result<Option<String>, KeyLeaseError> {
    let clean_provider = provider.trim().to_ascii_lowercase();
    let Some(geo) = raw_geo.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let lower = geo.to_ascii_lowercase();
    if clean_provider != "anthropic" {
        return Err(KeyLeaseError::PolicyViolation(
            "Inference geography is only supported for Anthropic.".into(),
        ));
    }
    if lower != "us" {
        return Err(KeyLeaseError::InvalidInput(
            "Unsupported Anthropic inference_geo; expected \"us\".".into(),
        ));
    }
    Ok(Some(lower))
}

pub fn endpoint_region_label(
    provider: &str,
    endpoint: &str,
    inference_geo: Option<&str>,
) -> Option<&'static str> {
    let clean = provider.trim().to_ascii_lowercase();
    let canonical = if clean == "google" {
        "gemini"
    } else {
        clean.as_str()
    };
    if canonical == "anthropic" {
        if let Some(geo) = inference_geo.map(str::trim).filter(|s| !s.is_empty()) {
            return crate::llm::endpoints::options_for("anthropic")
                .iter()
                .find(|opt| {
                    opt.inference_geo
                        .is_some_and(|g| g.eq_ignore_ascii_case(geo))
                })
                .map(|opt| opt.label);
        }
        return None;
    }
    let parsed = reqwest::Url::parse(endpoint.trim()).ok()?;
    let origin = parsed.origin().ascii_serialization();
    crate::llm::endpoints::options_for(canonical)
        .iter()
        .find(|opt| opt.id != "global" && opt.base_url.eq_ignore_ascii_case(&origin))
        .map(|opt| opt.label)
}

pub fn allow_loopback_endpoint_for_tests() -> bool {
    cfg!(any(test, debug_assertions, feature = "development-build"))
        && matches!(
            std::env::var("PAPYRUS_ALLOW_LOOPBACK_AI_ENDPOINT_FOR_TESTS")
                .ok()
                .as_deref(),
            Some("1" | "true")
        )
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || (a == 100 && (64..=127).contains(&b))
        || a == 127
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    if seg[..6].iter().all(|&s| s == 0) {
        return true;
    }
    if seg[..4].iter().all(|&s| s == 0) && seg[4] == 0xffff && seg[5] == 0 {
        return true;
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(v4);
    }
    (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] & 0xffc0) == 0xfec0
        || (seg[0] & 0xff00) == 0xff00
        || (seg[0] == 0x0064 && seg[1] == 0xff9b)
        || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0)
        || (seg[0] == 0x2001 && seg[1] == 0x0000)
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || seg[0] == 0x2002
}

pub fn is_disallowed_host_or_ip(raw_hostname: &str) -> bool {
    let mut host = raw_hostname
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    if host.is_empty() {
        return true;
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".home.arpa")
    {
        return true;
    }
    if let Ok(v4) = host.parse::<Ipv4Addr>() {
        return is_disallowed_ipv4(v4);
    }
    if let Ok(v6) = host.parse::<Ipv6Addr>() {
        return is_disallowed_ipv6(v6);
    }
    if !host.contains('.') {
        return true;
    }
    if host
        .split('.')
        .all(|label| label.starts_with("0x") || label.chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEndpoint {
    pub provider: String,
    pub endpoint: String,
    pub host: String,
    pub custom_endpoint: bool,
}

pub fn validate_endpoint_url(
    provider: &str,
    raw_endpoint: Option<&str>,
    custom_endpoint: bool,
    allow_loopback_for_tests: bool,
) -> Result<ValidatedEndpoint, KeyLeaseError> {
    let clean_provider = provider.trim().to_ascii_lowercase();
    if !custom_endpoint {
        let allowed_origins = allowed_origins_for_provider(&clean_provider);
        if allowed_origins.is_empty() {
            return Err(KeyLeaseError::PolicyViolation(
                "Only supported hosted providers can be lent.".into(),
            ));
        }
        let candidate = raw_endpoint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| default_endpoint_for_provider(&clean_provider))
            .ok_or_else(|| KeyLeaseError::InvalidInput("Missing provider endpoint.".into()))?;
        let parsed = reqwest::Url::parse(candidate)
            .map_err(|_| KeyLeaseError::InvalidInput("Endpoint URL is malformed.".into()))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| KeyLeaseError::InvalidInput("Endpoint host is missing.".into()))?
            .to_string();
        if allow_loopback_for_tests
            && matches!(parsed.scheme(), "http" | "https")
            && matches!(host.as_str(), "127.0.0.1" | "localhost")
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.fragment().is_none()
        {
            return Ok(ValidatedEndpoint {
                provider: clean_provider,
                endpoint: parsed.to_string(),
                host,
                custom_endpoint: false,
            });
        }
        let origin = parsed.origin().ascii_serialization();
        if parsed.scheme() != "https"
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.fragment().is_some()
            || !matches!(parsed.port(), None | Some(443))
            || !allowed_origins.contains(&origin.as_str())
        {
            return Err(KeyLeaseError::PolicyViolation(
                "Endpoint does not match the provider's allowlisted HTTPS origin.".into(),
            ));
        }
        let allowed_paths = allowed_paths_for_provider(&clean_provider);
        if !allowed_paths.contains(&parsed.path()) {
            return Err(KeyLeaseError::PolicyViolation(
                "Endpoint path does not match the provider's allowlisted API path.".into(),
            ));
        }
        return Ok(ValidatedEndpoint {
            provider: clean_provider,
            endpoint: parsed.to_string(),
            host,
            custom_endpoint: false,
        });
    }

    if allowed_origins_for_provider(&clean_provider).is_empty()
        && clean_provider != "openai-compatible"
    {
        return Err(KeyLeaseError::PolicyViolation(
            "Unsupported provider for custom endpoint lending.".into(),
        ));
    }
    let candidate = raw_endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| KeyLeaseError::InvalidInput("Custom endpoint URL is required.".into()))?;
    let lower = candidate.to_ascii_lowercase();
    if lower.contains("..") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(KeyLeaseError::PolicyViolation(
            "Endpoint path cannot contain traversal sequences.".into(),
        ));
    }
    let parsed = reqwest::Url::parse(candidate)
        .map_err(|_| KeyLeaseError::InvalidInput("Custom endpoint URL is malformed.".into()))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| KeyLeaseError::InvalidInput("Custom endpoint host is missing.".into()))?
        .to_string();
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.fragment().is_some() {
        return Err(KeyLeaseError::PolicyViolation(
            "Endpoint URL cannot include embedded credentials or fragments.".into(),
        ));
    }
    if allow_loopback_for_tests
        && matches!(parsed.scheme(), "http" | "https")
        && matches!(host.as_str(), "127.0.0.1" | "localhost")
    {
        return Ok(ValidatedEndpoint {
            provider: clean_provider,
            endpoint: parsed.to_string(),
            host,
            custom_endpoint: true,
        });
    }
    if parsed.scheme() != "https"
        || !matches!(parsed.port(), None | Some(443))
        || is_disallowed_host_or_ip(&host)
    {
        return Err(KeyLeaseError::PolicyViolation(
            "Custom endpoints must use a public HTTPS hostname on port 443.".into(),
        ));
    }
    Ok(ValidatedEndpoint {
        provider: clean_provider,
        endpoint: parsed.to_string(),
        host,
        custom_endpoint: true,
    })
}

fn canonical_grant_message(payload: &KeyLeaseGrantPayload) -> Result<Vec<u8>, KeyLeaseError> {
    let json = serde_json::to_vec(payload)?;
    let mut msg = Vec::with_capacity(KEY_LEASE_GRANT_DOMAIN_V2.len() + json.len());
    msg.extend_from_slice(KEY_LEASE_GRANT_DOMAIN_V2);
    msg.extend_from_slice(&json);
    Ok(msg)
}

pub fn sign_key_lease_grant(
    identity: &NodeIdentity,
    payload: KeyLeaseGrantPayload,
) -> Result<String, KeyLeaseError> {
    if payload.schema != KEY_LEASE_GRANT_SCHEMA_V2 || payload.alg != KEY_LEASE_GRANT_ALG {
        return Err(KeyLeaseError::InvalidInput(
            "unsupported grant header".into(),
        ));
    }
    let message = canonical_grant_message(&payload)?;
    let sig = identity.sign(&message);
    let (_, pq_sig_hex) = identity
        .sign_pq(ProofSuite::HybridMlDsa65, &message, KEY_LEASE_GRANT_PQ_CTX)
        .map_err(|e| KeyLeaseError::SignatureInvalid(format!("PQ grant signing failed: {e}")))?;
    let pq_sig = hex_decode(&pq_sig_hex)
        .map_err(|e| KeyLeaseError::SignatureInvalid(format!("PQ sig hex decode failed: {e}")))?;
    let grant = KeyLeaseGrantV2 {
        payload,
        signature_b64: URL_SAFE_NO_PAD.encode(sig.to_bytes()),
        pq_signature_b64: URL_SAFE_NO_PAD.encode(pq_sig),
    };
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&grant)?);
    Ok(format!("{KEY_LEASE_GRANT_PREFIX}{encoded}"))
}

pub fn verify_key_lease_grant(
    raw_token: &str,
    expected_borrower_fp: &str,
    allow_loopback_for_tests: bool,
) -> Result<KeyLeaseGrantPayload, KeyLeaseError> {
    let trimmed = raw_token.trim();
    let json_bytes = if let Some(b64) = trimmed.strip_prefix(KEY_LEASE_GRANT_PREFIX) {
        URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|_| KeyLeaseError::InvalidInput("Malformed lent-key grant token.".into()))?
    } else {
        trimmed.as_bytes().to_vec()
    };

    let grant: KeyLeaseGrantV2 = serde_json::from_slice(&json_bytes)
        .map_err(|_| KeyLeaseError::InvalidInput("Malformed lent-key grant payload.".into()))?;
    let p = &grant.payload;
    if p.schema != KEY_LEASE_GRANT_SCHEMA_V2 {
        return Err(KeyLeaseError::SignatureInvalid(
            "Unsupported lent-key grant schema.".into(),
        ));
    }
    if p.alg != KEY_LEASE_GRANT_ALG {
        return Err(KeyLeaseError::SignatureInvalid(
            "Unsupported lent-key grant signature algorithm.".into(),
        ));
    }
    if !is_id22(&p.lease_id)
        || !is_fingerprint(&p.lender_fingerprint)
        || !is_fingerprint(&p.borrower_fingerprint)
        || p.lender_fingerprint
            .eq_ignore_ascii_case(&p.borrower_fingerprint)
    {
        return Err(KeyLeaseError::InvalidInput(
            "Lent-key grant carries invalid identifiers.".into(),
        ));
    }
    if !p
        .borrower_fingerprint
        .eq_ignore_ascii_case(expected_borrower_fp.trim())
    {
        return Err(KeyLeaseError::SignatureInvalid(
            "This lent-key grant was issued for a different Papyrus identity.".into(),
        ));
    }
    if p.allowed_models.is_empty() || p.max_turns == 0 || p.max_turns > MAX_LEASE_TURNS {
        return Err(KeyLeaseError::InvalidInput(
            "Lent-key grant contains invalid model or turn bounds.".into(),
        ));
    }

    let lender_pk_bytes = hex_decode(&p.lender_fingerprint)
        .map_err(|_| KeyLeaseError::SignatureInvalid("Invalid lender fingerprint.".into()))?;
    let lender_pk_arr: [u8; 32] = lender_pk_bytes
        .try_into()
        .map_err(|_| KeyLeaseError::SignatureInvalid("Invalid lender public key length.".into()))?;
    let vk = VerifyingKey::from_bytes(&lender_pk_arr)
        .map_err(|_| KeyLeaseError::SignatureInvalid("Invalid lender Ed25519 key.".into()))?;

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(&grant.signature_b64)
        .map_err(|_| KeyLeaseError::SignatureInvalid("Malformed Ed25519 signature.".into()))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| KeyLeaseError::SignatureInvalid("Invalid Ed25519 signature length.".into()))?;
    let ed_sig = Signature::from_bytes(&sig_arr);

    let pq_pk = URL_SAFE_NO_PAD
        .decode(&p.lender_pq_public_key_b64)
        .map_err(|_| KeyLeaseError::SignatureInvalid("Malformed PQ public key.".into()))?;
    let pq_sig = URL_SAFE_NO_PAD
        .decode(&grant.pq_signature_b64)
        .map_err(|_| KeyLeaseError::SignatureInvalid("Malformed PQ signature.".into()))?;
    if pq_pk.len() != ML_DSA_65_PK_BYTES || pq_sig.len() != ML_DSA_65_SIG_BYTES {
        return Err(KeyLeaseError::SignatureInvalid(
            "Invalid post-quantum signature length.".into(),
        ));
    }

    let msg = canonical_grant_message(p)?;
    vk.verify_strict(&msg, &ed_sig).map_err(|_| {
        KeyLeaseError::SignatureInvalid("Lent-key grant signature is invalid.".into())
    })?;
    if !verify_pq_payload(
        ProofSuite::HybridMlDsa65,
        &pq_pk,
        &msg,
        KEY_LEASE_GRANT_PQ_CTX,
        &pq_sig,
    ) {
        return Err(KeyLeaseError::SignatureInvalid(
            "Lent-key grant post-quantum signature is invalid.".into(),
        ));
    }

    validate_endpoint_url(
        &p.provider,
        Some(&p.endpoint),
        p.custom_endpoint,
        allow_loopback_for_tests,
    )?;
    validate_inference_geo(&p.provider, p.inference_geo.as_deref())?;

    Ok(grant.payload)
}

pub fn unseal_grant_for_identity(
    raw_token: &str,
    borrower_seed: &[u8; 32],
    expected_borrower_fp: &str,
    allow_loopback_for_tests: bool,
) -> Result<(KeyLeaseGrantPayload, ShareP2p), KeyLeaseError> {
    let payload =
        verify_key_lease_grant(raw_token, expected_borrower_fp, allow_loopback_for_tests)?;
    let aad = aad_bytes_for_grant(&payload);
    let xwing_seed = derive_identity_xwing_seed(borrower_seed);
    let xwing_pk_b64u = derive_identity_xwing_public_key(borrower_seed)?;
    let share_p2p = unseal_share_p2p_for_borrower(
        &payload.sealed_share_p2p,
        &xwing_seed,
        &xwing_pk_b64u,
        &aad,
    )?;
    Ok((payload, share_p2p))
}

pub struct KeyLeaseStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl KeyLeaseStore {
    pub fn open(profile_dir: &Path) -> Self {
        Self {
            path: profile_dir.join("key_leases.json"),
            lock: Mutex::new(()),
        }
    }

    fn read_file(&self) -> Result<KeyLeaseFile, KeyLeaseError> {
        if !self.path.exists() {
            return Ok(KeyLeaseFile::default());
        }
        let bytes = fs::read(&self.path)?;
        if bytes.is_empty() {
            return Ok(KeyLeaseFile::default());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn write_file(&self, file: &KeyLeaseFile) -> Result<(), KeyLeaseError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(file)?;
        fs::write(&tmp, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn list_lent(&self) -> Result<Vec<LentKeyLease>, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        Ok(self.read_file()?.lent)
    }

    pub fn list_borrowed(&self) -> Result<Vec<BorrowedKeyLease>, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        Ok(self.read_file()?.borrowed)
    }

    pub fn list_borrowed_sanitized(&self) -> Result<Vec<SanitizedBorrowedKeyLease>, KeyLeaseError> {
        Ok(self
            .list_borrowed()?
            .into_iter()
            .map(|b| b.sanitized())
            .collect())
    }

    pub fn get_borrowed(&self, lease_id: &str) -> Result<Option<BorrowedKeyLease>, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        Ok(self
            .read_file()?
            .borrowed
            .into_iter()
            .find(|b| b.lease_id == lease_id))
    }

    pub fn upsert_lent(&self, record: LentKeyLease) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file.lent.iter_mut().find(|r| r.lease_id == record.lease_id) {
            *existing = record;
        } else {
            file.lent.insert(0, record);
        }
        self.write_file(&file)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_lent_from_remote(
        &self,
        lease_id: &str,
        status: KeyLeaseStatus,
        turns_used: u32,
        max_turns: u32,
        input_tokens: u64,
        output_tokens: u64,
        total_tokens: u64,
        expires_ms: u64,
        last_used_ms: Option<u64>,
        revoked_ms: Option<u64>,
    ) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file.lent.iter_mut().find(|r| r.lease_id == lease_id) {
            existing.status = status;
            existing.turns_used = turns_used;
            existing.max_turns = max_turns;
            existing.input_tokens = input_tokens;
            existing.output_tokens = output_tokens;
            existing.total_tokens = total_tokens;
            existing.expires_ms = expires_ms;
            if last_used_ms.is_some() {
                existing.last_used_ms = last_used_ms;
            }
            if revoked_ms.is_some() {
                existing.revoked_ms = revoked_ms;
            }
            if status != KeyLeaseStatus::Active {
                existing.grant_token = None;
            }
            self.write_file(&file)?;
        }
        Ok(())
    }

    pub fn delete_lent(&self, lease_id: &str) -> Result<bool, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        let before = file.lent.len();
        file.lent.retain(|r| r.lease_id != lease_id);
        let removed = file.lent.len() != before;
        if removed {
            self.write_file(&file)?;
        }
        Ok(removed)
    }

    pub fn set_lent_delivery_status(
        &self,
        lease_id: &str,
        delivery_status: &str,
    ) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file.lent.iter_mut().find(|r| r.lease_id == lease_id) {
            existing.delivery_status = Some(delivery_status.to_string());
            self.write_file(&file)?;
        }
        Ok(())
    }

    pub fn upsert_borrowed(&self, record: BorrowedKeyLease) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file
            .borrowed
            .iter_mut()
            .find(|r| r.lease_id == record.lease_id)
        {
            *existing = record;
        } else {
            file.borrowed.insert(0, record);
        }
        self.write_file(&file)
    }

    /// Store an incoming peer-delivered `Share_P2P` lease as a pending (unacknowledged)
    /// offer until the borrower reviews the direct-to-provider disclosure.
    pub fn upsert_pending_p2p_offer(
        &self,
        record: BorrowedKeyLease,
    ) -> Result<bool, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file
            .borrowed
            .iter_mut()
            .find(|r| r.lease_id == record.lease_id)
        {
            if existing.disclosure_acknowledged {
                if existing.share_p2p.is_none() && record.share_p2p.is_some() {
                    existing.share_p2p = record.share_p2p;
                    existing.received_via_p2p = true;
                    self.write_file(&file)?;
                    return Ok(true);
                }
                return Ok(false);
            }
            *existing = record;
            self.write_file(&file)?;
            return Ok(true);
        }
        file.borrowed.insert(0, record);
        self.write_file(&file)?;
        Ok(true)
    }

    pub fn confirm_borrowed_disclosure(
        &self,
        lease_id: &str,
    ) -> Result<BorrowedKeyLease, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        let Some(existing) = file.borrowed.iter_mut().find(|r| r.lease_id == lease_id) else {
            return Err(KeyLeaseError::NotFound(lease_id.to_string()));
        };
        if existing.status != KeyLeaseStatus::Active {
            return Err(KeyLeaseError::PolicyViolation(
                "This lent key is no longer active.".into(),
            ));
        }
        existing.disclosure_acknowledged = true;
        let out = existing.clone();
        self.write_file(&file)?;
        Ok(out)
    }

    pub fn update_borrowed_turns_and_tokens(
        &self,
        lease_id: &str,
        turns_used: u32,
        status: Option<KeyLeaseStatus>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        total_tokens: Option<u64>,
    ) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file.borrowed.iter_mut().find(|r| r.lease_id == lease_id) {
            existing.turns_used = turns_used;
            if let Some(st) = status {
                existing.status = st;
            } else if existing.turns_used >= existing.max_turns {
                existing.status = KeyLeaseStatus::Exhausted;
            }
            if let Some(v) = input_tokens {
                existing.input_tokens = v;
            }
            if let Some(v) = output_tokens {
                existing.output_tokens = v;
            }
            if let Some(v) = total_tokens {
                existing.total_tokens = v;
            }
            if existing.status != KeyLeaseStatus::Active {
                existing.share_p2p = None;
            }
            self.write_file(&file)?;
        }
        Ok(())
    }

    pub fn set_borrowed_status(
        &self,
        lease_id: &str,
        status: KeyLeaseStatus,
    ) -> Result<(), KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        if let Some(existing) = file.borrowed.iter_mut().find(|r| r.lease_id == lease_id) {
            existing.status = status;
            if status != KeyLeaseStatus::Active {
                existing.share_p2p = None;
            }
            self.write_file(&file)?;
        }
        Ok(())
    }

    pub fn delete_borrowed(&self, lease_id: &str) -> Result<bool, KeyLeaseError> {
        let _g = self.lock.lock().expect("key lease store lock poisoned");
        let mut file = self.read_file()?;
        let before = file.borrowed.len();
        file.borrowed.retain(|r| r.lease_id != lease_id);
        let removed = file.borrowed.len() != before;
        if removed {
            self.write_file(&file)?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::identity::NodeIdentity;

    #[test]
    fn ut_pap_1238_key_lease_store_grants_ssrf() {
        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: a forged or wrong-peer KeyLeaseGrantV2 verifies,
        // Share_P2P unseals for a wrong identity, a raw API key is persisted in
        // key_leases.json, or an SSRF URL passes validate_endpoint_url.
        let tmp = tempfile::tempdir().unwrap();
        let lender =
            NodeIdentity::load_or_generate(&tmp.path().join("lender").join("identity.key"))
                .unwrap();
        let borrower =
            NodeIdentity::load_or_generate(&tmp.path().join("borrower").join("identity.key"))
                .unwrap();
        let intruder =
            NodeIdentity::load_or_generate(&tmp.path().join("intruder").join("identity.key"))
                .unwrap();

        let lease_id = new_lease_id().unwrap();
        let raw_api_key = "sk-split-lender-key-0123456789";
        let created = create_split_and_sealed_grant(
            &lender,
            &lease_id,
            "Alice",
            &borrower.fingerprint(),
            &borrower.xwing_public_key_b64u().unwrap(),
            "openai-compatible",
            "https://llm.example.org/v1/chat/completions",
            true,
            None,
            vec!["qwen-custom".into()],
            5,
            false,
            false,
            Some(2048),
            now_ms() + 600_000,
            "https://store.papyrusapp.net",
            raw_api_key,
        )
        .unwrap();

        assert!(created.grant_token.starts_with(KEY_LEASE_GRANT_PREFIX));
        assert!(!created.grant_token.contains(raw_api_key));

        let (verified, share_p2p) = unseal_grant_for_identity(
            &created.grant_token,
            &borrower.secret_seed(),
            &borrower.fingerprint(),
            false,
        )
        .unwrap();
        assert_eq!(verified.lease_id, lease_id);
        assert_eq!(verified.max_turns, 5);

        // Reconstruct raw API key in RAM with Share_Cloud + Share_P2P.
        let cloud_raw: [u8; SHARE_CLOUD_BYTES] = URL_SAFE_NO_PAD
            .decode(created.share_cloud_b64.as_str())
            .unwrap()
            .try_into()
            .unwrap();
        let aad = aad_bytes_for_grant(&verified);
        let recovered = reconstruct_api_key(&share_p2p, &cloud_raw, &lease_id, &aad).unwrap();
        assert_eq!(recovered.as_str(), raw_api_key);

        // Wrong recipient must be rejected on both verification and unseal.
        assert!(
            verify_key_lease_grant(&created.grant_token, &intruder.fingerprint(), false).is_err()
        );
        assert!(unseal_grant_for_identity(
            &created.grant_token,
            &intruder.secret_seed(),
            &borrower.fingerprint(),
            false,
        )
        .is_err());

        // Tampered PQ signature must fail closed.
        let b64 = created
            .grant_token
            .strip_prefix(KEY_LEASE_GRANT_PREFIX)
            .unwrap();
        let mut decoded: KeyLeaseGrantV2 =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(b64).unwrap()).unwrap();
        let mut pq_bytes = URL_SAFE_NO_PAD.decode(&decoded.pq_signature_b64).unwrap();
        pq_bytes[0] ^= 0xff;
        decoded.pq_signature_b64 = URL_SAFE_NO_PAD.encode(pq_bytes);
        let tampered_token = format!(
            "{KEY_LEASE_GRANT_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&decoded).unwrap())
        );
        assert!(verify_key_lease_grant(&tampered_token, &borrower.fingerprint(), false).is_err());

        // SSRF URL validation rejects private/LAN/metadata/HTTP custom endpoints.
        for bad in [
            "http://llm.example.org/v1/chat/completions",
            "https://127.0.0.1/v1/chat/completions",
            "https://10.0.0.1/v1/chat/completions",
            "https://192.168.1.2/v1/chat/completions",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/v1/chat/completions",
            "https://local-ai.local/v1/chat/completions",
            "https://llm.example.org:8443/v1/chat/completions",
        ] {
            assert!(
                validate_endpoint_url("openai-compatible", Some(bad), true, false).is_err(),
                "expected SSRF rejection for {bad}"
            );
        }

        // KeyLeaseStore persists with 0600 permissions, omits raw API key, and wipes Share_P2P on revoke.
        let store = KeyLeaseStore::open(tmp.path());
        store
            .upsert_borrowed(BorrowedKeyLease {
                lease_id: lease_id.clone(),
                lender_fingerprint: lender.fingerprint(),
                lender_name: "Alice".into(),
                borrower_fingerprint: borrower.fingerprint(),
                provider: "openai-compatible".into(),
                endpoint: "https://llm.example.org/v1/chat/completions".into(),
                endpoint_host: "llm.example.org".into(),
                custom_endpoint: true,
                inference_geo: None,
                allowed_models: vec!["qwen-custom".into()],
                max_turns: 5,
                turns_used: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                allow_web_search: false,
                allow_file_uploads: false,
                max_output_tokens: Some(2048),
                status: KeyLeaseStatus::Active,
                accepted_at_ms: now_ms(),
                expires_ms: now_ms() + 600_000,
                store_origin: "https://store.papyrusapp.net".into(),
                disclosure_acknowledged: true,
                share_p2p: Some(share_p2p),
                received_via_p2p: true,
            })
            .unwrap();
        let raw_json = fs::read_to_string(tmp.path().join("key_leases.json")).unwrap();
        assert!(!raw_json.contains("api_key"));
        assert!(!raw_json.contains(raw_api_key));
        let sanitized_json =
            serde_json::to_string(&store.list_borrowed_sanitized().unwrap()).unwrap();
        assert!(!sanitized_json.contains("ct_b64"));

        store
            .set_borrowed_status(&lease_id, KeyLeaseStatus::Revoked)
            .unwrap();
        assert!(store
            .get_borrowed(&lease_id)
            .unwrap()
            .unwrap()
            .share_p2p
            .is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tmp.path().join("key_leases.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1238
        // COUNTEREXAMPLE: official regional origins are rejected, disallowed paths on
        // official origins pass, non-Anthropic providers accept inference_geo, or an
        // Anthropic US grant omits inference_geo from verification/AAD.
        for (prov, ok_url, expected_label) in [
            (
                "openai",
                "https://eu.api.openai.com/v1/chat/completions",
                Some("Europe"),
            ),
            (
                "openai",
                "https://us.api.openai.com/v1/chat/completions",
                Some("United States"),
            ),
            (
                "xai",
                "https://eu-west-1.api.x.ai/v1/chat/completions",
                Some("Europe (EU)"),
            ),
            (
                "openai",
                "https://jp.api.openai.com/v1/chat/completions",
                Some("Japan"),
            ),
            (
                "moonshot",
                "https://api.moonshot.cn/v1/chat/completions",
                Some("China"),
            ),
        ] {
            let v = validate_endpoint_url(prov, Some(ok_url), false, false)
                .expect("official regional endpoint should validate");
            assert_eq!(v.endpoint, ok_url);
            assert_eq!(endpoint_region_label(prov, ok_url, None), expected_label);
        }
        assert!(validate_endpoint_url(
            "openai",
            Some("https://eu.api.openai.com/v1/files"),
            false,
            false
        )
        .is_err());
        assert!(validate_endpoint_url(
            "anthropic",
            Some("https://api.anthropic.com/v1/models"),
            false,
            false
        )
        .is_err());

        assert_eq!(
            validate_inference_geo("anthropic", Some("US")).unwrap(),
            Some("us".to_string())
        );
        assert!(validate_inference_geo("anthropic", Some("eu")).is_err());
        assert!(validate_inference_geo("openai", Some("us")).is_err());
        assert_eq!(
            endpoint_region_label(
                "anthropic",
                "https://api.anthropic.com/v1/messages",
                Some("us")
            ),
            Some("United States")
        );

        let geo_lease_id = new_lease_id().unwrap();
        let geo_grant = create_split_and_sealed_grant(
            &lender,
            &geo_lease_id,
            "Alice",
            &borrower.fingerprint(),
            &borrower.xwing_public_key_b64u().unwrap(),
            "anthropic",
            "https://api.anthropic.com/v1/messages",
            false,
            Some("us".to_string()),
            vec!["claude-sonnet-4-6".into()],
            4,
            false,
            false,
            None,
            now_ms() + 600_000,
            "https://store.papyrusapp.net",
            raw_api_key,
        )
        .unwrap();
        let (verified_geo, geo_p2p) = unseal_grant_for_identity(
            &geo_grant.grant_token,
            &borrower.secret_seed(),
            &borrower.fingerprint(),
            false,
        )
        .unwrap();
        assert_eq!(verified_geo.inference_geo.as_deref(), Some("us"));
        let geo_cloud: [u8; SHARE_CLOUD_BYTES] = URL_SAFE_NO_PAD
            .decode(geo_grant.share_cloud_b64.as_str())
            .unwrap()
            .try_into()
            .unwrap();
        let recovered_geo = reconstruct_api_key(
            &geo_p2p,
            &geo_cloud,
            &geo_lease_id,
            &aad_bytes_for_grant(&verified_geo),
        )
        .unwrap();
        assert_eq!(recovered_geo.as_str(), raw_api_key);
    }

    #[test]
    fn ut_pap_1244_xwing_attestation_and_pq_seal_fail_closed() {
        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1244
        // COUNTEREXAMPLE: A tampered ML-DSA-65 XWingKeyAttestation verifies, or Share_P2P unseals with classical suite x25519-hkdf-sha256-aes256gcm-v2 or corrupted X-Wing kem_ct_b64.
        let tmp = tempfile::tempdir().unwrap();
        let lender =
            NodeIdentity::load_or_generate(&tmp.path().join("lender").join("identity.key"))
                .unwrap();
        let borrower =
            NodeIdentity::load_or_generate(&tmp.path().join("borrower").join("identity.key"))
                .unwrap();

        let att = borrower.xwing_key_attestation().unwrap();
        let verified_pk =
            crate::ledger::identity::verify_xwing_key_attestation(&borrower.fingerprint(), &att)
                .unwrap();
        assert_eq!(verified_pk, borrower.xwing_public_key_b64u().unwrap());

        let flip_first = |value: &str| -> String {
            let mut chars: Vec<char> = value.chars().collect();
            chars[0] = if chars[0] == 'A' { 'B' } else { 'A' };
            chars.into_iter().collect()
        };

        assert!(
            crate::ledger::identity::verify_xwing_key_attestation(&lender.fingerprint(), &att)
                .is_err()
        );

        let mut bad_pq_sig = att.clone();
        bad_pq_sig.pq_signature_b64u = flip_first(&att.pq_signature_b64u);
        assert!(crate::ledger::identity::verify_xwing_key_attestation(
            &borrower.fingerprint(),
            &bad_pq_sig
        )
        .is_err());

        let mut bad_ed_sig = att.clone();
        bad_ed_sig.ed25519_signature_b64u = flip_first(&att.ed25519_signature_b64u);
        assert!(crate::ledger::identity::verify_xwing_key_attestation(
            &borrower.fingerprint(),
            &bad_ed_sig
        )
        .is_err());

        let mut bad_xwing_pk = att.clone();
        bad_xwing_pk.xwing_public_key_b64u = flip_first(&att.xwing_public_key_b64u);
        assert!(crate::ledger::identity::verify_xwing_key_attestation(
            &borrower.fingerprint(),
            &bad_xwing_pk
        )
        .is_err());

        let lease_id = new_lease_id().unwrap();
        let raw_api_key = "sk-xwing-ut-pap-1244-secret";
        let created = create_split_and_sealed_grant(
            &lender,
            &lease_id,
            "Alice",
            &borrower.fingerprint(),
            &verified_pk,
            "openai",
            "https://api.openai.com/v1/responses",
            false,
            None,
            vec!["gpt-5.4".into()],
            4,
            false,
            false,
            None,
            now_ms() + 600_000,
            "https://store.papyrusapp.net",
            raw_api_key,
        )
        .unwrap();

        let payload =
            verify_key_lease_grant(&created.grant_token, &borrower.fingerprint(), false).unwrap();
        assert_eq!(
            payload.sealed_share_p2p.suite,
            KEY_LEASE_SEAL_SUITE_XWING_V1
        );
        assert!(!payload.sealed_share_p2p.kem_ct_b64.is_empty());

        let aad = aad_bytes_for_grant(&payload);
        let xwing_seed = borrower.xwing_seed();
        assert!(unseal_share_p2p_for_borrower(
            &payload.sealed_share_p2p,
            &xwing_seed,
            &verified_pk,
            &aad
        )
        .is_ok());

        let mut classical_downgrade = payload.sealed_share_p2p.clone();
        classical_downgrade.suite = "x25519-hkdf-sha256-aes256gcm-v2".into();
        assert!(unseal_share_p2p_for_borrower(
            &classical_downgrade,
            &xwing_seed,
            &verified_pk,
            &aad
        )
        .is_err());

        let mut bad_kem_ct = payload.sealed_share_p2p.clone();
        bad_kem_ct.kem_ct_b64 = flip_first(&payload.sealed_share_p2p.kem_ct_b64);
        assert!(
            unseal_share_p2p_for_borrower(&bad_kem_ct, &xwing_seed, &verified_pk, &aad).is_err()
        );
    }
}
