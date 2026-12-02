//! Chunks: split, name, encrypt and decrypt (DET-PAP-370, REQ-PAP-372).
//!
//! A chunk's id is the lowercase hex HMAC-SHA256 of its plaintext under the
//! chunk-name key, so the Store can deduplicate without learning whether two
//! Vaults (or the operator) hold the same content.

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::keys::{VaultKey, UNREADABLE};

pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;
const CHUNK_MAGIC: &[u8; 4] = b"PVC1";

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            write!(out, "{byte:02x}").expect("writing to a String cannot fail");
            out
        })
}

/// Lowercase hex HMAC-SHA256(chunk-name key, plaintext).
pub fn chunk_id(vault: &VaultKey, plaintext: &[u8]) -> String {
    let key = vault.chunk_name_key();
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key.expose())
        .expect("HMAC accepts any key length");
    mac.update(plaintext);
    hex(&mac.finalize().into_bytes())
}

/// Fixed pieces of at most 4 MiB; an empty file has no chunk.
pub fn split(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.chunks(CHUNK_SIZE)
}

/// `PVC1` ‖ 12-byte random nonce ‖ AES-256-GCM(chunk key, plaintext, AAD = chunk id).
pub fn encrypt(vault: &VaultKey, chunk_id: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    let key = vault.chunk_key(chunk_id);
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext,
                aad: chunk_id.as_bytes(),
            },
        )
        .map_err(|_| "cannot encrypt a chunk".to_string())?;
    let mut out = Vec::with_capacity(4 + 12 + sealed.len());
    out.extend_from_slice(CHUNK_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt and check that the plaintext matches its keyed name. Every failure
/// is the same single message.
pub fn decrypt(vault: &VaultKey, chunk_id: &str, object: &[u8]) -> Result<Vec<u8>, String> {
    if object.len() < 4 + 12 + 16 || &object[..4] != CHUNK_MAGIC {
        return Err(UNREADABLE.into());
    }
    let nonce: [u8; 12] = object[4..16].try_into().expect("12 bytes");
    let key = vault.chunk_key(chunk_id);
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let plaintext = cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &object[16..],
                aad: chunk_id.as_bytes(),
            },
        )
        .map_err(|_| UNREADABLE.to_string())?;
    if self::chunk_id(vault, &plaintext) != chunk_id {
        return Err(UNREADABLE.into());
    }
    Ok(plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> VaultKey {
        VaultKey::from_bytes(std::array::from_fn(|i| i as u8))
    }

    #[test]
    fn ut_pap_887_a_chunk_decrypts_and_every_tamper_fails_with_one_message() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-887
        // COUNTEREXAMPLE: a flipped byte, another chunk's id as AAD or another Vault's key still decrypts, or the error says which check failed.
        let vault = vault();
        let plaintext = b"<p>My document</p>".to_vec();
        let id = chunk_id(&vault, &plaintext);
        let object = encrypt(&vault, &id, &plaintext).unwrap();
        assert_eq!(&object[..4], b"PVC1");
        assert!(!object
            .windows(plaintext.len())
            .any(|w| w == plaintext.as_slice()));
        assert_eq!(decrypt(&vault, &id, &object).unwrap(), plaintext);
        // Two encryptions use different nonces.
        assert_ne!(
            encrypt(&vault, &id, &plaintext).unwrap()[4..16],
            object[4..16]
        );
        for index in [5, 20, object.len() - 1] {
            let mut tampered = object.clone();
            tampered[index] ^= 1;
            assert_eq!(
                decrypt(&vault, &id, &tampered),
                Err(UNREADABLE.into()),
                "byte {index}"
            );
        }
        let other_id = chunk_id(&vault, b"other");
        assert_eq!(decrypt(&vault, &other_id, &object), Err(UNREADABLE.into()));
        let other_vault = VaultKey::generate().unwrap();
        assert_eq!(decrypt(&other_vault, &id, &object), Err(UNREADABLE.into()));
        assert_eq!(decrypt(&vault, &id, b"PVC1short"), Err(UNREADABLE.into()));
        // Keyed names: the same content under another Vault has another name.
        assert_ne!(chunk_id(&other_vault, &plaintext), id);
        assert!(
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    #[test]
    fn ut_pap_887_files_split_into_pieces_of_at_most_four_mebibytes() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-887
        // COUNTEREXAMPLE: a 9 MiB file is not three chunks, or a piece exceeds 4 MiB.
        let data = vec![7u8; 9 * 1024 * 1024];
        let pieces: Vec<&[u8]> = split(&data).collect();
        assert_eq!(
            pieces.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![CHUNK_SIZE, CHUNK_SIZE, 1024 * 1024]
        );
        assert_eq!(split(&[]).count(), 0);
    }
}
