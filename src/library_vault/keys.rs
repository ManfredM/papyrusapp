//! Vault keys, the one-time recovery code and the wrapped vault key
//! (DET-PAP-370, DD-175, REQ-PAP-371).
//!
//! The vault key names and encrypts everything the Store holds; the recovery
//! secret wraps the vault key for the Store and derives the access key a new
//! computer proves to read the Vault. Neither ever leaves this computer
//! unencrypted, and neither has a `Debug` or serializer that shows its bytes.

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signer, SigningKey};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const MISTYPED: &str = "the recovery code is mistyped";
pub const UNREADABLE: &str = "this backup could not be read safely";

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_PREFIX: &str = "PV1";
const WRAPPED_FORMAT: &str = "papyrus-vault-key-v1";

/// HKDF-SHA256 with an empty salt, 32 bytes of output.
pub(crate) fn derive(input: &[u8], info: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(None, input)
        .expand(info.as_bytes(), &mut out)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    out
}

fn random32() -> Result<[u8; 32], String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    Ok(bytes)
}

/// A 256-bit secret key. Zeroized on drop; never printed.
#[derive(Clone, Zeroize, ZeroizeOnDrop, PartialEq, Eq)]
pub struct Secret32([u8; 32]);

impl Secret32 {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl std::fmt::Debug for Secret32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret32(redacted)")
    }
}

/// The random vault key kept in this computer's secret store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultKey(Secret32);

/// The random recovery secret shown once as the recovery code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoverySecret(Secret32);

impl VaultKey {
    pub fn generate() -> Result<Self, String> {
        Ok(Self(Secret32(random32()?)))
    }
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Secret32(bytes))
    }
    pub(crate) fn expose(&self) -> &[u8; 32] {
        self.0.expose()
    }
    pub(crate) fn chunk_name_key(&self) -> Secret32 {
        Secret32(derive(self.expose(), "papyrus-vault-v1 chunk-name"))
    }
    pub(crate) fn content_key(&self) -> Secret32 {
        Secret32(derive(self.expose(), "papyrus-vault-v1 content"))
    }
    pub(crate) fn manifest_key(&self) -> Secret32 {
        Secret32(derive(self.expose(), "papyrus-vault-v1 manifest"))
    }
    /// The per-chunk key: HKDF(content key, `papyrus-vault-v1 chunk <id>`).
    pub(crate) fn chunk_key(&self, chunk_id: &str) -> Secret32 {
        let content = self.content_key();
        Secret32(derive(
            content.expose(),
            &format!("papyrus-vault-v1 chunk {chunk_id}"),
        ))
    }
    /// The vault key as base64url, for the secret store only.
    pub fn to_secret_string(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.expose())
    }
    pub fn from_secret_string(text: &str) -> Result<Self, String> {
        let bytes = URL_SAFE_NO_PAD
            .decode(text.trim())
            .map_err(|_| "the stored vault key is damaged".to_string())?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "the stored vault key is damaged".to_string())?;
        Ok(Self::from_bytes(array))
    }
}

impl RecoverySecret {
    pub fn generate() -> Result<Self, String> {
        Ok(Self(Secret32(random32()?)))
    }
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Secret32(bytes))
    }
    fn wrapping_key(&self) -> Secret32 {
        Secret32(derive(self.0.expose(), "papyrus-vault-v1 wrap"))
    }
    /// Earmarked for future removal (#2261): legacy `v1` Ed25519 access key derived from the secret.
    pub fn access_key(&self) -> SigningKey {
        let mut seed = derive(self.0.expose(), "papyrus-vault-v1 access");
        let key = SigningKey::from_bytes(&seed);
        seed.zeroize();
        key
    }
    pub fn access_public_key(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.access_key().verifying_key().as_bytes())
    }
    /// Hybrid `v2` `1,984`-byte (`ed25519_pk || ml_dsa_65_pk`) access public key.
    pub fn access_public_key_v2(&self) -> String {
        papyrus_core::vault_crypto::derive_recovery_access_public_key_v2(self.0.expose())
    }
    /// Earmarked for future removal (#2261): sign the legacy `v1` restore proof `papyrus-vault-restore-v1\n<account>\n<nonce>`.
    pub fn sign_restore(&self, account_id: &str, nonce: &str) -> String {
        let message = format!("papyrus-vault-restore-v1\n{account_id}\n{nonce}");
        URL_SAFE_NO_PAD.encode(self.access_key().sign(message.as_bytes()).to_bytes())
    }
    /// Sign the hybrid `v2` restore proof (`ed25519_sig`, `ml_dsa_65_sig`).
    pub fn sign_restore_v2(
        &self,
        account_id: &str,
        nonce: &str,
    ) -> Result<(String, String), String> {
        papyrus_core::vault_crypto::sign_vault_restore_v2(self.0.expose(), account_id, nonce)
            .map_err(|err| err.to_string())
    }

    /// `PV1-` + Crockford base-32 of secret ‖ SHA-256(secret)[0..2], in groups of four.
    pub fn code(&self) -> String {
        let mut bytes = self.0.expose().to_vec();
        bytes.extend_from_slice(&Sha256::digest(self.0.expose())[..2]);
        let mut symbols = String::new();
        let mut buffer: u32 = 0;
        let mut bits = 0;
        for byte in &bytes {
            buffer = (buffer << 8) | u32::from(*byte);
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                symbols.push(CROCKFORD[((buffer >> bits) & 31) as usize] as char);
            }
        }
        if bits > 0 {
            symbols.push(CROCKFORD[((buffer << (5 - bits)) & 31) as usize] as char);
        }
        bytes.zeroize();
        let groups: Vec<String> = symbols
            .as_bytes()
            .chunks(4)
            .map(|group| String::from_utf8_lossy(group).into_owned())
            .collect();
        symbols.zeroize();
        format!("{CODE_PREFIX}-{}", groups.join("-"))
    }

    /// Parse a code typed by a person: case, spaces and hyphens do not
    /// matter, `O` reads as `0` and `I`/`L` as `1`; a wrong length or
    /// checksum is refused before any network call.
    pub fn parse(code: &str) -> Result<Self, String> {
        let mut cleaned: String = code
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            })
            .collect();
        if !cleaned.starts_with(CODE_PREFIX) {
            return Err(MISTYPED.into());
        }
        cleaned.drain(..CODE_PREFIX.len());
        let mut bytes = Vec::with_capacity(34);
        let mut buffer: u32 = 0;
        let mut bits = 0;
        for symbol in cleaned.chars() {
            let value = CROCKFORD
                .iter()
                .position(|candidate| *candidate as char == symbol)
                .ok_or_else(|| MISTYPED.to_string())? as u32;
            buffer = (buffer << 5) | value;
            bits += 5;
            if bits >= 8 {
                bits -= 8;
                bytes.push(((buffer >> bits) & 0xff) as u8);
            }
        }
        cleaned.zeroize();
        let padding_clear = buffer & ((1 << bits) - 1) == 0;
        if bytes.len() != 34 || bits >= 5 || !padding_clear {
            bytes.zeroize();
            return Err(MISTYPED.into());
        }
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&bytes[..32]);
        let checksum_ok = Sha256::digest(secret)[..2] == bytes[32..];
        bytes.zeroize();
        if !checksum_ok {
            secret.zeroize();
            return Err(MISTYPED.into());
        }
        Ok(Self::from_bytes(secret))
    }
}

#[derive(Serialize, Deserialize)]
struct WrappedKey {
    format: String,
    nonce: String,
    ciphertext: String,
}

fn wrapped_aad(account_id: &str) -> Vec<u8> {
    format!("{WRAPPED_FORMAT}\n{account_id}").into_bytes()
}

/// AES-256-GCM of the vault key under the recovery-derived wrapping key,
/// bound to the Vault's account id.
pub fn wrap(
    vault: &VaultKey,
    recovery: &RecoverySecret,
    account_id: &str,
) -> Result<String, String> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    let key = recovery.wrapping_key();
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let aad = wrapped_aad(account_id);
    let ciphertext = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: vault.expose(),
                aad: &aad,
            },
        )
        .map_err(|_| "cannot wrap the vault key".to_string())?;
    serde_json::to_string(&WrappedKey {
        format: WRAPPED_FORMAT.into(),
        nonce: URL_SAFE_NO_PAD.encode(nonce),
        ciphertext: URL_SAFE_NO_PAD.encode(ciphertext),
    })
    .map_err(|error| error.to_string())
}

pub fn unwrap(
    wrapped: &str,
    recovery: &RecoverySecret,
    account_id: &str,
) -> Result<VaultKey, String> {
    let parsed: WrappedKey = serde_json::from_str(wrapped).map_err(|_| UNREADABLE.to_string())?;
    if parsed.format != WRAPPED_FORMAT {
        return Err(UNREADABLE.into());
    }
    let nonce: [u8; 12] = URL_SAFE_NO_PAD
        .decode(&parsed.nonce)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| UNREADABLE.to_string())?;
    let ciphertext = URL_SAFE_NO_PAD
        .decode(&parsed.ciphertext)
        .map_err(|_| UNREADABLE.to_string())?;
    let key = recovery.wrapping_key();
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let aad = wrapped_aad(account_id);
    let mut plain = cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| UNREADABLE.to_string())?;
    let result = <[u8; 32]>::try_from(plain.as_slice()).map_err(|_| UNREADABLE.to_string());
    plain.zeroize();
    result.map(VaultKey::from_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed() -> (VaultKey, RecoverySecret) {
        let vault: [u8; 32] = std::array::from_fn(|i| i as u8);
        let recovery: [u8; 32] = std::array::from_fn(|i| (i + 32) as u8);
        (
            VaultKey::from_bytes(vault),
            RecoverySecret::from_bytes(recovery),
        )
    }

    fn hex(bytes: &[u8]) -> String {
        crate::library_vault::chunks::hex(bytes)
    }

    // Vectors computed independently (Python hmac/hashlib HKDF, Node Ed25519).
    #[test]
    fn ut_pap_887_fixed_vectors_for_every_derivation() {
        // CONFORMANCE: REQ-PAP-371 / UT-PAP-887
        // COUNTEREXAMPLE: an info string, the salt or the key a derivation starts from changes, so a backup made by one version cannot be read by another.
        let (vault, recovery) = fixed();
        assert_eq!(
            hex(recovery.wrapping_key().expose()),
            "73767783421673f7905c5389cebf6ee7e10b3e760b16c0df0c386f06ee9f7098"
        );
        assert_eq!(
            hex(&derive(recovery.0.expose(), "papyrus-vault-v1 access")),
            "d306e68b1143c4798923401ad3e4c0fb747982410bda9d7a6010dfd8d77a33e4"
        );
        assert_eq!(
            recovery.access_public_key(),
            "BvXVheEJKSVgcOJgrWnBWN318xuBN-6lw9VTVBDEsWM"
        );
        assert_eq!(
            hex(vault.chunk_name_key().expose()),
            "989e138af44bf5bd441a86b2fad57b47902a2bd3f46aceca73bea8b384ecaf10"
        );
        assert_eq!(
            hex(vault.content_key().expose()),
            "40ad96406004b525952aaf1b6fecc1d7f562e4cd460e2c3c339e7eecd6e9990b"
        );
        assert_eq!(
            hex(vault.manifest_key().expose()),
            "e25f89129ce48722f7ec7f1a8b343e2f752e06a3e0cd11f1f508ee924a0c1813"
        );
        let id = crate::library_vault::chunks::chunk_id(&vault, b"hello vault");
        assert_eq!(
            id,
            "1d3aaa25c9e581f7773be156bca99acd3926e971eb00ba721dcfcb57f3080181"
        );
        assert_eq!(
            hex(vault.chunk_key(&id).expose()),
            "4a7ddcfa1b0edcf4a9c74c22c071be6b2952ec8b332e26d3b088ed67b8d1e66e"
        );
    }

    #[test]
    fn ut_pap_887_recovery_code_renders_parses_and_refuses_a_changed_character() {
        // CONFORMANCE: REQ-PAP-371 / UT-PAP-887
        // COUNTEREXAMPLE: a code with one changed character is accepted and opens the wrong Vault, or a lower-case or spaced code is refused.
        let (_, recovery) = fixed();
        let code = recovery.code();
        assert_eq!(
            code,
            "PV1-40GJ-48S4-4MK2-EA19-58NJ-RB9E-5WR3-2CHK-6GTK-CDSR-74X3-PF1X-7RZQ-5PR"
        );
        assert_eq!(RecoverySecret::parse(&code).unwrap(), recovery);
        assert_eq!(
            RecoverySecret::parse(&code.to_lowercase()).unwrap(),
            recovery
        );
        assert_eq!(
            RecoverySecret::parse(&code.replace('-', " ")).unwrap(),
            recovery
        );
        assert_eq!(
            RecoverySecret::parse(&code.replace('-', "")).unwrap(),
            recovery
        );
        // O reads as 0 and l / I as 1.
        assert_eq!(
            RecoverySecret::parse(&code.replace('0', "O").replace('1', "l")).unwrap(),
            recovery
        );
        assert_eq!(
            RecoverySecret::parse(&code.replace('1', "I")).unwrap(),
            recovery
        );
        // Every single changed character is refused by the checksum or the alphabet.
        let symbols: Vec<char> = code.chars().collect();
        for (index, symbol) in symbols.iter().enumerate().skip(4) {
            if *symbol == '-' {
                continue;
            }
            let replacement = if *symbol == 'A' { 'B' } else { 'A' };
            let mut changed = symbols.clone();
            changed[index] = replacement;
            let changed: String = changed.into_iter().collect();
            assert_eq!(
                RecoverySecret::parse(&changed),
                Err(MISTYPED.to_string()),
                "{changed}"
            );
        }
        assert_eq!(RecoverySecret::parse("PV1-40GJ"), Err(MISTYPED.into()));
        assert_eq!(
            RecoverySecret::parse(&code.replace("PV1", "PV2")),
            Err(MISTYPED.into())
        );
        assert_eq!(RecoverySecret::parse(""), Err(MISTYPED.into()));
        // A generated code always round-trips.
        for _ in 0..50 {
            let secret = RecoverySecret::generate().unwrap();
            assert_eq!(RecoverySecret::parse(&secret.code()).unwrap(), secret);
        }
    }

    #[test]
    fn ut_pap_887_wrapped_key_opens_only_with_its_secret_and_account() {
        // CONFORMANCE: REQ-PAP-371 / UT-PAP-887
        // COUNTEREXAMPLE: the wrapped key opens under another recovery secret or after being moved to another Vault's account id.
        let (vault, recovery) = fixed();
        let wrapped = wrap(&vault, &recovery, "account-a").unwrap();
        let value: serde_json::Value = serde_json::from_str(&wrapped).unwrap();
        assert_eq!(value["format"], "papyrus-vault-key-v1");
        assert!(!wrapped.contains(&URL_SAFE_NO_PAD.encode(vault.expose())));
        assert_eq!(unwrap(&wrapped, &recovery, "account-a").unwrap(), vault);
        let other = RecoverySecret::generate().unwrap();
        assert_eq!(
            unwrap(&wrapped, &other, "account-a"),
            Err(UNREADABLE.into())
        );
        assert_eq!(
            unwrap(&wrapped, &recovery, "account-b"),
            Err(UNREADABLE.into())
        );
        assert_eq!(unwrap("{}", &recovery, "account-a"), Err(UNREADABLE.into()));
    }

    #[test]
    fn ut_pap_887_no_debug_output_shows_a_secret() {
        // CONFORMANCE: REQ-PAP-371 / UT-PAP-887
        // COUNTEREXAMPLE: a vault key, recovery secret or derived key reaches a log through Debug.
        let (vault, recovery) = fixed();
        for text in [
            format!("{vault:?}"),
            format!("{recovery:?}"),
            format!("{:?}", vault.content_key()),
            format!("{:?}", recovery.wrapping_key()),
        ] {
            assert!(text.contains("redacted"), "{text}");
            assert!(
                !text.contains("00, 01") && !text.contains("0, 1, 2"),
                "{text}"
            );
            assert!(
                !text.contains(&hex(vault.expose())) && !text.contains(&hex(recovery.0.expose()))
            );
        }
    }
}
