//! Machine-local Vault state (SYS-PAP-218, DET-PAP-371..373). It lives in
//! `vault/` beside `Library Copies`, outside the library, so a restored
//! library never believes it is the writer of the Vault it came from.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationHighWater {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub created_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastBackup {
    pub generation_id: String,
    #[serde(default)]
    pub generation_seq: u64,
    #[serde(default)]
    pub created_ms: u64,
    pub finished_ms: u64,
    pub files: usize,
    pub bytes: u64,
    #[serde(default)]
    pub identities: usize,
    #[serde(default)]
    pub documents: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// A stable code the page maps to plain text (`vault_full`, `failed`, …).
    pub code: String,
    pub reason: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultState {
    pub account_id: Option<String>,
    pub fingerprint: Option<String>,
    pub store_origin: Option<String>,
    /// The Vault makes backups from this computer.
    pub enabled: bool,
    /// The recovery code was shown and not yet confirmed as saved.
    pub awaiting_recovery_confirmation: bool,
    /// This computer holds the writer role.
    pub writer: bool,
    /// The library here was restored from the Vault.
    pub restored: bool,
    /// The Vault's copy is being removed at the Store.
    pub removing: bool,
    pub last_backup: Option<LastBackup>,
    pub last_failure: Option<Failure>,
    /// Signature of the library walk the last committed generation came from.
    pub committed_signature: Option<String>,
    pub last_attempt_ms: Option<u64>,
    /// When the current recovery code was confirmed as saved.
    pub code_saved_ms: Option<u64>,
    /// Per-Vault monotonic high-water generation floor (issue #2019).
    #[serde(default)]
    pub seen_generations: BTreeMap<String, GenerationHighWater>,
}

impl VaultState {
    pub fn generation_floor(&self, account_id: &str) -> GenerationHighWater {
        let mut floor = self
            .seen_generations
            .get(account_id)
            .copied()
            .unwrap_or_default();
        if self.account_id.as_deref() == Some(account_id) {
            if let Some(last) = &self.last_backup {
                floor.seq = floor.seq.max(last.generation_seq);
                floor.created_ms = floor.created_ms.max(last.created_ms);
            }
        }
        floor
    }

    pub fn note_generation(&mut self, account_id: &str, seq: u64, created_ms: u64) {
        let entry = self
            .seen_generations
            .entry(account_id.to_string())
            .or_default();
        entry.seq = entry.seq.max(seq);
        entry.created_ms = entry.created_ms.max(created_ms);
    }
}

pub fn directory(support: &Path) -> PathBuf {
    support.join("vault")
}

fn file(support: &Path) -> PathBuf {
    directory(support).join("state.json")
}

pub fn load(support: &Path) -> VaultState {
    std::fs::read(file(support))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save(support: &Path, state: &VaultState) -> Result<(), String> {
    static NEXT_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = directory(support);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot keep the Vault state: {error}"))?;
    owner_only_directory(&dir);
    let mut rand_bytes = [0u8; 8];
    let _ = getrandom::fill(&mut rand_bytes);
    let seq = NEXT_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temporary = dir.join(format!(
        ".state-{}-{seq}-{:016x}.tmp",
        std::process::id(),
        u64::from_le_bytes(rand_bytes)
    ));
    let bytes = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut handle = options
        .open(&temporary)
        .map_err(|error| format!("cannot keep the Vault state: {error}"))?;
    std::io::Write::write_all(&mut handle, &bytes)
        .map_err(|error| format!("cannot keep the Vault state: {error}"))?;
    owner_only_file(&temporary);
    drop(handle);
    let result = std::fs::rename(&temporary, file(support))
        .map_err(|error| format!("cannot keep the Vault state: {error}"));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// Owner-only access through each platform's own mechanism (DD-180).
pub fn owner_only_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = crate::private_fs::owner_only_file(path);
}

pub fn owner_only_directory(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = crate::private_fs::owner_only_directory(path);
}
