//! Portable hybrid post-quantum zero-knowledge Vault device pairing cryptography
//! (`X-Wing`: RFC 7748 `X25519` + FIPS 203 `ML-KEM-768`, REQ-PAP-446, DET-PAP-467,
//! issue #2216). Compiles identically for Desktop native targets and
//! `wasm32-unknown-unknown`.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;
use ml_kem::{
    kem::{Decapsulate, Key as KemKey, KeyExport},
    Ciphertext, DecapsulationKey, EncapsulationKey, MlKem768, Seed, B32,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const PAIRING_ENVELOPE_V2: u8 = 2;
pub const PAIRING_SUITE_XWING_V1: &str = "xwing-hkdf-sha256-aes256gcm-v1";
pub const X25519_PK_BYTES: usize = 32;
pub const MLKEM768_EK_BYTES: usize = 1184;
pub const HYBRID_REQUESTER_PK_BYTES: usize = X25519_PK_BYTES + MLKEM768_EK_BYTES;
pub const MLKEM768_CT_BYTES: usize = 1088;
pub const HYBRID_APPROVER_PK_BYTES: usize = X25519_PK_BYTES + MLKEM768_CT_BYTES;
pub const REQUESTER_SEED_BYTES: usize = 96;
pub const ENCAPS_SEED_BYTES: usize = 64;
pub const HYBRID_SHARED_SECRET_BYTES: usize = 64;
pub const PAIRING_IV_BYTES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingCryptoError {
    InvalidInput(String),
    Crypto(String),
}

impl core::fmt::Display for PairingCryptoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidInput(msg) | Self::Crypto(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for PairingCryptoError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingEnvelopeV2 {
    pub v: u8,
    pub suite: String,
    pub epk: String,
    pub kem_ct: String,
    pub iv: String,
    pub ct: String,
}

pub struct HybridEncapsulation {
    pub approver_public_key_b64u: String,
    pub epk_b64u: String,
    pub kem_ct_b64u: String,
    pub shared_secret: Zeroizing<[u8; HYBRID_SHARED_SECRET_BYTES]>,
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn decode_b64u_exact<const N: usize>(
    raw: &str,
    label: &str,
) -> Result<[u8; N], PairingCryptoError> {
    let trimmed = raw.trim();
    let bytes = URL_SAFE_NO_PAD.decode(trimmed).map_err(|_| {
        PairingCryptoError::InvalidInput(format!("{label} is not valid base64url."))
    })?;
    if URL_SAFE_NO_PAD.encode(&bytes) != trimmed {
        return Err(PairingCryptoError::InvalidInput(format!(
            "{label} must use canonical unpadded base64url."
        )));
    }
    bytes.try_into().map_err(|_| {
        PairingCryptoError::InvalidInput(format!(
            "{label} has invalid length (expected {N} bytes)."
        ))
    })
}

fn decode_b64u_vec(raw: &str, label: &str) -> Result<Vec<u8>, PairingCryptoError> {
    let trimmed = raw.trim();
    let bytes = URL_SAFE_NO_PAD.decode(trimmed).map_err(|_| {
        PairingCryptoError::InvalidInput(format!("{label} is not valid base64url."))
    })?;
    if URL_SAFE_NO_PAD.encode(&bytes) != trimmed {
        return Err(PairingCryptoError::InvalidInput(format!(
            "{label} must use canonical unpadded base64url."
        )));
    }
    Ok(bytes)
}

pub fn is_hybrid_requester_public_key_b64u(raw: &str) -> bool {
    decode_b64u_exact::<HYBRID_REQUESTER_PK_BYTES>(raw, "requester_public_key").is_ok()
}

fn x25519_shared(secret: &[u8; 32], peer_pub: &[u8; 32]) -> Result<[u8; 32], PairingCryptoError> {
    let shared = MontgomeryPoint(*peer_pub).mul_clamped(*secret).to_bytes();
    let mut acc = 0u8;
    for byte in shared {
        acc |= byte;
    }
    if acc == 0 {
        return Err(PairingCryptoError::Crypto(
            "small-order or invalid X25519 public key".into(),
        ));
    }
    Ok(shared)
}

/// Generate a fresh 1,216-byte hybrid `X25519 || ML-KEM-768` requester keypair from 96 random bytes.
///
/// `seed[0..32]` is the X25519 secret scalar seed and `seed[32..96]` is the FIPS 203 ML-KEM-768 seed.
pub fn generate_requester_keypair(
    seed: [u8; REQUESTER_SEED_BYTES],
) -> Result<(String, Zeroizing<[u8; REQUESTER_SEED_BYTES]>), PairingCryptoError> {
    let seed = Zeroizing::new(seed);
    let mut x25519_sk = Zeroizing::new([0u8; 32]);
    x25519_sk.copy_from_slice(&seed[..32]);
    let x25519_pk = MontgomeryPoint::mul_base_clamped(*x25519_sk).to_bytes();

    let mut mlkem_seed_arr = Zeroizing::new([0u8; 64]);
    mlkem_seed_arr.copy_from_slice(&seed[32..96]);
    let dk = DecapsulationKey::<MlKem768>::from_seed(Seed::from(*mlkem_seed_arr));
    let ek_bytes = dk.encapsulation_key().to_bytes();

    let mut combined = Vec::with_capacity(HYBRID_REQUESTER_PK_BYTES);
    combined.extend_from_slice(&x25519_pk);
    combined.extend_from_slice(ek_bytes.as_slice());
    Ok((URL_SAFE_NO_PAD.encode(combined), seed))
}

/// Encapsulate an ephemeral `X25519` + `ML-KEM-768` shared secret to a requester hybrid public key.
///
/// `seed[0..32]` is the approver's ephemeral X25519 secret scalar and `seed[32..64]` is FIPS 203 `m`.
pub fn encapsulate_requester_key(
    requester_pub_b64u: &str,
    seed: [u8; ENCAPS_SEED_BYTES],
) -> Result<HybridEncapsulation, PairingCryptoError> {
    let seed = Zeroizing::new(seed);
    let req_bytes =
        decode_b64u_exact::<HYBRID_REQUESTER_PK_BYTES>(requester_pub_b64u, "requester_public_key")?;
    let req_x25519: [u8; 32] = req_bytes[..X25519_PK_BYTES]
        .try_into()
        .map_err(|_| PairingCryptoError::InvalidInput("invalid X25519 requester key".into()))?;
    let req_ek_raw: [u8; MLKEM768_EK_BYTES] = req_bytes[X25519_PK_BYTES..]
        .try_into()
        .map_err(|_| PairingCryptoError::InvalidInput("invalid ML-KEM-768 requester key".into()))?;

    let mut epk_sk = Zeroizing::new([0u8; 32]);
    epk_sk.copy_from_slice(&seed[..32]);
    let epk_bytes = MontgomeryPoint::mul_base_clamped(*epk_sk).to_bytes();
    let shared_x25519 = Zeroizing::new(x25519_shared(&epk_sk, &req_x25519)?);

    let ek_key = KemKey::<EncapsulationKey<MlKem768>>::from(req_ek_raw);
    let ek = EncapsulationKey::<MlKem768>::new(&ek_key).map_err(|_| {
        PairingCryptoError::InvalidInput("invalid ML-KEM-768 encapsulation key".into())
    })?;
    let mut mlkem_m = Zeroizing::new([0u8; 32]);
    mlkem_m.copy_from_slice(&seed[32..64]);
    let (kem_ct, shared_mlkem) = ek.encapsulate_deterministic(&B32::from(*mlkem_m));

    let mut approver_pub_bytes = Vec::with_capacity(HYBRID_APPROVER_PK_BYTES);
    approver_pub_bytes.extend_from_slice(&epk_bytes);
    approver_pub_bytes.extend_from_slice(kem_ct.as_slice());

    let mut combined_ss = Zeroizing::new([0u8; HYBRID_SHARED_SECRET_BYTES]);
    combined_ss[..32].copy_from_slice(&*shared_x25519);
    combined_ss[32..].copy_from_slice(shared_mlkem.as_slice());

    Ok(HybridEncapsulation {
        approver_public_key_b64u: URL_SAFE_NO_PAD.encode(approver_pub_bytes),
        epk_b64u: URL_SAFE_NO_PAD.encode(epk_bytes),
        kem_ct_b64u: URL_SAFE_NO_PAD.encode(kem_ct.as_slice()),
        shared_secret: combined_ss,
    })
}

/// Derive the AES-256-GCM wrapping key for `PairingEnvelopeV2` using domain-separated HKDF-SHA256.
pub fn derive_pairing_aes_key_v2(
    shared_secret: &[u8; HYBRID_SHARED_SECRET_BYTES],
    pair_id: &str,
    requester_pub_bytes: &[u8],
    approver_pub_bytes: &[u8],
) -> Result<Zeroizing<[u8; 32]>, PairingCryptoError> {
    if pair_id.is_empty()
        || requester_pub_bytes.len() != HYBRID_REQUESTER_PK_BYTES
        || approver_pub_bytes.len() != HYBRID_APPROVER_PK_BYTES
    {
        return Err(PairingCryptoError::InvalidInput(
            "invalid pairing key derivation inputs".into(),
        ));
    }
    let mut salt = Vec::with_capacity(23 + pair_id.len());
    salt.extend_from_slice(b"papyrus-device-pair-v2\0");
    salt.extend_from_slice(pair_id.as_bytes());

    let req_hash = Sha256::digest(requester_pub_bytes);
    let app_hash = Sha256::digest(approver_pub_bytes);
    let mut info = Vec::with_capacity(20 + PAIRING_SUITE_XWING_V1.len() + 1 + 64);
    info.extend_from_slice(b"pairing-aes-gcm-256\0");
    info.extend_from_slice(PAIRING_SUITE_XWING_V1.as_bytes());
    info.push(0);
    info.extend_from_slice(&req_hash);
    info.extend_from_slice(&app_hash);

    let hkdf = Hkdf::<Sha256>::new(Some(&salt), shared_secret);
    let mut okm = Zeroizing::new([0u8; 32]);
    hkdf.expand(&info, &mut *okm)
        .map_err(|e| PairingCryptoError::Crypto(format!("HKDF expand failed: {e}")))?;
    Ok(okm)
}

pub fn pairing_aad_v2(
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    approver_pub_b64u: &str,
) -> Vec<u8> {
    format!(
        "papyrus-pair-payload-v2\0{PAIRING_SUITE_XWING_V1}\0{pair_id}\0{short_code}\0{requester_pub_b64u}\0{approver_pub_b64u}"
    )
    .into_bytes()
}

pub fn seal_pairing_v2_with_encapsulation(
    encap: &HybridEncapsulation,
    pair_id: &str,
    short_code: &str,
    requester_pub_b64u: &str,
    payload_json: &[u8],
    iv: [u8; PAIRING_IV_BYTES],
) -> Result<String, PairingCryptoError> {
    if pair_id.is_empty() || short_code.is_empty() {
        return Err(PairingCryptoError::InvalidInput(
            "pair_id and short_code must not be empty".into(),
        ));
    }
    let req_bytes =
        decode_b64u_exact::<HYBRID_REQUESTER_PK_BYTES>(requester_pub_b64u, "requester_public_key")?;
    let epk_bytes = decode_b64u_exact::<X25519_PK_BYTES>(&encap.epk_b64u, "epk")?;
    let kem_ct_bytes = decode_b64u_exact::<MLKEM768_CT_BYTES>(&encap.kem_ct_b64u, "kem_ct")?;
    let approver_bytes = decode_b64u_exact::<HYBRID_APPROVER_PK_BYTES>(
        &encap.approver_public_key_b64u,
        "approver_public_key",
    )?;
    if approver_bytes[..X25519_PK_BYTES] != epk_bytes
        || approver_bytes[X25519_PK_BYTES..] != kem_ct_bytes
    {
        return Err(PairingCryptoError::InvalidInput(
            "approver_public_key does not match epk || kem_ct".into(),
        ));
    }

    let req_canonical = URL_SAFE_NO_PAD.encode(req_bytes);
    let app_canonical = URL_SAFE_NO_PAD.encode(approver_bytes);
    let aes_key =
        derive_pairing_aes_key_v2(&encap.shared_secret, pair_id, &req_bytes, &approver_bytes)?;
    let aad = pairing_aad_v2(pair_id, short_code, &req_canonical, &app_canonical);
    let cipher = Aes256Gcm::new_from_slice(&*aes_key)
        .map_err(|e| PairingCryptoError::Crypto(e.to_string()))?;
    let ct = cipher
        .encrypt(
            &Nonce::from(iv),
            Payload {
                msg: payload_json,
                aad: &aad,
            },
        )
        .map_err(|_| PairingCryptoError::Crypto("Failed to encrypt pairing bundle.".into()))?;

    serde_json::to_string(&PairingEnvelopeV2 {
        v: PAIRING_ENVELOPE_V2,
        suite: PAIRING_SUITE_XWING_V1.into(),
        epk: URL_SAFE_NO_PAD.encode(epk_bytes),
        kem_ct: URL_SAFE_NO_PAD.encode(kem_ct_bytes),
        iv: URL_SAFE_NO_PAD.encode(iv),
        ct: URL_SAFE_NO_PAD.encode(ct),
    })
    .map_err(|e| PairingCryptoError::Crypto(format!("serialize PairingEnvelopeV2: {e}")))
}

/// Decapsulate an ephemeral `X25519` + `ML-KEM-768` ciphertext with a 96-byte requester seed,
/// returning `(requester_pub_bytes, approver_pub_bytes, shared_secret)`.
pub fn decapsulate_requester_key(
    seed: &[u8; REQUESTER_SEED_BYTES],
    epk_bytes: [u8; X25519_PK_BYTES],
    kem_ct_bytes: [u8; MLKEM768_CT_BYTES],
) -> Result<
    (
        [u8; HYBRID_REQUESTER_PK_BYTES],
        [u8; HYBRID_APPROVER_PK_BYTES],
        Zeroizing<[u8; HYBRID_SHARED_SECRET_BYTES]>,
    ),
    PairingCryptoError,
> {
    let mut x25519_sk = Zeroizing::new([0u8; 32]);
    x25519_sk.copy_from_slice(&seed[..32]);
    let shared_x25519 = Zeroizing::new(x25519_shared(&x25519_sk, &epk_bytes)?);

    let mut mlkem_seed_arr = Zeroizing::new([0u8; 64]);
    mlkem_seed_arr.copy_from_slice(&seed[32..96]);
    let dk = DecapsulationKey::<MlKem768>::from_seed(Seed::from(*mlkem_seed_arr));
    let kem_ct_arr = Ciphertext::<MlKem768>::from(kem_ct_bytes);
    let shared_mlkem = dk.decapsulate(&kem_ct_arr);

    let req_x25519_pk = MontgomeryPoint::mul_base_clamped(*x25519_sk).to_bytes();
    let req_ek_bytes = dk.encapsulation_key().to_bytes();
    let mut req_pub_bytes = [0u8; HYBRID_REQUESTER_PK_BYTES];
    req_pub_bytes[..X25519_PK_BYTES].copy_from_slice(&req_x25519_pk);
    req_pub_bytes[X25519_PK_BYTES..].copy_from_slice(req_ek_bytes.as_slice());

    let mut approver_pub_bytes = [0u8; HYBRID_APPROVER_PK_BYTES];
    approver_pub_bytes[..X25519_PK_BYTES].copy_from_slice(&epk_bytes);
    approver_pub_bytes[X25519_PK_BYTES..].copy_from_slice(&kem_ct_bytes);

    let mut combined_ss = Zeroizing::new([0u8; HYBRID_SHARED_SECRET_BYTES]);
    combined_ss[..32].copy_from_slice(&*shared_x25519);
    combined_ss[32..].copy_from_slice(shared_mlkem.as_slice());

    Ok((req_pub_bytes, approver_pub_bytes, combined_ss))
}

pub fn open_pairing_v2(
    seed: &[u8; REQUESTER_SEED_BYTES],
    pair_id: &str,
    short_code: &str,
    expected_approver_pub_b64u: &str,
    envelope_json: &str,
) -> Result<Zeroizing<Vec<u8>>, PairingCryptoError> {
    if pair_id.is_empty() || short_code.is_empty() {
        return Err(PairingCryptoError::InvalidInput(
            "pair_id and short_code must not be empty".into(),
        ));
    }
    let env: PairingEnvelopeV2 = serde_json::from_str(envelope_json)
        .map_err(|_| PairingCryptoError::Crypto("Malformed v2 pairing envelope.".into()))?;
    if env.v != PAIRING_ENVELOPE_V2 {
        return Err(PairingCryptoError::Crypto(format!(
            "Unsupported pairing envelope version {}.",
            env.v
        )));
    }
    if env.suite != PAIRING_SUITE_XWING_V1 {
        return Err(PairingCryptoError::Crypto(
            "Unsupported pairing cipher suite.".into(),
        ));
    }

    let epk_bytes = decode_b64u_exact::<X25519_PK_BYTES>(&env.epk, "epk")?;
    let kem_ct_bytes = decode_b64u_exact::<MLKEM768_CT_BYTES>(&env.kem_ct, "kem_ct")?;
    let iv_bytes = decode_b64u_exact::<PAIRING_IV_BYTES>(&env.iv, "iv")?;
    let ct_bytes = decode_b64u_vec(&env.ct, "ct")?;
    if ct_bytes.len() < 16 {
        return Err(PairingCryptoError::Crypto(
            "Truncated pairing ciphertext.".into(),
        ));
    }

    let (req_pub_bytes, approver_pub_bytes, combined_ss) =
        decapsulate_requester_key(seed, epk_bytes, kem_ct_bytes)?;
    let expected_approver_bytes = decode_b64u_exact::<HYBRID_APPROVER_PK_BYTES>(
        expected_approver_pub_b64u,
        "approver_public_key",
    )?;
    if !constant_time_eq_bytes(&approver_pub_bytes, &expected_approver_bytes) {
        return Err(PairingCryptoError::Crypto(
            "Approver pairing key mismatch on v2 envelope.".into(),
        ));
    }

    let aes_key =
        derive_pairing_aes_key_v2(&combined_ss, pair_id, &req_pub_bytes, &approver_pub_bytes)?;
    let req_b64u = URL_SAFE_NO_PAD.encode(req_pub_bytes);
    let app_b64u = URL_SAFE_NO_PAD.encode(approver_pub_bytes);
    let aad = pairing_aad_v2(pair_id, short_code, &req_b64u, &app_b64u);

    let cipher = Aes256Gcm::new_from_slice(&*aes_key)
        .map_err(|e| PairingCryptoError::Crypto(e.to_string()))?;
    let pt = cipher
        .decrypt(
            &Nonce::from(iv_bytes),
            Payload {
                msg: &ct_bytes,
                aad: &aad,
            },
        )
        .map_err(|_| PairingCryptoError::Crypto("Pairing envelope decryption failed.".into()))?;
    Ok(Zeroizing::new(pt))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-446 / UT-PAP-1215
    /// COUNTEREXAMPLE: A tampered ML-KEM ciphertext, mismatched `epk` / `approver_public_key`,
    /// wrong `pair_id` or `short_code` AAD, downgraded `v: 1` / unknown `suite` envelope,
    /// unknown JSON field, all-zero X25519 public key, or malformed ML-KEM encapsulation key
    /// decrypts or encapsulates instead of failing closed.
    #[test]
    fn ut_pap_1215_hybrid_xwing_pairing_v2_round_trip_and_tamper_rejection() {
        let mut req_seed = [0u8; REQUESTER_SEED_BYTES];
        for (i, byte) in req_seed.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(17).wrapping_add(3);
        }
        let mut app_seed = [0u8; ENCAPS_SEED_BYTES];
        for (i, byte) in app_seed.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(29).wrapping_add(11);
        }
        let iv = [7u8; PAIRING_IV_BYTES];

        let (req_pub, stored_seed) = generate_requester_keypair(req_seed).unwrap();
        let req_raw = URL_SAFE_NO_PAD.decode(&req_pub).unwrap();
        assert_eq!(req_raw.len(), HYBRID_REQUESTER_PK_BYTES);
        assert!(is_hybrid_requester_public_key_b64u(&req_pub));
        let mut fake_p256 = vec![0x04u8; 65];
        fake_p256[1] = 0x11;
        assert!(encapsulate_requester_key(&URL_SAFE_NO_PAD.encode(&fake_p256), app_seed).is_err());

        let encap = encapsulate_requester_key(&req_pub, app_seed).unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&encap.epk_b64u).unwrap().len(),
            X25519_PK_BYTES
        );
        assert_eq!(
            URL_SAFE_NO_PAD.decode(&encap.kem_ct_b64u).unwrap().len(),
            MLKEM768_CT_BYTES
        );
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(&encap.approver_public_key_b64u)
                .unwrap()
                .len(),
            HYBRID_APPROVER_PK_BYTES
        );

        let payload = br#"{"vaultMasterKeyB64":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=","providerKeys":{"openai":"sk-test-v2"}}"#;
        let envelope_json = seal_pairing_v2_with_encapsulation(
            &encap,
            "pair-xwing-1",
            "ABCD-EFGH",
            &req_pub,
            payload,
            iv,
        )
        .unwrap();

        let parsed: PairingEnvelopeV2 = serde_json::from_str(&envelope_json).unwrap();
        assert_eq!(parsed.v, PAIRING_ENVELOPE_V2);
        assert_eq!(parsed.suite, PAIRING_SUITE_XWING_V1);

        let opened = open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &envelope_json,
        )
        .unwrap();
        assert_eq!(&*opened, payload);

        // 1. Wrong AAD (`pair_id` / `short_code`) rejected
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-2",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &envelope_json,
        )
        .is_err());
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "WXYZ-2345",
            &encap.approver_public_key_b64u,
            &envelope_json,
        )
        .is_err());

        // 2. Tampered kem_ct fails closed (even if approver_public_key is recomputed or kept)
        let mut tampered_kem = parsed.clone();
        let mut ct_raw = URL_SAFE_NO_PAD.decode(&tampered_kem.kem_ct).unwrap();
        ct_raw[0] ^= 0x01;
        tampered_kem.kem_ct = URL_SAFE_NO_PAD.encode(&ct_raw);
        let tampered_kem_json = serde_json::to_string(&tampered_kem).unwrap();
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &tampered_kem_json,
        )
        .is_err());
        let mut recomputed_app = Vec::with_capacity(HYBRID_APPROVER_PK_BYTES);
        recomputed_app.extend_from_slice(&URL_SAFE_NO_PAD.decode(&tampered_kem.epk).unwrap());
        recomputed_app.extend_from_slice(&ct_raw);
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &URL_SAFE_NO_PAD.encode(recomputed_app),
            &tampered_kem_json,
        )
        .is_err());

        // 3. Tampered epk / mismatched approver_public_key rejected
        let mut wrong_app_bytes = URL_SAFE_NO_PAD
            .decode(&encap.approver_public_key_b64u)
            .unwrap();
        wrong_app_bytes[5] ^= 0xff;
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &URL_SAFE_NO_PAD.encode(wrong_app_bytes),
            &envelope_json,
        )
        .is_err());

        // 4. Version downgrade (`v: 1`), unknown version (`v: 3`), unknown suite, extra field rejected
        let mut downgraded = parsed.clone();
        downgraded.v = 1;
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &serde_json::to_string(&downgraded).unwrap(),
        )
        .is_err());

        let mut future_ver = parsed.clone();
        future_ver.v = 3;
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &serde_json::to_string(&future_ver).unwrap(),
        )
        .is_err());

        let mut bad_suite = parsed.clone();
        bad_suite.suite = "classical-p256-v1".into();
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &serde_json::to_string(&bad_suite).unwrap(),
        )
        .is_err());

        let mut extra_val = serde_json::to_value(&parsed).unwrap();
        extra_val["unexpected"] = serde_json::json!(true);
        assert!(open_pairing_v2(
            &stored_seed,
            "pair-xwing-1",
            "ABCD-EFGH",
            &encap.approver_public_key_b64u,
            &serde_json::to_string(&extra_val).unwrap(),
        )
        .is_err());

        // 5. All-zero small-order X25519 key and invalid ML-KEM-768 coefficients (>= q) fail closed
        let mut zero_x25519 = req_raw.clone();
        zero_x25519[..32].fill(0);
        assert!(
            encapsulate_requester_key(&URL_SAFE_NO_PAD.encode(&zero_x25519), app_seed).is_err()
        );

        let mut bad_mlkem = req_raw;
        bad_mlkem[32..].fill(0xff);
        assert!(encapsulate_requester_key(&URL_SAFE_NO_PAD.encode(&bad_mlkem), app_seed).is_err());
    }
}
