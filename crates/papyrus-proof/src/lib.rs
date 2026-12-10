//! The proof of a published Papyrus document (DD-198, DET-PAP-421,
//! DET-PAP-011): the signed ledger entry, its signing payload and hash,
//! content hashing, hybrid classical + post-quantum signature verification
//! (`Ed25519` + `ML-DSA-65` / archival `SLH-DSA-SHA2-128s`, issue #2218), and
//! the proof-block codec with presented-document verification. The Papyrus app
//! and the Papyrus Store's WebAssembly verifier both use exactly this code, so
//! "verified" means the same on both sides. No clock, randomness, file or
//! network access.

pub mod proof;
pub mod release_sig;

use std::io;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hkdf::Hkdf;
use ml_dsa::{
    EncodedVerifyingKey, Keypair as _, MlDsa65, Signature as MlDsaSignature,
    SigningKey as MlDsaSigningKey, VerifyingKey as MlDsaVerifyingKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use slh_dsa::{
    Sha2_128s, Signature as SlhDsaSignature, SigningKey as SlhDsaSigningKey,
    VerifyingKey as SlhDsaVerifyingKey,
};
use zeroize::Zeroizing;

pub const PROOF_SCHEMA_V2: u8 = 2;
pub const PROOF_ALG_ED25519: &str = "ed25519";
pub const PROOF_ALG_ED25519_ML_DSA_65: &str = "ed25519+ml-dsa-65";
pub const PROOF_ALG_ED25519_SLH_DSA_SHA2_128S: &str = "ed25519+slh-dsa-sha2-128s";

pub const LEDGER_V2_PQ_CONTEXT: &[u8] = b"papyrus-ledger-v2";
pub const IDENTITY_KEY_BINDING_CONTEXT: &[u8] = b"papyrus-identity-key-binding-v1";
pub const IDENTITY_PQ_HKDF_SALT: &[u8] = b"papyrus-identity-pq-v1";

pub const ML_DSA_65_PK_BYTES: usize = 1952;
pub const ML_DSA_65_SIG_BYTES: usize = 3309;
pub const SLH_DSA_SHA2_128S_PK_BYTES: usize = 32;
pub const SLH_DSA_SHA2_128S_SIG_BYTES: usize = 7856;

pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("writing hex to String cannot fail");
    }
    s
}

pub fn hex_decode(s: &str) -> Result<Vec<u8>, LedgerError> {
    if !s.len().is_multiple_of(2) {
        return Err(LedgerError::Corrupt("odd-length hex".into()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| LedgerError::Corrupt(e.to_string()))
        })
        .collect()
}

/// Supported hybrid post-quantum signature suites for `LedgerEntry` `schema: 2`
/// and `IdentityKeyAttestation` (REQ-PAP-054, issue #2218).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofSuite {
    HybridMlDsa65,
    HybridSlhDsaSha2_128s,
}

impl ProofSuite {
    pub fn as_alg(self) -> &'static str {
        match self {
            ProofSuite::HybridMlDsa65 => PROOF_ALG_ED25519_ML_DSA_65,
            ProofSuite::HybridSlhDsaSha2_128s => PROOF_ALG_ED25519_SLH_DSA_SHA2_128S,
        }
    }

    pub fn from_alg(alg: &str) -> Option<Self> {
        match alg {
            PROOF_ALG_ED25519_ML_DSA_65 => Some(ProofSuite::HybridMlDsa65),
            PROOF_ALG_ED25519_SLH_DSA_SHA2_128S => Some(ProofSuite::HybridSlhDsaSha2_128s),
            _ => None,
        }
    }

    pub fn pq_pk_bytes(self) -> usize {
        match self {
            ProofSuite::HybridMlDsa65 => ML_DSA_65_PK_BYTES,
            ProofSuite::HybridSlhDsaSha2_128s => SLH_DSA_SHA2_128S_PK_BYTES,
        }
    }

    pub fn pq_sig_bytes(self) -> usize {
        match self {
            ProofSuite::HybridMlDsa65 => ML_DSA_65_SIG_BYTES,
            ProofSuite::HybridSlhDsaSha2_128s => SLH_DSA_SHA2_128S_SIG_BYTES,
        }
    }
}

/// Concrete FIP 204 `ML-DSA-65` signing key re-exported for `NodeIdentity`
/// without duplicating direct `ml-dsa` dependencies in downstream crates.
pub type MlDsa65SigningKey = MlDsaSigningKey<MlDsa65>;

/// Derive the deterministic FIPS 204 `ML-DSA-65` signing key from the node's
/// single 256-bit master identity seed via domain-separated `HKDF-SHA256`.
pub fn derive_ml_dsa_65_signing_key(master_seed: &[u8; 32]) -> MlDsa65SigningKey {
    let hk = Hkdf::<Sha256>::new(Some(IDENTITY_PQ_HKDF_SALT), master_seed);
    let mut seed = Zeroizing::new([0u8; 32]);
    hk.expand(b"ml-dsa-65-seed-v1", seed.as_mut())
        .expect("32-byte HKDF expansion succeeds");
    MlDsaSigningKey::<MlDsa65>::from_seed(&(*seed).into())
}

/// Construct a FIPS 204 `ML-DSA-65` signing key directly from a 32-byte
/// domain-separated seed (for Vault `v2` recovery keys).
pub fn ml_dsa_65_signing_key_from_seed(seed: &[u8; 32]) -> MlDsa65SigningKey {
    MlDsaSigningKey::<MlDsa65>::from_seed(&(*seed).into())
}

/// Serialize the 1,952-byte FIPS 204 `ML-DSA-65` verifying key for an existing
/// cached signing key.
pub fn ml_dsa_65_verifying_key_bytes_for(sk: &MlDsa65SigningKey) -> Vec<u8> {
    sk.verifying_key().encode().as_slice().to_vec()
}

/// Compute a deterministic FIPS 204 `ML-DSA-65` signature using a cached
/// signing key.
pub fn sign_ml_dsa_65_with_key(
    sk: &MlDsa65SigningKey,
    payload: &[u8],
    ctx: &[u8],
) -> Result<Vec<u8>, LedgerError> {
    let sig = sk
        .expanded_key()
        .sign_deterministic(payload, ctx)
        .map_err(|_| LedgerError::Corrupt("ml-dsa signing context invalid".into()))?;
    Ok(sig.encode().as_slice().to_vec())
}

/// Derive the serialized 1,952-byte FIPS 204 `ML-DSA-65` verifying key from
/// the 256-bit master identity seed.
pub fn derive_ml_dsa_65_verifying_key_bytes(master_seed: &[u8; 32]) -> Vec<u8> {
    let sk = derive_ml_dsa_65_signing_key(master_seed);
    ml_dsa_65_verifying_key_bytes_for(&sk)
}

/// Derive the deterministic FIPS 205 `SLH-DSA-SHA2-128s` signing key from the
/// node's single 256-bit master identity seed via domain-separated `HKDF-SHA256`.
pub fn derive_slh_dsa_sha2_128s_signing_key(master_seed: &[u8; 32]) -> SlhDsaSigningKey<Sha2_128s> {
    let hk = Hkdf::<Sha256>::new(Some(IDENTITY_PQ_HKDF_SALT), master_seed);
    let mut okm = Zeroizing::new([0u8; 48]);
    hk.expand(b"slh-dsa-sha2-128s-seed-v1", okm.as_mut())
        .expect("48-byte HKDF expansion succeeds");
    SlhDsaSigningKey::<Sha2_128s>::slh_keygen_internal(&okm[0..16], &okm[16..32], &okm[32..48])
}

/// Derive the serialized 32-byte FIPS 205 `SLH-DSA-SHA2-128s` verifying key
/// from the 256-bit master identity seed.
pub fn derive_slh_dsa_sha2_128s_verifying_key_bytes(master_seed: &[u8; 32]) -> Vec<u8> {
    derive_slh_dsa_sha2_128s_signing_key(master_seed)
        .verifying_key()
        .to_vec()
}

/// Canonical SHA-256 fingerprint (64 lowercase hex chars) of a post-quantum
/// verifying key.
pub fn pq_key_fingerprint(pq_pub_bytes: &[u8]) -> String {
    content_hash(pq_pub_bytes)
}

/// Derive and compute a deterministic post-quantum signature for `suite` over
/// `payload` bound to `ctx`.
pub fn sign_pq_payload(
    master_seed: &[u8; 32],
    suite: ProofSuite,
    payload: &[u8],
    ctx: &[u8],
) -> Result<Vec<u8>, LedgerError> {
    match suite {
        ProofSuite::HybridMlDsa65 => {
            let sk = derive_ml_dsa_65_signing_key(master_seed);
            let sig = sk
                .expanded_key()
                .sign_deterministic(payload, ctx)
                .map_err(|_| LedgerError::Corrupt("ml-dsa signing context invalid".into()))?;
            Ok(sig.encode().as_slice().to_vec())
        }
        ProofSuite::HybridSlhDsaSha2_128s => {
            let sk = derive_slh_dsa_sha2_128s_signing_key(master_seed);
            let sig = sk
                .try_sign_with_context(payload, ctx, None)
                .map_err(|_| LedgerError::Corrupt("slh-dsa signing context invalid".into()))?;
            Ok(sig.to_vec())
        }
    }
}

/// Strictly verify a post-quantum signature under `suite`, `pq_pub_bytes`,
/// `payload`, and `ctx`.
pub fn verify_pq_payload(
    suite: ProofSuite,
    pq_pub_bytes: &[u8],
    payload: &[u8],
    ctx: &[u8],
    pq_sig_bytes: &[u8],
) -> bool {
    if pq_pub_bytes.len() != suite.pq_pk_bytes() || pq_sig_bytes.len() != suite.pq_sig_bytes() {
        return false;
    }
    match suite {
        ProofSuite::HybridMlDsa65 => {
            let Ok(enc_vk) = EncodedVerifyingKey::<MlDsa65>::try_from(pq_pub_bytes) else {
                return false;
            };
            let vk = MlDsaVerifyingKey::<MlDsa65>::decode(&enc_vk);
            let Ok(sig) = MlDsaSignature::<MlDsa65>::try_from(pq_sig_bytes) else {
                return false;
            };
            vk.verify_with_context(payload, ctx, &sig)
        }
        ProofSuite::HybridSlhDsaSha2_128s => {
            let Ok(vk) = SlhDsaVerifyingKey::<Sha2_128s>::try_from(pq_pub_bytes) else {
                return false;
            };
            let Ok(sig) = SlhDsaSignature::<Sha2_128s>::try_from(pq_sig_bytes) else {
                return false;
            };
            vk.try_verify_with_context(payload, ctx, &sig).is_ok()
        }
    }
}

/// Signed transport introduction carried by a newly published artifact
/// (REQ-PAP-065). Fixed fields make its compact JSON a deterministic seventh
/// signing-payload line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PeerIntroduction {
    pub version: u8,
    pub protocol: String,
    pub endpoint: String,
}

/// One signed, hash-chained ledger entry (DET-PAP-011).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LedgerEntry {
    pub index: u64,
    /// Zero-based publication sequence within this document. Older entries
    /// predate the field and retain their original signing payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    /// The id of the document this entry records (REQ-PAP-044). `alias = "slug"`
    /// reads pre-rename ledgers; the signed payload hashes the value, not the
    /// field name, so the rename changes no entry hash or signature.
    #[serde(alias = "slug")]
    pub document_id: String,
    pub prev_hash: String, // hex SHA-256 of the previous entry (64 zeros for genesis)
    pub content_hash: String, // hex SHA-256 of the document bytes
    pub author: String,    // hex Ed25519 public key
    pub timestamp: String, // RFC3339
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerIntroduction>,
    pub signature: String, // hex Ed25519 signature over the signing payload
    /// Hybrid post-quantum proof schema (`None` for legacy `v1` Ed25519-only entries — earmarked for future removal (#2261); `Some(2)` for hybrid `v2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<u8>,
    /// Hybrid proof algorithm identifier (`"ed25519+ml-dsa-65"` or `"ed25519+slh-dsa-sha2-128s"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    /// Hex-encoded post-quantum verifying key (`pq_author`) for `schema: 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_author: Option<String>,
    /// Hex-encoded post-quantum signature over `signing_payload()` with `LEDGER_V2_PQ_CONTEXT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_signature: Option<String>,
}

impl LedgerEntry {
    /// The user-facing version. Legacy artifacts used the node-wide ledger
    /// index as their only available version identifier.
    pub fn display_version(&self) -> u64 {
        self.document_version.unwrap_or(self.index)
    }

    pub fn proof_schema(&self) -> u8 {
        self.schema.unwrap_or(1)
    }

    pub fn proof_algorithm(&self) -> &str {
        match self.schema {
            Some(PROOF_SCHEMA_V2) => self.alg.as_deref().unwrap_or(PROOF_ALG_ED25519),
            _ => PROOF_ALG_ED25519,
        }
    }

    pub fn is_post_quantum(&self) -> bool {
        self.schema == Some(PROOF_SCHEMA_V2)
            && self.alg.as_deref().and_then(ProofSuite::from_alg).is_some()
    }

    pub fn proof_strength(&self) -> &'static str {
        if self.is_post_quantum() {
            "hybrid_post_quantum"
        } else {
            "classical"
        }
    }

    pub fn pq_fingerprint(&self) -> Option<String> {
        if self.schema != Some(PROOF_SCHEMA_V2) {
            return None;
        }
        let hex_pk = self.pq_author.as_deref()?;
        let pk_bytes = hex_decode(hex_pk).ok()?;
        Some(pq_key_fingerprint(&pk_bytes))
    }

    /// The exact bytes that are signed and that the next entry hashes over.
    /// Order and separators are fixed so verification is deterministic.
    pub fn signing_payload(&self) -> Vec<u8> {
        let mut payload = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            self.index,
            self.document_id,
            self.prev_hash,
            self.content_hash,
            self.author,
            self.timestamp
        );
        if let Some(document_version) = self.document_version {
            payload.push('\n');
            payload.push_str(&format!("document-version:{document_version}"));
        }
        if let Some(peer) = &self.peer {
            payload.push('\n');
            payload.push_str(
                &serde_json::to_string(peer).expect("fixed peer introduction serializes"),
            );
        }
        if self.schema == Some(PROOF_SCHEMA_V2) {
            let alg = self.alg.as_deref().unwrap_or_default();
            let pq_author = self.pq_author.as_deref().unwrap_or_default();
            payload.push_str(&format!(
                "\nschema:{PROOF_SCHEMA_V2}\nalg:{alg}\npq-author:{pq_author}"
            ));
        }
        payload.into_bytes()
    }

    /// SHA-256 over the signing payload plus the signature(s) — the value the next
    /// entry chains to.
    pub fn entry_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.signing_payload());
        hasher.update(b"\n");
        hasher.update(self.signature.as_bytes());
        if self.schema == Some(PROOF_SCHEMA_V2) {
            if let Some(pq_sig) = &self.pq_signature {
                hasher.update(b"\n");
                hasher.update(pq_sig.as_bytes());
            }
        }
        hex_encode(&hasher.finalize())
    }

    /// REQ-PAP-054 / DET-PAP-011 (issue #1843, issue #2218): enforce canonical lowercase hex
    /// digests/keys/signatures and bounded, control-free text fields so line
    /// separators in `signing_payload` and identity fingerprints are unambiguous.
    pub fn validate_shape(&self) -> Result<(), LedgerError> {
        if !is_lower_hex(&self.prev_hash, 64) {
            return Err(LedgerError::Corrupt(
                "prev_hash must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.content_hash, 64) {
            return Err(LedgerError::Corrupt(
                "content_hash must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.author, 64) {
            return Err(LedgerError::Corrupt(
                "author must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.signature, 128) {
            return Err(LedgerError::Corrupt(
                "signature must be 128 lowercase hex characters".into(),
            ));
        }
        if !valid_line_field(&self.document_id, 256) {
            return Err(LedgerError::Corrupt(
                "document_id must be 1..=256 control-free bytes".into(),
            ));
        }
        if !valid_line_field(&self.timestamp, 128) {
            return Err(LedgerError::Corrupt(
                "timestamp must be 1..=128 control-free bytes".into(),
            ));
        }
        if let Some(peer) = &self.peer {
            if !valid_line_field(&peer.protocol, 128) || !valid_line_field(&peer.endpoint, 512) {
                return Err(LedgerError::Corrupt(
                    "peer introduction fields must be non-empty and control-free".into(),
                ));
            }
        }
        match self.schema {
            None => {
                if self.alg.is_some() || self.pq_author.is_some() || self.pq_signature.is_some() {
                    return Err(LedgerError::Corrupt(
                        "legacy v1 entry must not carry post-quantum proof fields".into(),
                    ));
                }
            }
            Some(PROOF_SCHEMA_V2) => {
                let alg = self.alg.as_deref().ok_or_else(|| {
                    LedgerError::Corrupt("v2 entry missing alg identifier".into())
                })?;
                let suite = ProofSuite::from_alg(alg).ok_or_else(|| {
                    LedgerError::Corrupt(format!("unsupported v2 proof algorithm: {alg}"))
                })?;
                let pq_author = self
                    .pq_author
                    .as_deref()
                    .ok_or_else(|| LedgerError::Corrupt("v2 entry missing pq_author".into()))?;
                if !is_lower_hex(pq_author, suite.pq_pk_bytes() * 2) {
                    return Err(LedgerError::Corrupt(format!(
                        "pq_author must be {} lowercase hex characters for {alg}",
                        suite.pq_pk_bytes() * 2
                    )));
                }
                if let Some(pq_sig) = self.pq_signature.as_deref() {
                    if !is_lower_hex_any(pq_sig) {
                        return Err(LedgerError::Corrupt(
                            "pq_signature must contain only lowercase hex characters".into(),
                        ));
                    }
                }
            }
            Some(other) => {
                return Err(LedgerError::Corrupt(format!(
                    "unsupported proof schema version: {other}"
                )));
            }
        }
        Ok(())
    }
}

/// Dual-signed attestation cryptographically binding a node's classical `Ed25519`
/// identity (`author`) to its deterministically derived post-quantum key
/// (`pq_author` / `pq_fingerprint`) (REQ-PAP-054, DET-PAP-010, issue #2218).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IdentityKeyAttestation {
    pub schema: u8,
    pub alg: String,
    pub author: String,
    pub pq_author: String,
    pub pq_fingerprint: String,
    pub timestamp: String,
    pub ed25519_signature: String,
    pub pq_signature: String,
}

impl IdentityKeyAttestation {
    pub fn signing_payload(&self) -> Vec<u8> {
        format!(
            "papyrus-identity-key-binding-v1\n{}\n{}\n{}\n{}\n{}\n{}",
            self.schema, self.alg, self.author, self.pq_author, self.pq_fingerprint, self.timestamp
        )
        .into_bytes()
    }

    pub fn verify(&self) -> Result<(), LedgerError> {
        if self.schema != 1 {
            return Err(LedgerError::Corrupt(format!(
                "unsupported key-binding attestation schema: {}",
                self.schema
            )));
        }
        let suite = ProofSuite::from_alg(&self.alg).ok_or_else(|| {
            LedgerError::Corrupt(format!("unsupported attestation alg: {}", self.alg))
        })?;
        if !is_lower_hex(&self.author, 64) {
            return Err(LedgerError::Corrupt(
                "attestation author must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.pq_author, suite.pq_pk_bytes() * 2) {
            return Err(LedgerError::Corrupt(
                "attestation pq_author has wrong hex length or case".into(),
            ));
        }
        if !is_lower_hex(&self.pq_fingerprint, 64) {
            return Err(LedgerError::Corrupt(
                "attestation pq_fingerprint must be 64 lowercase hex characters".into(),
            ));
        }
        if !valid_line_field(&self.timestamp, 128) {
            return Err(LedgerError::Corrupt(
                "attestation timestamp must be 1..=128 control-free bytes".into(),
            ));
        }
        if !is_lower_hex(&self.ed25519_signature, 128) {
            return Err(LedgerError::Corrupt(
                "attestation ed25519_signature must be 128 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex_any(&self.pq_signature) {
            return Err(LedgerError::Corrupt(
                "attestation pq_signature must contain only lowercase hex characters".into(),
            ));
        }

        let ed_key_bytes = hex_decode(&self.author)?;
        let ed_arr: [u8; 32] = ed_key_bytes
            .try_into()
            .map_err(|_| LedgerError::Corrupt("author key not 32 bytes".into()))?;
        let ed_vk = VerifyingKey::from_bytes(&ed_arr)
            .map_err(|_| LedgerError::BadSignature { index: 0 })?;
        let ed_sig_bytes = hex_decode(&self.ed25519_signature)?;
        let ed_sig_arr: [u8; 64] = ed_sig_bytes
            .try_into()
            .map_err(|_| LedgerError::BadSignature { index: 0 })?;
        let ed_sig = Signature::from_bytes(&ed_sig_arr);
        let payload = self.signing_payload();
        ed_vk
            .verify_strict(&payload, &ed_sig)
            .map_err(|_| LedgerError::BadSignature { index: 0 })?;

        let pq_pub = hex_decode(&self.pq_author)?;
        if pq_key_fingerprint(&pq_pub) != self.pq_fingerprint {
            return Err(LedgerError::BadSignature { index: 0 });
        }
        let pq_sig = hex_decode(&self.pq_signature)?;
        if !verify_pq_payload(
            suite,
            &pq_pub,
            &payload,
            IDENTITY_KEY_BINDING_CONTEXT,
            &pq_sig,
        ) {
            return Err(LedgerError::BadSignature { index: 0 });
        }
        Ok(())
    }
}

/// Sign `payload` using both Ed25519 and post-quantum `suite` from the single
/// 32-byte `master_seed`.
pub fn hybrid_sign_bytes(
    master_seed: &[u8; 32],
    suite: ProofSuite,
    payload: &[u8],
    pq_ctx: &[u8],
) -> Result<(String, String), LedgerError> {
    let ed_sk = SigningKey::from_bytes(master_seed);
    let ed_sig = ed_sk.sign(payload);
    let pq_sig = sign_pq_payload(master_seed, suite, payload, pq_ctx)?;
    Ok((hex_encode(&ed_sig.to_bytes()), hex_encode(&pq_sig)))
}

fn is_lower_hex_any(s: &str) -> bool {
    !s.is_empty()
        && s.len().is_multiple_of(2)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_lower_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len && is_lower_hex_any(s)
}

fn valid_line_field(s: &str, max_bytes: usize) -> bool {
    !s.is_empty() && s.len() <= max_bytes && !s.chars().any(char::is_control)
}

#[derive(Debug)]
pub enum LedgerError {
    Io(io::Error),
    Corrupt(String),
    BrokenChain { index: u64 },
    BadSignature { index: u64 },
    ContentMismatch,
    NotRecorded,
    DocumentVersionMismatch { current: Option<u64> },
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LedgerError::Io(e) => write!(f, "ledger i/o error: {e}"),
            LedgerError::Corrupt(m) => write!(f, "corrupt ledger: {m}"),
            LedgerError::BrokenChain { index } => write!(f, "broken hash chain at entry {index}"),
            LedgerError::BadSignature { index } => write!(f, "bad signature at entry {index}"),
            LedgerError::ContentMismatch => write!(f, "document does not match its ledger record"),
            LedgerError::NotRecorded => write!(f, "document has no ledger record"),
            LedgerError::DocumentVersionMismatch { current } => match current {
                Some(version) => write!(f, "document publication changed to version {version}"),
                None => write!(f, "document publication changed"),
            },
        }
    }
}

impl std::error::Error for LedgerError {}

impl From<io::Error> for LedgerError {
    fn from(e: io::Error) -> Self {
        LedgerError::Io(e)
    }
}

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn content_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

pub fn verify_signature(entry: &LedgerEntry) -> Result<(), LedgerError> {
    entry.validate_shape()?;
    let payload = entry.signing_payload();
    let key_bytes = hex_decode(&entry.author)?;
    let key_arr: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| LedgerError::Corrupt("author key not 32 bytes".into()))?;
    let key = VerifyingKey::from_bytes(&key_arr)
        .map_err(|_| LedgerError::BadSignature { index: entry.index })?;
    let sig_bytes = hex_decode(&entry.signature)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| LedgerError::BadSignature { index: entry.index })?;
    let signature = Signature::from_bytes(&sig_arr);
    key.verify_strict(&payload, &signature)
        .map_err(|_| LedgerError::BadSignature { index: entry.index })?;

    if entry.schema == Some(PROOF_SCHEMA_V2) {
        let suite = entry
            .alg
            .as_deref()
            .and_then(ProofSuite::from_alg)
            .ok_or(LedgerError::Corrupt("missing valid v2 alg".into()))?;
        let Some(pq_sig_hex) = entry.pq_signature.as_deref() else {
            return Err(LedgerError::BadSignature { index: entry.index });
        };
        if pq_sig_hex.len() != suite.pq_sig_bytes() * 2 {
            return Err(LedgerError::BadSignature { index: entry.index });
        }
        let pq_pub_hex = entry
            .pq_author
            .as_deref()
            .ok_or(LedgerError::Corrupt("missing pq_author".into()))?;
        let pq_pub = hex_decode(pq_pub_hex)?;
        let pq_sig = hex_decode(pq_sig_hex)?;
        if !verify_pq_payload(suite, &pq_pub, &payload, LEDGER_V2_PQ_CONTEXT, &pq_sig) {
            return Err(LedgerError::BadSignature { index: entry.index });
        }
    }
    Ok(())
}

/// Verify that the given document bytes match a specific ledger entry and that
/// the entry's signature is valid (authorship + integrity).
pub fn verify_document(doc_bytes: &[u8], entry: &LedgerEntry) -> Result<(), LedgerError> {
    verify_signature(entry)?;
    if content_hash(doc_bytes) != entry.content_hash {
        return Err(LedgerError::ContentMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proof::{embed, verify_presented, StreamingVerifier, Verdict};

    fn build_signed_v2_entry(
        seed: &[u8; 32],
        suite: ProofSuite,
        canon: &str,
        doc_id: &str,
    ) -> LedgerEntry {
        let ed_sk = SigningKey::from_bytes(seed);
        let author = hex_encode(ed_sk.verifying_key().as_bytes());
        let pq_pub = match suite {
            ProofSuite::HybridMlDsa65 => derive_ml_dsa_65_verifying_key_bytes(seed),
            ProofSuite::HybridSlhDsaSha2_128s => derive_slh_dsa_sha2_128s_verifying_key_bytes(seed),
        };
        let mut entry = LedgerEntry {
            index: 0,
            document_version: Some(0),
            document_id: doc_id.into(),
            prev_hash: GENESIS_HASH.into(),
            content_hash: content_hash(canon.as_bytes()),
            author,
            timestamp: "2026-12-10T10:00:00Z".into(),
            peer: None,
            signature: String::new(),
            schema: Some(PROOF_SCHEMA_V2),
            alg: Some(suite.as_alg().into()),
            pq_author: Some(hex_encode(&pq_pub)),
            pq_signature: None,
        };
        let payload = entry.signing_payload();
        let (ed_sig_hex, pq_sig_hex) =
            hybrid_sign_bytes(seed, suite, &payload, LEDGER_V2_PQ_CONTEXT).unwrap();
        entry.signature = ed_sig_hex;
        entry.pq_signature = Some(pq_sig_hex);
        entry
    }

    // CONFORMANCE: REQ-PAP-054 / UT-PAP-1217
    // COUNTEREXAMPLE: forging Ed25519 or ML-DSA-65/SLH-DSA independently, stripping pq_signature (even alongside body modification), or supplying an unknown schema/alg verifies as Verified or softens to Tampered.
    #[test]
    fn ut_pap_1217_hybrid_pq_proof_and_key_binding_attestation() {
        let seed = [0x42u8; 32];
        let canon = "<!doctype html><html><head><title>PQ Paper</title></head><body><p>Body</p></body></html>";

        // Deterministic key derivation check across repeated invocations.
        assert_eq!(
            derive_ml_dsa_65_verifying_key_bytes(&seed),
            derive_ml_dsa_65_verifying_key_bytes(&seed)
        );
        assert_eq!(
            derive_ml_dsa_65_verifying_key_bytes(&seed).len(),
            ML_DSA_65_PK_BYTES
        );
        assert_eq!(
            derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed),
            derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed)
        );
        assert_eq!(
            derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed).len(),
            SLH_DSA_SHA2_128S_PK_BYTES
        );

        for suite in [ProofSuite::HybridMlDsa65, ProofSuite::HybridSlhDsaSha2_128s] {
            let entry = build_signed_v2_entry(&seed, suite, canon, "doc-pq");
            assert_eq!(entry.proof_schema(), 2);
            assert_eq!(entry.proof_algorithm(), suite.as_alg());
            assert_eq!(entry.proof_strength(), "hybrid_post_quantum");
            assert_eq!(
                entry.pq_signature.as_ref().unwrap().len(),
                suite.pq_sig_bytes() * 2
            );
            let pq_fp = entry.pq_fingerprint().unwrap();
            assert_eq!(pq_fp.len(), 64);

            let artifact = embed(canon, &entry).unwrap();
            let one_shot = verify_presented(artifact.as_bytes());
            assert_eq!(one_shot.verdict, Verdict::Verified, "{}", suite.as_alg());
            let mut stream = StreamingVerifier::new();
            for chunk in artifact.as_bytes().chunks(513) {
                stream.feed(chunk);
            }
            let (streamed, title) = stream.finish();
            assert_eq!(streamed.verdict, Verdict::Verified);
            assert_eq!(title, "PQ Paper");

            // Forged Ed25519 signature alone -> BadSignature.
            let mut bad_ed = entry.clone();
            let first = bad_ed.signature.remove(0);
            bad_ed
                .signature
                .insert(0, if first == '0' { '1' } else { '0' });
            let bad_ed_art = embed(canon, &bad_ed).unwrap();
            assert_eq!(
                verify_presented(bad_ed_art.as_bytes()).verdict,
                Verdict::BadSignature
            );

            // Forged PQ signature alone -> BadSignature (even if Ed25519 is intact).
            let mut bad_pq = entry.clone();
            let mut pq_sig = bad_pq.pq_signature.clone().unwrap();
            let ch = pq_sig.remove(0);
            pq_sig.insert(0, if ch == '0' { '1' } else { '0' });
            bad_pq.pq_signature = Some(pq_sig);
            let bad_pq_art = embed(canon, &bad_pq).unwrap();
            assert_eq!(
                verify_presented(bad_pq_art.as_bytes()).verdict,
                Verdict::BadSignature
            );

            // Stripped pq_signature + modified body -> BadSignature (never Tampered).
            let mut missing_pq = entry.clone();
            missing_pq.pq_signature = None;
            let raw_missing_json = serde_json::to_string(&missing_pq).unwrap();
            let modified_canon = canon.replace("Body", "ForgedBody");
            let forged_art = modified_canon.replacen(
                crate::proof::BODY_CLOSE,
                &format!(
                    "{}{raw_missing_json}{}{}",
                    crate::proof::PROOF_OPEN,
                    crate::proof::PROOF_CLOSE,
                    crate::proof::BODY_CLOSE
                ),
                1,
            );
            let forged_res = verify_presented(forged_art.as_bytes());
            assert_eq!(
                forged_res.verdict,
                Verdict::BadSignature,
                "detail={}",
                forged_res.detail
            );

            // Unknown alg or unknown schema -> Malformed.
            let mut bad_alg = entry.clone();
            bad_alg.alg = Some("ed25519+ml-dsa-99".into());
            let raw_alg_json = serde_json::to_string(&bad_alg).unwrap();
            let bad_alg_art = canon.replacen(
                crate::proof::BODY_CLOSE,
                &format!(
                    "{}{raw_alg_json}{}{}",
                    crate::proof::PROOF_OPEN,
                    crate::proof::PROOF_CLOSE,
                    crate::proof::BODY_CLOSE
                ),
                1,
            );
            assert_eq!(
                verify_presented(bad_alg_art.as_bytes()).verdict,
                Verdict::Malformed
            );

            let mut bad_schema = entry.clone();
            bad_schema.schema = Some(9);
            let raw_schema_json = serde_json::to_string(&bad_schema).unwrap();
            let bad_schema_art = canon.replacen(
                crate::proof::BODY_CLOSE,
                &format!(
                    "{}{raw_schema_json}{}{}",
                    crate::proof::PROOF_OPEN,
                    crate::proof::PROOF_CLOSE,
                    crate::proof::BODY_CLOSE
                ),
                1,
            );
            assert_eq!(
                verify_presented(bad_schema_art.as_bytes()).verdict,
                Verdict::Malformed
            );

            // Dual-signed IdentityKeyAttestation round-trip & tamper rejection.
            let ed_vk = hex_encode(SigningKey::from_bytes(&seed).verifying_key().as_bytes());
            let pq_author_hex = entry.pq_author.clone().unwrap();
            let mut att = IdentityKeyAttestation {
                schema: 1,
                alg: suite.as_alg().into(),
                author: ed_vk,
                pq_author: pq_author_hex,
                pq_fingerprint: pq_fp.clone(),
                timestamp: "2026-12-10T10:00:00Z".into(),
                ed25519_signature: String::new(),
                pq_signature: String::new(),
            };
            let att_payload = att.signing_payload();
            let (att_ed, att_pq) =
                hybrid_sign_bytes(&seed, suite, &att_payload, IDENTITY_KEY_BINDING_CONTEXT)
                    .unwrap();
            att.ed25519_signature = att_ed;
            att.pq_signature = att_pq;
            assert!(att.verify().is_ok());

            let mut tampered_att = att.clone();
            tampered_att.pq_fingerprint = "00".repeat(32);
            assert!(matches!(
                tampered_att.verify(),
                Err(LedgerError::BadSignature { .. })
            ));
        }

        // Legacy v1 entry continues to verify with "classical" strength.
        let ed_sk = SigningKey::from_bytes(&seed);
        let mut legacy = LedgerEntry {
            index: 0,
            document_version: Some(0),
            document_id: "doc-v1".into(),
            prev_hash: GENESIS_HASH.into(),
            content_hash: content_hash(canon.as_bytes()),
            author: hex_encode(ed_sk.verifying_key().as_bytes()),
            timestamp: "2026-12-10T09:00:00Z".into(),
            peer: None,
            signature: String::new(),
            schema: None,
            alg: None,
            pq_author: None,
            pq_signature: None,
        };
        legacy.signature = hex_encode(&ed_sk.sign(&legacy.signing_payload()).to_bytes());
        assert_eq!(legacy.proof_schema(), 1);
        assert_eq!(legacy.proof_algorithm(), PROOF_ALG_ED25519);
        assert_eq!(legacy.proof_strength(), "classical");
        assert!(legacy.pq_fingerprint().is_none());
        let v1_art = embed(canon, &legacy).unwrap();
        assert_eq!(
            verify_presented(v1_art.as_bytes()).verdict,
            Verdict::Verified
        );
    }
}
