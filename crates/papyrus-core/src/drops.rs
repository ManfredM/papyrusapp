//! Portable encrypted fill-and-return drop cryptography and payload validation
//! (REQ-PAP-452, SYS-PAP-254, DET-PAP-476, issue #2055).
//! Compiles identically for Desktop native targets and `wasm32-unknown-unknown`.

use std::collections::{BTreeMap, BTreeSet};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// Human-typable code alphabet (unambiguous uppercase alphanumeric, matching pairing).
pub const DROP_CODE_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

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
pub struct SealedReturnEnvelope {
    pub v: u32,
    pub epk: String,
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
    if bundle.schema != 1 || bundle.drop_id != drop_id {
        return Err(DropError::Crypto(
            "outbound bundle identity mismatch".into(),
        ));
    }
    Ok(bundle)
}

/// Derive the RFC 7748 X25519 public key from a 32-byte private key.
pub fn return_public_key(secret: &[u8; 32]) -> [u8; 32] {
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

fn derive_return_aes_key(
    drop_id: &str,
    shared: &[u8; 32],
    epk: &[u8; 32],
    sender_pub: &[u8; 32],
) -> Result<[u8; 32], DropError> {
    let mut ikm = [0u8; 96];
    ikm[..32].copy_from_slice(shared);
    ikm[32..64].copy_from_slice(epk);
    ikm[64..96].copy_from_slice(sender_pub);
    let hk = Hkdf::<Sha256>::new(Some(drop_id.as_bytes()), &ikm);
    let mut out = [0u8; 32];
    hk.expand(b"papyrus-drop-return-v1", &mut out)
        .map_err(|e| DropError::Crypto(format!("return key KDF failed: {e}")))?;
    Ok(out)
}

fn return_aad(drop_id: &str) -> Vec<u8> {
    format!("papyrus-drop-return-v1\0{drop_id}").into_bytes()
}

pub fn seal_return_payload(
    drop_id: &str,
    sender_pub: &[u8; 32],
    eph_secret: &[u8; 32],
    nonce: &[u8; 12],
    payload: &DropReturnPayload,
) -> Result<SealedReturnEnvelope, DropError> {
    if payload.drop_id != drop_id {
        return Err(DropError::Validation(
            "return payload drop_id mismatch".into(),
        ));
    }
    let epk = return_public_key(eph_secret);
    let shared = x25519_shared(eph_secret, sender_pub)?;
    let aes_key = derive_return_aes_key(drop_id, &shared, &epk, sender_pub)?;
    let plaintext = serde_json::to_vec(payload)
        .map_err(|e| DropError::Crypto(format!("serialize return payload: {e}")))?;
    let cipher =
        Aes256Gcm::new_from_slice(&aes_key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let ct = cipher
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: &plaintext,
                aad: &return_aad(drop_id),
            },
        )
        .map_err(|_| DropError::Crypto("return payload encryption failed".into()))?;
    Ok(SealedReturnEnvelope {
        v: 1,
        epk: URL_SAFE_NO_PAD.encode(epk),
        iv: URL_SAFE_NO_PAD.encode(nonce),
        ct: URL_SAFE_NO_PAD.encode(ct),
    })
}

pub fn open_return_payload(
    drop_id: &str,
    sender_secret: &[u8; 32],
    envelope: &SealedReturnEnvelope,
) -> Result<DropReturnPayload, DropError> {
    if envelope.v != 1 {
        return Err(DropError::Crypto(
            "unsupported return envelope version".into(),
        ));
    }
    let epk_bytes = URL_SAFE_NO_PAD
        .decode(&envelope.epk)
        .map_err(|_| DropError::Crypto("malformed epk".into()))?;
    let epk: [u8; 32] = epk_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("epk must be 32 bytes".into()))?;
    let iv_bytes = URL_SAFE_NO_PAD
        .decode(&envelope.iv)
        .map_err(|_| DropError::Crypto("malformed iv".into()))?;
    let iv: [u8; 12] = iv_bytes
        .try_into()
        .map_err(|_| DropError::Crypto("iv must be 12 bytes".into()))?;
    let ct = URL_SAFE_NO_PAD
        .decode(&envelope.ct)
        .map_err(|_| DropError::Crypto("malformed ct".into()))?;

    let sender_pub = return_public_key(sender_secret);
    let shared = x25519_shared(sender_secret, &epk)?;
    let aes_key = derive_return_aes_key(drop_id, &shared, &epk, &sender_pub)?;
    let cipher =
        Aes256Gcm::new_from_slice(&aes_key).map_err(|e| DropError::Crypto(e.to_string()))?;
    let pt = cipher
        .decrypt(
            &Nonce::from(iv),
            Payload {
                msg: &ct,
                aad: &return_aad(drop_id),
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

        let sender_secret = [
            0x77, 0x07, 0x6d, 0x0a, 0x73, 0x18, 0xa5, 0x7d, 0x3c, 0x16, 0xc1, 0x72, 0x51, 0xb2,
            0x66, 0x45, 0xdf, 0x4c, 0x2f, 0x87, 0xeb, 0xc0, 0x99, 0x2a, 0xb1, 0x77, 0xfb, 0xa5,
            0x1d, 0xb9, 0x2c, 0x2a,
        ];
        // RFC 7748 section 6.1 Alice public key for scalar above:
        let sender_pub = return_public_key(&sender_secret);
        assert_eq!(
            URL_SAFE_NO_PAD.encode(sender_pub),
            "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo"
        );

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
            schema: 1,
            drop_id: drop_id.to_string(),
            document_id: "doc-intake".to_string(),
            document_version: Some(0),
            title: "Patient Intake".to_string(),
            sender_name: "Dr. Alice".to_string(),
            sender_fingerprint: "a".repeat(64),
            edit_mode: DropEditMode::FillOpenParts,
            canonical_html: "<p data-papyrus-open=\"patient_name\">...</p>".to_string(),
            open_policy: policy.clone(),
            sender_return_pub_b64url: URL_SAFE_NO_PAD.encode(sender_pub),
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

        // 3. X25519 small-order all-zero rejection and sealed return round-trip.
        assert!(x25519_shared(&sender_secret, &[0u8; 32]).is_err());
        let eph_secret = [
            0x5d, 0xab, 0x08, 0x7e, 0x62, 0x4a, 0x8a, 0x4b, 0x79, 0xe1, 0x7f, 0x8b, 0x83, 0x80,
            0x0e, 0xe6, 0x6f, 0x3b, 0xb1, 0x29, 0x26, 0x18, 0xb6, 0xfd, 0x1c, 0x2f, 0x8b, 0x27,
            0xff, 0x88, 0xe0, 0xeb,
        ];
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
        let sealed_ret =
            seal_return_payload(drop_id, &sender_pub, &eph_secret, &[4u8; 12], &ret_payload)
                .unwrap();
        let opened_ret = open_return_payload(drop_id, &sender_secret, &sealed_ret).unwrap();
        assert_eq!(opened_ret, ret_payload);
        assert!(
            open_return_payload("WrongDropId00000000002", &sender_secret, &sealed_ret).is_err()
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
}
