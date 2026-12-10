//! Detached post-quantum signatures over release checksum manifests
//! (`REQ-PAP-080`, `DET-PAP-050`, issue #2219).
//!
//! Binds a release's canonical `SHA-256` checksum manifest, version, and
//! filename using triple-hybrid deterministic signatures (`Ed25519` +
//! FIPS 204 `ML-DSA-65` + FIPS 205 `SLH-DSA-SHA2-128s`) from one 256-bit
//! release-signing master seed. Zero filesystem, clock, or RNG access.

use std::fmt;

use ed25519_dalek::{Signature as EdSignature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use ml_dsa::Keypair as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use slh_dsa::{Sha2_128s, SigningKey as SlhDsaSigningKey};
use zeroize::Zeroizing;

use crate::{
    content_hash, hex_decode, hex_encode, ml_dsa_65_signing_key_from_seed,
    ml_dsa_65_verifying_key_bytes_for, sign_ml_dsa_65_with_key, verify_pq_payload,
    MlDsa65SigningKey, ProofSuite, ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES,
    SLH_DSA_SHA2_128S_PK_BYTES, SLH_DSA_SHA2_128S_SIG_BYTES,
};

pub const RELEASE_SIG_SCHEMA: u8 = 1;
pub const RELEASE_PUBKEY_FORMAT: &str = "papyrus-release-public-key-v1";
pub const RELEASE_SIG_FORMAT: &str = "papyrus-release-signature-v1";
pub const RELEASE_SIG_ALG: &str = "ed25519+ml-dsa-65+slh-dsa-sha2-128s";
pub const RELEASE_HKDF_SALT: &[u8] = b"papyrus-release-signing-pqc-v1";
pub const RELEASE_MANIFEST_DOMAIN: &[u8] = b"papyrus-release-manifest-v1\0";
pub const RELEASE_MANIFEST_PQ_CTX: &[u8] = b"papyrus-release-manifest-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePublicKeyBundle {
    pub schema: u8,
    pub format: String,
    pub alg: String,
    pub key_id: String,
    pub ed25519_public_key: String,
    pub ml_dsa_65_public_key: String,
    pub slh_dsa_sha2_128s_public_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSignature {
    pub schema: u8,
    pub format: String,
    pub version: String,
    pub manifest: String,
    pub manifest_sha256: String,
    pub alg: String,
    pub key_id: String,
    pub ed25519_public_key: String,
    pub ml_dsa_65_public_key: String,
    pub slh_dsa_sha2_128s_public_key: String,
    pub ed25519_signature: String,
    pub ml_dsa_65_signature: String,
    pub slh_dsa_sha2_128s_signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseSigError {
    InvalidFormat(String),
    KeyMismatch(String),
    ManifestMismatch(String),
    BadSignature(String),
    SigningFailed(String),
}

impl fmt::Display for ReleaseSigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(msg) => write!(f, "invalid release signature format: {msg}"),
            Self::KeyMismatch(msg) => write!(f, "release key mismatch: {msg}"),
            Self::ManifestMismatch(msg) => write!(f, "release manifest mismatch: {msg}"),
            Self::BadSignature(msg) => write!(f, "release signature verification failed: {msg}"),
            Self::SigningFailed(msg) => write!(f, "release signing failed: {msg}"),
        }
    }
}

impl std::error::Error for ReleaseSigError {}

fn derive_release_keys(
    master_seed: &[u8; 32],
) -> (SigningKey, MlDsa65SigningKey, SlhDsaSigningKey<Sha2_128s>) {
    let hk = Hkdf::<Sha256>::new(Some(RELEASE_HKDF_SALT), master_seed);

    let mut ed_seed = Zeroizing::new([0u8; 32]);
    hk.expand(b"ed25519-release-seed-v1", ed_seed.as_mut())
        .expect("32-byte HKDF expansion succeeds");
    let ed_sk = SigningKey::from_bytes(&ed_seed);

    let mut mldsa_seed = Zeroizing::new([0u8; 32]);
    hk.expand(b"ml-dsa-65-release-seed-v1", mldsa_seed.as_mut())
        .expect("32-byte HKDF expansion succeeds");
    let mldsa_sk = ml_dsa_65_signing_key_from_seed(&mldsa_seed);

    let mut slh_okm = Zeroizing::new([0u8; 48]);
    hk.expand(b"slh-dsa-sha2-128s-release-seed-v1", slh_okm.as_mut())
        .expect("48-byte HKDF expansion succeeds");
    let slh_sk = SlhDsaSigningKey::<Sha2_128s>::slh_keygen_internal(
        &slh_okm[0..16],
        &slh_okm[16..32],
        &slh_okm[32..48],
    );

    (ed_sk, mldsa_sk, slh_sk)
}

fn compute_key_id(ed_pk_hex: &str, ml_dsa_pk_hex: &str, slh_dsa_pk_hex: &str) -> String {
    let payload =
        format!("{RELEASE_PUBKEY_FORMAT}\n{ed_pk_hex}\n{ml_dsa_pk_hex}\n{slh_dsa_pk_hex}");
    hex_encode(&Sha256::digest(payload.as_bytes()))
}

fn decode_exact_lower_hex(
    value: &str,
    expected_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, ReleaseSigError> {
    if value.len() != expected_bytes * 2
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ReleaseSigError::InvalidFormat(format!(
            "{label} must be {} lowercase hex chars",
            expected_bytes * 2
        )));
    }
    hex_decode(value).map_err(|err| ReleaseSigError::InvalidFormat(format!("{label}: {err}")))
}

fn validate_metadata_token(value: &str, label: &str) -> Result<(), ReleaseSigError> {
    if value.is_empty() || value.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err(ReleaseSigError::InvalidFormat(format!(
            "{label} contains empty or control characters"
        )));
    }
    Ok(())
}

fn canonical_release_payload(version: &str, manifest_name: &str, manifest_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        RELEASE_MANIFEST_DOMAIN.len()
            + version.len()
            + 1
            + manifest_name.len()
            + 1
            + manifest_bytes.len(),
    );
    out.extend_from_slice(RELEASE_MANIFEST_DOMAIN);
    out.extend_from_slice(version.as_bytes());
    out.push(0);
    out.extend_from_slice(manifest_name.as_bytes());
    out.push(0);
    out.extend_from_slice(manifest_bytes);
    out
}

/// Derive the canonical triple-hybrid public key bundle from a 256-bit master seed.
pub fn derive_release_public_key_bundle(master_seed: &[u8; 32]) -> ReleasePublicKeyBundle {
    let (ed_sk, mldsa_sk, slh_sk) = derive_release_keys(master_seed);
    let ed_pk_hex = hex_encode(ed_sk.verifying_key().as_bytes());
    let mldsa_pk_hex = hex_encode(&ml_dsa_65_verifying_key_bytes_for(&mldsa_sk));
    let slh_pk_hex = hex_encode(&slh_sk.verifying_key().to_vec());
    let key_id = compute_key_id(&ed_pk_hex, &mldsa_pk_hex, &slh_pk_hex);
    ReleasePublicKeyBundle {
        schema: RELEASE_SIG_SCHEMA,
        format: RELEASE_PUBKEY_FORMAT.to_string(),
        alg: RELEASE_SIG_ALG.to_string(),
        key_id,
        ed25519_public_key: ed_pk_hex,
        ml_dsa_65_public_key: mldsa_pk_hex,
        slh_dsa_sha2_128s_public_key: slh_pk_hex,
    }
}

/// Sign `manifest_bytes` for `version` and `manifest_name` under all three algorithms.
pub fn sign_release_manifest(
    master_seed: &[u8; 32],
    version: &str,
    manifest_name: &str,
    manifest_bytes: &[u8],
) -> Result<ReleaseSignature, ReleaseSigError> {
    validate_metadata_token(version, "version")?;
    validate_metadata_token(manifest_name, "manifest")?;
    if manifest_bytes.is_empty() {
        return Err(ReleaseSigError::ManifestMismatch(
            "manifest bytes must not be empty".to_string(),
        ));
    }
    let (ed_sk, mldsa_sk, slh_sk) = derive_release_keys(master_seed);
    let ed_pk_hex = hex_encode(ed_sk.verifying_key().as_bytes());
    let mldsa_pk_hex = hex_encode(&ml_dsa_65_verifying_key_bytes_for(&mldsa_sk));
    let slh_pk_hex = hex_encode(&slh_sk.verifying_key().to_vec());
    let key_id = compute_key_id(&ed_pk_hex, &mldsa_pk_hex, &slh_pk_hex);

    let payload = canonical_release_payload(version, manifest_name, manifest_bytes);
    let ed_sig = ed_sk.sign(&payload).to_bytes();
    let mldsa_sig = sign_ml_dsa_65_with_key(&mldsa_sk, &payload, RELEASE_MANIFEST_PQ_CTX)
        .map_err(|err| ReleaseSigError::SigningFailed(err.to_string()))?;
    let slh_sig = slh_sk
        .try_sign_with_context(&payload, RELEASE_MANIFEST_PQ_CTX, None)
        .map_err(|_| ReleaseSigError::SigningFailed("slh-dsa signing failed".to_string()))?;

    Ok(ReleaseSignature {
        schema: RELEASE_SIG_SCHEMA,
        format: RELEASE_SIG_FORMAT.to_string(),
        version: version.to_string(),
        manifest: manifest_name.to_string(),
        manifest_sha256: content_hash(manifest_bytes),
        alg: RELEASE_SIG_ALG.to_string(),
        key_id,
        ed25519_public_key: ed_pk_hex,
        ml_dsa_65_public_key: mldsa_pk_hex,
        slh_dsa_sha2_128s_public_key: slh_pk_hex,
        ed25519_signature: hex_encode(&ed_sig),
        ml_dsa_65_signature: hex_encode(&mldsa_sig),
        slh_dsa_sha2_128s_signature: hex_encode(&slh_sig.to_vec()),
    })
}

/// Strictly validate `expected_key`, metadata bindings, digest, and all three signatures.
pub fn verify_release_signature(
    expected_manifest_name: &str,
    manifest_bytes: &[u8],
    sig: &ReleaseSignature,
    expected_key: &ReleasePublicKeyBundle,
    expected_version: Option<&str>,
) -> Result<(), ReleaseSigError> {
    if expected_key.schema != RELEASE_SIG_SCHEMA
        || expected_key.format != RELEASE_PUBKEY_FORMAT
        || expected_key.alg != RELEASE_SIG_ALG
    {
        return Err(ReleaseSigError::InvalidFormat(
            "unexpected release public key bundle header".to_string(),
        ));
    }
    let ed_pk_bytes = decode_exact_lower_hex(
        &expected_key.ed25519_public_key,
        32,
        "expected ed25519_public_key",
    )?;
    let mldsa_pk_bytes = decode_exact_lower_hex(
        &expected_key.ml_dsa_65_public_key,
        ML_DSA_65_PK_BYTES,
        "expected ml_dsa_65_public_key",
    )?;
    let slh_pk_bytes = decode_exact_lower_hex(
        &expected_key.slh_dsa_sha2_128s_public_key,
        SLH_DSA_SHA2_128S_PK_BYTES,
        "expected slh_dsa_sha2_128s_public_key",
    )?;
    let expected_key_id = compute_key_id(
        &expected_key.ed25519_public_key,
        &expected_key.ml_dsa_65_public_key,
        &expected_key.slh_dsa_sha2_128s_public_key,
    );
    if expected_key.key_id != expected_key_id {
        return Err(ReleaseSigError::KeyMismatch(
            "public key bundle key_id does not match keys".to_string(),
        ));
    }

    if sig.schema != RELEASE_SIG_SCHEMA
        || sig.format != RELEASE_SIG_FORMAT
        || sig.alg != RELEASE_SIG_ALG
    {
        return Err(ReleaseSigError::InvalidFormat(
            "unexpected release signature header".to_string(),
        ));
    }
    validate_metadata_token(&sig.version, "signature version")?;
    validate_metadata_token(&sig.manifest, "signature manifest")?;

    if sig.key_id != expected_key.key_id
        || sig.ed25519_public_key != expected_key.ed25519_public_key
        || sig.ml_dsa_65_public_key != expected_key.ml_dsa_65_public_key
        || sig.slh_dsa_sha2_128s_public_key != expected_key.slh_dsa_sha2_128s_public_key
    {
        return Err(ReleaseSigError::KeyMismatch(
            "signature key fields do not match expected public key bundle".to_string(),
        ));
    }
    if sig.manifest != expected_manifest_name {
        return Err(ReleaseSigError::ManifestMismatch(format!(
            "expected manifest {}, found {}",
            expected_manifest_name, sig.manifest
        )));
    }
    if let Some(version) = expected_version {
        if sig.version != version {
            return Err(ReleaseSigError::ManifestMismatch(format!(
                "expected version {version}, found {}",
                sig.version
            )));
        }
    }
    let actual_sha256 = content_hash(manifest_bytes);
    if sig.manifest_sha256 != actual_sha256 {
        return Err(ReleaseSigError::ManifestMismatch(format!(
            "manifest SHA-256 mismatch: expected {}, got {actual_sha256}",
            sig.manifest_sha256
        )));
    }

    let ed_sig_bytes = decode_exact_lower_hex(&sig.ed25519_signature, 64, "ed25519_signature")?;
    let mldsa_sig_bytes = decode_exact_lower_hex(
        &sig.ml_dsa_65_signature,
        ML_DSA_65_SIG_BYTES,
        "ml_dsa_65_signature",
    )?;
    let slh_sig_bytes = decode_exact_lower_hex(
        &sig.slh_dsa_sha2_128s_signature,
        SLH_DSA_SHA2_128S_SIG_BYTES,
        "slh_dsa_sha2_128s_signature",
    )?;

    let payload = canonical_release_payload(&sig.version, &sig.manifest, manifest_bytes);

    let ed_pk_arr: [u8; 32] = ed_pk_bytes
        .try_into()
        .map_err(|_| ReleaseSigError::KeyMismatch("invalid ed25519 public key".to_string()))?;
    let ed_vk = VerifyingKey::from_bytes(&ed_pk_arr)
        .map_err(|_| ReleaseSigError::KeyMismatch("invalid ed25519 public key".to_string()))?;
    let ed_sig_arr: [u8; 64] = ed_sig_bytes
        .try_into()
        .map_err(|_| ReleaseSigError::BadSignature("invalid ed25519 signature".to_string()))?;
    ed_vk
        .verify(&payload, &EdSignature::from_bytes(&ed_sig_arr))
        .map_err(|_| ReleaseSigError::BadSignature("ed25519 verification failed".to_string()))?;

    if !verify_pq_payload(
        ProofSuite::HybridMlDsa65,
        &mldsa_pk_bytes,
        &payload,
        RELEASE_MANIFEST_PQ_CTX,
        &mldsa_sig_bytes,
    ) {
        return Err(ReleaseSigError::BadSignature(
            "ml-dsa-65 verification failed".to_string(),
        ));
    }

    if !verify_pq_payload(
        ProofSuite::HybridSlhDsaSha2_128s,
        &slh_pk_bytes,
        &payload,
        RELEASE_MANIFEST_PQ_CTX,
        &slh_sig_bytes,
    ) {
        return Err(ReleaseSigError::BadSignature(
            "slh-dsa-sha2-128s verification failed".to_string(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flip_first_hex_nibble(hex_str: &mut String) {
        let replacement = if hex_str.starts_with('a') { "b" } else { "a" };
        hex_str.replace_range(0..1, replacement);
    }

    /// CONFORMANCE: REQ-PAP-080 / UT-PAP-1219
    /// COUNTEREXAMPLE: `verify_release_signature` accepts a modified manifest, a corrupted
    /// Ed25519/ML-DSA-65/SLH-DSA-SHA2-128s signature, a mismatched public key bundle or key_id,
    /// wrong version/filename, or unknown JSON fields.
    #[test]
    fn ut_pap_1219_release_triple_hybrid_sign_verify_and_tamper_rejection() {
        let seed = [0x37u8; 32];
        let bundle = derive_release_public_key_bundle(&seed);
        assert_eq!(bundle, derive_release_public_key_bundle(&seed));
        assert_eq!(bundle.alg, RELEASE_SIG_ALG);

        let manifest_name = "Papyrus-0.27.0-SHA256SUMS.txt";
        let manifest_bytes = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Papyrus-0.27.0-macos-arm64-signed.dmg\n";
        let sig = sign_release_manifest(&seed, "0.27.0", manifest_name, manifest_bytes).unwrap();
        verify_release_signature(manifest_name, manifest_bytes, &sig, &bundle, Some("0.27.0"))
            .unwrap();

        // 1. 1-byte manifest tamper -> ManifestMismatch.
        let mut tampered_manifest = manifest_bytes.to_vec();
        tampered_manifest[0] ^= 0x01;
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                &tampered_manifest,
                &sig,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::ManifestMismatch(_))
        ));

        // 2. Corrupting EACH of the three signatures individually -> BadSignature.
        let mut bad_ed = sig.clone();
        flip_first_hex_nibble(&mut bad_ed.ed25519_signature);
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &bad_ed,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::BadSignature(_))
        ));

        let mut bad_mldsa = sig.clone();
        flip_first_hex_nibble(&mut bad_mldsa.ml_dsa_65_signature);
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &bad_mldsa,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::BadSignature(_))
        ));

        let mut bad_slh = sig.clone();
        flip_first_hex_nibble(&mut bad_slh.slh_dsa_sha2_128s_signature);
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &bad_slh,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::BadSignature(_))
        ));

        // 3. Wrong key bundle or corrupted key_id -> KeyMismatch.
        let other_bundle = derive_release_public_key_bundle(&[0x99u8; 32]);
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &sig,
                &other_bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::KeyMismatch(_))
        ));
        let mut bad_key_id_bundle = bundle.clone();
        flip_first_hex_nibble(&mut bad_key_id_bundle.key_id);
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &sig,
                &bad_key_id_bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::KeyMismatch(_))
        ));

        // 4. Version or manifest filename mismatch -> ManifestMismatch.
        assert!(matches!(
            verify_release_signature(manifest_name, manifest_bytes, &sig, &bundle, Some("0.28.0")),
            Err(ReleaseSigError::ManifestMismatch(_))
        ));
        assert!(matches!(
            verify_release_signature(
                "Other-SHA256SUMS.txt",
                manifest_bytes,
                &sig,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::ManifestMismatch(_))
        ));

        // 5. Downgrade / unknown alg or unknown field rejected strictly.
        let mut val: serde_json::Value = serde_json::to_value(&sig).unwrap();
        val["alg"] = serde_json::json!("ed25519");
        let downgraded: ReleaseSignature = serde_json::from_value(val).unwrap();
        assert!(matches!(
            verify_release_signature(
                manifest_name,
                manifest_bytes,
                &downgraded,
                &bundle,
                Some("0.27.0")
            ),
            Err(ReleaseSigError::InvalidFormat(_))
        ));

        let mut extra: serde_json::Value = serde_json::to_value(&sig).unwrap();
        extra["extra"] = serde_json::json!(1);
        assert!(serde_json::from_value::<ReleaseSignature>(extra).is_err());
    }
}
