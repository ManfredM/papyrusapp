//! Native folder selection and reveal adapters.

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(all(
    target_os = "macos",
    any(debug_assertions, feature = "development-build")
))]
use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt};

use crate::local_sources::SourceError;

#[cfg(target_os = "macos")]
mod chooser;
#[cfg(windows)]
mod windows_chooser;
#[cfg(target_os = "macos")]
use chooser::Purpose;
#[cfg(target_os = "macos")]
pub use chooser::{ChosenItem, ChosenKind};

#[cfg(target_os = "macos")]
pub fn choose_directory() -> Result<PathBuf, SourceError> {
    chooser::choose(Purpose::Chat)?
        .ok_or_else(|| SourceError::Picker("folder selection was cancelled".into()))
}

/// Issue #1424 / REQ-PAP-340: the chat's folders-and-files chooser. `None`
/// means the author closed the panel.
#[cfg(target_os = "macos")]
pub fn choose_chat_sources() -> Result<Option<Vec<ChosenItem>>, SourceError> {
    chooser::choose_items()
}

#[cfg(target_os = "macos")]
pub fn reveal_in_finder(path: &Path) -> Result<(), SourceError> {
    #[cfg(any(debug_assertions, feature = "development-build"))]
    if let Some(log) = storage_reveal_log()? {
        let target = path.canonicalize()?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(log)?;
        writeln!(output, "{}", target.display())?;
        output.sync_all()?;
        return Ok(());
    }
    let output = Command::new("/usr/bin/open")
        .args(["-R", "--"])
        .arg(path)
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(SourceError::Picker(if detail.is_empty() {
        "Finder could not reveal the attached folder".into()
    } else {
        format!("Finder could not reveal the attached folder: {detail}")
    }))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn reveal_in_finder(_path: &Path) -> Result<(), SourceError> {
    Err(SourceError::Picker(
        "revealing an attached folder is available only on macOS".into(),
    ))
}

#[cfg(target_os = "macos")]
pub fn choose_download_directory() -> Result<Option<PathBuf>, SourceError> {
    chooser::choose(Purpose::Download)
}

#[cfg(target_os = "macos")]
pub fn choose_storage_directory() -> Result<Option<PathBuf>, SourceError> {
    #[cfg(any(debug_assertions, feature = "development-build"))]
    if std::env::var_os("PAPYRUS_TEST_STORAGE_CANCEL").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        return Ok(None);
    }
    #[cfg(any(debug_assertions, feature = "development-build"))]
    if let Some(path) = std::env::var_os("PAPYRUS_TEST_STORAGE_ROOT") {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            delay_storage_copy_for_ui_test()?;
            return Ok(Some(path));
        }
    }
    chooser::choose(Purpose::Library)
}

#[cfg(all(
    target_os = "macos",
    any(debug_assertions, feature = "development-build")
))]
fn delay_storage_copy_for_ui_test() -> Result<(), SourceError> {
    let Some(raw_delay) = std::env::var_os("PAPYRUS_TEST_STORAGE_DELAY_MS") else {
        return Ok(());
    };
    let delay = raw_delay
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (1..=5_000).contains(value))
        .ok_or_else(|| {
            SourceError::Picker(
                "storage UI-test delay must be between 1 and 5000 milliseconds".into(),
            )
        })?;
    let run_root = std::env::var_os("PAPYRUS_XCUI_RUN_ROOT")
        .map(PathBuf::from)
        .ok_or_else(|| {
            SourceError::Picker("storage UI-test delay requires its owned UI-test root".into())
        })?
        .canonicalize()?;
    let temp_root = std::env::temp_dir().canonicalize()?;
    let marker = run_root.join(".papyrus-xcui-owner");
    if !run_root.starts_with(&temp_root) || !marker.is_file() || marker.is_symlink() {
        return Err(SourceError::Picker(
            "storage UI-test delay is outside its owned UI-test root".into(),
        ));
    }
    std::thread::sleep(std::time::Duration::from_millis(delay));
    Ok(())
}

#[cfg(all(
    target_os = "macos",
    any(debug_assertions, feature = "development-build")
))]
fn storage_reveal_log() -> Result<Option<PathBuf>, SourceError> {
    let Some(log) = std::env::var_os("PAPYRUS_TEST_STORAGE_REVEAL_LOG") else {
        return Ok(None);
    };
    let Some(run_root) = std::env::var_os("PAPYRUS_XCUI_RUN_ROOT") else {
        return Err(SourceError::Picker(
            "storage reveal observation requires its owned UI-test root".into(),
        ));
    };
    let run_root = PathBuf::from(run_root).canonicalize()?;
    let temp_root = std::env::temp_dir().canonicalize()?;
    let log = PathBuf::from(log);
    if !run_root.starts_with(&temp_root)
        || log.is_symlink()
        || log.file_name().and_then(|name| name.to_str()) != Some("reveal-target.txt")
        || log.parent() != Some(run_root.as_path())
    {
        return Err(SourceError::Picker(
            "storage reveal observation path is outside its owned UI-test root".into(),
        ));
    }
    Ok(Some(log))
}

/// REQ-PAP-340: both plugin review routes share the host-owned chooser.
#[cfg(target_os = "macos")]
pub fn choose_plugin_directory() -> Result<Option<PathBuf>, String> {
    chooser::choose(Purpose::Plugin).map_err(|error| error.to_string())
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn choose_plugin_directory() -> Result<Option<PathBuf>, String> {
    Err("the Agent Plugin folder chooser is not available on this platform yet".into())
}

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChosenKind {
    Directory,
    File,
}

#[cfg(not(target_os = "macos"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenItem {
    pub path: PathBuf,
    pub kind: ChosenKind,
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn choose_chat_sources() -> Result<Option<Vec<ChosenItem>>, SourceError> {
    Err(SourceError::Picker(
        "the native folder chooser is not available on this platform yet".into(),
    ))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn choose_directory() -> Result<PathBuf, SourceError> {
    Err(SourceError::Picker(
        "the native folder chooser is not available on this platform yet".into(),
    ))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn choose_download_directory() -> Result<Option<PathBuf>, SourceError> {
    Err(SourceError::Picker(
        "the native folder chooser is not available on this platform yet".into(),
    ))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn choose_storage_directory() -> Result<Option<PathBuf>, SourceError> {
    Err(SourceError::Picker(
        "choosing a protected library folder is available only on macOS".into(),
    ))
}

// REQ-PAP-254 / DET-PAP-238 (issue #1159): the Windows chooser and reveal.
#[cfg(windows)]
fn choose_folders(purpose: windows_chooser::Purpose) -> Result<Option<Vec<PathBuf>>, SourceError> {
    windows_chooser::choose(purpose).map_err(SourceError::Picker)
}

#[cfg(windows)]
fn choose_one(purpose: windows_chooser::Purpose) -> Result<Option<PathBuf>, SourceError> {
    Ok(choose_folders(purpose)?.and_then(|folders| folders.into_iter().next()))
}

/// Windows picks one or more folders; files arrive by drag and drop or paste.
#[cfg(windows)]
pub fn choose_chat_sources() -> Result<Option<Vec<ChosenItem>>, SourceError> {
    Ok(
        choose_folders(windows_chooser::Purpose::ChatSources)?.map(|folders| {
            folders
                .into_iter()
                .map(|path| ChosenItem {
                    path,
                    kind: ChosenKind::Directory,
                })
                .collect()
        }),
    )
}

#[cfg(windows)]
pub fn choose_directory() -> Result<PathBuf, SourceError> {
    choose_one(windows_chooser::Purpose::ReplaceFolder)?
        .ok_or_else(|| SourceError::Picker("folder selection was cancelled".into()))
}

#[cfg(windows)]
pub fn choose_download_directory() -> Result<Option<PathBuf>, SourceError> {
    choose_one(windows_chooser::Purpose::Downloads)
}

/// REQ-PAP-413: protected storage is deferred on Windows; its routes refuse
/// before they get here.
#[cfg(windows)]
pub fn choose_storage_directory() -> Result<Option<PathBuf>, SourceError> {
    Err(SourceError::Picker(
        crate::platform::PROTECTED_STORAGE_UNAVAILABLE.into(),
    ))
}

#[cfg(windows)]
pub fn choose_plugin_directory() -> Result<Option<PathBuf>, String> {
    windows_chooser::choose(windows_chooser::Purpose::Plugin)
        .map(|folders| folders.and_then(|folders| folders.into_iter().next()))
}

#[cfg(windows)]
pub fn reveal_in_finder(path: &Path) -> Result<(), SourceError> {
    windows_chooser::reveal(path).map_err(SourceError::Picker)
}
