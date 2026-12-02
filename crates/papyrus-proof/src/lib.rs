//! The proof of a published Papyrus document (DD-198, DET-PAP-421): the signed
//! ledger entry, its signing payload and hash, content hashing, signature
//! verification, and the proof-block codec with presented-document
//! verification. The Papyrus app and the Papyrus Store's WebAssembly verifier
//! both use exactly this code, so "verified" means the same on both sides.
//! Moved unchanged from `src/ledger/mod.rs` and `src/ledger/proof.rs`
//! (issue #1697); no clock, randomness, file or network access.

pub mod proof;

use std::io;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Signed transport introduction carried by a newly published artifact
/// (REQ-PAP-065). Fixed fields make its compact JSON a deterministic seventh
/// signing-payload line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PeerIntroduction {
    pub version: u8,
    pub protocol: String,
    pub endpoint: String,
}

pub fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("writing hex to String cannot fail");
    }
    s
}

pub fn hex_decode(s: &str) -> Result<Vec<u8>, LedgerError> {
    if !s.len().is_multiple_of(2) {
        return Err(LedgerError::Corrupt("odd-length hex".into()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| LedgerError::Corrupt(e.to_string()))
        })
        .collect()
}

/// One signed, hash-chained ledger entry (DET-PAP-011).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LedgerEntry {
    pub index: u64,
    /// Zero-based publication sequence within this document. Older entries
    /// predate the field and retain their original signing payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    /// The id of the document this entry records (REQ-PAP-044). `alias = "slug"`
    /// reads pre-rename ledgers; the signed payload hashes the value, not the
    /// field name, so the rename changes no entry hash or signature.
    #[serde(alias = "slug")]
    pub document_id: String,
    pub prev_hash: String, // hex SHA-256 of the previous entry (64 zeros for genesis)
    pub content_hash: String, // hex SHA-256 of the document bytes
    pub author: String,    // hex Ed25519 public key
    pub timestamp: String, // RFC3339
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerIntroduction>,
    pub signature: String, // hex Ed25519 signature over the signing payload
}

impl LedgerEntry {
    /// The user-facing version. Legacy artifacts used the node-wide ledger
    /// index as their only available version identifier.
    pub fn display_version(&self) -> u64 {
        self.document_version.unwrap_or(self.index)
    }

    /// The exact bytes that are signed and that the next entry hashes over.
    /// Order and separators are fixed so verification is deterministic.
    pub fn signing_payload(&self) -> Vec<u8> {
        let mut payload = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            self.index,
            self.document_id,
            self.prev_hash,
            self.content_hash,
            self.author,
            self.timestamp
        );
        if let Some(document_version) = self.document_version {
            payload.push('\n');
            payload.push_str(&format!("document-version:{document_version}"));
        }
        if let Some(peer) = &self.peer {
            payload.push('\n');
            payload.push_str(
                &serde_json::to_string(peer).expect("fixed peer introduction serializes"),
            );
        }
        payload.into_bytes()
    }

    /// SHA-256 over the signing payload plus the signature — the value the next
    /// entry chains to.
    pub fn entry_hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.signing_payload());
        hasher.update(b"\n");
        hasher.update(self.signature.as_bytes());
        hex_encode(&hasher.finalize())
    }

    /// REQ-PAP-054 / DET-PAP-011 (issue #1843): enforce canonical lowercase hex
    /// digests/keys/signatures and bounded, control-free text fields so line
    /// separators in `signing_payload` and identity fingerprints are unambiguous.
    pub fn validate_shape(&self) -> Result<(), LedgerError> {
        if !is_lower_hex(&self.prev_hash, 64) {
            return Err(LedgerError::Corrupt(
                "prev_hash must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.content_hash, 64) {
            return Err(LedgerError::Corrupt(
                "content_hash must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.author, 64) {
            return Err(LedgerError::Corrupt(
                "author must be 64 lowercase hex characters".into(),
            ));
        }
        if !is_lower_hex(&self.signature, 128) {
            return Err(LedgerError::Corrupt(
                "signature must be 128 lowercase hex characters".into(),
            ));
        }
        if !valid_line_field(&self.document_id, 256) {
            return Err(LedgerError::Corrupt(
                "document_id must be 1..=256 control-free bytes".into(),
            ));
        }
        if !valid_line_field(&self.timestamp, 128) {
            return Err(LedgerError::Corrupt(
                "timestamp must be 1..=128 control-free bytes".into(),
            ));
        }
        if let Some(peer) = &self.peer {
            if !valid_line_field(&peer.protocol, 128) || !valid_line_field(&peer.endpoint, 512) {
                return Err(LedgerError::Corrupt(
                    "peer introduction fields must be non-empty and control-free".into(),
                ));
            }
        }
        Ok(())
    }
}

fn is_lower_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_line_field(s: &str, max_bytes: usize) -> bool {
    !s.is_empty() && s.len() <= max_bytes && !s.chars().any(char::is_control)
}

#[derive(Debug)]
pub enum LedgerError {
    Io(io::Error),
    Corrupt(String),
    BrokenChain { index: u64 },
    BadSignature { index: u64 },
    ContentMismatch,
    NotRecorded,
    DocumentVersionMismatch { current: Option<u64> },
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LedgerError::Io(e) => write!(f, "ledger i/o error: {e}"),
            LedgerError::Corrupt(m) => write!(f, "corrupt ledger: {m}"),
            LedgerError::BrokenChain { index } => write!(f, "broken hash chain at entry {index}"),
            LedgerError::BadSignature { index } => write!(f, "bad signature at entry {index}"),
            LedgerError::ContentMismatch => write!(f, "document does not match its ledger record"),
            LedgerError::NotRecorded => write!(f, "document has no ledger record"),
            LedgerError::DocumentVersionMismatch { current } => match current {
                Some(version) => write!(f, "document publication changed to version {version}"),
                None => write!(f, "document publication changed"),
            },
        }
    }
}

impl std::error::Error for LedgerError {}

impl From<io::Error> for LedgerError {
    fn from(e: io::Error) -> Self {
        LedgerError::Io(e)
    }
}

pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn content_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

pub fn verify_signature(entry: &LedgerEntry) -> Result<(), LedgerError> {
    entry.validate_shape()?;
    let key_bytes = hex_decode(&entry.author)?;
    let key_arr: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| LedgerError::Corrupt("author key not 32 bytes".into()))?;
    let key = VerifyingKey::from_bytes(&key_arr)
        .map_err(|_| LedgerError::BadSignature { index: entry.index })?;
    let sig_bytes = hex_decode(&entry.signature)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| LedgerError::BadSignature { index: entry.index })?;
    let signature = Signature::from_bytes(&sig_arr);
    key.verify_strict(&entry.signing_payload(), &signature)
        .map_err(|_| LedgerError::BadSignature { index: entry.index })
}

/// Verify that the given document bytes match a specific ledger entry and that
/// the entry's signature is valid (authorship + integrity).
pub fn verify_document(doc_bytes: &[u8], entry: &LedgerEntry) -> Result<(), LedgerError> {
    verify_signature(entry)?;
    if content_hash(doc_bytes) != entry.content_hash {
        return Err(LedgerError::ContentMismatch);
    }
    Ok(())
}
