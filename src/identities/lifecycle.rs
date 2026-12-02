//! Identity persistence, validation, adoption, restore, and recovery mechanics.

use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::ledger::identity::{self, NodeIdentity};

use super::{
    AdoptionJournal, IdentitiesError, IdentityIndex, ProfileRecord, ProfileState, ADOPTION_JOURNAL,
    IDENTITIES_DIR, INDEX_FILE, INDEX_VERSION, LEGACY_ITEMS, MAX_NAME_CHARS, PROFILES_DIR,
    RETIRED_DIR,
};
pub(super) fn identities_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(IDENTITIES_DIR)
}

pub(super) fn profiles_dir(data_dir: &Path) -> PathBuf {
    identities_dir(data_dir).join(PROFILES_DIR)
}

pub(super) fn profile_dir(data_dir: &Path, fingerprint: &str) -> PathBuf {
    profiles_dir(data_dir).join(fingerprint)
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): remove up to `limit` replaced
/// page files from the folder indexes of the profiles, in profile order, and
/// return how many were removed; fewer than `limit` means none is left. A
/// profile whose index cannot be swept keeps every file and does not stop the
/// others.
pub fn sweep_replaced_folder_pages(data_dir: &Path, limit: usize) -> usize {
    let Ok(profiles) = std::fs::read_dir(profiles_dir(data_dir)) else {
        return 0;
    };
    let mut profiles: Vec<_> = profiles.flatten().map(|profile| profile.path()).collect();
    profiles.sort();
    let mut removed = 0;
    for profile in profiles {
        if removed == limit {
            break;
        }
        match crate::library_folders::sweep_replaced_pages(&profile, limit - removed) {
            Ok(count) => removed += count,
            Err(error) => eprintln!(
                "[papyrus] folder index of {} keeps its replaced pages: {error}",
                profile.file_name().unwrap_or_default().to_string_lossy()
            ),
        }
    }
    removed
}

/// Replaced page files removed per published step of the startup sweep.
pub const REPLACED_PAGE_STEP: usize = 2048;

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): the startup sweep. It removes the
/// replaced folder-index pages in steps of `step` files, each published as
/// its own library change, so a save that arrives meanwhile waits for one
/// step, not for the whole sweep. The work of a step never fails. A Mac that
/// may not write now, and a step that cannot be published, end the sweep; the
/// next start continues. Returns the number of files removed and published.
pub async fn sweep_replaced_folder_pages_in_steps(
    protected: Option<&crate::protected_library::ProtectedLibraryHandle>,
    data_dir: &Path,
    step: usize,
) -> Result<usize, String> {
    let mut total = 0;
    loop {
        let removed = std::sync::atomic::AtomicUsize::new(0);
        let sweep = || {
            let count = sweep_replaced_folder_pages(data_dir, step);
            removed.store(count, std::sync::atomic::Ordering::Relaxed);
            Ok(count > 0)
        };
        match protected {
            Some(protected) => {
                if protected.startup_mutation(sweep).await?
                    == crate::protected_library::StartupMutation::NotNow
                {
                    return Ok(total);
                }
            }
            None => {
                sweep()?;
            }
        }
        let removed = removed.into_inner();
        total += removed;
        if removed < step {
            return Ok(total);
        }
        // Let a save that is waiting for the library go first.
        tokio::task::yield_now().await;
    }
}

pub(super) fn index_path(data_dir: &Path) -> PathBuf {
    identities_dir(data_dir).join(INDEX_FILE)
}

pub(super) fn journal_path(data_dir: &Path) -> PathBuf {
    identities_dir(data_dir).join(ADOPTION_JOURNAL)
}

pub(super) fn validate_fingerprint(fingerprint: &str) -> Result<String, IdentitiesError> {
    if fingerprint.len() == 64
        && fingerprint
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        Ok(fingerprint.to_string())
    } else {
        Err(IdentitiesError::Invalid(
            "identities are addressed by their complete 64-character fingerprint".into(),
        ))
    }
}

pub(super) fn validate_name(display_name: &str) -> Result<String, IdentitiesError> {
    let name = display_name.trim();
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(IdentitiesError::Invalid(format!(
            "identity names are limited to {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(IdentitiesError::Invalid(
            "identity names cannot contain control characters".into(),
        ));
    }
    Ok(name.to_string())
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").expect("hex write cannot fail");
    }
    s
}

// ---------------------------------------------------------------------------
// Index persistence

pub(super) fn write_index(data_dir: &Path, index: &IdentityIndex) -> Result<(), IdentitiesError> {
    let bytes = serde_json::to_vec_pretty(index)
        .map_err(|error| IdentitiesError::Corrupt(format!("cannot encode index: {error}")))?;
    atomic_write_owner_only(&index_path(data_dir), &bytes)?;
    Ok(())
}

pub(crate) fn atomic_write_owner_only(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
            .unwrap_or("identities"),
        hex(&suffix)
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

// ---------------------------------------------------------------------------
// Loading, validation, adoption

/// Load the validated index, resuming any interrupted adoption or retirement;
/// adopt legacy single-identity state; or initialize a fresh first profile.
pub(super) fn load_or_adopt(data_dir: &Path) -> Result<IdentityIndex, IdentitiesError> {
    crate::library_fs::create_dir_all(data_dir)?;
    if journal_path(data_dir).exists() {
        resume_adoption(data_dir)?;
    }
    if index_path(data_dir).exists() {
        let index = read_index(data_dir)?;
        let index = resume_retirements(data_dir, index)?;
        validate_collection(data_dir, &index)?;
        return Ok(index);
    }
    if LEGACY_ITEMS.iter().any(|item| data_dir.join(item).exists()) {
        let index = adopt_legacy(data_dir)?;
        return Ok(index);
    }
    let index = initialize_first_profile(data_dir)?;
    super::first_open::write_pending_if_absent(data_dir)?;
    // REQ-PAP-391 / DET-PAP-389: a new installation records its own version,
    // so What's new stays quiet until its first update.
    crate::whats_new::write_baseline_if_absent(data_dir, crate::whats_new::running_version())
        .map_err(IdentitiesError::Io)?;
    Ok(index)
}

pub(super) fn read_index(data_dir: &Path) -> Result<IdentityIndex, IdentitiesError> {
    let path = index_path(data_dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = crate::library_fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_file() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(IdentitiesError::Corrupt(format!(
                "{} must be a regular owner-only file",
                path.display()
            )));
        }
    }
    #[cfg(windows)]
    {
        let metadata = crate::library_fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_file() || !crate::private_fs::is_owner_only(&path)? {
            return Err(IdentitiesError::Corrupt(format!(
                "{} must be a regular owner-only file",
                path.display()
            )));
        }
    }
    let bytes = crate::library_fs::read(&path)?;
    let index: IdentityIndex = serde_json::from_slice(&bytes)
        .map_err(|_| IdentitiesError::Corrupt(format!("{} is not valid", path.display())))?;
    if index.version != INDEX_VERSION {
        return Err(IdentitiesError::Corrupt(format!(
            "{} has unsupported version {}",
            path.display(),
            index.version
        )));
    }
    Ok(index)
}

/// Full fail-closed validation (DET-PAP-060): fingerprints, uniqueness, the
/// active selection, index/directory agreement, key/fingerprint match, and
/// no identity-scoped bytes left outside the profile roots.
pub(super) fn validate_collection(
    data_dir: &Path,
    index: &IdentityIndex,
) -> Result<(), IdentitiesError> {
    let mut seen = std::collections::HashSet::new();
    for profile in &index.profiles {
        let fingerprint = validate_fingerprint(&profile.fingerprint).map_err(|_| {
            IdentitiesError::Corrupt(format!(
                "index entry {} is not a complete fingerprint",
                profile.fingerprint
            ))
        })?;
        if !seen.insert(fingerprint.clone()) {
            return Err(IdentitiesError::Corrupt(format!(
                "duplicate profile fingerprint {fingerprint}"
            )));
        }
        if profile.display_name.chars().count() > MAX_NAME_CHARS
            || profile.display_name.chars().any(char::is_control)
        {
            return Err(IdentitiesError::Corrupt(format!(
                "profile {fingerprint} has an out-of-bounds display name"
            )));
        }
        let dir = profile_dir(data_dir, &fingerprint);
        if !dir.is_dir() {
            return Err(IdentitiesError::Corrupt(format!(
                "profile {fingerprint} is indexed but {} is missing",
                dir.display()
            )));
        }
        // The key and manifest must belong to the directory that names them.
        let identity = NodeIdentity::load_established(&dir.join("node.key"))?;
        if identity.fingerprint() != fingerprint {
            return Err(IdentitiesError::Corrupt(format!(
                "{} holds a key for a different fingerprint",
                dir.display()
            )));
        }
    }
    let active = &index.active_fingerprint;
    if !index
        .profiles
        .iter()
        .any(|p| &p.fingerprint == active && p.state == ProfileState::Established)
    {
        return Err(IdentitiesError::Corrupt(format!(
            "active fingerprint {active} is not an established profile"
        )));
    }
    // Directory ↔ index agreement.
    let profiles = profiles_dir(data_dir);
    if profiles.is_dir() {
        for entry in crate::library_fs::read_dir(&profiles)? {
            let name = entry?.file_name();
            let name = name.to_string_lossy().to_string();
            if name == ".DS_Store" {
                continue;
            }
            if !seen.contains(&name) {
                return Err(IdentitiesError::Corrupt(format!(
                    "{} exists without an index entry",
                    profiles.join(name).display()
                )));
            }
        }
    }
    // No legacy identity-scoped bytes may remain outside the profile roots.
    for item in LEGACY_ITEMS {
        if data_dir.join(item).exists() {
            return Err(IdentitiesError::Corrupt(format!(
                "{} exists outside every profile root; adoption is incomplete or state was mixed",
                data_dir.join(item).display()
            )));
        }
    }
    Ok(())
}

/// Offline `--restore-identity` support (DET-PAP-042/060): restore a backup
/// without a running registry. Before any index exists this is the legacy
/// root restore, which the next start adopts as the first profile. With an
/// index, a backup for an already-present fingerprint repairs that profile's
/// key in place, and a new fingerprint becomes an additional, non-active
/// profile. A valid different identity is never overwritten.
pub fn restore_profile_offline(
    data_dir: &Path,
    backup: &[u8],
    recovery_code: &str,
) -> Result<String, IdentitiesError> {
    if !index_path(data_dir).exists() {
        return Ok(identity::restore_recovery(data_dir, backup, recovery_code)?);
    }
    let mut index = read_index(data_dir)?;
    let fingerprint = identity::verify_recovery(backup, recovery_code)?;
    if index.profiles.iter().any(|p| p.fingerprint == fingerprint) {
        identity::restore_recovery(&profile_dir(data_dir, &fingerprint), backup, recovery_code)?;
        return Ok(fingerprint);
    }
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)
        .map_err(|error| IdentitiesError::Io(io::Error::other(error.to_string())))?;
    let staging = identities_dir(data_dir).join(format!(".staging-{}", hex(&suffix)));
    crate::library_fs::create_dir_all(&staging)?;
    let result = (|| -> Result<String, IdentitiesError> {
        let restored = identity::restore_recovery(&staging, backup, recovery_code)?;
        crate::library_fs::create_dir_all(profiles_dir(data_dir))?;
        crate::library_fs::rename(&staging, profile_dir(data_dir, &restored))?;
        index.profiles.push(ProfileRecord {
            fingerprint: restored.clone(),
            display_name: String::new(),
            state: ProfileState::Established,
            background_reception: false,
            accept_requests: false,
        });
        write_index(data_dir, &index)?;
        Ok(restored)
    })();
    if result.is_err() {
        let _ = crate::library_fs::remove_dir_all(&staging);
    }
    result
}

/// Forward-complete any profile whose retirement was durably decided.
pub(super) fn resume_retirements(
    data_dir: &Path,
    mut index: IdentityIndex,
) -> Result<IdentityIndex, IdentitiesError> {
    let retiring: Vec<String> = index
        .profiles
        .iter()
        .filter(|p| p.state == ProfileState::Retiring)
        .map(|p| p.fingerprint.clone())
        .collect();
    for fingerprint in retiring {
        complete_retirement(data_dir, &fingerprint)?;
        index.profiles.retain(|p| p.fingerprint != fingerprint);
        write_index(data_dir, &index)?;
    }
    Ok(index)
}

/// Move a retiring profile's root out of `profiles/` without destroying it.
pub(super) fn complete_retirement(
    data_dir: &Path,
    fingerprint: &str,
) -> Result<Option<String>, IdentitiesError> {
    let source = profile_dir(data_dir, fingerprint);
    if !source.exists() {
        return Ok(None);
    }
    let retired = identities_dir(data_dir).join(RETIRED_DIR);
    crate::library_fs::create_dir_all(&retired)?;
    let mut suffix = [0u8; 4];
    getrandom::fill(&mut suffix)
        .map_err(|error| IdentitiesError::Io(io::Error::other(error.to_string())))?;
    let name = format!("{fingerprint}-{}", hex(&suffix));
    crate::library_fs::rename(&source, retired.join(&name))?;
    Ok(Some(name))
}

/// Adopt legacy DET-PAP-042 single-identity state as the first profile:
/// journalled, byte-preserving, resumable (DD-053).
pub(super) fn adopt_legacy(data_dir: &Path) -> Result<IdentityIndex, IdentitiesError> {
    // Resolve the established identity first; this also completes a legacy
    // staged rotation and fails closed on established-but-damaged state.
    let identity = NodeIdentity::load_or_generate(&data_dir.join("node.key"))?;
    let fingerprint = identity.fingerprint();
    drop(identity);
    let journal = AdoptionJournal {
        version: 1,
        fingerprint: fingerprint.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&journal)
        .map_err(|error| IdentitiesError::Corrupt(format!("cannot encode journal: {error}")))?;
    atomic_write_owner_only(&journal_path(data_dir), &bytes)?;
    perform_adoption_moves(data_dir, &fingerprint)?;
    let index = IdentityIndex {
        version: INDEX_VERSION,
        active_fingerprint: fingerprint.clone(),
        profiles: vec![ProfileRecord {
            fingerprint,
            display_name: String::new(),
            state: ProfileState::Established,
            background_reception: false,
            accept_requests: false,
        }],
        retired: Vec::new(),
    };
    write_index(data_dir, &index)?;
    crate::library_fs::remove_file(journal_path(data_dir))?;
    Ok(index)
}

pub(super) fn resume_adoption(data_dir: &Path) -> Result<(), IdentitiesError> {
    let bytes = crate::library_fs::read(journal_path(data_dir))?;
    let journal: AdoptionJournal = serde_json::from_slice(&bytes).map_err(|_| {
        IdentitiesError::Corrupt("the adoption journal is unreadable; not guessing".into())
    })?;
    let fingerprint = validate_fingerprint(&journal.fingerprint).map_err(|_| {
        IdentitiesError::Corrupt("the adoption journal names no valid fingerprint".into())
    })?;
    perform_adoption_moves(data_dir, &fingerprint)?;
    if !index_path(data_dir).exists() {
        let index = IdentityIndex {
            version: INDEX_VERSION,
            active_fingerprint: fingerprint.clone(),
            profiles: vec![ProfileRecord {
                fingerprint,
                display_name: String::new(),
                state: ProfileState::Established,
                background_reception: false,
                accept_requests: false,
            }],
            retired: Vec::new(),
        };
        write_index(data_dir, &index)?;
    }
    crate::library_fs::remove_file(journal_path(data_dir))?;
    Ok(())
}

/// The adoption moves are plain same-volume renames: each item either still
/// sits at the legacy root (move it) or already moved (skip it), so the
/// sequence is safe to repeat after any interruption.
pub(super) fn perform_adoption_moves(
    data_dir: &Path,
    fingerprint: &str,
) -> Result<(), IdentitiesError> {
    let destination = profile_dir(data_dir, fingerprint);
    crate::library_fs::create_dir_all(&destination)?;
    for item in LEGACY_ITEMS {
        let source = data_dir.join(item);
        if !source.exists() {
            continue;
        }
        let target = destination.join(item);
        if target.exists() {
            return Err(IdentitiesError::Corrupt(format!(
                "adoption found {} both at the legacy root and inside the profile; not guessing",
                item
            )));
        }
        crate::library_fs::rename(&source, &target)?;
    }
    Ok(())
}

/// A genuinely fresh installation: generate the first identity directly
/// inside its profile root.
pub(super) fn initialize_first_profile(data_dir: &Path) -> Result<IdentityIndex, IdentitiesError> {
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)
        .map_err(|error| IdentitiesError::Io(io::Error::other(error.to_string())))?;
    let staging = identities_dir(data_dir).join(format!(".staging-{}", hex(&suffix)));
    crate::library_fs::create_dir_all(&staging)?;
    let result = (|| -> Result<IdentityIndex, IdentitiesError> {
        let identity = NodeIdentity::load_or_generate(&staging.join("node.key"))?;
        let fingerprint = identity.fingerprint();
        drop(identity);
        crate::library_fs::create_dir_all(profiles_dir(data_dir))?;
        crate::library_fs::rename(&staging, profile_dir(data_dir, &fingerprint))?;
        let index = IdentityIndex {
            version: INDEX_VERSION,
            active_fingerprint: fingerprint.clone(),
            profiles: vec![ProfileRecord {
                fingerprint,
                display_name: String::new(),
                state: ProfileState::Established,
                background_reception: false,
                accept_requests: false,
            }],
            retired: Vec::new(),
        };
        write_index(data_dir, &index)?;
        Ok(index)
    })();
    if result.is_err() {
        let _ = crate::library_fs::remove_dir_all(&staging);
    }
    result
}
