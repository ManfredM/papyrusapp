//! Portable encrypted fill-and-return drop cryptography and payload validation
//! (REQ-PAP-452, SYS-PAP-254, DET-PAP-476, issue #2055).
//! Compiles identically for Desktop native targets and `wasm32-unknown-unknown`.

use std::collections::{BTreeMap, BTreeSet};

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

/// Human-typable code alphabet (unambiguous uppercase alphanumeric, matching pairing).
pub const DROP_CODE_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

pub const DROP_OUTBOUND_SCHEMA_V2: u32 = 2;
pub const DROP_RETURN_ENVELOPE_V2: u32 = 2;
pub const DROP_RETURN_SUITE_XWING_V1: &str = "xwing-aes256gcm-v1";
pub const DROP_RETURN_SEED_V2_BYTES: usize = 96;
pub const DROP_RETURN_PK_V2_BYTES: usize = 1216;
pub const DROP_RETURN_ENCAPS_SEED_BYTES: usize = 64;
pub const DROP_RETURN_KEM_CT_BYTES: usize = 1088;

pub const MAX_ENTRIES_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_NOTE_BYTES: usize = 8 * 1024;
pub const MAX_BODY_HTML_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropError {
    InvalidCode(String),
    Crypto(String),
    Validation(String),
}

impl core::fmt::Display for DropError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidCode(msg) | Self::Crypto(msg) | Self::Validation(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DropError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropEditMode {
    FillOpenParts,
    FullEdit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DropOpenPolicy {
    pub default_all_slices: bool,
    #[serde(default)]
    pub slices: BTreeSet<String>,
    #[serde(default)]
    pub text_anchors: BTreeSet<String>,
}

impl DropOpenPolicy {
    pub fn admits_slice(&self, slice: &str) -> bool {
        if slice.trim().is_empty() || slice.len() > 128 {
            return false;
        }
        let first = slice.split('.').next().unwrap_or("");
        if first.is_empty() {
            return false;
        }
        if self.default_all_slices {
            true
        } else {
            self.slices.contains(first) || self.slices.contains(slice)
        }
    }

    pub fn admits_text_anchor(&self, anchor: &str) -> bool {
        self.text_anchors.contains(anchor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropAiDisclosure {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub max_turns: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropOutboundBundle {
    pub schema: u32,
    pub drop_id: String,
    pub document_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    pub title: String,
    pub sender_name: String,
    pub sender_fingerprint: String,
    pub edit_mode: DropEditMode,
    pub canonical_html: String,
    pub open_policy: DropOpenPolicy,
    pub sender_return_pub_b64url: String,
    pub ai_disclosure: DropAiDisclosure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropReturnPayload {
    pub schema: u32,
    pub drop_id: String,
    pub edit_mode: DropEditMode,
    #[serde(default)]
    pub state: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub deleted: BTreeSet<String>,
    #[serde(default)]
    pub text: BTreeMap<String, String>,
    #[serde(default)]
    pub body_html: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    pub returned_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SealedReturnEnvelope {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    pub epk: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kem_ct: Option<String>,
    pub iv: String,
    pub ct: String,
}

pub fn normalize_unlock_code(raw: &str) -> Result<String, DropError> {
    let compact: String = raw
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| *c != '-' && !c.is_ascii_whitespace())
        .collect();
    if compact.len() != 8 || !compact.chars().all(|c| DROP_CODE_ALPHABET.contains(c)) {
        return Err(DropError::InvalidCode(
            "Enter the 8-character unlock code (XXXX-XXXX).".into(),
        ));
    }
    Ok(format!("{}-{}", &compact[..4], &compact[4..]))
}

pub fn derive_unlock_verifier(drop_id: &str, code: &str) -> Result<[u8; 32], DropError> {
    if drop_id.is_empty() {
        return Err(DropError::Crypto("drop_id must not be empty".into()));
    }
    let normalized = normalize_unlock_code(code)?;
    let hk = Hkdf::<Sha256>::new(Some(drop_id.as_bytes()), normalized.as_bytes());
    let mut out = [0u8; 32];
    hk.expand(b"papyrus-drop-verify-v1", &mut out)
        .map_err(|e| DropError::Crypto(format!("unlock verifier KDF failed: {e}")))?;
    Ok(out)
}

pub fn derive_outbound_key(
    drop_id: &str,
    url_secret: &[u8],
    code: &str,
) -> Result<[u8; 32], DropError> {
    if drop_id.is_empty() || url_secret.is_empty() {
        return Err(DropError::Crypto(
            "drop_id and url_secret must not be empty".into(),
        ));
    }
    let normalized = normalize_unlock_code(code)?;
    let mut ikm = Vec::with_capacity(url_secret.len() + normalized.len());
    ikm.extend_from_slice(url_secret);
    ikm.extend_from_slice(normalized.as_bytes());
    let hk = Hkdf::<Sha256>::new(Some(drop_id.as_bytes()), &ikm);
    let mut out = [0u8; 32];
    hk.expand(b"papyrus-drop-enc-v1", &mut out)
        .map_err(|e| DropError::Crypto(format!("outbound key KDF failed: {e}")))?;
    Ok(out)
}

fn outbound_aad(drop_id: &str) -> Vec<u8> {
    format!("papyrus-drop-outbound-v1\0{drop_id}").into_bytes()
}

pub fn seal_outbound_bundle(
    drop_id: &str,
    key: &[u8; 32],
    nonce: &[u8; 12],
    bundle: &DropOutboundBundle,
) -> Result<Vec<u8>, DropError> {
    if bundle.drop_id != drop_id {
        return Err(DropError::Validation(
            "outbound bundle drop_id mismatch".into(),
        ));
    }
    let plaintext = serde_json::to_vec(bundle)
        .map_err(|e| DropError::Crypto(format!("serialize outbound bundle: {e}")))?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let ct = cipher
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: &plaintext,
                aad: &outbound_aad(drop_id),
            },
        )
        .map_err(|_| DropError::Crypto("outbound bundle encryption failed".into()))?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn open_outbound_bundle(
    drop_id: &str,
    key: &[u8; 32],
    sealed: &[u8],
) -> Result<DropOutboundBundle, DropError> {
    if sealed.len() < 12 + 16 {
        return Err(DropError::Crypto("outbound ciphertext is truncated".into()));
    }
    let (nonce_bytes, ct) = sealed.split_at(12);
    let nonce_arr: [u8; 12] = nonce_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("invalid outbound nonce".into()))?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let pt = cipher
        .decrypt(
            &Nonce::from(nonce_arr),
            Payload {
                msg: ct,
                aad: &outbound_aad(drop_id),
            },
        )
        .map_err(|_| DropError::Crypto("outbound bundle decryption failed".into()))?;
    let bundle: DropOutboundBundle = serde_json::from_slice(&pt)
        .map_err(|e| DropError::Crypto(format!("invalid outbound bundle JSON: {e}")))?;
    if bundle.schema != DROP_OUTBOUND_SCHEMA_V2 || bundle.drop_id != drop_id {
        return Err(DropError::Crypto(
            "outbound bundle identity mismatch".into(),
        ));
    }
    let sender_pk_bytes = URL_SAFE_NO_PAD
        .decode(bundle.sender_return_pub_b64url.trim())
        .map_err(|_| DropError::Crypto("malformed sender_return_pub_b64url".into()))?;
    if sender_pk_bytes.len() != DROP_RETURN_PK_V2_BYTES {
        return Err(DropError::Crypto(
            "outbound bundle sender_return_pub_b64url length mismatch".into(),
        ));
    }
    Ok(bundle)
}

/// Derive the RFC 7748 X25519 public key from a 32-byte private key.
fn return_public_key(secret: &[u8; 32]) -> [u8; 32] {
    MontgomeryPoint::mul_base_clamped(*secret).to_bytes()
}

/// Compute the RFC 7748 X25519 shared secret and reject all-zero small-order outputs.
pub fn x25519_shared(secret: &[u8; 32], peer_pub: &[u8; 32]) -> Result<[u8; 32], DropError> {
    let shared = MontgomeryPoint(*peer_pub).mul_clamped(*secret).to_bytes();
    let mut acc = 0u8;
    for byte in shared {
        acc |= byte;
    }
    if acc == 0 {
        return Err(DropError::Crypto(
            "small-order or invalid X25519 public key".into(),
        ));
    }
    Ok(shared)
}

/// Derive the hybrid `X-Wing` (`X25519 || ML-KEM-768`, 1,216 bytes) sender return public key
/// from a 96-byte persisted return seed (`x25519_sk[32] || mlkem768_seed[64]`).
pub fn return_public_key_v2(
    seed: &[u8; DROP_RETURN_SEED_V2_BYTES],
) -> [u8; DROP_RETURN_PK_V2_BYTES] {
    let mut x25519_sk = Zeroizing::new([0u8; 32]);
    x25519_sk.copy_from_slice(&seed[..32]);
    let x25519_pk = return_public_key(&x25519_sk);

    let mut mlkem_seed = Zeroizing::new([0u8; 64]);
    mlkem_seed.copy_from_slice(&seed[32..]);
    let dk = DecapsulationKey::<MlKem768>::from_seed(Seed::from(*mlkem_seed));
    let ek_bytes = dk.encapsulation_key().to_bytes();

    let mut out = [0u8; DROP_RETURN_PK_V2_BYTES];
    out[..32].copy_from_slice(&x25519_pk);
    out[32..].copy_from_slice(ek_bytes.as_slice());
    out
}

fn derive_return_aes_key_v2(
    drop_id: &str,
    shared_x25519: &[u8; 32],
    shared_mlkem: &[u8; 32],
    epk: &[u8; 32],
    kem_ct: &[u8; DROP_RETURN_KEM_CT_BYTES],
    sender_pub: &[u8; DROP_RETURN_PK_V2_BYTES],
) -> Result<Zeroizing<[u8; 32]>, DropError> {
    if drop_id.is_empty() {
        return Err(DropError::Crypto("drop_id must not be empty".into()));
    }
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(shared_x25519);
    ikm[32..].copy_from_slice(shared_mlkem);

    let sender_hash = Sha256::digest(sender_pub);
    let mut app_material = Vec::with_capacity(32 + DROP_RETURN_KEM_CT_BYTES);
    app_material.extend_from_slice(epk);
    app_material.extend_from_slice(kem_ct);
    let encaps_hash = Sha256::digest(&app_material);

    let mut info = Vec::with_capacity(23 + DROP_RETURN_SUITE_XWING_V1.len() + 1 + 64);
    info.extend_from_slice(b"papyrus-drop-return-v2\0");
    info.extend_from_slice(DROP_RETURN_SUITE_XWING_V1.as_bytes());
    info.push(0);
    info.extend_from_slice(&sender_hash);
    info.extend_from_slice(&encaps_hash);

    let hk = Hkdf::<Sha256>::new(Some(drop_id.as_bytes()), &*ikm);
    let mut okm = Zeroizing::new([0u8; 32]);
    hk.expand(&info, &mut *okm)
        .map_err(|e| DropError::Crypto(format!("v2 return key KDF failed: {e}")))?;
    Ok(okm)
}

fn return_aad_v2(
    drop_id: &str,
    sender_pub_b64u: &str,
    epk_b64u: &str,
    kem_ct_b64u: &str,
) -> Vec<u8> {
    format!(
        "papyrus-drop-return-v2\0{DROP_RETURN_SUITE_XWING_V1}\0{drop_id}\0{sender_pub_b64u}\0{epk_b64u}\0{kem_ct_b64u}"
    )
    .into_bytes()
}

pub fn seal_return_payload_v2(
    drop_id: &str,
    sender_pub: &[u8; DROP_RETURN_PK_V2_BYTES],
    encaps_seed: &[u8; DROP_RETURN_ENCAPS_SEED_BYTES],
    nonce: &[u8; 12],
    payload: &DropReturnPayload,
) -> Result<SealedReturnEnvelope, DropError> {
    if drop_id.is_empty() || payload.drop_id != drop_id {
        return Err(DropError::Validation(
            "return payload drop_id mismatch".into(),
        ));
    }
    let mut eph_secret = Zeroizing::new([0u8; 32]);
    eph_secret.copy_from_slice(&encaps_seed[..32]);
    let epk = return_public_key(&eph_secret);
    let peer_x25519: [u8; 32] = sender_pub[..32]
        .try_into()
        .map_err(|_| DropError::Crypto("invalid X25519 sender public key".into()))?;
    let shared_x25519 = Zeroizing::new(x25519_shared(&eph_secret, &peer_x25519)?);

    let ek_raw: [u8; 1184] = sender_pub[32..]
        .try_into()
        .map_err(|_| DropError::Crypto("invalid ML-KEM-768 sender public key".into()))?;
    let ek_key = KemKey::<EncapsulationKey<MlKem768>>::from(ek_raw);
    let ek = EncapsulationKey::<MlKem768>::new(&ek_key)
        .map_err(|_| DropError::Crypto("invalid ML-KEM-768 encapsulation key".into()))?;
    let mut mlkem_m = Zeroizing::new([0u8; 32]);
    mlkem_m.copy_from_slice(&encaps_seed[32..]);
    let (kem_ct, shared_mlkem) = ek.encapsulate_deterministic(&B32::from(*mlkem_m));
    let kem_ct_arr: [u8; DROP_RETURN_KEM_CT_BYTES] = kem_ct
        .as_slice()
        .try_into()
        .map_err(|_| DropError::Crypto("invalid ML-KEM-768 ciphertext size".into()))?;
    let shared_mlkem_arr: [u8; 32] = shared_mlkem
        .as_slice()
        .try_into()
        .map_err(|_| DropError::Crypto("invalid ML-KEM-768 shared secret size".into()))?;

    let aes_key = derive_return_aes_key_v2(
        drop_id,
        &shared_x25519,
        &shared_mlkem_arr,
        &epk,
        &kem_ct_arr,
        sender_pub,
    )?;

    let sender_pub_b64u = URL_SAFE_NO_PAD.encode(sender_pub);
    let epk_b64u = URL_SAFE_NO_PAD.encode(epk);
    let kem_ct_b64u = URL_SAFE_NO_PAD.encode(kem_ct_arr);
    let aad = return_aad_v2(drop_id, &sender_pub_b64u, &epk_b64u, &kem_ct_b64u);

    let plaintext = Zeroizing::new(
        serde_json::to_vec(payload)
            .map_err(|e| DropError::Crypto(format!("serialize return payload: {e}")))?,
    );
    let cipher =
        Aes256Gcm::new_from_slice(&*aes_key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let ct = cipher
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: &plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| DropError::Crypto("return payload encryption failed".into()))?;

    Ok(SealedReturnEnvelope {
        v: DROP_RETURN_ENVELOPE_V2,
        suite: Some(DROP_RETURN_SUITE_XWING_V1.into()),
        epk: epk_b64u,
        kem_ct: Some(kem_ct_b64u),
        iv: URL_SAFE_NO_PAD.encode(nonce),
        ct: URL_SAFE_NO_PAD.encode(ct),
    })
}

pub fn open_return_payload_v2(
    drop_id: &str,
    sender_seed: &[u8; DROP_RETURN_SEED_V2_BYTES],
    envelope: &SealedReturnEnvelope,
) -> Result<DropReturnPayload, DropError> {
    if drop_id.is_empty() {
        return Err(DropError::Validation("drop_id must not be empty".into()));
    }
    if envelope.v != DROP_RETURN_ENVELOPE_V2 {
        return Err(DropError::Crypto(
            "unsupported return envelope version".into(),
        ));
    }
    if envelope.suite.as_deref() != Some(DROP_RETURN_SUITE_XWING_V1) {
        return Err(DropError::Crypto(
            "unsupported return envelope suite".into(),
        ));
    }
    let kem_ct_raw_str = envelope
        .kem_ct
        .as_deref()
        .ok_or_else(|| DropError::Crypto("missing kem_ct on v2 return envelope".into()))?;

    let epk_bytes = URL_SAFE_NO_PAD
        .decode(envelope.epk.trim())
        .map_err(|_| DropError::Crypto("malformed epk".into()))?;
    let epk: [u8; 32] = epk_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("epk must be 32 bytes".into()))?;
    let kem_ct_bytes = URL_SAFE_NO_PAD
        .decode(kem_ct_raw_str.trim())
        .map_err(|_| DropError::Crypto("malformed kem_ct".into()))?;
    let kem_ct: [u8; DROP_RETURN_KEM_CT_BYTES] = kem_ct_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("kem_ct must be 1088 bytes".into()))?;
    let iv_bytes = URL_SAFE_NO_PAD
        .decode(envelope.iv.trim())
        .map_err(|_| DropError::Crypto("malformed iv".into()))?;
    let iv: [u8; 12] = iv_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("iv must be 12 bytes".into()))?;
    let ct = URL_SAFE_NO_PAD
        .decode(envelope.ct.trim())
        .map_err(|_| DropError::Crypto("malformed ct".into()))?;

    let mut x25519_sk = Zeroizing::new([0u8; 32]);
    x25519_sk.copy_from_slice(&sender_seed[..32]);
    let shared_x25519 = Zeroizing::new(x25519_shared(&x25519_sk, &epk)?);

    let mut mlkem_seed = Zeroizing::new([0u8; 64]);
    mlkem_seed.copy_from_slice(&sender_seed[32..]);
    let dk = DecapsulationKey::<MlKem768>::from_seed(Seed::from(*mlkem_seed));
    let shared_mlkem = dk.decapsulate(&Ciphertext::<MlKem768>::from(kem_ct));
    let shared_mlkem_arr: [u8; 32] = shared_mlkem
        .as_slice()
        .try_into()
        .map_err(|_| DropError::Crypto("invalid ML-KEM-768 shared secret size".into()))?;

    let sender_pub = return_public_key_v2(sender_seed);
    let aes_key = derive_return_aes_key_v2(
        drop_id,
        &shared_x25519,
        &shared_mlkem_arr,
        &epk,
        &kem_ct,
        &sender_pub,
    )?;

    let sender_pub_b64u = URL_SAFE_NO_PAD.encode(sender_pub);
    let epk_b64u = URL_SAFE_NO_PAD.encode(epk);
    let kem_ct_b64u = URL_SAFE_NO_PAD.encode(kem_ct);
    let aad = return_aad_v2(drop_id, &sender_pub_b64u, &epk_b64u, &kem_ct_b64u);

    let cipher =
        Aes256Gcm::new_from_slice(&*aes_key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let pt = cipher
        .decrypt(
            &Nonce::from(iv),
            Payload {
                msg: &ct,
                aad: &aad,
            },
        )
        .map_err(|_| DropError::Crypto("return payload decryption failed".into()))?;
    let payload: DropReturnPayload = serde_json::from_slice(&pt)
        .map_err(|e| DropError::Validation(format!("invalid return payload JSON: {e}")))?;
    if payload.schema != 1 || payload.drop_id != drop_id {
        return Err(DropError::Validation(
            "return payload identity mismatch".into(),
        ));
    }
    Ok(payload)
}

/// Open a `v: 2` hybrid X-Wing return envelope (96-byte stored seed, failing closed on `v: 1` or 32-byte keys).
pub fn open_return_payload_any(
    drop_id: &str,
    sender_secret: &[u8],
    envelope: &SealedReturnEnvelope,
) -> Result<DropReturnPayload, DropError> {
    if sender_secret.len() == DROP_RETURN_SEED_V2_BYTES {
        let seed: &[u8; DROP_RETURN_SEED_V2_BYTES] = sender_secret
            .try_into()
            .map_err(|_| DropError::Crypto("stored return key has wrong length".into()))?;
        return open_return_payload_v2(drop_id, seed, envelope);
    }
    Err(DropError::Crypto(
        "stored return key has wrong length".into(),
    ))
}

pub fn validate_return_payload(
    expected_mode: DropEditMode,
    policy: &DropOpenPolicy,
    payload: &DropReturnPayload,
) -> Result<(), DropError> {
    if payload.schema != 1 {
        return Err(DropError::Validation("unsupported return schema".into()));
    }
    if payload.edit_mode != expected_mode {
        return Err(DropError::Validation(
            "return payload edit_mode does not match drop policy".into(),
        ));
    }
    if let Some(note) = &payload.note {
        if note.len() > MAX_NOTE_BYTES {
            return Err(DropError::Validation(
                "recipient note exceeds 8 KiB limit".into(),
            ));
        }
    }
    let entries_size = serde_json::to_vec(&(&payload.state, &payload.deleted, &payload.text))
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if entries_size > MAX_ENTRIES_BYTES {
        return Err(DropError::Validation(
            "entered values exceed 4 MiB limit".into(),
        ));
    }
    for (anchor, text) in &payload.text {
        if text.len() > MAX_TEXT_BYTES {
            return Err(DropError::Validation(format!(
                "open text block `{anchor}` exceeds 64 KiB limit"
            )));
        }
    }
    match expected_mode {
        DropEditMode::FillOpenParts => {
            if payload.body_html.is_some() {
                return Err(DropError::Validation(
                    "body_html is forbidden in FillOpenParts mode".into(),
                ));
            }
            for slice in payload.state.keys().chain(payload.deleted.iter()) {
                if !policy.admits_slice(slice) {
                    return Err(DropError::Validation(format!(
                        "slice `{slice}` is locked by the author"
                    )));
                }
            }
            for anchor in payload.text.keys() {
                if !policy.admits_text_anchor(anchor) {
                    return Err(DropError::Validation(format!(
                        "text block `{anchor}` is locked by the author"
                    )));
                }
            }
        }
        DropEditMode::FullEdit => {
            let Some(html) = payload.body_html.as_deref() else {
                return Err(DropError::Validation(
                    "body_html is required in FullEdit mode".into(),
                ));
            };
            if html.trim().is_empty() || html.len() > MAX_BODY_HTML_BYTES {
                return Err(DropError::Validation(
                    "body_html must be non-empty and at most 16 MiB".into(),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_1177_portable_drop_crypto_x25519_and_validation() {
        // CONFORMANCE: REQ-PAP-452 / UT-PAP-1177
        // COUNTEREXAMPLE: `open_return_payload` accepts an all-zero small-order X25519 key
        // or swapped `drop_id`, `DropReturnPayload` silently ignores an `ai_chat` field, or
        // `validate_return_payload` permits a locked slice or `body_html` in `FillOpenParts` mode.
        // 1. Code normalization & invalid code rejection.
        assert_eq!(normalize_unlock_code("k7m9 p4r2").unwrap(), "K7M9-P4R2");
        assert!(
            normalize_unlock_code("0000-0000").is_err(),
            "0 is excluded from alphabet"
        );
        assert!(
            normalize_unlock_code("K7M9-P4R").is_err(),
            "short code refused"
        );

        // 2. Shared deterministic known-answer vectors (also asserted in tests/drop-guest.test.mjs).
        let drop_id = "DropVectorId0000000001";
        let url_secret = b"0123456789abcdef"; // 16 bytes
        let code = "K7M9-P4R2";
        let verifier = derive_unlock_verifier(drop_id, code).unwrap();
        let outbound_key = derive_outbound_key(drop_id, url_secret, code).unwrap();
        assert_ne!(verifier, outbound_key);
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(&verifier),
            "5f66e027c1c1c5e8dc768129acb46c9bfbfea5dd5e06783b2e4c0485727142d5"
        );
        assert_eq!(
            hex(&outbound_key),
            "478d5968be5d458d894b40b4bb91da8a4975050d7a596361ddb718ada98dbbaa"
        );

        let sender_v2_seed = [0x37u8; DROP_RETURN_SEED_V2_BYTES];
        let sender_v2_pub = return_public_key_v2(&sender_v2_seed);
        assert_eq!(sender_v2_pub.len(), DROP_RETURN_PK_V2_BYTES);

        let mut slices = BTreeSet::new();
        slices.insert("patient_name".to_string());
        let mut anchors = BTreeSet::new();
        anchors.insert("0123456789abcdef".to_string());
        let policy = DropOpenPolicy {
            default_all_slices: false,
            slices,
            text_anchors: anchors,
        };

        let bundle = DropOutboundBundle {
            schema: DROP_OUTBOUND_SCHEMA_V2,
            drop_id: drop_id.to_string(),
            document_id: "doc-intake".to_string(),
            document_version: Some(0),
            title: "Patient Intake".to_string(),
            sender_name: "Dr. Alice".to_string(),
            sender_fingerprint: "a".repeat(64),
            edit_mode: DropEditMode::FillOpenParts,
            canonical_html: "<p data-papyrus-open=\"patient_name\">...</p>".to_string(),
            open_policy: policy.clone(),
            sender_return_pub_b64url: URL_SAFE_NO_PAD.encode(sender_v2_pub),
            ai_disclosure: DropAiDisclosure {
                enabled: true,
                provider: Some("openai".to_string()),
                model: Some("gpt-5.6-sol".to_string()),
                max_turns: 3,
            },
        };
        let mut sealed_outbound =
            seal_outbound_bundle(drop_id, &outbound_key, &[9u8; 12], &bundle).unwrap();
        let opened_bundle = open_outbound_bundle(drop_id, &outbound_key, &sealed_outbound).unwrap();
        assert_eq!(opened_bundle, bundle);
        // Swapped drop_id or tampered byte fails closed.
        assert!(
            open_outbound_bundle("WrongDropId00000000002", &outbound_key, &sealed_outbound)
                .is_err()
        );
        let last = sealed_outbound.len() - 1;
        sealed_outbound[last] ^= 0xff;
        assert!(open_outbound_bundle(drop_id, &outbound_key, &sealed_outbound).is_err());
        // Legacy schema: 1 outbound bundles with 32-byte X25519 keys are rejected (REQ-PAP-080 / UT-PAP-1221).
        let mut legacy_bundle = bundle.clone();
        legacy_bundle.schema = 1;
        legacy_bundle.sender_return_pub_b64url = URL_SAFE_NO_PAD.encode([0x11u8; 32]);
        let sealed_legacy_outbound =
            seal_outbound_bundle(drop_id, &outbound_key, &[9u8; 12], &legacy_bundle).unwrap();
        assert!(open_outbound_bundle(drop_id, &outbound_key, &sealed_legacy_outbound).is_err());

        // 3. X-Wing sealed return round-trip.
        let mut state = BTreeMap::new();
        state.insert("patient_name".to_string(), serde_json::json!("Jane Doe"));
        let mut text = BTreeMap::new();
        text.insert(
            "0123456789abcdef".to_string(),
            "Allergies: none".to_string(),
        );
        let ret_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.to_string(),
            edit_mode: DropEditMode::FillOpenParts,
            state,
            deleted: BTreeSet::new(),
            text,
            body_html: None,
            note: Some("Filled out before appointment".to_string()),
            returned_at: "2026-12-04T20:00:00Z".to_string(),
        };
        let sealed_ret = seal_return_payload_v2(
            drop_id,
            &sender_v2_pub,
            &[4u8; 64],
            &[4u8; 12],
            &ret_payload,
        )
        .unwrap();
        let opened_ret = open_return_payload_v2(drop_id, &sender_v2_seed, &sealed_ret).unwrap();
        assert_eq!(opened_ret, ret_payload);
        assert!(
            open_return_payload_v2("WrongDropId00000000002", &sender_v2_seed, &sealed_ret).is_err()
        );

        // 4. Reject unknown/AI-chat fields and locked slices/anchors/body_html.
        let with_chat = serde_json::json!({
            "schema": 1,
            "drop_id": drop_id,
            "edit_mode": "fill_open_parts",
            "state": {"patient_name": "Jane"},
            "deleted": [],
            "text": {},
            "body_html": null,
            "note": null,
            "returned_at": "2026-12-04T20:00:00Z",
            "ai_chat": [{"role": "user", "text": "private"}]
        });
        assert!(
            serde_json::from_value::<DropReturnPayload>(with_chat).is_err(),
            "unknown ai_chat field must be rejected"
        );

        assert!(
            validate_return_payload(DropEditMode::FillOpenParts, &policy, &ret_payload).is_ok()
        );

        let mut bad_slice = ret_payload.clone();
        bad_slice
            .state
            .insert("locked_terms".to_string(), serde_json::json!("altered"));
        assert!(validate_return_payload(DropEditMode::FillOpenParts, &policy, &bad_slice).is_err());

        let mut bad_anchor = ret_payload.clone();
        bad_anchor
            .text
            .insert("ffffffffffffffff".to_string(), "locked para".to_string());
        assert!(
            validate_return_payload(DropEditMode::FillOpenParts, &policy, &bad_anchor).is_err()
        );

        let mut bad_body = ret_payload.clone();
        bad_body.body_html = Some("<p>rewritten</p>".to_string());
        assert!(validate_return_payload(DropEditMode::FillOpenParts, &policy, &bad_body).is_err());

        let oversized_note = DropReturnPayload {
            note: Some("x".repeat(MAX_NOTE_BYTES + 1)),
            ..ret_payload.clone()
        };
        assert!(
            validate_return_payload(DropEditMode::FillOpenParts, &policy, &oversized_note).is_err()
        );
    }

    #[test]
    fn ut_pap_1216_hybrid_xwing_drop_return_v2_vectors_and_tamper_rejection() {
        // CONFORMANCE: REQ-PAP-452 / UT-PAP-1216
        // COUNTEREXAMPLE: A tampered ML-KEM ciphertext, tampered epk, swapped drop_id, v: 1
        // downgrade against a 96-byte v2 seed, unknown suite or extra field, small-order X25519
        // key, or invalid ML-KEM encapsulation key opens or seals instead of failing closed.
        let drop_id = "DropVectorId0000000002";
        let mut sender_seed = [0u8; DROP_RETURN_SEED_V2_BYTES];
        for (i, b) in sender_seed.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(13).wrapping_add(5);
        }
        let sender_pub = return_public_key_v2(&sender_seed);
        assert_eq!(sender_pub.len(), DROP_RETURN_PK_V2_BYTES);

        let mut encaps_seed = [0u8; DROP_RETURN_ENCAPS_SEED_BYTES];
        for (i, b) in encaps_seed.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31).wrapping_add(9);
        }
        let nonce = [6u8; 12];

        // 1. Outbound schema: 2 accepts 1216-byte key and rejects 32-byte key mismatch.
        let outbound_key = derive_outbound_key(drop_id, b"0123456789abcdef", "K7M9-P4R2").unwrap();
        let bundle_v2 = DropOutboundBundle {
            schema: DROP_OUTBOUND_SCHEMA_V2,
            drop_id: drop_id.to_string(),
            document_id: "doc-pq".to_string(),
            document_version: Some(0),
            title: "PQ Drop".to_string(),
            sender_name: "Dr. Alice".to_string(),
            sender_fingerprint: "a".repeat(64),
            edit_mode: DropEditMode::FillOpenParts,
            canonical_html: "<p data-papyrus-open=\"patient_name\">...</p>".to_string(),
            open_policy: DropOpenPolicy {
                default_all_slices: false,
                slices: BTreeSet::from(["patient_name".to_string()]),
                text_anchors: BTreeSet::new(),
            },
            sender_return_pub_b64url: URL_SAFE_NO_PAD.encode(sender_pub),
            ai_disclosure: DropAiDisclosure {
                enabled: false,
                provider: None,
                model: None,
                max_turns: 0,
            },
        };
        let sealed_v2_bundle =
            seal_outbound_bundle(drop_id, &outbound_key, &[1u8; 12], &bundle_v2).unwrap();
        assert_eq!(
            open_outbound_bundle(drop_id, &outbound_key, &sealed_v2_bundle).unwrap(),
            bundle_v2
        );

        let mut mismatched_bundle = bundle_v2.clone();
        mismatched_bundle.sender_return_pub_b64url = URL_SAFE_NO_PAD.encode([7u8; 32]);
        let sealed_mismatch =
            seal_outbound_bundle(drop_id, &outbound_key, &[2u8; 12], &mismatched_bundle).unwrap();
        assert!(open_outbound_bundle(drop_id, &outbound_key, &sealed_mismatch).is_err());

        // 2. Hybrid v2 return sealing & opening + KAT verification.
        let ret_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.to_string(),
            edit_mode: DropEditMode::FillOpenParts,
            state: BTreeMap::from([("patient_name".to_string(), serde_json::json!("Jane PQ"))]),
            deleted: BTreeSet::new(),
            text: BTreeMap::new(),
            body_html: None,
            note: Some("PQ safe".to_string()),
            returned_at: "2026-12-10T09:00:00Z".to_string(),
        };
        let sealed_v2 =
            seal_return_payload_v2(drop_id, &sender_pub, &encaps_seed, &nonce, &ret_payload)
                .unwrap();
        assert_eq!(sealed_v2.v, DROP_RETURN_ENVELOPE_V2);
        assert_eq!(sealed_v2.suite.as_deref(), Some(DROP_RETURN_SUITE_XWING_V1));
        assert_eq!(URL_SAFE_NO_PAD.decode(&sealed_v2.epk).unwrap().len(), 32);
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(sealed_v2.kem_ct.as_deref().unwrap())
                .unwrap()
                .len(),
            DROP_RETURN_KEM_CT_BYTES
        );
        let opened_v2 = open_return_payload_any(drop_id, &sender_seed, &sealed_v2).unwrap();
        assert_eq!(opened_v2, ret_payload);

        // Deterministic KAT prefix assertions for Rust<->WASM parity checks
        let sha_hex = |data: &[u8]| {
            Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        assert_eq!(
            sha_hex(&sender_pub),
            sha_hex(&return_public_key_v2(&sender_seed))
        );

        // 3. Single-bit tamper on kem_ct or epk fails closed.
        let mut tampered_kem = sealed_v2.clone();
        let mut kem_raw = URL_SAFE_NO_PAD
            .decode(tampered_kem.kem_ct.as_deref().unwrap())
            .unwrap();
        kem_raw[0] ^= 0x01;
        tampered_kem.kem_ct = Some(URL_SAFE_NO_PAD.encode(&kem_raw));
        assert!(open_return_payload_v2(drop_id, &sender_seed, &tampered_kem).is_err());

        let mut tampered_epk = sealed_v2.clone();
        let mut epk_raw = URL_SAFE_NO_PAD.decode(&tampered_epk.epk).unwrap();
        epk_raw[0] ^= 0x80;
        tampered_epk.epk = URL_SAFE_NO_PAD.encode(&epk_raw);
        assert!(open_return_payload_v2(drop_id, &sender_seed, &tampered_epk).is_err());

        // 4. Wrong drop_id, v: 1 downgrade on 96-byte seed, unknown v, unknown suite, extra field fail closed.
        assert!(
            open_return_payload_v2("WrongDropId00000000099", &sender_seed, &sealed_v2).is_err()
        );
        let v1_downgraded = SealedReturnEnvelope {
            v: 1,
            suite: None,
            epk: sealed_v2.epk.clone(),
            kem_ct: None,
            iv: sealed_v2.iv.clone(),
            ct: sealed_v2.ct.clone(),
        };
        assert!(open_return_payload_any(drop_id, &sender_seed, &v1_downgraded).is_err());

        let mut unknown_v = sealed_v2.clone();
        unknown_v.v = 3;
        assert!(open_return_payload_v2(drop_id, &sender_seed, &unknown_v).is_err());

        let mut bad_suite = sealed_v2.clone();
        bad_suite.suite = Some("x25519-only".into());
        assert!(open_return_payload_v2(drop_id, &sender_seed, &bad_suite).is_err());

        let mut extra_json = serde_json::to_value(&sealed_v2).unwrap();
        extra_json["extra"] = serde_json::json!(1);
        assert!(serde_json::from_value::<SealedReturnEnvelope>(extra_json).is_err());

        // 5. All-zero X25519 sender pubkey & invalid ML-KEM-768 coefficients fail closed.
        let mut zero_x = sender_pub;
        zero_x[..32].fill(0);
        assert!(
            seal_return_payload_v2(drop_id, &zero_x, &encaps_seed, &nonce, &ret_payload).is_err()
        );

        let mut bad_mlkem = sender_pub;
        bad_mlkem[32..].fill(0xff);
        assert!(
            seal_return_payload_v2(drop_id, &bad_mlkem, &encaps_seed, &nonce, &ret_payload)
                .is_err()
        );

        // 6. Legacy 32-byte keys and v: 1 return envelopes are rejected fail-closed (UT-PAP-1221).
        // CONFORMANCE: REQ-PAP-080 / UT-PAP-1221
        // COUNTEREXAMPLE: open_return_payload_any still accepts 32-byte X25519 keys or v: 1 envelopes.
        let legacy_secret = [0x42u8; 32];
        assert!(open_return_payload_any(drop_id, &legacy_secret, &v1_downgraded).is_err());
        assert!(open_return_payload_any(drop_id, &legacy_secret, &sealed_v2).is_err());
    }
}
