//! Consent-based known-author continuity (DET-PAP-046, REQ-PAP-076).
//!
//! Cryptographic verification remains pure in `ledger::proof`. This module is
//! entered only after a `Verified` verdict, and persists only identities the
//! user explicitly remembered or already accepted as a signed P2P peer.

use crate::library_fs::{self as fs, OpenOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ledger::proof::{self, Verdict};
use crate::ledger::LedgerEntry;
use crate::p2p::PeerInfo;

const STORE_VERSION: u8 = 1;
const MAX_LABEL_CHARS: usize = 80;

#[derive(Debug)]
pub enum AuthorError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
    Conflict(String),
}

impl std::fmt::Display for AuthorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "known-author storage error: {error}"),
            Self::Json(error) => write!(f, "known-author data error: {error}"),
            Self::Invalid(message) | Self::Conflict(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for AuthorError {}

impl From<std::io::Error> for AuthorError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for AuthorError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KnownAuthor {
    pub fingerprint: String,
    pub label: String,
    pub first_seen: String,
    pub last_seen: String,
    #[serde(default)]
    pub artifact_ids: BTreeSet<String>,
    #[serde(default)]
    pub remembered_from_verified_document: bool,
    #[serde(default)]
    pub authenticated_p2p: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AuthorView {
    pub fingerprint: String,
    pub label: String,
    pub first_seen: String,
    pub last_seen: String,
    pub verified_count: usize,
    pub provenance: Vec<String>,
}

impl From<&KnownAuthor> for AuthorView {
    fn from(author: &KnownAuthor) -> Self {
        let mut provenance = Vec::new();
        if author.remembered_from_verified_document {
            provenance.push("remembered_from_verified_document".to_string());
        }
        if author.authenticated_p2p {
            provenance.push("authenticated_p2p".to_string());
        }
        Self {
            fingerprint: author.fingerprint.clone(),
            label: author.label.clone(),
            first_seen: author.first_seen.clone(),
            last_seen: author.last_seen.clone(),
            verified_count: author.artifact_ids.len(),
            provenance,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct AuthorFile {
    version: u8,
    authors: BTreeMap<String, KnownAuthor>,
}

impl Default for AuthorFile {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            authors: BTreeMap::new(),
        }
    }
}

#[derive(Clone)]
pub struct AuthorStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl AuthorStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("authors.json"),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, fingerprint: &str) -> Result<Option<AuthorView>, AuthorError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        let file = self.read()?;
        Ok(file.authors.get(fingerprint).map(AuthorView::from))
    }

    /// Record explicit consent, but only after independently re-verifying the
    /// exact raw artifact supplied to the endpoint (REQ-PAP-076).
    pub fn remember(
        &self,
        artifact: &[u8],
        label: &str,
        peer: Option<&PeerInfo>,
    ) -> Result<AuthorView, AuthorError> {
        let label = validate_user_label(label)?;
        let presented = proof::verify_presented(artifact);
        if presented.verdict != Verdict::Verified {
            return Err(AuthorError::Invalid(format!(
                "cannot remember an author from a {} document: {}",
                verdict_name(presented.verdict),
                presented.detail
            )));
        }
        let entry = presented.entry.expect("verified proof has an entry");
        if peer.is_some_and(|known| known.identity != entry.author) {
            return Err(AuthorError::Invalid(
                "peer identity does not match the verified signing key".into(),
            ));
        }

        let _guard = self.guard()?;
        let mut file = self.read()?;
        reject_label_collision(&file.authors, &entry.author, &label)?;
        let now = crate::store::now_rfc3339();
        let id = artifact_id(&entry);
        let author = file
            .authors
            .entry(entry.author.clone())
            .or_insert_with(|| KnownAuthor {
                fingerprint: entry.author.clone(),
                label: label.clone(),
                first_seen: now.clone(),
                last_seen: now.clone(),
                artifact_ids: BTreeSet::new(),
                remembered_from_verified_document: false,
                authenticated_p2p: false,
            });
        author.label = peer.map_or(label, |known| known.label.trim().to_string());
        author.last_seen = now;
        author.artifact_ids.insert(id);
        author.remembered_from_verified_document = true;
        if peer.is_some() {
            author.authenticated_p2p = true;
        }
        let view = AuthorView::from(&*author);
        self.write(&file)?;
        Ok(view)
    }

    /// Remember a verified Store author without failing when the Store's
    /// display name exceeds 80 characters or collides with another local author
    /// (issue #1852, DET-PAP-422).
    pub fn remember_disambiguated(
        &self,
        artifact: &[u8],
        preferred_label: &str,
        peer: Option<&PeerInfo>,
    ) -> Result<AuthorView, AuthorError> {
        let presented = proof::verify_presented(artifact);
        if presented.verdict != Verdict::Verified {
            return Err(AuthorError::Invalid(format!(
                "cannot remember an author from a {} document: {}",
                verdict_name(presented.verdict),
                presented.detail
            )));
        }
        let entry = presented.entry.expect("verified proof has an entry");
        if peer.is_some_and(|known| known.identity != entry.author) {
            return Err(AuthorError::Invalid(
                "peer identity does not match the verified signing key".into(),
            ));
        }

        let _guard = self.guard()?;
        let mut file = self.read()?;
        let short_fp = &entry.author[..8];
        let base_raw = preferred_label.trim();
        let fallback_label = if base_raw.is_empty() {
            format!("{short_fp}…{}", &entry.author[entry.author.len() - 8..])
        } else {
            base_raw.chars().take(MAX_LABEL_CHARS).collect::<String>()
        };
        let resolved_label = if let Some(known) = peer {
            known.label.trim().chars().take(MAX_LABEL_CHARS).collect()
        } else if let Some(existing) = file.authors.get(&entry.author) {
            existing.label.clone()
        } else if file.authors.values().any(|other| {
            other.fingerprint != entry.author && other.label.eq_ignore_ascii_case(&fallback_label)
        }) {
            let suffix = format!(" ({short_fp})");
            let max_stem = MAX_LABEL_CHARS.saturating_sub(suffix.chars().count());
            let stem: String = fallback_label.chars().take(max_stem).collect();
            format!("{stem}{suffix}")
        } else {
            fallback_label
        };

        let now = crate::store::now_rfc3339();
        let id = artifact_id(&entry);
        let author = file
            .authors
            .entry(entry.author.clone())
            .or_insert_with(|| KnownAuthor {
                fingerprint: entry.author.clone(),
                label: resolved_label.clone(),
                first_seen: now.clone(),
                last_seen: now.clone(),
                artifact_ids: BTreeSet::new(),
                remembered_from_verified_document: false,
                authenticated_p2p: false,
            });
        author.label = resolved_label;
        author.last_seen = now;
        author.artifact_ids.insert(id);
        author.remembered_from_verified_document = true;
        if peer.is_some() {
            author.authenticated_p2p = true;
        }
        let view = AuthorView::from(&*author);
        self.write(&file)?;
        Ok(view)
    }

    /// Enrich a successful verification only when the identity has already
    /// been consented to directly or exists as a saved P2P peer. Unknown keys
    /// are deliberately read-only.
    pub fn observe_known(
        &self,
        entry: &LedgerEntry,
        peer: Option<&PeerInfo>,
    ) -> Result<Option<AuthorView>, AuthorError> {
        validate_fingerprint(&entry.author)?;
        if peer.is_some_and(|known| known.identity != entry.author) {
            return Err(AuthorError::Invalid(
                "peer identity does not match the verified signing key".into(),
            ));
        }
        let _guard = self.guard()?;
        let mut file = self.read()?;
        if !file.authors.contains_key(&entry.author) && peer.is_none() {
            return Ok(None);
        }

        let now = crate::store::now_rfc3339();
        let id = artifact_id(entry);
        let author = file.authors.entry(entry.author.clone()).or_insert_with(|| {
            let known = peer.expect("a missing author requires a peer");
            KnownAuthor {
                fingerprint: entry.author.clone(),
                label: known.label.trim().to_string(),
                first_seen: known.first_seen.clone(),
                last_seen: now.clone(),
                artifact_ids: BTreeSet::new(),
                remembered_from_verified_document: false,
                authenticated_p2p: true,
            }
        });
        if let Some(known) = peer {
            author.label = known.label.trim().to_string();
            author.authenticated_p2p = true;
        }
        author.last_seen = now;
        author.artifact_ids.insert(id);
        let view = AuthorView::from(&*author);
        self.write(&file)?;
        Ok(Some(view))
    }

    /// Reject a new local name before a peer or author write can create an
    /// ambiguous device-local presentation. Fingerprints remain authoritative.
    pub fn ensure_label_available(
        &self,
        fingerprint: &str,
        label: &str,
    ) -> Result<(), AuthorError> {
        validate_fingerprint(fingerprint)?;
        let label = validate_user_label(label)?;
        let _guard = self.guard()?;
        let file = self.read()?;
        reject_label_collision(&file.authors, fingerprint, &label)
    }

    /// Keep an existing author presentation synchronized after a peer rename.
    /// This never creates a record: an unobserved peer remains outside the
    /// author-continuity store until its valid artifact is verified.
    pub fn sync_peer_label(&self, fingerprint: &str, label: &str) -> Result<(), AuthorError> {
        validate_fingerprint(fingerprint)?;
        let label = validate_user_label(label)?;
        let _guard = self.guard()?;
        let mut file = self.read()?;
        reject_label_collision(&file.authors, fingerprint, &label)?;
        let Some(author) = file.authors.get_mut(fingerprint) else {
            return Ok(());
        };
        if author.label == label {
            return Ok(());
        }
        author.label = label;
        author.authenticated_p2p = true;
        self.write(&file)
    }

    fn guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, AuthorError> {
        self.lock
            .lock()
            .map_err(|_| AuthorError::Invalid("known-author store lock poisoned".into()))
    }

    fn read(&self) -> Result<AuthorFile, AuthorError> {
        if !self.path.exists() {
            return Ok(AuthorFile::default());
        }
        let file: AuthorFile = serde_json::from_slice(&fs::read(&self.path)?)?;
        if file.version != STORE_VERSION {
            return Err(AuthorError::Invalid(format!(
                "unsupported known-author store version {}",
                file.version
            )));
        }
        for (fingerprint, author) in &file.authors {
            validate_fingerprint(fingerprint)?;
            if fingerprint != &author.fingerprint {
                return Err(AuthorError::Invalid(
                    "known-author map key does not match its fingerprint".into(),
                ));
            }
            validate_stored_label(author)?;
        }
        Ok(file)
    }

    fn write(&self, file: &AuthorFile) -> Result<(), AuthorError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(file)?;
        let tmp = self.path.with_extension("json.tmp");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&tmp)?;
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&tmp)?;
        output.write_all(&bytes)?;
        output.sync_all()?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

fn artifact_id(entry: &LedgerEntry) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"papyrus-known-author-artifact-v1\0");
    hasher.update(entry.author.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry.document_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry.index.to_be_bytes());
    hasher.update(b"\0");
    hasher.update(entry.content_hash.as_bytes());
    hex(&hasher.finalize())
}

fn validate_fingerprint(value: &str) -> Result<(), AuthorError> {
    if value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(AuthorError::Invalid(
            "author fingerprint must be 64 lowercase hexadecimal characters".into(),
        ))
    }
}

fn validate_user_label(value: &str) -> Result<String, AuthorError> {
    let label = value.trim();
    let length = label.chars().count();
    if length == 0 {
        return Err(AuthorError::Invalid("author name cannot be empty".into()));
    }
    if length > MAX_LABEL_CHARS {
        return Err(AuthorError::Invalid(format!(
            "author name is longer than {MAX_LABEL_CHARS} characters"
        )));
    }
    Ok(label.to_string())
}

fn validate_stored_label(author: &KnownAuthor) -> Result<(), AuthorError> {
    let length = author.label.chars().count();
    if length > MAX_LABEL_CHARS || (length == 0 && !author.authenticated_p2p) {
        return Err(AuthorError::Invalid(
            "known-author store contains an invalid local name".into(),
        ));
    }
    Ok(())
}

fn reject_label_collision(
    authors: &BTreeMap<String, KnownAuthor>,
    fingerprint: &str,
    label: &str,
) -> Result<(), AuthorError> {
    if let Some(other) = authors.values().find(|author| {
        author.fingerprint != fingerprint && author.label.eq_ignore_ascii_case(label)
    }) {
        return Err(AuthorError::Conflict(format!(
            "the local name ‘{label}’ already belongs to signing key {}; this is a different key",
            other.fingerprint
        )));
    }
    Ok(())
}

fn verdict_name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Verified => "verified",
        Verdict::Tampered => "tampered",
        Verdict::BadSignature => "bad_signature",
        Verdict::Unsigned => "unsigned",
        Verdict::Malformed => "malformed",
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing to a String cannot fail");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::identity::NodeIdentity;
    use crate::ledger::Ledger;
    use tempfile::TempDir;

    fn artifact(root: &Path, identity: &NodeIdentity, document: &str, body: &str) -> String {
        let ledger = Ledger::new(root.join(format!("{document}.jsonl")));
        let entry = ledger
            .record(
                identity,
                document,
                body.as_bytes(),
                crate::store::now_rfc3339(),
            )
            .unwrap();
        proof::embed(body, &entry).unwrap()
    }

    #[test]
    fn ut_pap_053_known_author_consent_deduplication_and_failure_paths() {
        let root = TempDir::new().unwrap();
        let a_root = root.path().join("a");
        let b_root = root.path().join("b");
        let recipient_root = root.path().join("recipient");
        fs::create_dir_all(&a_root).unwrap();
        fs::create_dir_all(&b_root).unwrap();
        fs::create_dir_all(&recipient_root).unwrap();
        let identity_a = NodeIdentity::load_or_generate(&a_root.join("node.key")).unwrap();
        let identity_b = NodeIdentity::load_or_generate(&b_root.join("node.key")).unwrap();
        let a1 = artifact(
            &a_root,
            &identity_a,
            "a-document",
            "<html><body>A1</body></html>",
        );
        let a2 = artifact(
            &a_root,
            &identity_a,
            "a-document-2",
            "<html><body>A2</body></html>",
        );
        let b1 = artifact(
            &b_root,
            &identity_b,
            "b-document",
            "<html><body>B1</body></html>",
        );
        let store = AuthorStore::new(&recipient_root);

        let a_entry = proof::verify_presented(a1.as_bytes()).entry.unwrap();
        assert!(store.observe_known(&a_entry, None).unwrap().is_none());
        assert!(!store.path().exists(), "unknown verification is read-only");

        let first = store.remember(a1.as_bytes(), "Alice", None).unwrap();
        assert_eq!(first.verified_count, 1);
        assert!(first
            .provenance
            .contains(&"remembered_from_verified_document".to_string()));
        let first_seen = first.first_seen.clone();
        let repeated = store.observe_known(&a_entry, None).unwrap().unwrap();
        assert_eq!(repeated.verified_count, 1, "repeat is deduplicated");
        assert_eq!(repeated.first_seen, first_seen);

        let a2_entry = proof::verify_presented(a2.as_bytes()).entry.unwrap();
        assert_eq!(
            store
                .observe_known(&a2_entry, None)
                .unwrap()
                .unwrap()
                .verified_count,
            2
        );
        assert_eq!(
            store.get(&a_entry.author).unwrap().unwrap().verified_count,
            2
        );
        let reloaded = AuthorStore::new(&recipient_root);
        assert_eq!(
            reloaded
                .get(&a_entry.author)
                .unwrap()
                .unwrap()
                .verified_count,
            2,
            "a fresh store instance loads the persisted continuity record"
        );

        let before = fs::read(store.path()).unwrap();
        let collision = store.remember(b1.as_bytes(), "alice", None).unwrap_err();
        assert!(matches!(collision, AuthorError::Conflict(_)));
        assert_eq!(fs::read(store.path()).unwrap(), before);

        for invalid in [
            b"<html><body>unsigned</body></html>".as_slice(),
            b"\xff\xfe\x00".as_slice(),
            b"<script type=\"application/papyrus-ledger+json\" data-papyrus-proof>{}</script>"
                .as_slice(),
        ] {
            assert!(store.remember(invalid, "Mallory", None).is_err());
            assert_eq!(fs::read(store.path()).unwrap(), before);
        }

        let mut tampered = a1.clone();
        tampered = tampered.replace("A1", "changed");
        assert!(store
            .remember(tampered.as_bytes(), "Mallory", None)
            .is_err());
        assert_eq!(fs::read(store.path()).unwrap(), before);
    }
}
