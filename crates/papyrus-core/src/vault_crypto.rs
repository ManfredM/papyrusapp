//! Portable Vault cryptographic chunk primitives and syncability gate
//! (REQ-PAP-442, DET-PAP-460).

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;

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
