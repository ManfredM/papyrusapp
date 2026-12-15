//! Portable 2-of-2 split-key and hybrid post-quantum borrower public-key
//! sealing cryptography for peer AI API key lending (`X-Wing`: `X25519` +
//! FIPS 203 `ML-KEM-768`, REQ-PAP-463, SYS-PAP-260, DET-PAP-487, issues #2336,
//! #2340).
//!
//! Splits a raw API key `K` into two cryptographically independent shares:
//! - `Share_Cloud`: 32 random bytes sent only to Papyrus Store (`KeyLeaseBox`).
//! - `Share_P2P`: `AES-256-GCM` ciphertext of `K` keyed from `HKDF-SHA256(Share_Cloud)`
//!   and authenticated with canonical full-lease context AAD, sealed exclusively to
//!   the borrower's attested hybrid `X-Wing` (`X25519` + `ML-KEM-768`) public key
//!   (`xwing-hkdf-sha256-aes256gcm-v1` + `HKDF-SHA256` + `AES-256-GCM`). Classical-only
//!   sealing suites are rejected fail-closed. Neither share reveals any bit of `K` alone.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::pairing::{
    decapsulate_requester_key, decode_b64u_exact, encapsulate_requester_key,
    generate_requester_keypair, ENCAPS_SEED_BYTES, HYBRID_APPROVER_PK_BYTES,
    HYBRID_REQUESTER_PK_BYTES, HYBRID_SHARED_SECRET_BYTES, MLKEM768_CT_BYTES, REQUESTER_SEED_BYTES,
    X25519_PK_BYTES,
};

pub const SHARE_CLOUD_BYTES: usize = 32;
pub const LEASE_IV_BYTES: usize = 12;
pub const KEY_LEASE_XWING_SEED_BYTES: usize = REQUESTER_SEED_BYTES;
pub const KEY_LEASE_ENCAPS_SEED_BYTES: usize = ENCAPS_SEED_BYTES;
pub const KEY_LEASE_SEAL_SUITE_XWING_V1: &str = "xwing-hkdf-sha256-aes256gcm-v1";
const KEY_LEASE_WRAP_INFO_V2: &[u8] = b"papyrus-key-lease-wrap-v2";
const KEY_LEASE_SEAL_INFO_XWING_V1: &[u8] = b"papyrus-key-lease-xwing-seal-v1";
const IDENTITY_XWING_SALT_V1: &[u8] = b"papyrus-identity-xwing-v1";
const IDENTITY_XWING_INFO_V1: &[u8] = b"x25519+ml-kem-768";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLeaseCryptoError {
    InvalidInput(String),
    Crypto(String),
}

impl core::fmt::Display for KeyLeaseCryptoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidInput(msg) | Self::Crypto(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for KeyLeaseCryptoError {}

/// Peer-channel ciphertext share (`Share_P2P`). Alone, it reveals zero bytes
/// of the raw API key because its symmetric key is derived solely from `Share_Cloud`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareP2p {
    pub iv_b64: String,
    pub ct_b64: String,
}

/// Hybrid post-quantum (`X-Wing`: `X25519` + `ML-KEM-768`) borrower-sealed `Share_P2P`
/// embedded inside `KeyLeaseGrantV2`, rejecting classical-only suites fail-closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedShareP2p {
    pub suite: String,
    pub epk_b64: String,
    pub kem_ct_b64: String,
    pub iv_b64: String,
    pub ct_b64: String,
}

/// Parameters bound into every `AES-256-GCM` AAD tag across `Share_P2P` wrapping
/// and borrower public-key sealing so no field can be altered without failing
/// authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseAadContext<'a> {
    pub lease_id: &'a str,
    pub lender_fingerprint: &'a str,
    pub borrower_fingerprint: &'a str,
    pub provider: &'a str,
    pub endpoint: &'a str,
    pub allowed_models: &'a [String],
    pub allow_web_search: bool,
    pub allow_file_uploads: bool,
    pub max_output_tokens: Option<u32>,
    pub inference_geo: Option<&'a str>,
}

pub fn lease_context_aad_v2(ctx: &LeaseAadContext<'_>) -> Vec<u8> {
    let mut sorted_models: Vec<&str> = ctx.allowed_models.iter().map(|s| s.trim()).collect();
    sorted_models.sort_unstable();
    let models_csv = sorted_models.join(",");
    let mut aad = format!(
        "papyrus-key-lease-split-v2\0{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}\0{}",
        ctx.lease_id,
        ctx.lender_fingerprint.trim().to_ascii_lowercase(),
        ctx.borrower_fingerprint.trim().to_ascii_lowercase(),
        ctx.provider.trim().to_ascii_lowercase(),
        ctx.endpoint.trim(),
        models_csv,
        u8::from(ctx.allow_web_search),
        u8::from(ctx.allow_file_uploads),
        ctx.max_output_tokens.unwrap_or(0),
    );
    if let Some(geo) = ctx
        .inference_geo
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        aad.push_str("\0geo=");
        aad.push_str(&geo.to_ascii_lowercase());
    }
    aad.into_bytes()
}

fn decode_exact<const N: usize>(raw: &str, label: &str) -> Result<[u8; N], KeyLeaseCryptoError> {
    let trimmed = raw.trim();
    let bytes = URL_SAFE_NO_PAD.decode(trimmed).map_err(|_| {
        KeyLeaseCryptoError::InvalidInput(format!("{label} is not valid base64url."))
    })?;
    if URL_SAFE_NO_PAD.encode(&bytes) != trimmed {
        return Err(KeyLeaseCryptoError::InvalidInput(format!(
            "{label} must use canonical unpadded base64url."
        )));
    }
    bytes
        .try_into()
        .map_err(|_| KeyLeaseCryptoError::InvalidInput(format!("{label} must be {N} bytes.")))
}

fn decode_vec(raw: &str, label: &str) -> Result<Vec<u8>, KeyLeaseCryptoError> {
    let trimmed = raw.trim();
    let bytes = URL_SAFE_NO_PAD.decode(trimmed).map_err(|_| {
        KeyLeaseCryptoError::InvalidInput(format!("{label} is not valid base64url."))
    })?;
    if URL_SAFE_NO_PAD.encode(&bytes) != trimmed {
        return Err(KeyLeaseCryptoError::InvalidInput(format!(
            "{label} must use canonical unpadded base64url."
        )));
    }
    Ok(bytes)
}

fn derive_wrap_key(share_cloud: &[u8; SHARE_CLOUD_BYTES], lease_id: &str) -> Zeroizing<[u8; 32]> {
    let hk = Hkdf::<Sha256>::new(Some(lease_id.as_bytes()), share_cloud);
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(KEY_LEASE_WRAP_INFO_V2, key.as_mut())
        .expect("32-byte HKDF expand cannot fail");
    key
}

/// Deterministically derive an identity's 96-byte hybrid `X-Wing` (`X25519` + `ML-KEM-768`)
/// decapsulation seed from its 32-byte master identity seed using domain-separated HKDF-SHA256.
pub fn derive_identity_xwing_seed(
    master_seed: &[u8; 32],
) -> Zeroizing<[u8; KEY_LEASE_XWING_SEED_BYTES]> {
    let hk = Hkdf::<Sha256>::new(Some(IDENTITY_XWING_SALT_V1), master_seed);
    let mut out = Zeroizing::new([0u8; KEY_LEASE_XWING_SEED_BYTES]);
    hk.expand(IDENTITY_XWING_INFO_V1, out.as_mut())
        .expect("96-byte HKDF expand cannot fail");
    out
}

/// Deterministically derive an identity's canonical 1,216-byte (`X25519 || ML-KEM-768`)
/// base64url-unpadded public key from its 32-byte master identity seed.
pub fn derive_identity_xwing_public_key(
    master_seed: &[u8; 32],
) -> Result<String, KeyLeaseCryptoError> {
    let seed = derive_identity_xwing_seed(master_seed);
    let (pub_b64u, _) = generate_requester_keypair(*seed)
        .map_err(|e| KeyLeaseCryptoError::Crypto(format!("derive X-Wing public key: {e}")))?;
    Ok(pub_b64u)
}

fn derive_xwing_seal_key(
    shared_secret: &[u8; HYBRID_SHARED_SECRET_BYTES],
    borrower_xwing_pk: &[u8; HYBRID_REQUESTER_PK_BYTES],
    approver_pub: &[u8; HYBRID_APPROVER_PK_BYTES],
) -> Zeroizing<[u8; 32]> {
    let mut transcript = Sha256::new();
    transcript.update(borrower_xwing_pk);
    transcript.update(approver_pub);
    let salt = transcript.finalize();
    let hk = Hkdf::<Sha256>::new(Some(salt.as_slice()), shared_secret);
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(KEY_LEASE_SEAL_INFO_XWING_V1, key.as_mut())
        .expect("32-byte HKDF expand cannot fail");
    key
}

/// Split raw `api_key` into `(Share_Cloud, Share_P2P)` bound to `aad`.
pub fn split_api_key(
    api_key: &str,
    lease_id: &str,
    aad: &[u8],
    share_cloud: [u8; SHARE_CLOUD_BYTES],
    iv: [u8; LEASE_IV_BYTES],
) -> Result<(Zeroizing<[u8; SHARE_CLOUD_BYTES]>, ShareP2p), KeyLeaseCryptoError> {
    if api_key.trim().is_empty() || lease_id.trim().is_empty() {
        return Err(KeyLeaseCryptoError::InvalidInput(
            "API key and lease ID must be non-empty.".into(),
        ));
    }
    let share_cloud = Zeroizing::new(share_cloud);
    let wrap_key = derive_wrap_key(&share_cloud, lease_id);
    let cipher = Aes256Gcm::new_from_slice(wrap_key.as_ref()).expect("32-byte AES-256 key");
    let ct = cipher
        .encrypt(
            &Nonce::from(iv),
            Payload {
                msg: api_key.as_bytes(),
                aad,
            },
        )
        .map_err(|_| KeyLeaseCryptoError::Crypto("failed to encrypt Share_P2P".into()))?;
    Ok((
        share_cloud,
        ShareP2p {
            iv_b64: URL_SAFE_NO_PAD.encode(iv),
            ct_b64: URL_SAFE_NO_PAD.encode(ct),
        },
    ))
}

/// Reconstruct raw `api_key` in zeroized RAM from `Share_P2P` + `Share_Cloud` + `aad`.
pub fn reconstruct_api_key(
    share_p2p: &ShareP2p,
    share_cloud: &[u8; SHARE_CLOUD_BYTES],
    lease_id: &str,
    aad: &[u8],
) -> Result<Zeroizing<String>, KeyLeaseCryptoError> {
    let iv: [u8; LEASE_IV_BYTES] = decode_exact(&share_p2p.iv_b64, "share_p2p.iv_b64")?;
    let ct = decode_vec(&share_p2p.ct_b64, "share_p2p.ct_b64")?;
    let wrap_key = derive_wrap_key(share_cloud, lease_id);
    let cipher = Aes256Gcm::new_from_slice(wrap_key.as_ref()).expect("32-byte AES-256 key");
    let pt = Zeroizing::new(
        cipher
            .decrypt(&Nonce::from(iv), Payload { msg: &ct, aad })
            .map_err(|_| KeyLeaseCryptoError::Crypto("cannot unwrap split API key".into()))?,
    );
    let key_str = String::from_utf8(pt.to_vec())
        .map_err(|_| KeyLeaseCryptoError::Crypto("unwrapped API key is not valid UTF-8".into()))?;
    Ok(Zeroizing::new(key_str))
}

/// Seal `Share_P2P` exclusively to the borrower's attested hybrid `X-Wing`
/// (`X25519` + `ML-KEM-768`) public key with `aad` integrity binding.
pub fn seal_share_p2p_for_borrower(
    share_p2p: &ShareP2p,
    borrower_xwing_pk_b64u: &str,
    aad: &[u8],
    encaps_seed: [u8; KEY_LEASE_ENCAPS_SEED_BYTES],
    iv: [u8; LEASE_IV_BYTES],
) -> Result<SealedShareP2p, KeyLeaseCryptoError> {
    let borrower_xwing_bytes: [u8; HYBRID_REQUESTER_PK_BYTES] =
        decode_b64u_exact(borrower_xwing_pk_b64u, "borrower_xwing_public_key")
            .map_err(|e| KeyLeaseCryptoError::InvalidInput(e.to_string()))?;
    let encap = encapsulate_requester_key(borrower_xwing_pk_b64u, encaps_seed)
        .map_err(|e| KeyLeaseCryptoError::InvalidInput(e.to_string()))?;
    let approver_bytes: [u8; HYBRID_APPROVER_PK_BYTES] =
        decode_b64u_exact(&encap.approver_public_key_b64u, "approver_public_key")
            .map_err(|e| KeyLeaseCryptoError::Crypto(e.to_string()))?;

    let seal_key =
        derive_xwing_seal_key(&encap.shared_secret, &borrower_xwing_bytes, &approver_bytes);
    let plaintext = Zeroizing::new(
        serde_json::to_vec(share_p2p)
            .map_err(|_| KeyLeaseCryptoError::Crypto("failed to serialize Share_P2P".into()))?,
    );
    let cipher = Aes256Gcm::new_from_slice(seal_key.as_ref()).expect("32-byte AES-256 key");
    let ct = cipher
        .encrypt(
            &Nonce::from(iv),
            Payload {
                msg: plaintext.as_ref(),
                aad,
            },
        )
        .map_err(|_| KeyLeaseCryptoError::Crypto("failed to seal Share_P2P".into()))?;
    Ok(SealedShareP2p {
        suite: KEY_LEASE_SEAL_SUITE_XWING_V1.to_string(),
        epk_b64: encap.epk_b64u,
        kem_ct_b64: encap.kem_ct_b64u,
        iv_b64: URL_SAFE_NO_PAD.encode(iv),
        ct_b64: URL_SAFE_NO_PAD.encode(ct),
    })
}

/// Unseal `SealedShareP2p` using the borrower's 96-byte hybrid `X-Wing` seed,
/// rejecting classical-only suites fail-closed.
pub fn unseal_share_p2p_for_borrower(
    sealed: &SealedShareP2p,
    borrower_xwing_seed: &[u8; KEY_LEASE_XWING_SEED_BYTES],
    borrower_xwing_pk_b64u: &str,
    aad: &[u8],
) -> Result<ShareP2p, KeyLeaseCryptoError> {
    if sealed.suite != KEY_LEASE_SEAL_SUITE_XWING_V1 {
        return Err(KeyLeaseCryptoError::InvalidInput(
            "unsupported Share_P2P seal suite".into(),
        ));
    }
    let expected_pk: [u8; HYBRID_REQUESTER_PK_BYTES] =
        decode_b64u_exact(borrower_xwing_pk_b64u, "borrower_xwing_public_key")
            .map_err(|e| KeyLeaseCryptoError::InvalidInput(e.to_string()))?;
    let epk: [u8; X25519_PK_BYTES] = decode_exact(&sealed.epk_b64, "sealed.epk_b64")?;
    let kem_ct: [u8; MLKEM768_CT_BYTES] = decode_exact(&sealed.kem_ct_b64, "sealed.kem_ct_b64")?;
    let iv: [u8; LEASE_IV_BYTES] = decode_exact(&sealed.iv_b64, "sealed.iv_b64")?;
    let ct = decode_vec(&sealed.ct_b64, "sealed.ct_b64")?;

    let (derived_pk, approver_pub, shared_secret) =
        decapsulate_requester_key(borrower_xwing_seed, epk, kem_ct)
            .map_err(|e| KeyLeaseCryptoError::Crypto(e.to_string()))?;
    if derived_pk != expected_pk {
        return Err(KeyLeaseCryptoError::Crypto(
            "borrower X-Wing key mismatch".into(),
        ));
    }
    let seal_key = derive_xwing_seal_key(&shared_secret, &derived_pk, &approver_pub);
    let cipher = Aes256Gcm::new_from_slice(seal_key.as_ref()).expect("32-byte AES-256 key");
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(&Nonce::from(iv), Payload { msg: &ct, aad })
            .map_err(|_| {
                KeyLeaseCryptoError::Crypto("cannot unseal Share_P2P for this identity".into())
            })?,
    );
    serde_json::from_slice(&plaintext)
        .map_err(|_| KeyLeaseCryptoError::Crypto("unsealed Share_P2P is malformed".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    #[test]
    fn ut_pap_1238_split_key_sealing_and_aad_invariants() {
        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: Share_P2P unseals with classical x25519-hkdf-sha256-aes256gcm-v2,
        // tampered kem_ct_b64 or epk_b64, wrong identity X-Wing seed, wrong Share_Cloud,
        // or tampered AAD.
        let lender_seed = [0x11u8; 32];
        let borrower_seed = [0x22u8; 32];
        let intruder_seed = [0x33u8; 32];

        let lender_sk = SigningKey::from_bytes(&lender_seed);
        let borrower_sk = SigningKey::from_bytes(&borrower_seed);
        let borrower_xwing_seed = derive_identity_xwing_seed(&borrower_seed);
        let borrower_xwing_pk = derive_identity_xwing_public_key(&borrower_seed).unwrap();
        let intruder_xwing_seed = derive_identity_xwing_seed(&intruder_seed);
        let intruder_xwing_pk = derive_identity_xwing_public_key(&intruder_seed).unwrap();
        assert_eq!(
            borrower_xwing_pk,
            derive_identity_xwing_public_key(&borrower_seed).unwrap()
        );
        assert_ne!(borrower_xwing_pk, intruder_xwing_pk);

        let lender_fp = hex_fp(&lender_sk.verifying_key().to_bytes());
        let borrower_fp = hex_fp(&borrower_sk.verifying_key().to_bytes());
        let models = vec!["gpt-5.4".to_string(), "gpt-4.1".to_string()];
        let ctx = LeaseAadContext {
            lease_id: "LEASEID_0123456789abcd",
            lender_fingerprint: &lender_fp,
            borrower_fingerprint: &borrower_fp,
            provider: "openai",
            endpoint: "https://api.openai.com/v1/chat/completions",
            allowed_models: &models,
            allow_web_search: false,
            allow_file_uploads: false,
            max_output_tokens: None,
            inference_geo: None,
        };
        let aad = lease_context_aad_v2(&ctx);

        let api_key = "sk-split-key-secret-value-999";
        let (share_cloud, share_p2p) =
            split_api_key(api_key, ctx.lease_id, &aad, [0x44u8; 32], [0x55u8; 12]).unwrap();
        assert!(!share_p2p.ct_b64.contains("sk-split"));

        let sealed = seal_share_p2p_for_borrower(
            &share_p2p,
            &borrower_xwing_pk,
            &aad,
            [0x66u8; KEY_LEASE_ENCAPS_SEED_BYTES],
            [0x77u8; 12],
        )
        .unwrap();
        assert_eq!(sealed.suite, KEY_LEASE_SEAL_SUITE_XWING_V1);

        // Wrong recipient cannot unseal.
        assert!(unseal_share_p2p_for_borrower(
            &sealed,
            &intruder_xwing_seed,
            &intruder_xwing_pk,
            &aad
        )
        .is_err());

        // Reject classical-only suite downgrade fail-closed.
        let mut classical_suite = sealed.clone();
        classical_suite.suite = "x25519-hkdf-sha256-aes256gcm-v2".to_string();
        assert!(unseal_share_p2p_for_borrower(
            &classical_suite,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &aad
        )
        .is_err());

        // Reject tampered ML-KEM ciphertext and tampered X25519 epk.
        let mut kem_bytes = decode_vec(&sealed.kem_ct_b64, "kem_ct").unwrap();
        kem_bytes[0] ^= 0xff;
        let mut tampered_kem = sealed.clone();
        tampered_kem.kem_ct_b64 = URL_SAFE_NO_PAD.encode(&kem_bytes);
        assert!(unseal_share_p2p_for_borrower(
            &tampered_kem,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &aad
        )
        .is_err());

        let mut epk_bytes = decode_vec(&sealed.epk_b64, "epk").unwrap();
        epk_bytes[0] ^= 0xff;
        let mut tampered_epk = sealed.clone();
        tampered_epk.epk_b64 = URL_SAFE_NO_PAD.encode(&epk_bytes);
        assert!(unseal_share_p2p_for_borrower(
            &tampered_epk,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &aad
        )
        .is_err());

        // Borrower unseals cleanly, and reconstructs original key only with matching Share_Cloud + AAD.
        let unsealed =
            unseal_share_p2p_for_borrower(&sealed, &borrower_xwing_seed, &borrower_xwing_pk, &aad)
                .unwrap();
        assert_eq!(unsealed, share_p2p);
        let recovered = reconstruct_api_key(&unsealed, &share_cloud, ctx.lease_id, &aad).unwrap();
        assert_eq!(recovered.as_str(), api_key);

        // Wrong Share_Cloud fails.
        let wrong_cloud = [0x99u8; 32];
        assert!(reconstruct_api_key(&unsealed, &wrong_cloud, ctx.lease_id, &aad).is_err());

        // Tampered AAD fails both unseal and reconstruct.
        let mut bad_ctx = ctx.clone();
        bad_ctx.endpoint = "https://attacker.example/steal";
        let bad_aad = lease_context_aad_v2(&bad_ctx);
        assert!(unseal_share_p2p_for_borrower(
            &sealed,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &bad_aad
        )
        .is_err());
        assert!(reconstruct_api_key(&unsealed, &share_cloud, ctx.lease_id, &bad_aad).is_err());

        // CONFORMANCE: REQ-PAP-465 / UT-PAP-1238
        // COUNTEREXAMPLE: AAD without geo binding (or mismatched geo) fails when unsealing/reconstructing a US-geo-bound share.
        let mut geo_ctx = ctx.clone();
        geo_ctx.provider = "anthropic";
        geo_ctx.endpoint = "https://api.anthropic.com/v1/messages";
        geo_ctx.inference_geo = Some("us");
        let geo_aad = lease_context_aad_v2(&geo_ctx);
        assert_ne!(
            geo_aad,
            lease_context_aad_v2(&LeaseAadContext {
                inference_geo: None,
                ..geo_ctx
            })
        );
        let (geo_cloud, geo_p2p) = split_api_key(
            api_key,
            geo_ctx.lease_id,
            &geo_aad,
            [0x45u8; 32],
            [0x56u8; 12],
        )
        .unwrap();
        let geo_sealed = seal_share_p2p_for_borrower(
            &geo_p2p,
            &borrower_xwing_pk,
            &geo_aad,
            [0x67u8; KEY_LEASE_ENCAPS_SEED_BYTES],
            [0x78u8; 12],
        )
        .unwrap();
        let unsealed_geo = unseal_share_p2p_for_borrower(
            &geo_sealed,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &geo_aad,
        )
        .unwrap();
        assert_eq!(
            reconstruct_api_key(&unsealed_geo, &geo_cloud, geo_ctx.lease_id, &geo_aad)
                .unwrap()
                .as_str(),
            api_key
        );
        let stripped_geo_aad = lease_context_aad_v2(&LeaseAadContext {
            inference_geo: None,
            ..geo_ctx
        });
        assert!(unseal_share_p2p_for_borrower(
            &geo_sealed,
            &borrower_xwing_seed,
            &borrower_xwing_pk,
            &stripped_geo_aad
        )
        .is_err());
        assert!(reconstruct_api_key(
            &unsealed_geo,
            &geo_cloud,
            geo_ctx.lease_id,
            &stripped_geo_aad
        )
        .is_err());
    }

    fn hex_fp(bytes: &[u8; 32]) -> String {
        let mut s = String::with_capacity(64);
        for b in bytes {
            use core::fmt::Write;
            write!(s, "{b:02x}").unwrap();
        }
        s
    }
}
