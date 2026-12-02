//! Signed hand-over of a document's maintenance (REQ-PAP-393 / DET-PAP-393).
//!
//! When a document moves to another identity (REQ-PAP-392), the identity that
//! maintained it signs one statement naming the identity that takes over. The
//! statements form a chain carried with the document (`DocumentMeta.handovers`)
//! and inside every later publication, so anyone holding one artifact can
//! verify the whole line offline. A statement is deliberately not a ledger
//! entry: a ledger belongs to one key (DD-192).

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ledger::identity::NodeIdentity;

/// Domain prefix of the signed payload; a statement can never be confused
/// with a ledger entry or a ledger head signed by the same key.
pub const PAYLOAD_DOMAIN: &str = "papyrus-handover-v1";
const SCHEMA: u8 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverStatement {
    pub schema: u8,
    pub document_id: String,
    /// Fingerprint (hex Ed25519 public key) of the identity handing over.
    pub from: String,
    /// Fingerprint of the identity taking over.
    pub to: String,
    /// Hash of the previous statement in the document's chain.
    pub previous: Option<String>,
    /// The last published document version before the hand-over.
    pub last_version: Option<u64>,
    /// Content hash of that version.
    pub last_content_hash: Option<String>,
    pub timestamp: String,
    pub signature: String,
}

/// What the maintainer last published, carried into the statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastPublication {
    pub version: Option<u64>,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoverError {
    /// The fields are not a statement this version produces.
    Malformed(&'static str),
    /// The signature does not validate under `from`.
    BadSignature { position: usize },
    /// A statement names another document.
    OtherDocument { position: usize },
    /// The first statement is not from the document's originating author.
    WrongOrigin,
    /// A statement's `from` is not the previous statement's `to`.
    BrokenLink { position: usize },
    /// A statement's `previous` is not the hash of the statement before it.
    WrongPrevious { position: usize },
}

impl std::fmt::Display for HandoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "hand-over statement is malformed: {why}"),
            Self::BadSignature { position } => {
                write!(
                    f,
                    "hand-over {position} is not signed by the identity handing over"
                )
            }
            Self::OtherDocument { position } => {
                write!(f, "hand-over {position} names another document")
            }
            Self::WrongOrigin => write!(
                f,
                "the first hand-over is not from the identity that created the document"
            ),
            Self::BrokenLink { position } => write!(
                f,
                "hand-over {position} is not from the identity the previous one named"
            ),
            Self::WrongPrevious { position } => {
                write!(f, "hand-over {position} does not follow the previous one")
            }
        }
    }
}

impl std::error::Error for HandoverError {}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, byte| {
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
        out
    })
}

fn unhex(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16).ok())
        .collect()
}

/// A fingerprint is 64 lowercase hex characters.
fn is_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl HandoverStatement {
    /// Sign a statement handing `document_id` from `identity` to `to`.
    pub fn sign(
        identity: &NodeIdentity,
        document_id: &str,
        to: &str,
        previous: Option<&HandoverStatement>,
        last: LastPublication,
        timestamp: String,
    ) -> Result<Self, HandoverError> {
        let mut statement = HandoverStatement {
            schema: SCHEMA,
            document_id: document_id.to_string(),
            from: identity.fingerprint(),
            to: to.to_string(),
            previous: previous.map(HandoverStatement::hash),
            last_version: last.version,
            last_content_hash: last.content_hash,
            timestamp,
            signature: String::new(),
        };
        statement.check_shape()?;
        statement.signature = hex(&identity.sign(&statement.signing_payload()).to_bytes());
        Ok(statement)
    }

    fn check_shape(&self) -> Result<(), HandoverError> {
        if self.schema != SCHEMA {
            return Err(HandoverError::Malformed("unsupported schema"));
        }
        if !crate::store::valid_id(&self.document_id) {
            return Err(HandoverError::Malformed("invalid document id"));
        }
        if !is_fingerprint(&self.from) || !is_fingerprint(&self.to) {
            return Err(HandoverError::Malformed("invalid fingerprint"));
        }
        if self.from == self.to {
            return Err(HandoverError::Malformed(
                "an identity cannot hand over to itself",
            ));
        }
        if self.timestamp.is_empty() || self.timestamp.contains('\n') {
            return Err(HandoverError::Malformed("invalid timestamp"));
        }
        for hash in [&self.previous, &self.last_content_hash]
            .into_iter()
            .flatten()
        {
            if !is_fingerprint(hash) {
                return Err(HandoverError::Malformed("invalid hash"));
            }
        }
        Ok(())
    }

    /// The exact signed bytes (DET-PAP-393).
    pub fn signing_payload(&self) -> Vec<u8> {
        let or_dash = |value: Option<String>| value.unwrap_or_else(|| "-".into());
        format!(
            "{PAYLOAD_DOMAIN}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.document_id,
            self.from,
            self.to,
            or_dash(self.previous.clone()),
            or_dash(self.last_version.map(|v| v.to_string())),
            or_dash(self.last_content_hash.clone()),
            self.timestamp,
        )
        .into_bytes()
    }

    /// Hash over payload and signature; the next statement links to it.
    pub fn hash(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.signing_payload());
        hasher.update(b"\n");
        hasher.update(self.signature.as_bytes());
        hex(&hasher.finalize())
    }

    /// The signature validates under `from`, and the fields are well formed.
    pub fn verify(&self) -> Result<(), HandoverError> {
        self.check_shape()?;
        let bad = HandoverError::BadSignature { position: 0 };
        let key: [u8; 32] = unhex(&self.from)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(bad.clone())?;
        let key = VerifyingKey::from_bytes(&key).map_err(|_| bad.clone())?;
        let signature: [u8; 64] = unhex(&self.signature)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(bad.clone())?;
        key.verify(&self.signing_payload(), &Signature::from_bytes(&signature))
            .map_err(|_| bad)
    }
}

/// Verify a document's whole chain and return its current maintainer: the
/// last statement's `to`, or `origin` when the chain is empty.
pub fn verify_chain(
    document_id: &str,
    origin: &str,
    chain: &[HandoverStatement],
) -> Result<String, HandoverError> {
    let mut maintainer = origin.to_string();
    let mut previous: Option<&HandoverStatement> = None;
    for (position, statement) in chain.iter().enumerate() {
        statement.verify().map_err(|error| match error {
            HandoverError::BadSignature { .. } => HandoverError::BadSignature { position },
            other => other,
        })?;
        if statement.document_id != document_id {
            return Err(HandoverError::OtherDocument { position });
        }
        match previous {
            None if statement.from != origin => return Err(HandoverError::WrongOrigin),
            Some(before) if statement.from != before.to => {
                return Err(HandoverError::BrokenLink { position })
            }
            _ => {}
        }
        if statement.previous != previous.map(HandoverStatement::hash) {
            return Err(HandoverError::WrongPrevious { position });
        }
        maintainer = statement.to.clone();
        previous = Some(statement);
    }
    Ok(maintainer)
}

/// The identity that created a document: the first hand-over's source, or
/// `node` when the document was never handed over (REQ-PAP-394).
pub fn origin<'a>(node: &'a str, chain: &'a [HandoverStatement]) -> &'a str {
    chain
        .first()
        .map(|statement| statement.from.as_str())
        .unwrap_or(node)
}

/// REQ-PAP-394 / DET-PAP-394: the originating author of the document line a
/// verified artifact continues, when that differs from its signer. The
/// artifact must carry a valid chain for its own document id that ends at the
/// signing author; anything else (no chain, a broken or unreadable chain, a
/// chain ending elsewhere) leaves the artifact on its signer's own line.
/// The chain sits inside the signed content, so the caller must have verified
/// the artifact first.
pub fn artifact_line(artifact: &str, document_id: &str, signer: &str) -> Option<String> {
    let chain = crate::share::handover_chain(artifact)?.ok()?;
    let first = chain.first()?;
    let maintainer = verify_chain(document_id, &first.from, &chain).ok()?;
    (maintainer == signer && first.from != signer).then(|| first.from.clone())
}

/// The version a maintainer's first own publication continues from: one more
/// than the last version the chain carries (REQ-PAP-393).
pub fn version_floor(chain: &[HandoverStatement]) -> Option<u64> {
    chain
        .last()
        .and_then(|statement| statement.last_version)
        .and_then(|version| version.checked_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn identity(dir: &TempDir, name: &str) -> NodeIdentity {
        // One profile directory per identity, as Papyrus keeps them.
        let profile = dir.path().join(name);
        std::fs::create_dir_all(&profile).unwrap();
        NodeIdentity::load_or_generate(&profile.join("node.key")).unwrap()
    }

    const DOC: &str = "abcdef01-0123456789abcdef0123456789abcdef";
    const HASH: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    // CONFORMANCE: REQ-PAP-393 / UT-PAP-935
    // COUNTEREXAMPLE: a statement that validates under the target's key, or whose payload omits a field, is accepted.
    #[test]
    fn ut_pap_935_statement_payload_signature_and_round_trip() {
        let dir = TempDir::new().unwrap();
        let (x, y) = (identity(&dir, "x.key"), identity(&dir, "y.key"));
        let last = LastPublication {
            version: Some(4),
            content_hash: Some(HASH.into()),
        };
        let statement = HandoverStatement::sign(
            &x,
            DOC,
            &y.fingerprint(),
            None,
            last,
            "2026-11-12T10:00:00Z".into(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(statement.signing_payload()).unwrap(),
            format!(
                "papyrus-handover-v1\n{DOC}\n{}\n{}\n-\n4\n{HASH}\n2026-11-12T10:00:00Z",
                x.fingerprint(),
                y.fingerprint()
            )
        );
        assert_eq!(statement.schema, 1);
        assert_eq!(statement.from, x.fingerprint());
        assert_eq!(statement.to, y.fingerprint());
        assert_eq!(statement.previous, None);
        assert_eq!(statement.last_version, Some(4));
        assert_eq!(statement.last_content_hash.as_deref(), Some(HASH));
        statement.verify().unwrap();
        let round: HandoverStatement =
            serde_json::from_str(&serde_json::to_string(&statement).unwrap()).unwrap();
        assert_eq!(round, statement);
        round.verify().unwrap();

        // Signed by the target instead of the source: refused.
        let mut forged = statement.clone();
        forged.signature = hex(&y.sign(&forged.signing_payload()).to_bytes());
        assert_eq!(
            forged.verify(),
            Err(HandoverError::BadSignature { position: 0 })
        );
        // Any field changed after signing: refused.
        for change in [
            |s: &mut HandoverStatement| s.last_version = Some(5),
            |s: &mut HandoverStatement| s.timestamp = "2026-11-12T10:00:01Z".into(),
            |s: &mut HandoverStatement| s.last_content_hash = None,
        ] {
            let mut changed = statement.clone();
            change(&mut changed);
            assert_eq!(
                changed.verify(),
                Err(HandoverError::BadSignature { position: 0 })
            );
        }
        // To itself: refused before signing.
        assert!(matches!(
            HandoverStatement::sign(
                &x,
                DOC,
                &x.fingerprint(),
                None,
                LastPublication::default(),
                "t".into()
            ),
            Err(HandoverError::Malformed(_))
        ));
    }

    // CONFORMANCE: REQ-PAP-393 / UT-PAP-935
    // COUNTEREXAMPLE: a reordered, re-rooted or relinked chain is accepted, or the maintainer is not the last target.
    #[test]
    fn ut_pap_935_chain_rules_name_each_failure() {
        let dir = TempDir::new().unwrap();
        let (x, y, z) = (
            identity(&dir, "x.key"),
            identity(&dir, "y.key"),
            identity(&dir, "z.key"),
        );
        let t = || "2026-11-12T10:00:00Z".to_string();
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[]).unwrap(),
            x.fingerprint()
        );
        let first = HandoverStatement::sign(
            &x,
            DOC,
            &y.fingerprint(),
            None,
            LastPublication::default(),
            t(),
        )
        .unwrap();
        let second = HandoverStatement::sign(
            &y,
            DOC,
            &z.fingerprint(),
            Some(&first),
            LastPublication::default(),
            t(),
        )
        .unwrap();
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), std::slice::from_ref(&first)).unwrap(),
            y.fingerprint()
        );
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[first.clone(), second.clone()]).unwrap(),
            z.fingerprint()
        );
        assert_eq!(
            verify_chain(DOC, &y.fingerprint(), std::slice::from_ref(&first)),
            Err(HandoverError::WrongOrigin)
        );
        assert_eq!(
            verify_chain(
                "ffffffff-0123456789abcdef0123456789abcdef",
                &x.fingerprint(),
                std::slice::from_ref(&first)
            ),
            Err(HandoverError::OtherDocument { position: 0 })
        );
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[second.clone(), first.clone()]),
            Err(HandoverError::WrongOrigin)
        );
        // z signs a statement as if it came after first, but from z.
        let relinked = HandoverStatement::sign(
            &z,
            DOC,
            &x.fingerprint(),
            Some(&first),
            LastPublication::default(),
            t(),
        )
        .unwrap();
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[first.clone(), relinked]),
            Err(HandoverError::BrokenLink { position: 1 })
        );
        let unlinked = HandoverStatement::sign(
            &y,
            DOC,
            &z.fingerprint(),
            None,
            LastPublication::default(),
            t(),
        )
        .unwrap();
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[first.clone(), unlinked]),
            Err(HandoverError::WrongPrevious { position: 1 })
        );
        let mut tampered = second.clone();
        tampered.to = x.fingerprint();
        assert_eq!(
            verify_chain(DOC, &x.fingerprint(), &[first, tampered]),
            Err(HandoverError::BadSignature { position: 1 })
        );
    }

    // CONFORMANCE: REQ-PAP-394 / UT-PAP-939
    // COUNTEREXAMPLE: a later maintainer's artifact is not placed on its creator's line, or a chain for another document, ending at someone else, unreadable or tampered places it there.
    #[test]
    fn ut_pap_939_artifact_line_follows_only_a_valid_chain_to_the_signer() {
        let dir = TempDir::new().unwrap();
        let (x, y, z) = (
            identity(&dir, "x.key"),
            identity(&dir, "y.key"),
            identity(&dir, "z.key"),
        );
        let standalone = format!(
            "<!doctype html><html><head></head>{}<p>Body</p>{}</html>",
            crate::store::BODY_OPEN,
            crate::store::BODY_CLOSE
        );
        let statement = HandoverStatement::sign(
            &x,
            DOC,
            &y.fingerprint(),
            None,
            LastPublication::default(),
            "2026-11-12T10:00:00Z".into(),
        )
        .unwrap();
        let with = |chain: &[HandoverStatement]| {
            crate::share::canonical_html_with_handovers(&standalone, chain)
        };
        let handed = with(std::slice::from_ref(&statement));
        assert_eq!(
            artifact_line(&handed, DOC, &y.fingerprint()),
            Some(x.fingerprint())
        );
        // The creator's own artifact, and one with no chain, stay on the signer's line.
        assert_eq!(artifact_line(&handed, DOC, &x.fingerprint()), None);
        assert_eq!(artifact_line(&with(&[]), DOC, &y.fingerprint()), None);
        // A chain for another document, or ending at someone else, does not apply.
        assert_eq!(
            artifact_line(
                &handed,
                "ffffffff-0123456789abcdef0123456789abcdef",
                &y.fingerprint()
            ),
            None
        );
        assert_eq!(artifact_line(&handed, DOC, &z.fingerprint()), None);
        // A tampered statement or an unreadable block does not apply.
        let mut tampered = statement.clone();
        tampered.to = z.fingerprint();
        assert_eq!(
            artifact_line(&with(&[tampered]), DOC, &z.fingerprint()),
            None
        );
        let unreadable = handed.replacen("\"schema\"", "\"schema", 1);
        assert_eq!(artifact_line(&unreadable, DOC, &y.fingerprint()), None);
        assert_eq!(
            origin(&y.fingerprint(), std::slice::from_ref(&statement)),
            x.fingerprint()
        );
        assert_eq!(origin(&y.fingerprint(), &[]), y.fingerprint());
    }

    // CONFORMANCE: REQ-PAP-393 / UT-PAP-935
    // COUNTEREXAMPLE: the first maintained version restarts at 0.
    #[test]
    fn ut_pap_935_version_floor_follows_the_last_statement() {
        let dir = TempDir::new().unwrap();
        let (x, y) = (identity(&dir, "x.key"), identity(&dir, "y.key"));
        assert_eq!(version_floor(&[]), None);
        let unpublished = HandoverStatement::sign(
            &x,
            DOC,
            &y.fingerprint(),
            None,
            LastPublication::default(),
            "t".into(),
        )
        .unwrap();
        assert_eq!(version_floor(std::slice::from_ref(&unpublished)), None);
        let published = HandoverStatement::sign(
            &x,
            DOC,
            &y.fingerprint(),
            None,
            LastPublication {
                version: Some(4),
                content_hash: Some(HASH.into()),
            },
            "t".into(),
        )
        .unwrap();
        assert_eq!(version_floor(&[published]), Some(5));
    }
}
