//! The speech checkpoint pin (DET-PAP-149, REQ-PAP-168).
//!
//! `docs/speech-checkpoint.json` is the sibling of `docs/native-checkpoint.json`,
//! extended with the declaration REQ-PAP-168 requires: the exact files and
//! byte sizes, recorded at pin time, so the space gate (DD-118) and the
//! models surface's size sentence need no network call. The pinned set is
//! the Mistral-native trio the pinned mistral.rs loader actually reads —
//! `params.json`, `tekken.json`, `consolidated.safetensors` — not the whole
//! published repository, which also carries a second, HF-format copy of the
//! weights that nothing in Papyrus loads. Parsing trusts the declaration
//! only when it is internally consistent: a pin whose `total_bytes`
//! disagrees with the sum of its files is rejected with the fact.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The pin ships inside the binary like every other static asset.
const SHIPPED_PIN: &str = include_str!("../../docs/speech-checkpoint.json");
const SHIPPED_NEMOTRON_PIN: &str = include_str!("../../docs/nemotron-asr-checkpoint.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PinnedFile {
    pub name: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// Verify `path` matches `file`'s exact byte length and, when pinned, SHA-256 digest.
pub fn verify_file_integrity(path: &Path, file: &PinnedFile) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let meta = crate::library_fs::metadata(path)
        .map_err(|err| format!("speech file {} unreadable: {err}", path.display()))?;
    if meta.len() != file.bytes {
        return Err(format!(
            "speech file {} size mismatch: expected {}, got {}",
            path.display(),
            file.bytes,
            meta.len()
        ));
    }
    let Some(expected) = &file.sha256 else {
        return Ok(());
    };
    let mut input = crate::library_fs::File::open(path)
        .map_err(|err| format!("speech file {} unreadable: {err}", path.display()))?;
    let mut digest = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|err| format!("speech file {} read failed: {err}", path.display()))?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    let actual: String = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if &actual != expected {
        return Err(format!(
            "speech file {} sha256 mismatch: expected {expected}, got {actual}",
            path.display()
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpeechPin {
    pub schema: u32,
    pub repo: String,
    pub revision: String,
    pub files: Vec<PinnedFile>,
    pub total_bytes: u64,
}

impl SpeechPin {
    /// Parse and validate a pin. Every rejection carries its fact — a broken
    /// declaration must never degrade into a default download (DET-PAP-149).
    pub fn parse(raw: &str) -> Result<Self, String> {
        let pin: SpeechPin = serde_json::from_str(raw)
            .map_err(|error| format!("speech checkpoint pin is not valid JSON: {error}"))?;
        if pin.schema != 1 {
            return Err(format!(
                "speech checkpoint pin declares unsupported schema {}",
                pin.schema
            ));
        }
        if pin.repo.is_empty() || !pin.repo.contains('/') {
            return Err(format!(
                "speech checkpoint pin repo '{}' is not an owner/name id",
                pin.repo
            ));
        }
        if pin.revision.len() != 40
            || !pin
                .revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!(
                "speech checkpoint pin revision '{}' is not a full commit id",
                pin.revision
            ));
        }
        if pin.files.is_empty() {
            return Err("speech checkpoint pin declares no files".into());
        }
        for file in &pin.files {
            if file.name.is_empty() || file.name.contains('/') || file.name.contains('\\') {
                return Err(format!(
                    "speech checkpoint pin file name '{}' is not a plain file name",
                    file.name
                ));
            }
            if let Some(sha) = &file.sha256 {
                if sha.len() != 64
                    || !sha
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                {
                    return Err(format!(
                        "speech checkpoint pin file '{}' sha256 must be 64 lowercase hex characters",
                        file.name
                    ));
                }
            }
        }
        let sum: u64 = pin.files.iter().map(|file| file.bytes).sum();
        if sum != pin.total_bytes {
            return Err(format!(
                "speech checkpoint pin total_bytes {} disagrees with the sum of its files {}",
                pin.total_bytes, sum
            ));
        }
        Ok(pin)
    }

    /// The pin compiled into this binary.
    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED_PIN)
    }

    /// The NVIDIA Nemotron 3.5 ASR pin compiled into this binary.
    pub fn shipped_nemotron() -> Result<Self, String> {
        Self::parse(SHIPPED_NEMOTRON_PIN)
    }

    /// Verify every file in `snapshot` against its pinned size and optional SHA-256 digest.
    pub fn verify_snapshot(&self, snapshot: &Path) -> Result<(), String> {
        for file in &self.files {
            verify_file_integrity(&snapshot.join(&file.name), file)?;
        }
        Ok(())
    }

    /// The cache snapshot directory this pin resolves to, under the same
    /// layout `preparation()` reads for the chat model.
    pub fn snapshot_dir(&self, hub_cache: &Path) -> PathBuf {
        hub_cache
            .join(format!("models--{}", self.repo.replace('/', "--")))
            .join("snapshots")
            .join(&self.revision)
    }

    /// Residency is filesystem state, derived on demand (REQ-PAP-063):
    /// every pinned file present at its pinned size. Returns the snapshot
    /// directory when resident so the caller can hand the engine a local
    /// path rather than a repository id.
    pub fn resident_snapshot(&self, hub_cache: &Path) -> Option<PathBuf> {
        let snapshot = self.snapshot_dir(hub_cache);
        files_resident(&snapshot, &self.files).then_some(snapshot)
    }
}

/// The shared residency check: every declared file present at its declared
/// size. Used for the current pin and — through the ledger's archived
/// declarations — for a superseded checkpoint that must keep serving while
/// its successor downloads (REQ-PAP-167).
pub fn files_resident(snapshot: &Path, files: &[PinnedFile]) -> bool {
    !files.is_empty()
        && files.iter().all(|file| {
            crate::library_fs::metadata(snapshot.join(&file.name))
                .map(|meta| meta.is_file() && meta.len() == file.bytes)
                .unwrap_or(false)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(pin: &SpeechPin, cache: &Path, truncate: Option<&str>, skip: Option<&str>) {
        let snapshot = pin.snapshot_dir(cache);
        crate::library_fs::create_dir_all(&snapshot).unwrap();
        for file in &pin.files {
            if Some(file.name.as_str()) == skip {
                continue;
            }
            let bytes = if Some(file.name.as_str()) == truncate {
                file.bytes.saturating_sub(1)
            } else {
                file.bytes
            };
            // Sparse staging: set_len writes no real data, so even the
            // weight-sized file costs nothing on APFS.
            let handle = crate::library_fs::File::create(snapshot.join(&file.name)).unwrap();
            handle.set_len(bytes).unwrap();
        }
    }

    /// UT-PAP-191 (pin half): the shipped pin is internally consistent, an
    /// inconsistent pin is rejected with the fact, and residency follows the
    /// declared files byte for byte.
    #[test]
    fn ut_pap_191_pin_declares_and_residency_follows_the_declaration() {
        // 1. The shipped pin parses: schema 1, an owner/name repo, a full
        //    revision, at least one file, and a total equal to the sum.
        let shipped = SpeechPin::shipped().expect("the shipped pin is valid");
        assert_eq!(shipped.schema, 1);
        assert!(shipped.repo.contains('/'));
        assert_eq!(shipped.revision.len(), 40);
        assert!(!shipped.files.is_empty());
        assert_eq!(
            shipped.files.iter().map(|f| f.bytes).sum::<u64>(),
            shipped.total_bytes
        );

        // 2. A disagreeing total is rejected with the fact.
        let mut lying = serde_json::from_str::<serde_json::Value>(SHIPPED_PIN).unwrap();
        lying["total_bytes"] = serde_json::json!(1);
        let refusal = SpeechPin::parse(&lying.to_string()).unwrap_err();
        assert!(refusal.contains("disagrees with the sum"), "{refusal}");

        // A short revision, a bare repo name, an empty file list, and a
        // path-shaped file name are each rejected.
        for (field, value) in [
            ("revision", serde_json::json!("abc123")),
            ("repo", serde_json::json!("voxtral")),
            ("files", serde_json::json!([])),
        ] {
            let mut broken = serde_json::from_str::<serde_json::Value>(SHIPPED_PIN).unwrap();
            broken[field] = value;
            assert!(SpeechPin::parse(&broken.to_string()).is_err(), "{field}");
        }
        let mut traversal = serde_json::from_str::<serde_json::Value>(SHIPPED_PIN).unwrap();
        traversal["files"][0]["name"] = serde_json::json!("../escape");
        assert!(SpeechPin::parse(&traversal.to_string()).is_err());

        // 3. Residency: all pinned files at pinned sizes -> resident, and the
        //    resolved snapshot is the pin's own directory; one truncated ->
        //    not resident; one missing -> not resident.
        let pin = SpeechPin::parse(
            r#"{ "schema": 1, "repo": "acme/tiny-asr",
                 "revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                 "files": [ { "name": "params.json", "bytes": 64 },
                            { "name": "weights.safetensors", "bytes": 4096 } ],
                 "total_bytes": 4160 }"#,
        )
        .unwrap();
        let cache = tempfile::TempDir::new().unwrap();
        stage(&pin, cache.path(), None, None);
        let snapshot = pin
            .resident_snapshot(cache.path())
            .expect("fully staged pin is resident");
        assert_eq!(snapshot, pin.snapshot_dir(cache.path()));

        stage(&pin, cache.path(), Some("weights.safetensors"), None);
        assert!(pin.resident_snapshot(cache.path()).is_none());

        crate::library_fs::remove_file(snapshot.join("params.json")).unwrap();
        stage(&pin, cache.path(), None, Some("params.json"));
        assert!(pin.resident_snapshot(cache.path()).is_none());
    }

    #[test]
    fn ut_pap_191_nemotron_pin_and_sha256_verification() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-191
        // COUNTEREXAMPLE: a malformed SHA-256 digest in a pin parses cleanly or a tampered file passes snapshot integrity verification.
        let nemotron = SpeechPin::shipped_nemotron().expect("shipped nemotron pin is valid");
        assert_eq!(nemotron.schema, 1);
        assert_eq!(nemotron.repo, "nvidia/nemotron-3.5-asr-streaming-0.6b");
        assert_eq!(nemotron.revision.len(), 40);
        assert_eq!(nemotron.files.len(), 1);
        let expected_sha = nemotron.files[0]
            .sha256
            .as_ref()
            .expect("nemotron checkpoint pins sha256");
        assert_eq!(expected_sha.len(), 64);
        assert_eq!(nemotron.files[0].bytes, nemotron.total_bytes);

        for bad_sha in ["abcd", &"F".repeat(64), &"g".repeat(64)] {
            let mut raw = serde_json::from_str::<serde_json::Value>(SHIPPED_NEMOTRON_PIN).unwrap();
            raw["files"][0]["sha256"] = serde_json::json!(bad_sha);
            assert!(
                SpeechPin::parse(&raw.to_string()).is_err(),
                "bad sha {bad_sha}"
            );
        }

        use sha2::{Digest, Sha256};
        let bytes = b"nemotron-asr-fixture-bytes";
        let good_sha: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let pin = SpeechPin::parse(
            &serde_json::json!({
                "schema": 1,
                "repo": "nvidia/nemotron-3.5-asr-streaming-0.6b",
                "revision": "b".repeat(40),
                "files": [{ "name": "model.gguf", "bytes": bytes.len(), "sha256": good_sha }],
                "total_bytes": bytes.len()
            })
            .to_string(),
        )
        .unwrap();
        let cache = tempfile::TempDir::new().unwrap();
        let snapshot = pin.snapshot_dir(cache.path());
        crate::library_fs::create_dir_all(&snapshot).unwrap();
        crate::library_fs::write(snapshot.join("model.gguf"), bytes).unwrap();
        pin.verify_snapshot(&snapshot).unwrap();

        let mut tampered = bytes.to_vec();
        tampered[0] ^= 0xff;
        crate::library_fs::write(snapshot.join("model.gguf"), &tampered).unwrap();
        assert!(pin.verify_snapshot(&snapshot).is_err());
    }
}
