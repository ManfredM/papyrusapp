//! Portable Vault cryptographic chunk primitives and syncability gate
//! (REQ-PAP-442, DET-PAP-460).

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use papyrus_proof::{
    ml_dsa_65_signing_key_from_seed, ml_dsa_65_verifying_key_bytes_for, sign_ml_dsa_65_with_key,
    ML_DSA_65_PK_BYTES,
};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::capabilities::vault_excluded_setting;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultChunkKeys {
    pub enc_key: [u8; 32],
    pub name_key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultCryptoError {
    KeyDerivation(String),
    EncryptionFailed,
    DecryptionFailed,
}

impl core::fmt::Display for VaultCryptoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::KeyDerivation(msg) => write!(f, "vault key derivation failed: {msg}"),
            Self::EncryptionFailed => write!(f, "vault chunk encryption failed"),
            Self::DecryptionFailed => write!(f, "vault chunk decryption failed"),
        }
    }
}

impl std::error::Error for VaultCryptoError {}

pub fn derive_chunk_keys(
    master_key: &[u8; 32],
    salt: &[u8],
) -> Result<VaultChunkKeys, VaultCryptoError> {
    let hk = Hkdf::<Sha256>::new(Some(salt), master_key);
    let mut enc_key = [0u8; 32];
    let mut name_key = [0u8; 32];
    hk.expand(b"papyrus-vault-chunk-enc-v1", &mut enc_key)
        .map_err(|e| VaultCryptoError::KeyDerivation(e.to_string()))?;
    hk.expand(b"papyrus-vault-chunk-name-v1", &mut name_key)
        .map_err(|e| VaultCryptoError::KeyDerivation(e.to_string()))?;
    Ok(VaultChunkKeys { enc_key, name_key })
}

pub fn chunk_name(name_key: &[u8; 32], relative_path: &str) -> String {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(name_key)
        .expect("HMAC-SHA256 accepts 32-byte keys");
    mac.update(relative_path.as_bytes());
    let tag = mac.finalize().into_bytes();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(tag.len() * 2);
    for b in tag {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn seal_chunk(
    enc_key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    let cipher = Aes256Gcm::new_from_slice(enc_key)
        .map_err(|e| VaultCryptoError::KeyDerivation(e.to_string()))?;
    cipher
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| VaultCryptoError::EncryptionFailed)
}

pub fn open_chunk(
    enc_key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, VaultCryptoError> {
    let cipher = Aes256Gcm::new_from_slice(enc_key)
        .map_err(|e| VaultCryptoError::KeyDerivation(e.to_string()))?;
    cipher
        .decrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| VaultCryptoError::DecryptionFailed)
}

/// Returns `true` when `relative_path` belongs to Vault-synced portable or
/// capability-gated library state (`false` for device-local files).
pub fn is_vault_syncable(relative_path: &str) -> bool {
    !vault_excluded_setting(relative_path)
}

/// Hybrid Vault recovery signature suite (`REQ-PAP-080`, issue #2220).
pub const VAULT_RECOVERY_ALG_V2: &str = "ed25519+ml-dsa-65";
/// Combined hybrid Vault recovery access key length (`Ed25519 32B || ML-DSA-65 1952B`).
pub const VAULT_RECOVERY_V2_PK_BYTES: usize = 32 + ML_DSA_65_PK_BYTES;
/// `ML-DSA-65` context for Vault recovery restore proofs.
pub const VAULT_RESTORE_V2_CTX: &[u8] = b"papyrus-vault-restore-v2";
/// `ML-DSA-65` context for Web/Desktop recovery-device unlock proofs.
pub const VAULT_RECOVERY_DEVICE_V2_CTX: &[u8] = b"papyrus-vault-recovery-device-v2";

fn derive_recovery_ed25519_signing_key(recovery_secret: &[u8; 32]) -> SigningKey {
    let mut seed = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, recovery_secret)
        .expand(b"papyrus-vault-v1 access", seed.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    SigningKey::from_bytes(&seed)
}

fn derive_recovery_ml_dsa_65_seed(recovery_secret: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let mut seed = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(b"papyrus-vault-v2"), recovery_secret)
        .expand(b"papyrus-vault-v2 access", seed.as_mut())
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    seed
}

/// Earmarked for future removal (#2261): legacy `v1` 32-byte Ed25519 access public key (base64url unpadded).
pub fn derive_recovery_access_public_key_v1(recovery_secret: &[u8; 32]) -> String {
    let ed_sk = derive_recovery_ed25519_signing_key(recovery_secret);
    URL_SAFE_NO_PAD.encode(ed_sk.verifying_key().as_bytes())
}

/// Hybrid `v2` `1,984`-byte (`ed25519_pk_32 || ml_dsa_65_pk_1952`) access public key (base64url unpadded).
pub fn derive_recovery_access_public_key_v2(recovery_secret: &[u8; 32]) -> String {
    let ed_sk = derive_recovery_ed25519_signing_key(recovery_secret);
    let pq_seed = derive_recovery_ml_dsa_65_seed(recovery_secret);
    let pq_sk = ml_dsa_65_signing_key_from_seed(&pq_seed);
    let pq_pk = ml_dsa_65_verifying_key_bytes_for(&pq_sk);
    let mut combined = Vec::with_capacity(VAULT_RECOVERY_V2_PK_BYTES);
    combined.extend_from_slice(ed_sk.verifying_key().as_bytes());
    combined.extend_from_slice(&pq_pk);
    URL_SAFE_NO_PAD.encode(&combined)
}

/// Earmarked for future removal (#2261): legacy `v1` Ed25519 restore proof signature (`papyrus-vault-restore-v1\n<account>\n<nonce>`).
pub fn sign_vault_restore_v1(recovery_secret: &[u8; 32], account_id: &str, nonce: &str) -> String {
    let message = format!("papyrus-vault-restore-v1\n{account_id}\n{nonce}");
    let ed_sk = derive_recovery_ed25519_signing_key(recovery_secret);
    URL_SAFE_NO_PAD.encode(ed_sk.sign(message.as_bytes()).to_bytes())
}

/// Hybrid `v2` `(ed25519_signature_b64url, ml_dsa_65_signature_b64url)` for `POST /restore/complete`.
pub fn sign_vault_restore_v2(
    recovery_secret: &[u8; 32],
    account_id: &str,
    nonce: &str,
) -> Result<(String, String), VaultCryptoError> {
    let message = format!("papyrus-vault-restore-v2\n{account_id}\n{nonce}");
    let ed_sk = derive_recovery_ed25519_signing_key(recovery_secret);
    let pq_seed = derive_recovery_ml_dsa_65_seed(recovery_secret);
    let pq_sk = ml_dsa_65_signing_key_from_seed(&pq_seed);
    let ed_sig = ed_sk.sign(message.as_bytes()).to_bytes();
    let pq_sig = sign_ml_dsa_65_with_key(&pq_sk, message.as_bytes(), VAULT_RESTORE_V2_CTX)
        .map_err(|_| VaultCryptoError::EncryptionFailed)?;
    Ok((
        URL_SAFE_NO_PAD.encode(ed_sig),
        URL_SAFE_NO_PAD.encode(pq_sig),
    ))
}

/// Hybrid `v2` `(ed25519_signature_b64url, ml_dsa_65_signature_b64url)` for `POST /recovery/verify-device`.
pub fn sign_recovery_device_v2(
    recovery_secret: &[u8; 32],
    origin: &str,
    account_id: &str,
    nonce: &str,
) -> Result<(String, String), VaultCryptoError> {
    let message = format!("papyrus-vault-recovery-device-v2\n{origin}\n{account_id}\n{nonce}");
    let ed_sk = derive_recovery_ed25519_signing_key(recovery_secret);
    let pq_seed = derive_recovery_ml_dsa_65_seed(recovery_secret);
    let pq_sk = ml_dsa_65_signing_key_from_seed(&pq_seed);
    let ed_sig = ed_sk.sign(message.as_bytes()).to_bytes();
    let pq_sig = sign_ml_dsa_65_with_key(&pq_sk, message.as_bytes(), VAULT_RECOVERY_DEVICE_V2_CTX)
        .map_err(|_| VaultCryptoError::EncryptionFailed)?;
    Ok((
        URL_SAFE_NO_PAD.encode(ed_sig),
        URL_SAFE_NO_PAD.encode(pq_sig),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use papyrus_proof::{verify_pq_payload, ProofSuite, ML_DSA_65_SIG_BYTES};

    /// CONFORMANCE: REQ-PAP-080 / UT-PAP-1218
    /// COUNTEREXAMPLE: Hybrid `v2` Vault access key derivation returns 32 bytes instead
    /// of 1,984 bytes, or restore/recovery-device signatures fail verification or accept
    /// swapped domains.
    #[test]
    fn ut_pap_1218_vault_recovery_v2_hybrid_key_and_signatures() {
        let secret = [0x5a_u8; 32];
        let v1_pk = derive_recovery_access_public_key_v1(&secret);
        let v2_pk = derive_recovery_access_public_key_v2(&secret);
        let v1_raw = URL_SAFE_NO_PAD.decode(&v1_pk).unwrap();
        let v2_raw = URL_SAFE_NO_PAD.decode(&v2_pk).unwrap();
        assert_eq!(v1_raw.len(), 32);
        assert_eq!(v2_raw.len(), 1984);
        assert_eq!(&v2_raw[..32], &v1_raw[..]);

        let ed_pk = VerifyingKey::from_bytes(&v2_raw[..32].try_into().unwrap()).unwrap();
        let pq_pk = &v2_raw[32..];

        let (r_ed_b64, r_pq_b64) = sign_vault_restore_v2(&secret, "acct-1", "nonce-1").unwrap();
        let r_ed = URL_SAFE_NO_PAD.decode(&r_ed_b64).unwrap();
        let r_pq = URL_SAFE_NO_PAD.decode(&r_pq_b64).unwrap();
        assert_eq!(r_pq.len(), ML_DSA_65_SIG_BYTES);
        let r_msg = b"papyrus-vault-restore-v2\nacct-1\nnonce-1";
        ed_pk
            .verify(r_msg, &Signature::from_bytes(&r_ed.try_into().unwrap()))
            .unwrap();
        assert!(verify_pq_payload(
            ProofSuite::HybridMlDsa65,
            pq_pk,
            r_msg,
            VAULT_RESTORE_V2_CTX,
            &r_pq
        ));
        assert!(!verify_pq_payload(
            ProofSuite::HybridMlDsa65,
            pq_pk,
            r_msg,
            VAULT_RECOVERY_DEVICE_V2_CTX,
            &r_pq
        ));

        let (d_ed_b64, d_pq_b64) =
            sign_recovery_device_v2(&secret, "https://store.example", "acct-1", "nonce-2").unwrap();
        let d_ed = URL_SAFE_NO_PAD.decode(&d_ed_b64).unwrap();
        let d_pq = URL_SAFE_NO_PAD.decode(&d_pq_b64).unwrap();
        let d_msg = b"papyrus-vault-recovery-device-v2\nhttps://store.example\nacct-1\nnonce-2";
        ed_pk
            .verify(d_msg, &Signature::from_bytes(&d_ed.try_into().unwrap()))
            .unwrap();
        assert!(verify_pq_payload(
            ProofSuite::HybridMlDsa65,
            pq_pk,
            d_msg,
            VAULT_RECOVERY_DEVICE_V2_CTX,
            &d_pq
        ));
    }
}
