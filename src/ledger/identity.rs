//! Node identity (SYS-PAP-007/024, DET-PAP-010/042): a persistent Ed25519 keypair
//! generated on first run. The public key is the node's identity toward peers
//! and the signing key for ledger entries. The private key never leaves the
//! machine and is never serialized into any API response or network payload
//! (REQ-PAP-010).

use std::io;
use std::path::{Path, PathBuf};

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use papyrus_core::key_lease_crypto::{
    derive_identity_xwing_public_key, derive_identity_xwing_seed, KEY_LEASE_XWING_SEED_BYTES,
};
use papyrus_core::pairing::is_hybrid_requester_public_key_b64u;
use papyrus_proof::{
    derive_ml_dsa_65_signing_key, derive_slh_dsa_sha2_128s_verifying_key_bytes, hex_decode,
    hex_encode, hybrid_sign_bytes, ml_dsa_65_verifying_key_bytes_for, pq_key_fingerprint,
    sign_ml_dsa_65_with_key, sign_pq_payload, verify_pq_payload, IdentityKeyAttestation,
    MlDsa65SigningKey, ProofSuite, IDENTITY_KEY_BINDING_CONTEXT, ML_DSA_65_PK_BYTES,
    ML_DSA_65_SIG_BYTES,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

const MANIFEST_FILE: &str = "identity.json";
const PENDING_KEY_FILE: &str = "node.key.next";
const BACKUP_FORMAT: &str = "papyrus-identity-backup-v1";
const MANIFEST_VERSION: u8 = 1;

#[derive(Debug)]
pub enum IdentityError {
    Io(io::Error),
    Corrupt(String),
    RecoveryRequired(String),
    Crypto(String),
    Confirmation(String),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdentityError::Io(e) => write!(f, "identity i/o error: {e}"),
            IdentityError::Corrupt(m) => write!(f, "corrupt identity key: {m}"),
            IdentityError::RecoveryRequired(m) => write!(f, "identity recovery required: {m}"),
            IdentityError::Crypto(m) => write!(f, "identity recovery failed: {m}"),
            IdentityError::Confirmation(m) => write!(f, "identity rotation not confirmed: {m}"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl From<io::Error> for IdentityError {
    fn from(e: io::Error) -> Self {
        IdentityError::Io(e)
    }
}

pub struct NodeIdentity {
    signing_key: SigningKey,
    ml_dsa_signing_key: MlDsa65SigningKey,
    path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct IdentityManifest {
    version: u8,
    fingerprint: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecoveryBackupV1 {
    format: String,
    fingerprint: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Debug, Serialize)]
pub struct RecoveryExport {
    pub backup: String,
    pub recovery_code: String,
    pub fingerprint: String,
}

impl NodeIdentity {
    /// Load the keypair from `path`, or generate and persist a new one only for
    /// a genuinely empty profile. Established damaged state always fails closed.
    pub fn load_or_generate(path: &Path) -> Result<Self, IdentityError> {
        let data_dir = path
            .parent()
            .ok_or_else(|| IdentityError::Corrupt("identity path has no data directory".into()))?;
        match crate::library_fs::symlink_metadata(path) {
            Ok(_) => {
                let pending = data_dir.join(PENDING_KEY_FILE);
                let has_pending = match crate::library_fs::symlink_metadata(&pending) {
                    Ok(_) => true,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                    Err(error) => {
                        return Err(IdentityError::RecoveryRequired(format!(
                            "cannot inspect staged identity {}: {error}",
                            pending.display()
                        )))
                    }
                };
                if has_pending {
                    activate_pending_rotation(path, &pending)?;
                }
                let identity = load_existing(path)?;
                validate_or_create_manifest(data_dir, &identity.fingerprint())?;
                Ok(identity)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let pending = data_dir.join(PENDING_KEY_FILE);
                if crate::library_fs::symlink_metadata(&pending).is_ok() {
                    let mut replacement = load_seed(&pending)?;
                    let fingerprint = fingerprint_for_seed(&replacement);
                    let installed = (|| -> Result<(), IdentityError> {
                        crate::library_fs::create_dir_all(data_dir)?;
                        atomic_write_private(path, &replacement)?;
                        write_manifest(data_dir, &fingerprint)?;
                        crate::library_fs::remove_file(&pending)?;
                        Ok(())
                    })();
                    replacement.zeroize();
                    installed?;
                    return load_existing(path);
                }
                if profile_is_established(data_dir)? {
                    return Err(IdentityError::RecoveryRequired(format!(
                        "{} is missing from established Papyrus data at {}; restore an encrypted backup with --restore-identity <backup-file>",
                        path.display(), data_dir.display()
                    )));
                }
                let mut seed = [0u8; 32];
                getrandom::fill(&mut seed).map_err(|error| {
                    IdentityError::Io(io::Error::other(format!("OS random generator failed: {error}")))
                })?;
                let fingerprint = fingerprint_for_seed(&seed);
                let created = (|| -> Result<(), IdentityError> {
                    crate::library_fs::create_dir_all(data_dir)?;
                    atomic_write_private(path, &seed)?;
                    write_manifest(data_dir, &fingerprint)?;
                    Ok(())
                })();
                seed.zeroize();
                created?;
                load_existing(path)
            }
            Err(error) => Err(IdentityError::RecoveryRequired(format!(
                "cannot inspect {}: {error}; restore the established identity instead of replacing it",
                path.display()
            ))),
        }
    }

    /// Load an established keypair and refuse to invent one: a missing or
    /// damaged key is an error, never a silent regeneration. Multi-profile
    /// validation (DET-PAP-060) uses this to inspect non-active profiles.
    pub fn load_established(path: &Path) -> Result<Self, IdentityError> {
        let data_dir = path
            .parent()
            .ok_or_else(|| IdentityError::Corrupt("identity path has no data directory".into()))?;
        let identity = load_existing(path)?;
        let manifest = read_manifest(data_dir)?;
        if manifest.version != MANIFEST_VERSION || manifest.fingerprint != identity.fingerprint() {
            return Err(IdentityError::RecoveryRequired(format!(
                "{} does not match the established identity",
                data_dir.join(MANIFEST_FILE).display()
            )));
        }
        Ok(identity)
    }

    /// Create an authenticated encrypted recovery envelope. The signing seed
    /// never leaves this module; only ciphertext and its independent code do.
    pub fn export_recovery(&self) -> Result<RecoveryExport, IdentityError> {
        let fingerprint = self.fingerprint();
        let mut key = [0u8; 32];
        let mut nonce_bytes = [0u8; 12];
        getrandom::fill(&mut key).map_err(random_error)?;
        if let Err(error) = getrandom::fill(&mut nonce_bytes) {
            key.zeroize();
            return Err(random_error(error));
        }
        let cipher = Aes256Gcm::new_from_slice(&key).expect("AES-256 accepts a 32-byte key");
        let mut seed = self.signing_key.to_bytes();
        let aad = backup_aad(&fingerprint);
        let encrypted = cipher.encrypt(
            &Nonce::from(nonce_bytes),
            Payload {
                msg: &seed,
                aad: &aad,
            },
        );
        seed.zeroize();
        let ciphertext = match encrypted {
            Ok(ciphertext) => ciphertext,
            Err(_) => {
                key.zeroize();
                return Err(IdentityError::Crypto(
                    "cannot encrypt identity backup".into(),
                ));
            }
        };
        let recovery_code = URL_SAFE_NO_PAD.encode(key);
        key.zeroize();
        let envelope = RecoveryBackupV1 {
            format: BACKUP_FORMAT.into(),
            fingerprint: fingerprint.clone(),
            nonce: URL_SAFE_NO_PAD.encode(nonce_bytes),
            ciphertext: URL_SAFE_NO_PAD.encode(ciphertext),
        };
        let backup = serde_json::to_string_pretty(&envelope)
            .map_err(|error| IdentityError::Crypto(format!("cannot encode backup: {error}")))?;
        Ok(RecoveryExport {
            backup,
            recovery_code,
            fingerprint,
        })
    }

    pub fn public_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Hex fingerprint of the public key — the node's shareable identity.
    pub fn fingerprint(&self) -> String {
        use std::fmt::Write;
        let mut s = String::with_capacity(64);
        for b in self.public_key().as_bytes() {
            write!(s, "{b:02x}").expect("hex write cannot fail");
        }
        s
    }

    pub fn sign(&self, message: &[u8]) -> Signature {
        self.signing_key.sign(message)
    }

    pub fn ml_dsa_65_public_key_bytes(&self) -> Vec<u8> {
        ml_dsa_65_verifying_key_bytes_for(&self.ml_dsa_signing_key)
    }

    pub fn ml_dsa_65_public_key_hex(&self) -> String {
        hex_encode(&self.ml_dsa_65_public_key_bytes())
    }

    pub fn ml_dsa_65_fingerprint(&self) -> String {
        pq_key_fingerprint(&self.ml_dsa_65_public_key_bytes())
    }

    pub fn slh_dsa_sha2_128s_public_key_hex(&self) -> String {
        let seed = Zeroizing::new(self.signing_key.to_bytes());
        hex_encode(&derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed))
    }

    /// Compute the deterministic post-quantum verifying key (hex) and
    /// signature (hex) for `suite` over `message` with `context`.
    pub fn sign_pq(
        &self,
        suite: ProofSuite,
        message: &[u8],
        context: &[u8],
    ) -> Result<(String, String), IdentityError> {
        match suite {
            ProofSuite::HybridMlDsa65 => {
                let sig = sign_ml_dsa_65_with_key(&self.ml_dsa_signing_key, message, context)
                    .map_err(|e| IdentityError::Crypto(e.to_string()))?;
                Ok((self.ml_dsa_65_public_key_hex(), hex_encode(&sig)))
            }
            ProofSuite::HybridSlhDsaSha2_128s => {
                let seed = Zeroizing::new(self.signing_key.to_bytes());
                let pk = derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed);
                let sig = sign_pq_payload(&seed, suite, message, context)
                    .map_err(|e| IdentityError::Crypto(e.to_string()))?;
                Ok((hex_encode(&pk), hex_encode(&sig)))
            }
        }
    }

    /// Generate a dual-signed key-binding attestation linking this node's
    /// classical `Ed25519` fingerprint to its post-quantum key for `suite`.
    pub fn key_binding_attestation(
        &self,
        suite: ProofSuite,
        timestamp: String,
    ) -> Result<IdentityKeyAttestation, IdentityError> {
        let seed = Zeroizing::new(self.signing_key.to_bytes());
        let pq_pub = match suite {
            ProofSuite::HybridMlDsa65 => self.ml_dsa_65_public_key_bytes(),
            ProofSuite::HybridSlhDsaSha2_128s => {
                derive_slh_dsa_sha2_128s_verifying_key_bytes(&seed)
            }
        };
        let pq_fingerprint = pq_key_fingerprint(&pq_pub);
        let mut att = IdentityKeyAttestation {
            schema: 1,
            alg: suite.as_alg().to_string(),
            author: self.fingerprint(),
            pq_author: hex_encode(&pq_pub),
            pq_fingerprint,
            timestamp,
            ed25519_signature: String::new(),
            pq_signature: String::new(),
        };
        let payload = att.signing_payload();
        let (ed_sig, pq_sig) =
            hybrid_sign_bytes(&seed, suite, &payload, IDENTITY_KEY_BINDING_CONTEXT)
                .map_err(|e| IdentityError::Crypto(e.to_string()))?;
        att.ed25519_signature = ed_sig;
        att.pq_signature = pq_sig;
        Ok(att)
    }

    /// Internal transport seed (DET-PAP-039). It is copied only into iroh's
    /// in-process SecretKey constructor and is never serialized or exposed by
    /// the HTTP API.
    pub(crate) fn secret_seed(&self) -> [u8; 32] {
        self.signing_key.to_bytes()
    }

    pub fn xwing_seed(&self) -> Zeroizing<[u8; KEY_LEASE_XWING_SEED_BYTES]> {
        derive_identity_xwing_seed(&self.signing_key.to_bytes())
    }

    pub fn xwing_public_key_b64u(&self) -> Result<String, IdentityError> {
        derive_identity_xwing_public_key(&self.signing_key.to_bytes())
            .map_err(|e| IdentityError::Crypto(e.to_string()))
    }

    pub fn xwing_key_attestation(&self) -> Result<XWingKeyAttestation, IdentityError> {
        let fingerprint = self.fingerprint();
        let xwing_public_key_b64u = self.xwing_public_key_b64u()?;
        let pq_pk_bytes = self.ml_dsa_65_public_key_bytes();
        let pq_public_key_b64u = URL_SAFE_NO_PAD.encode(&pq_pk_bytes);
        let msg =
            xwing_attestation_message_v1(&fingerprint, &xwing_public_key_b64u, &pq_public_key_b64u);
        let ed_sig = self.sign(msg.as_bytes());
        let pq_sig = sign_ml_dsa_65_with_key(
            &self.ml_dsa_signing_key,
            msg.as_bytes(),
            PEER_XWING_KEY_CTX_V1,
        )
        .map_err(|e| IdentityError::Crypto(e.to_string()))?;
        Ok(XWingKeyAttestation {
            fingerprint,
            xwing_public_key_b64u,
            alg: PEER_XWING_KEY_ALG_V1.to_string(),
            ed25519_signature_b64u: URL_SAFE_NO_PAD.encode(ed_sig.to_bytes()),
            pq_public_key_b64u,
            pq_signature_b64u: URL_SAFE_NO_PAD.encode(pq_sig),
        })
    }

    pub fn key_path(&self) -> &Path {
        &self.path
    }
}

/// Domain separation and dual-signature algorithm for attested peer hybrid
/// `X-Wing` (`X25519` + `ML-KEM-768`) public keys (REQ-PAP-463, issue #2340).
pub const PEER_XWING_KEY_CTX_V1: &[u8] = b"papyrus-peer-xwing-key-v1";
pub const PEER_XWING_KEY_ALG_V1: &str = "ed25519+ml-dsa-65";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct XWingKeyAttestation {
    pub fingerprint: String,
    pub xwing_public_key_b64u: String,
    pub alg: String,
    pub ed25519_signature_b64u: String,
    pub pq_public_key_b64u: String,
    pub pq_signature_b64u: String,
}

pub fn xwing_attestation_message_v1(
    fingerprint: &str,
    xwing_public_key_b64u: &str,
    pq_public_key_b64u: &str,
) -> String {
    format!(
        "papyrus-peer-xwing-key-v1\n{}\n{}\n{}",
        fingerprint.trim().to_ascii_lowercase(),
        xwing_public_key_b64u.trim(),
        pq_public_key_b64u.trim()
    )
}

/// Verify a peer's `XWingKeyAttestation` against `expected_fingerprint` under
/// both `Ed25519` and `ML-DSA-65`, returning the validated hybrid public key.
pub fn verify_xwing_key_attestation(
    expected_fingerprint: &str,
    att: &XWingKeyAttestation,
) -> Result<String, IdentityError> {
    if att.alg != PEER_XWING_KEY_ALG_V1 {
        return Err(IdentityError::Crypto(
            "unsupported X-Wing attestation algorithm".into(),
        ));
    }
    let fp_norm = expected_fingerprint.trim().to_ascii_lowercase();
    if !att.fingerprint.trim().eq_ignore_ascii_case(&fp_norm) {
        return Err(IdentityError::Crypto(
            "X-Wing attestation fingerprint mismatch".into(),
        ));
    }
    let ed_pk_bytes = hex_decode(&fp_norm)
        .map_err(|_| IdentityError::Crypto("invalid peer fingerprint hex".into()))?;
    let ed_pk_arr: [u8; 32] = ed_pk_bytes
        .try_into()
        .map_err(|_| IdentityError::Crypto("peer fingerprint must be 32 bytes".into()))?;
    let vk = VerifyingKey::from_bytes(&ed_pk_arr)
        .map_err(|_| IdentityError::Crypto("invalid peer Ed25519 public key".into()))?;
    if !is_hybrid_requester_public_key_b64u(&att.xwing_public_key_b64u) {
        return Err(IdentityError::Crypto(
            "invalid hybrid X-Wing public key encoding".into(),
        ));
    }
    let ed_sig_vec = URL_SAFE_NO_PAD
        .decode(att.ed25519_signature_b64u.trim())
        .map_err(|_| IdentityError::Crypto("invalid Ed25519 attestation signature".into()))?;
    let ed_sig_arr: [u8; 64] = ed_sig_vec
        .try_into()
        .map_err(|_| IdentityError::Crypto("Ed25519 signature must be 64 bytes".into()))?;
    let ed_sig = Signature::from_bytes(&ed_sig_arr);
    let pq_pk_bytes = URL_SAFE_NO_PAD
        .decode(att.pq_public_key_b64u.trim())
        .map_err(|_| IdentityError::Crypto("invalid ML-DSA-65 attestation key".into()))?;
    if pq_pk_bytes.len() != ML_DSA_65_PK_BYTES {
        return Err(IdentityError::Crypto(
            "invalid ML-DSA-65 public key length".into(),
        ));
    }
    let pq_sig_bytes = URL_SAFE_NO_PAD
        .decode(att.pq_signature_b64u.trim())
        .map_err(|_| IdentityError::Crypto("invalid ML-DSA-65 attestation signature".into()))?;
    if pq_sig_bytes.len() != ML_DSA_65_SIG_BYTES {
        return Err(IdentityError::Crypto(
            "invalid ML-DSA-65 signature length".into(),
        ));
    }
    let msg = xwing_attestation_message_v1(
        &fp_norm,
        &att.xwing_public_key_b64u,
        &att.pq_public_key_b64u,
    );
    vk.verify_strict(msg.as_bytes(), &ed_sig).map_err(|_| {
        IdentityError::Crypto("Ed25519 signature invalid on X-Wing key attestation".into())
    })?;
    if !verify_pq_payload(
        ProofSuite::HybridMlDsa65,
        &pq_pk_bytes,
        msg.as_bytes(),
        PEER_XWING_KEY_CTX_V1,
        &pq_sig_bytes,
    ) {
        return Err(IdentityError::Crypto(
            "ML-DSA-65 signature invalid on X-Wing key attestation".into(),
        ));
    }
    Ok(att.xwing_public_key_b64u.trim().to_string())
}

/// Decrypt and authenticate a recovery envelope without touching the
/// filesystem. Every caller owns zeroizing the returned seed.
fn decrypt_backup(backup: &[u8], recovery_code: &str) -> Result<([u8; 32], String), IdentityError> {
    let envelope: RecoveryBackupV1 = serde_json::from_slice(backup)
        .map_err(|_| IdentityError::Crypto("backup is not valid recovery JSON".into()))?;
    if envelope.format != BACKUP_FORMAT {
        return Err(IdentityError::Crypto("unsupported recovery format".into()));
    }
    let nonce_bytes = URL_SAFE_NO_PAD
        .decode(&envelope.nonce)
        .map_err(|_| IdentityError::Crypto("backup nonce is malformed".into()))?;
    let nonce: [u8; 12] = nonce_bytes
        .as_slice()
        .try_into()
        .map_err(|_| IdentityError::Crypto("backup nonce must encode 12 bytes".into()))?;
    let ciphertext = URL_SAFE_NO_PAD
        .decode(&envelope.ciphertext)
        .map_err(|_| IdentityError::Crypto("backup ciphertext is malformed".into()))?;
    let mut key_bytes = URL_SAFE_NO_PAD
        .decode(recovery_code.trim())
        .map_err(|_| IdentityError::Crypto("recovery code is malformed".into()))?;
    let converted_key = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| IdentityError::Crypto("recovery code must encode 32 bytes".into()));
    key_bytes.zeroize();
    let mut key: [u8; 32] = converted_key?;
    let cipher = Aes256Gcm::new_from_slice(&key).expect("AES-256 accepts a 32-byte key");
    let aad = backup_aad(&envelope.fingerprint);
    let decrypted = cipher.decrypt(
        &Nonce::from(nonce),
        Payload {
            msg: &ciphertext,
            aad: &aad,
        },
    );
    key.zeroize();
    let mut plaintext = decrypted
        .map_err(|_| IdentityError::Crypto("wrong recovery code or modified backup".into()))?;
    let converted = plaintext
        .as_slice()
        .try_into()
        .map_err(|_| IdentityError::Crypto("recovered seed has the wrong length".into()));
    plaintext.zeroize();
    let mut seed: [u8; 32] = converted?;
    let fingerprint = fingerprint_for_seed(&seed);
    if fingerprint != envelope.fingerprint {
        seed.zeroize();
        return Err(IdentityError::Crypto(
            "backup fingerprint does not match its key".into(),
        ));
    }
    Ok((seed, fingerprint))
}

/// Prove a backup is decryptable with its recovery code and return the
/// fingerprint it restores, writing nothing (DET-PAP-060 retirement gate).
pub fn verify_recovery(backup: &[u8], recovery_code: &str) -> Result<String, IdentityError> {
    let (mut seed, fingerprint) = decrypt_backup(backup, recovery_code)?;
    seed.zeroize();
    Ok(fingerprint)
}

/// Restore an encrypted backup into a clean or recovery-required profile.
/// A valid different live identity is never overwritten by restore.
pub fn restore_recovery(
    data_dir: &Path,
    backup: &[u8],
    recovery_code: &str,
) -> Result<String, IdentityError> {
    let (mut seed, fingerprint) = decrypt_backup(backup, recovery_code)?;

    let path = data_dir.join("node.key");
    if crate::library_fs::symlink_metadata(&path).is_ok() {
        if let Ok(existing) = load_existing(&path) {
            if existing.fingerprint() != fingerprint {
                seed.zeroize();
                return Err(IdentityError::Confirmation(
                    "refusing to overwrite a valid different identity".into(),
                ));
            }
        }
    }
    let pending = data_dir.join(PENDING_KEY_FILE);
    let installed = (|| -> Result<(), IdentityError> {
        crate::library_fs::create_dir_all(data_dir)?;
        // Keep the protected pending copy until both live files are durable;
        // startup can resume any interruption between these atomic renames.
        atomic_write_private(&pending, &seed)?;
        if let Ok(metadata) = crate::library_fs::symlink_metadata(&path) {
            if metadata.file_type().is_dir() {
                crate::library_fs::remove_dir_all(&path)?;
            } else if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
                crate::library_fs::remove_file(&path)?;
            }
        }
        atomic_write_private(&path, &seed)?;
        write_manifest(data_dir, &fingerprint)?;
        crate::library_fs::remove_file(&pending)?;
        Ok(())
    })();
    seed.zeroize();
    installed?;
    Ok(fingerprint)
}

fn random_error(error: getrandom::Error) -> IdentityError {
    IdentityError::Io(io::Error::other(format!(
        "OS random generator failed: {error}"
    )))
}

fn backup_aad(fingerprint: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(BACKUP_FORMAT.len() + 1 + fingerprint.len());
    aad.extend_from_slice(BACKUP_FORMAT.as_bytes());
    aad.push(0);
    aad.extend_from_slice(fingerprint.as_bytes());
    aad
}

fn fingerprint_for_seed(seed: &[u8; 32]) -> String {
    use std::fmt::Write;
    let key = SigningKey::from_bytes(seed);
    let mut result = String::with_capacity(64);
    for byte in key.verifying_key().as_bytes() {
        write!(result, "{byte:02x}").expect("hex write cannot fail");
    }
    result
}

fn load_existing(path: &Path) -> Result<NodeIdentity, IdentityError> {
    let mut seed = load_seed(path)?;
    let signing_key = SigningKey::from_bytes(&seed);
    let ml_dsa_signing_key = derive_ml_dsa_65_signing_key(&seed);
    seed.zeroize();
    Ok(NodeIdentity {
        signing_key,
        ml_dsa_signing_key,
        path: path.to_path_buf(),
    })
}

fn load_seed(path: &Path) -> Result<[u8; 32], IdentityError> {
    let metadata = crate::library_fs::symlink_metadata(path).map_err(|error| {
        IdentityError::RecoveryRequired(format!("cannot inspect {}: {error}", path.display()))
    })?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err(IdentityError::RecoveryRequired(format!(
            "{} is not a regular identity file",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(IdentityError::RecoveryRequired(format!(
                "{} has unsafe permissions; expected owner-only access",
                path.display()
            )));
        }
    }
    // DET-PAP-236 (issue #1159): the same refusal for a Windows access list.
    #[cfg(windows)]
    if !crate::private_fs::is_owner_only(path).unwrap_or(false) {
        return Err(IdentityError::RecoveryRequired(format!(
            "{} has unsafe permissions; expected owner-only access",
            path.display()
        )));
    }
    let bytes = crate::library_fs::read(path).map_err(|error| {
        IdentityError::RecoveryRequired(format!("cannot read {}: {error}", path.display()))
    })?;
    bytes.as_slice().try_into().map_err(|_| {
        IdentityError::RecoveryRequired(format!("{} is not a 32-byte identity key", path.display()))
    })
}

fn activate_pending_rotation(path: &Path, pending: &Path) -> Result<(), IdentityError> {
    let data_dir = path.parent().expect("identity has data directory");
    let mut replacement = load_seed(pending)?;
    let next_fingerprint = fingerprint_for_seed(&replacement);
    let result = (|| -> Result<(), IdentityError> {
        let current = match load_existing(path) {
            Ok(current) => current,
            Err(_) => {
                // An interrupted authorized restore may leave a corrupt/absent
                // old key alongside the protected valid pending copy.
                atomic_write_private(path, &replacement)?;
                write_manifest(data_dir, &next_fingerprint)?;
                crate::library_fs::remove_file(pending)?;
                return Ok(());
            }
        };
        let current_fingerprint = current.fingerprint();
        let manifest_fingerprint = read_manifest(data_dir)?.fingerprint;

        // The three states below make activation recoverable across interruption:
        // before node.key replacement, after replacement, and after marker update.
        if current_fingerprint == next_fingerprint {
            if manifest_fingerprint != next_fingerprint {
                write_manifest(data_dir, &next_fingerprint)?;
            }
        } else if manifest_fingerprint == current_fingerprint
            || manifest_fingerprint == next_fingerprint
        {
            atomic_write_private(path, &replacement)?;
            write_manifest(data_dir, &next_fingerprint)?;
        } else {
            return Err(IdentityError::RecoveryRequired(
                "staged rotation does not match the current identity marker".into(),
            ));
        }
        crate::library_fs::remove_file(pending)?;
        Ok(())
    })();
    replacement.zeroize();
    result
}

fn profile_is_established(data_dir: &Path) -> Result<bool, IdentityError> {
    let entries = match crate::library_fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(IdentityError::Io(error)),
    };
    for entry in entries {
        let name = entry?.file_name();
        if name != ".DS_Store" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_or_create_manifest(data_dir: &Path, fingerprint: &str) -> Result<(), IdentityError> {
    let path = data_dir.join(MANIFEST_FILE);
    match read_manifest(data_dir) {
        Ok(manifest) => {
            if manifest.version != MANIFEST_VERSION || manifest.fingerprint != fingerprint {
                return Err(IdentityError::RecoveryRequired(format!(
                    "{} does not match the established identity",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            // Safe one-time migration for identities created before the marker.
            write_manifest(data_dir, fingerprint)
        }
        Err(error) => Err(error),
    }
}

fn read_manifest(data_dir: &Path) -> Result<IdentityManifest, IdentityError> {
    let path = data_dir.join(MANIFEST_FILE);
    let bytes = crate::library_fs::read(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            IdentityError::Io(error)
        } else {
            IdentityError::RecoveryRequired(format!("cannot read {}: {error}", path.display()))
        }
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|_| IdentityError::RecoveryRequired(format!("{} is corrupt", path.display())))
}

fn write_manifest(data_dir: &Path, fingerprint: &str) -> Result<(), IdentityError> {
    let bytes = serde_json::to_vec_pretty(&IdentityManifest {
        version: MANIFEST_VERSION,
        fingerprint: fingerprint.to_string(),
    })
    .map_err(|error| IdentityError::Corrupt(format!("cannot encode identity marker: {error}")))?;
    atomic_write_private(&data_dir.join(MANIFEST_FILE), &bytes)?;
    Ok(())
}

fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;

    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("path has no parent"))?;
    crate::library_fs::create_dir_all(parent)?;
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix).map_err(|error| io::Error::other(error.to_string()))?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("identity"),
        URL_SAFE_NO_PAD.encode(suffix)
    ));
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    if let Err(error) = crate::library_fs::rename(&temporary, path) {
        let _ = crate::library_fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Verifier;
    use tempfile::TempDir;

    /// UT-PAP-021 (traces to DET-PAP-010)
    #[test]
    fn ut_pap_021_identity_stable_and_signs() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("node.key");

        // First run generates; second run loads the same identity.
        let id1 = NodeIdentity::load_or_generate(&path).expect("generate");
        assert!(path.exists(), "key persisted on first run");
        let fp1 = id1.fingerprint();
        let id2 = NodeIdentity::load_or_generate(&path).expect("load");
        assert_eq!(fp1, id2.fingerprint(), "identity stable across restarts");
        assert_eq!(fp1.len(), 64, "fingerprint is 32-byte hex");

        // Signatures verify against the public key.
        let msg = b"papyrus";
        let sig = id1.sign(msg);
        assert!(
            id1.public_key().verify(msg, &sig).is_ok(),
            "own signature verifies"
        );
        assert!(
            id1.public_key().verify(b"tampered", &sig).is_err(),
            "wrong message rejected"
        );

        // Owner-only permissions on unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = crate::library_fs::metadata(&path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "private key must be owner-only");
        }

        // A present-but-corrupt key is an explicit error, not a silent regen.
        crate::library_fs::write(&path, b"too short").unwrap();
        assert!(
            matches!(
                NodeIdentity::load_or_generate(&path),
                Err(IdentityError::RecoveryRequired(_))
            ),
            "corrupt key must error"
        );
    }

    /// UT-PAP-049 (traces to DET-PAP-042)
    #[test]
    fn ut_pap_049_identity_recovery_fails_closed_and_a_staged_key_still_activates() {
        let source = TempDir::new().unwrap();
        let source_path = source.path().join("node.key");
        let identity = NodeIdentity::load_or_generate(&source_path).unwrap();
        let original = identity.fingerprint();
        assert!(source.path().join(MANIFEST_FILE).is_file());

        let export = identity.export_recovery().unwrap();
        let seed = identity.secret_seed();
        assert!(!export
            .backup
            .as_bytes()
            .windows(seed.len())
            .any(|part| part == seed));
        assert!(!export.backup.contains(&URL_SAFE_NO_PAD.encode(seed)));
        assert_eq!(export.fingerprint, original);

        let restored = TempDir::new().unwrap();
        let recovered = restore_recovery(
            restored.path(),
            export.backup.as_bytes(),
            &export.recovery_code,
        )
        .unwrap();
        assert_eq!(recovered, original);
        assert_eq!(
            NodeIdentity::load_or_generate(&restored.path().join("node.key"))
                .unwrap()
                .fingerprint(),
            original
        );

        let wrong_code = URL_SAFE_NO_PAD.encode([7u8; 32]);
        let rejected = TempDir::new().unwrap();
        assert!(matches!(
            restore_recovery(rejected.path(), export.backup.as_bytes(), &wrong_code),
            Err(IdentityError::Crypto(_))
        ));
        assert!(!rejected.path().join("node.key").exists());

        let non_regular = TempDir::new().unwrap();
        crate::library_fs::create_dir(non_regular.path().join("node.key")).unwrap();
        assert_eq!(
            restore_recovery(
                non_regular.path(),
                export.backup.as_bytes(),
                &export.recovery_code,
            )
            .unwrap(),
            original
        );
        assert!(non_regular.path().join("node.key").is_file());

        let missing = TempDir::new().unwrap();
        crate::library_fs::write(missing.path().join("ledger.jsonl"), b"established").unwrap();
        assert!(matches!(
            NodeIdentity::load_or_generate(&missing.path().join("node.key")),
            Err(IdentityError::RecoveryRequired(_))
        ));
        assert!(!missing.path().join("node.key").exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let unsafe_dir = TempDir::new().unwrap();
            let unsafe_path = unsafe_dir.path().join("node.key");
            NodeIdentity::load_or_generate(&unsafe_path).unwrap();
            crate::library_fs::set_permissions(
                &unsafe_path,
                crate::library_fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            assert!(matches!(
                NodeIdentity::load_or_generate(&unsafe_path),
                Err(IdentityError::RecoveryRequired(_))
            ));
        }

        // Issue #323: nothing can stage a key any more, but an installation
        // that staged one before this change must still complete it rather
        // than keep a file that can never apply. Stage one by hand — the only
        // way left — and assert the next start activates and consumes it.
        let mut staged_seed = [0u8; 32];
        getrandom::fill(&mut staged_seed).unwrap();
        let next = fingerprint_for_seed(&staged_seed);
        assert_ne!(next, original);
        atomic_write_private(&source.path().join(PENDING_KEY_FILE), &staged_seed).unwrap();
        let activated = NodeIdentity::load_or_generate(&source_path).unwrap();
        assert_eq!(
            activated.fingerprint(),
            next,
            "a staged key still activates"
        );
        assert!(
            !source.path().join(PENDING_KEY_FILE).exists(),
            "and is consumed, so it cannot activate twice"
        );
    }

    // CONFORMANCE: REQ-PAP-054 / UT-PAP-1217
    // COUNTEREXAMPLE: recovery restore yields different ML-DSA-65 or SLH-DSA keys, or key-binding attestation fails verification.
    #[test]
    fn ut_pap_1217_hybrid_pq_seed_recovery_and_attestation() {
        let source = TempDir::new().unwrap();
        let id = NodeIdentity::load_or_generate(&source.path().join("node.key")).unwrap();
        let ml_fp = id.ml_dsa_65_fingerprint();
        let ml_pk = id.ml_dsa_65_public_key_hex();
        let att_ml = id
            .key_binding_attestation(ProofSuite::HybridMlDsa65, "2026-12-10T10:00:00Z".into())
            .unwrap();
        assert!(att_ml.verify().is_ok());
        assert_eq!(att_ml.author, id.fingerprint());
        assert_eq!(att_ml.pq_fingerprint, ml_fp);

        let att_slh = id
            .key_binding_attestation(
                ProofSuite::HybridSlhDsaSha2_128s,
                "2026-12-10T10:00:00Z".into(),
            )
            .unwrap();
        assert!(att_slh.verify().is_ok());

        let export = id.export_recovery().unwrap();
        let restored_dir = TempDir::new().unwrap();
        restore_recovery(
            restored_dir.path(),
            export.backup.as_bytes(),
            &export.recovery_code,
        )
        .unwrap();
        let restored =
            NodeIdentity::load_or_generate(&restored_dir.path().join("node.key")).unwrap();
        assert_eq!(restored.ml_dsa_65_public_key_hex(), ml_pk);
        assert_eq!(restored.ml_dsa_65_fingerprint(), ml_fp);
        let att_slh2 = restored
            .key_binding_attestation(
                ProofSuite::HybridSlhDsaSha2_128s,
                "2026-12-10T10:00:00Z".into(),
            )
            .unwrap();
        assert_eq!(att_slh2.pq_author, att_slh.pq_author);
        assert!(att_slh2.verify().is_ok());

        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: wrong fingerprint or tampered X-Wing / PQ signature verifies.
        let xwing_att = id.xwing_key_attestation().unwrap();
        let xwing_pk = verify_xwing_key_attestation(&id.fingerprint(), &xwing_att).unwrap();
        assert_eq!(xwing_pk, restored.xwing_public_key_b64u().unwrap());
        let mut wrong_fp = xwing_att.clone();
        wrong_fp.fingerprint = "0".repeat(64);
        assert!(verify_xwing_key_attestation(&id.fingerprint(), &wrong_fp).is_err());
        let mut tampered_key = xwing_att.clone();
        tampered_key.xwing_public_key_b64u =
            format!("A{}", &tampered_key.xwing_public_key_b64u[1..]);
        assert!(verify_xwing_key_attestation(&id.fingerprint(), &tampered_key).is_err());
    }
}
