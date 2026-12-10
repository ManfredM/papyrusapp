//! DET-PAP-377: each profile's per-conversation choices and conversation
//! tables (REQ-PAP-379). There is no installation-wide switch: a
//! conversation without a choice sends as written (owner decision,
//! 10 November 2026).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A document's shield choice (owner decision, 9 November 2026).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    ReplaceAll,
    KeepNames,
    AsWritten,
}

impl Choice {
    pub fn parse(raw: &str) -> Option<Choice> {
        match raw {
            "replace_all" => Some(Choice::ReplaceAll),
            "keep_names" => Some(Choice::KeepNames),
            "as_written" => Some(Choice::AsWritten),
            _ => None,
        }
    }
}

fn shield_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join("privacy-shield")
}

fn choices_path(profile_dir: &Path) -> PathBuf {
    shield_dir(profile_dir).join("choices.json")
}

/// The conversation's table file: keyed by a digest of the conversation id,
/// so no document id or title appears in a file name.
pub fn table_path(profile_dir: &Path, conversation: &str) -> PathBuf {
    let digest: String = Sha256::digest(conversation.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    shield_dir(profile_dir)
        .join("tables")
        .join(format!("{digest}.json"))
}

fn is_long_windows_path(path: &Path) -> bool {
    cfg!(windows) && path.as_os_str().len() >= crate::private_fs::WINDOWS_MAX_PATH_MARGIN
}

pub(super) fn read_to_string(path: &Path) -> std::io::Result<String> {
    if is_long_windows_path(path) {
        std::fs::read_to_string(crate::private_fs::windows_fs_path(path).as_ref())
    } else {
        crate::library_fs::read_to_string(path)
    }
}

fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    if is_long_windows_path(path) {
        std::fs::read(crate::private_fs::windows_fs_path(path).as_ref())
    } else {
        crate::library_fs::read(path)
    }
}

fn create_dir_all(path: &Path) -> std::io::Result<()> {
    if is_long_windows_path(path) {
        crate::library_fs::ensure_write(path)?;
        std::fs::create_dir_all(crate::private_fs::windows_fs_path(path).as_ref())
    } else {
        crate::library_fs::create_dir_all(path)
    }
}

fn remove_if_present(path: &Path, label: &str) -> Result<(), String> {
    let outcome = if is_long_windows_path(path) {
        crate::library_fs::ensure_write(path)
            .and_then(|()| std::fs::remove_file(crate::private_fs::windows_fs_path(path).as_ref()))
    } else {
        crate::library_fs::remove_file(path)
    };
    match outcome {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot remove {label} {}: {error}", path.display())),
    }
}

fn temporary_sibling_path(parent: &Path) -> PathBuf {
    let token = crate::security::SessionToken::generate();
    parent.join(format!(".{}.tmp", &token.as_str()[..16]))
}

pub fn load_choices(profile_dir: &Path) -> Result<BTreeMap<String, Choice>, String> {
    let path = choices_path(profile_dir);
    match read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|error| {
            format!(
                "the privacy shield choices {} are damaged: {error}",
                path.display()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

pub fn document_choice(profile_dir: &Path, document: &str) -> Result<Option<Choice>, String> {
    Ok(load_choices(profile_dir)?.get(document).copied())
}

pub fn set_document_choice(
    profile_dir: &Path,
    document: &str,
    choice: Option<Choice>,
) -> Result<(), String> {
    let mut choices = load_choices(profile_dir)?;
    match choice {
        Some(choice) => choices.insert(document.to_string(), choice),
        None => choices.remove(document),
    };
    let raw = serde_json::to_vec_pretty(&choices).map_err(|error| error.to_string())?;
    write_atomically(&choices_path(profile_dir), &raw)
}

/// REQ-PAP-441 / DET-PAP-458 (issue #1936): a conversation that opted into
/// Privacy Shield on another host cannot silently transmit unshielded text to
/// a hosted model when Privacy Shield is unavailable on the current host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DowngradeBlock {
    pub choice: Choice,
    pub message: String,
}

pub fn check_downgrade(
    profile_dir: &Path,
    document: &str,
    provider: &str,
    shield_available: bool,
    acknowledged: bool,
) -> Result<Option<DowngradeBlock>, String> {
    if shield_available || acknowledged || !hosted(provider) {
        return Ok(None);
    }
    let Some(choice) = document_choice(profile_dir, document)? else {
        return Ok(None);
    };
    match choice {
        Choice::ReplaceAll | Choice::KeepNames => Ok(Some(DowngradeBlock {
            choice,
            message: "Privacy Shield was enabled for this conversation on another device, \
                      but Privacy Shield is not available on this host. Confirm before \
                      sending unshielded text to a hosted model, or switch this conversation \
                      to send as written."
                .into(),
        })),
        Choice::AsWritten => Ok(None),
    }
}

/// The conversation's own choice; without one it sends as written.
pub fn effective(profile_dir: &Path, document: &str) -> Result<Choice, String> {
    Ok(document_choice(profile_dir, document)?.unwrap_or(Choice::AsWritten))
}

/// Hosted = not served on this computer; an unknown provider counts as hosted.
pub fn hosted(provider: &str) -> bool {
    crate::config::serving_origin(provider).is_none_or(|origin| !origin.local)
}

/// Remove a deleted document's stored choice and replacement table (REQ-PAP-379).
pub fn purge_document(profile_dir: &Path, document: &str) -> Result<(), String> {
    let choices_file = choices_path(profile_dir);
    if crate::private_fs::windows_fs_path(&choices_file).exists() {
        let mut choices = load_choices(profile_dir)?;
        if choices.remove(document).is_some() {
            let raw = serde_json::to_vec_pretty(&choices).map_err(|error| error.to_string())?;
            write_atomically(&choices_file, &raw)?;
        }
    }
    let table_file = table_path(profile_dir, document);
    remove_if_present(&table_file, "privacy shield table")?;
    Ok(())
}

/// Migrate a moved document's choice and replacement table across identities,
/// writing the destination records before removing the source records so a
/// resumed move stays repeatable (REQ-PAP-379).
pub fn move_document(
    source_profile: &Path,
    target_profile: &Path,
    document: &str,
) -> Result<(), String> {
    if let Some(choice) = document_choice(source_profile, document)? {
        set_document_choice(target_profile, document, Some(choice))?;
    }
    let src_table = table_path(source_profile, document);
    match read_bytes(&src_table) {
        Ok(bytes) => {
            let dst_table = table_path(target_profile, document);
            write_atomically(&dst_table, &bytes)?;
            remove_if_present(&src_table, "source privacy shield table")?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("cannot read {}: {error}", src_table.display())),
    }
    if document_choice(source_profile, document)?.is_some() {
        set_document_choice(source_profile, document, None)?;
    }
    Ok(())
}

/// Write to a sibling temporary file with owner-only permissions, then rename over the target.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::library_fs::ensure_write(path)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    let parent = path.parent().ok_or("a privacy shield file has no folder")?;
    create_dir_all(parent)
        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    if let Some(grandparent) = parent.parent() {
        if grandparent.file_name().and_then(|n| n.to_str()) == Some("privacy-shield") {
            crate::private_fs::owner_only_directory(grandparent)
                .map_err(|error| format!("cannot restrict {}: {error}", grandparent.display()))?;
        }
    }
    crate::private_fs::owner_only_directory(parent)
        .map_err(|error| format!("cannot restrict {}: {error}", parent.display()))?;
    let temporary = temporary_sibling_path(parent);
    let temp_fs = crate::private_fs::windows_fs_path(&temporary);
    let target_fs = crate::private_fs::windows_fs_path(path);
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options
        .open(temp_fs.as_ref())
        .map_err(|error| format!("cannot create {}: {error}", temporary.display()))?;
    let write_result = (|| -> Result<(), String> {
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)
            .map_err(|error| format!("cannot restrict {}: {error}", temporary.display()))?;
        use std::io::Write;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = crate::library_fs::remove_file(temp_fs.as_ref());
        return Err(error);
    }
    crate::library_fs::rename(temp_fs.as_ref(), target_fs.as_ref()).map_err(|error| {
        let _ = crate::library_fs::remove_file(temp_fs.as_ref());
        format!("cannot replace {}: {error}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-379 / UT-PAP-906
    /// COUNTEREXAMPLE: a conversation without a choice is shielded, a
    /// conversation's choice is lost or applied to another one, the choice is
    /// written outside the profile, or an unknown provider is treated as local.
    #[test]
    fn ut_pap_906_per_conversation_choices() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        assert_eq!(
            effective(first.path(), "doc-a").unwrap(),
            Choice::AsWritten,
            "every conversation starts as written"
        );
        assert!(!first.path().join("privacy-shield").exists());
        set_document_choice(first.path(), "doc-a", Some(Choice::ReplaceAll)).unwrap();
        assert_eq!(
            effective(first.path(), "doc-a").unwrap(),
            Choice::ReplaceAll
        );
        assert_eq!(effective(first.path(), "doc-b").unwrap(), Choice::AsWritten);
        assert_eq!(
            effective(second.path(), "doc-a").unwrap(),
            Choice::AsWritten,
            "profiles are separate"
        );
        set_document_choice(first.path(), "doc-b", Some(Choice::KeepNames)).unwrap();
        assert_eq!(effective(first.path(), "doc-b").unwrap(), Choice::KeepNames);
        let files: Vec<_> = std::fs::read_dir(first.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(files, [std::ffi::OsString::from("privacy-shield")]);
        assert!(first.path().join("privacy-shield/choices.json").is_file());
        set_document_choice(first.path(), "doc-a", None).unwrap();
        assert_eq!(document_choice(first.path(), "doc-a").unwrap(), None);
        assert_eq!(effective(first.path(), "doc-a").unwrap(), Choice::AsWritten);
        assert_eq!(Choice::parse("send_everything"), None);
        assert_eq!(Choice::parse("keep_names"), Some(Choice::KeepNames));

        for provider in [
            "gemini",
            "openai",
            "anthropic",
            "xai",
            "moonshot",
            "deepseek",
            "ollama-cloud",
            "made-up",
        ] {
            assert!(hosted(provider), "{provider} is hosted");
        }
        for provider in ["mistralrs", "prism", "ollama"] {
            assert!(!hosted(provider), "{provider} is on this computer");
        }
        assert_ne!(
            table_path(first.path(), "doc-a"),
            table_path(first.path(), "doc-b")
        );
        assert!(!table_path(first.path(), "doc-a")
            .to_string_lossy()
            .contains("doc-a"));
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-906
    /// COUNTEREXAMPLE: choices.json or tables/<sha256>.json is readable by
    /// other local users, deleting a document leaves its replacement table on
    /// disk, or moving a shielded document across identities loses its choice
    /// and replacement table.
    #[test]
    fn ut_pap_906_private_permissions_and_document_lifecycle() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        set_document_choice(source.path(), "doc-1", Some(Choice::ReplaceAll)).unwrap();
        set_document_choice(source.path(), "doc-2", Some(Choice::KeepNames)).unwrap();
        let src_choices = source.path().join("privacy-shield/choices.json");
        let src_table_1 = table_path(source.path(), "doc-1");
        let src_table_2 = table_path(source.path(), "doc-2");
        write_atomically(&src_table_1, br#"{"entries":["secret-1"]}"#).unwrap();
        write_atomically(&src_table_2, br#"{"entries":["secret-2"]}"#).unwrap();
        assert!(
            crate::private_fs::is_owner_only(&src_choices).unwrap(),
            "choices.json must be owner-only"
        );
        assert!(
            crate::private_fs::is_owner_only(&src_table_1).unwrap(),
            "table json must be owner-only"
        );

        // Move doc-1 across identities: choice and table migrate, doc-2 stays behind.
        move_document(source.path(), target.path(), "doc-1").unwrap();
        assert_eq!(document_choice(source.path(), "doc-1").unwrap(), None);
        assert!(!src_table_1.exists());
        assert_eq!(
            effective(target.path(), "doc-1").unwrap(),
            Choice::ReplaceAll
        );
        let dst_table_1 = table_path(target.path(), "doc-1");
        assert_eq!(
            std::fs::read(&dst_table_1).unwrap(),
            br#"{"entries":["secret-1"]}"#
        );
        assert!(crate::private_fs::is_owner_only(&dst_table_1).unwrap());
        // Repeating move_document is idempotent.
        move_document(source.path(), target.path(), "doc-1").unwrap();
        assert_eq!(
            effective(target.path(), "doc-1").unwrap(),
            Choice::ReplaceAll
        );

        // Purging a deleted document removes both its choice and its replacement table.
        assert_eq!(
            effective(source.path(), "doc-2").unwrap(),
            Choice::KeepNames
        );
        assert!(src_table_2.exists());
        purge_document(source.path(), "doc-2").unwrap();
        assert_eq!(document_choice(source.path(), "doc-2").unwrap(), None);
        assert!(!src_table_2.exists());
        purge_document(source.path(), "doc-2").unwrap();
    }

    /// CONFORMANCE: REQ-PAP-379 / UT-PAP-1138
    /// COUNTEREXAMPLE: `write_atomically` builds a long sibling temporary name
    /// or fails on nested profile paths exceeding Windows `MAX_PATH` limits.
    #[test]
    fn ut_pap_1138_atomic_temp_name_is_compact_and_deep_paths_succeed() {
        let root = tempfile::tempdir().unwrap();
        let nested_profile = root
            .path()
            .join("identities")
            .join("profiles")
            .join("a".repeat(64));
        let table = table_path(&nested_profile, "doc-deep");
        let parent = table.parent().unwrap();
        let first = temporary_sibling_path(parent);
        let second = temporary_sibling_path(parent);
        assert_ne!(first, second);
        let first_name = first.file_name().unwrap().to_str().unwrap();
        assert!(first_name.starts_with('.'));
        assert!(first_name.ends_with(".tmp"));
        assert!(
            first_name.len() <= 24,
            "sibling temporary filename must stay compact, got {first_name} ({} bytes)",
            first_name.len()
        );
        assert!(table.to_string_lossy().len() >= 180);
        write_atomically(&table, br#"{"schema":1,"entries":[]}"#).unwrap();
        assert_eq!(
            crate::shield::table::Table::load(&table)
                .unwrap()
                .entries
                .len(),
            0
        );
        assert!(crate::private_fs::is_owner_only(
            crate::private_fs::windows_fs_path(&table).as_ref()
        )
        .unwrap());

        let deeper_profile = root
            .path()
            .join("x".repeat(80))
            .join("identities")
            .join("profiles")
            .join("b".repeat(64));
        let deep_table = table_path(&deeper_profile, "doc-over-260");
        assert!(deep_table.to_string_lossy().len() >= 280);
        write_atomically(&deep_table, br#"{"schema":1,"entries":[]}"#).unwrap();
        assert_eq!(
            crate::shield::table::Table::load(&deep_table)
                .unwrap()
                .entries
                .len(),
            0
        );

        assert_eq!(
            crate::private_fs::windows_verbatim_path(r"C:\Users\alice/AppData\file.json"),
            r"\\?\C:\Users\alice\AppData\file.json"
        );
        assert_eq!(crate::private_fs::windows_verbatim_path(r"D:\"), r"\\?\D:\");
        assert_eq!(
            crate::private_fs::windows_verbatim_path(r"C:\a\..\b"),
            r"C:\a\..\b"
        );
        assert_eq!(
            crate::private_fs::windows_verbatim_path(r"\\?\C:\a\b"),
            r"\\?\C:\a\b"
        );
        assert_eq!(
            crate::private_fs::windows_verbatim_path(r"\\server\share\file"),
            r"\\server\share\file"
        );
        assert_eq!(
            crate::private_fs::windows_verbatim_path(r"relative\path"),
            r"relative\path"
        );
    }

    /// CONFORMANCE: REQ-PAP-441 / UT-PAP-1137
    /// COUNTEREXAMPLE: A `ReplaceAll` or `KeepNames` conversation permits a
    /// hosted provider without acknowledgement when `shield_available == false`,
    /// or corrupt `choices.json` silently allows the turn.
    #[test]
    fn ut_pap_1137_privacy_shield_downgrade_guard_matrix() {
        let dir = tempfile::tempdir().unwrap();
        // No choice recorded: allowed even when shield is unavailable.
        assert_eq!(
            check_downgrade(dir.path(), "doc-none", "gemini", false, false).unwrap(),
            None
        );

        set_document_choice(dir.path(), "doc-replace", Some(Choice::ReplaceAll)).unwrap();
        set_document_choice(dir.path(), "doc-names", Some(Choice::KeepNames)).unwrap();
        set_document_choice(dir.path(), "doc-written", Some(Choice::AsWritten)).unwrap();

        // ReplaceAll & KeepNames block hosted providers when shield is unavailable & unacknowledged.
        for (doc, expected) in [
            ("doc-replace", Choice::ReplaceAll),
            ("doc-names", Choice::KeepNames),
        ] {
            for provider in ["gemini", "openai", "anthropic"] {
                let block = check_downgrade(dir.path(), doc, provider, false, false)
                    .unwrap()
                    .expect("hosted model must block without acknowledgement");
                assert_eq!(block.choice, expected);
                assert!(!block.message.is_empty());
            }
            // Acknowledged, shield available, or local provider: allowed.
            assert_eq!(
                check_downgrade(dir.path(), doc, "gemini", false, true).unwrap(),
                None
            );
            assert_eq!(
                check_downgrade(dir.path(), doc, "gemini", true, false).unwrap(),
                None
            );
            assert_eq!(
                check_downgrade(dir.path(), doc, "mistralrs", false, false).unwrap(),
                None
            );
        }

        // AsWritten never blocks.
        assert_eq!(
            check_downgrade(dir.path(), "doc-written", "gemini", false, false).unwrap(),
            None
        );

        // Corrupt choices.json fails closed when shield is unavailable & unacknowledged.
        let choices_file = dir.path().join("privacy-shield/choices.json");
        std::fs::write(&choices_file, b"{not valid json").unwrap();
        assert!(check_downgrade(dir.path(), "doc-replace", "gemini", false, false).is_err());
    }
}
