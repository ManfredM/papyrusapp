//! The generation manifest and portable paths (DET-PAP-370, REQ-PAP-372).

use std::collections::HashSet;

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use serde::{Deserialize, Serialize};
use unicode_normalization::is_nfc;

use super::keys::{VaultKey, UNREADABLE};

pub const FORMAT: &str = "papyrus-vault-manifest-v1";
const MANIFEST_MAGIC: &[u8; 4] = b"PVM1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    /// The owner's permission bits only; restore maps them to owner-only access.
    pub mode: u32,
    pub sha256: String,
    pub chunks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub generation_id: String,
    #[serde(default)]
    pub generation_seq: u64,
    pub created_ms: u64,
    pub app_version: String,
    pub identities: usize,
    pub documents: usize,
    pub files: Vec<FileEntry>,
}

/// Reject snapshot manifests whose monotonic `generation_seq` or `created_ms` falls
/// below this computer's local high-water floor for that Vault (REQ-PAP-372, REQ-PAP-374).
pub fn verify_generation_monotonic(
    manifest: &Manifest,
    min_seq: u64,
    min_created_ms: u64,
) -> Result<(), String> {
    if min_seq > 0 && manifest.generation_seq < min_seq {
        return Err(UNREADABLE.into());
    }
    if min_created_ms > 0 && manifest.created_ms < min_created_ms {
        return Err(UNREADABLE.into());
    }
    Ok(())
}

impl Manifest {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
    /// Every distinct chunk id, in first-use order.
    pub fn chunk_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.files
            .iter()
            .flat_map(|file| file.chunks.iter())
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect()
    }
}

const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

fn reserved(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return true;
    }
    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

/// Accept a path only if every supported operating system can create it.
pub fn portable(path: &str) -> Result<(), String> {
    let refuse = || {
        Err(format!("{path} cannot be backed up: its name cannot be stored on every computer Papyrus supports"))
    };
    if path.is_empty() || path.starts_with('/') || !is_nfc(path) {
        return refuse();
    }
    for part in path.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.chars().any(|c| {
                matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*' | '\0') || c.is_control()
            })
            || part.ends_with(' ')
            || part.ends_with('.')
            || reserved(part)
        {
            return refuse();
        }
    }
    Ok(())
}

/// Refuse paths that collide when letter case is ignored.
pub fn case_collision(paths: impl IntoIterator<Item = impl AsRef<str>>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for path in paths {
        let folded = path.as_ref().to_lowercase();
        if !seen.insert(folded) {
            return Err(format!(
                "{} cannot be backed up: another file has the same name apart from letter case",
                path.as_ref()
            ));
        }
    }
    Ok(())
}

fn aad(account_id: &str, generation_id: &str) -> Vec<u8> {
    format!("{account_id}\n{generation_id}").into_bytes()
}

/// `PVM1` ‖ nonce ‖ AES-256-GCM of the JSON manifest, AAD = `<account>\n<generation>`.
pub fn seal(vault: &VaultKey, account_id: &str, manifest: &Manifest) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(manifest).map_err(|error| error.to_string())?;
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    let key = vault.manifest_key();
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let sealed = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &json,
                aad: &aad(account_id, &manifest.generation_id),
            },
        )
        .map_err(|_| "cannot encrypt the manifest".to_string())?;
    let mut out = Vec::with_capacity(16 + sealed.len());
    out.extend_from_slice(MANIFEST_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Decrypt a manifest object for the expected Vault and generation, and
/// check its format and every path.
pub fn open(
    vault: &VaultKey,
    account_id: &str,
    generation_id: &str,
    object: &[u8],
) -> Result<Manifest, String> {
    if object.len() < 32 || &object[..4] != MANIFEST_MAGIC {
        return Err(UNREADABLE.into());
    }
    let nonce: [u8; 12] = object[4..16].try_into().expect("12 bytes");
    let key = vault.manifest_key();
    let cipher = Aes256Gcm::new_from_slice(key.expose()).expect("AES-256 accepts a 32-byte key");
    let json = cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &object[16..],
                aad: &aad(account_id, generation_id),
            },
        )
        .map_err(|_| UNREADABLE.to_string())?;
    let manifest: Manifest = serde_json::from_slice(&json).map_err(|_| UNREADABLE.to_string())?;
    if manifest.format != FORMAT || manifest.generation_id != generation_id {
        return Err(UNREADABLE.into());
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> VaultKey {
        VaultKey::from_bytes(std::array::from_fn(|i| i as u8))
    }

    fn sample() -> Manifest {
        Manifest {
            format: FORMAT.into(),
            generation_id: "gen-sentinel-0001".into(),
            generation_seq: 1,
            created_ms: 1_762_430_400_123,
            app_version: "9.8.7-sentinel".into(),
            identities: 3,
            documents: 17,
            files: vec![
                FileEntry {
                    path: "identities/profiles/ab/documents/x.json".into(),
                    size: 4321,
                    mode: 0o600,
                    sha256: "aa".repeat(32),
                    chunks: vec!["11".repeat(32), "22".repeat(32)],
                },
                FileEntry {
                    path: "identities/profiles/ab/node.key".into(),
                    size: 64,
                    mode: 0o400,
                    sha256: "bb".repeat(32),
                    chunks: vec!["33".repeat(32)],
                },
            ],
        }
    }

    #[test]
    fn ut_pap_887_the_manifest_keeps_every_field_and_opens_only_for_its_vault_and_generation() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-887
        // COUNTEREXAMPLE: a manifest field is dropped, or a manifest moved to another Vault or generation decrypts.
        let vault = vault();
        let original = sample();
        let sealed = seal(&vault, "account-a", &original).unwrap();
        assert_eq!(&sealed[..4], b"PVM1");
        assert!(!String::from_utf8_lossy(&sealed).contains("identities/profiles"));
        let opened = open(&vault, "account-a", "gen-sentinel-0001", &sealed).unwrap();
        assert_eq!(opened.format, FORMAT);
        assert_eq!(opened.generation_id, "gen-sentinel-0001");
        assert_eq!(opened.generation_seq, 1);
        assert_eq!(opened.created_ms, 1_762_430_400_123);
        assert_eq!(opened.app_version, "9.8.7-sentinel");
        assert_eq!(opened.identities, 3);
        assert_eq!(opened.documents, 17);
        assert_eq!(opened.files.len(), 2);
        for (got, want) in opened.files.iter().zip(&original.files) {
            assert_eq!(got.path, want.path);
            assert_eq!(got.size, want.size);
            assert_eq!(got.mode, want.mode);
            assert_eq!(got.sha256, want.sha256);
            assert_eq!(got.chunks, want.chunks);
        }
        assert_eq!(opened.bytes(), 4385);
        assert_eq!(
            opened.chunk_ids(),
            vec!["11".repeat(32), "22".repeat(32), "33".repeat(32)]
        );
        assert_eq!(
            open(&vault, "account-b", "gen-sentinel-0001", &sealed),
            Err(UNREADABLE.into())
        );
        assert_eq!(
            open(&vault, "account-a", "gen-other", &sealed),
            Err(UNREADABLE.into())
        );
        assert_eq!(
            open(
                &VaultKey::generate().unwrap(),
                "account-a",
                "gen-sentinel-0001",
                &sealed
            ),
            Err(UNREADABLE.into())
        );
        let mut tampered = sealed.clone();
        tampered[30] ^= 1;
        assert_eq!(
            open(&vault, "account-a", "gen-sentinel-0001", &tampered),
            Err(UNREADABLE.into())
        );
    }

    #[test]
    fn ut_pap_887_portable_accepts_only_paths_every_system_can_create() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-887
        // COUNTEREXAMPLE: a path that one supported system cannot create is accepted.
        assert!(portable("identities/profiles/ab/documents/x.json").is_ok());
        assert!(portable("published/Café.html").is_ok());
        for bad in [
            "",
            "/abs",
            "a//b",
            "a/./b",
            "a/../b",
            ".",
            "..",
            "a\\b",
            "a:b",
            "a\0b",
            "a\u{1}b",
            "trailing ",
            "trailing.",
            "CON",
            "con.txt",
            "com1.txt",
            "Lpt9",
            "dir/AUX/x",
            "nul.json",
            "CON .txt",
            "CONIN$",
            "conout$.log",
            "wild*card",
            "question?mark",
            "pipe|name",
            "<angle>",
            "\"quote\"",
            "Cafe\u{301}.html",
        ] {
            assert!(portable(bad).is_err(), "{bad:?} should be refused");
        }
        for fine in ["COM0", "com10.txt", "console.json", "LPT", "auxiliary.json"] {
            assert!(portable(fine).is_ok(), "{fine:?} should be accepted");
        }
        assert!(case_collision(["A/x", "b/x"]).is_ok());
        assert!(case_collision(["A/x", "a/x"]).is_err());
    }
}
