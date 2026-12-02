//! Download and maintained-export filesystem delivery.

use crate::library_fs as fs;
use std::io;
use std::path::PathBuf;

/// REQ-PAP-094 / DET-PAP-064: turn a document title into display-friendly
/// filename material without ever treating it as a path.
pub fn safe_download_stem(title: &str) -> String {
    let mut stem = String::new();
    let mut pending_space = false;
    for character in title.chars().filter(|character| !character.is_control()) {
        let accepted = character.is_alphanumeric() || matches!(character, '-' | '_');
        if accepted {
            if pending_space && !stem.is_empty() && stem.chars().count() < 100 {
                stem.push(' ');
            }
            pending_space = false;
            if stem.chars().count() < 100 {
                stem.push(character);
            }
        } else {
            pending_space = true;
        }
    }
    let stem = stem
        .trim_matches(|character: char| character == '.' || character == ' ')
        .trim();
    if stem.is_empty() || stem == "." || stem == ".." {
        "Papyrus document".into()
    } else {
        stem.to_string()
    }
}

/// An exclusively created random temporary sibling inside `directory`. Both
/// delivery writers stage their bytes here before promoting them to a final
/// name, so a partial file can never carry the name of a finished one.
fn create_temporary_artifact(directory: &std::path::Path) -> io::Result<(PathBuf, fs::File)> {
    loop {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|error| io::Error::other(format!("random source unavailable: {error}")))?;
        let name = format!(
            ".papyrus-download-{}.tmp",
            random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        let path = directory.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

/// DET-PAP-026 / issue #366 L1: the Email attachment. The file keeps the name
/// the recipient sees, but lives in a fresh, randomly named directory only this
/// user can open, and is created exclusively — so no other local user can
/// predict, pre-create or symlink the path Mail is handed.
pub fn write_mail_attachment(file_name: &str, artifact: &[u8]) -> io::Result<PathBuf> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let base = std::env::temp_dir();
    let directory = loop {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|error| io::Error::other(format!("random source unavailable: {error}")))?;
        let directory = base.join(format!(
            "papyrus-mail-{}",
            random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        match builder.create(&directory) {
            Ok(()) => {
                #[cfg(windows)]
                crate::private_fs::owner_only_directory(&directory)?;
                break directory;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let path = directory.join(file_name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&path)?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(&path)?;
    file.write_all(artifact)?;
    file.sync_all()?;
    Ok(path)
}

/// Write exact immutable publication bytes into a selected directory. A hard
/// link makes the final name visible atomically and fails rather than replacing
/// an existing path; the random temporary sibling is always removed.
pub fn write_download_artifact(
    directory: &std::path::Path,
    title: &str,
    artifact: &[u8],
) -> io::Result<PathBuf> {
    use std::io::Write;

    let directory = directory.canonicalize()?;
    if !directory.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "download destination is not a directory",
        ));
    }
    let stem = safe_download_stem(title);
    let (temporary_path, mut file) = create_temporary_artifact(&directory)?;
    let result = (|| {
        file.write_all(artifact)?;
        file.sync_all()?;
        drop(file);
        for ordinal in 1..=10_000_u32 {
            let filename = if ordinal == 1 {
                format!("{stem}.html")
            } else {
                format!("{stem} {ordinal}.html")
            };
            let candidate = directory.join(filename);
            match fs::hard_link(&temporary_path, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "too many files already use this document name",
        ))
    })();
    let _ = fs::remove_file(&temporary_path);
    result
}

/// What one maintained-export attempt did (DET-PAP-097).
#[derive(Debug, PartialEq, Eq)]
pub enum MaintainedWrite {
    /// The maintained file was absent and has been written.
    Created(PathBuf),
    /// The maintained file still held Papyrus's own bytes and now holds these.
    Replaced(PathBuf),
    /// The file there is not the one Papyrus wrote. Nothing was touched.
    RefusedForeign,
}

/// Why a maintained-export attempt could not be made. Separated at the type
/// level so the caller reports an unreachable folder differently from a failed
/// write without sniffing `io::ErrorKind`.
#[derive(Debug)]
pub enum MaintainedWriteError {
    /// The destination folder is gone, is not a folder, or cannot be reached.
    Directory(io::Error),
    /// The recorded file name could never be safe to write.
    Name(String),
    /// Staging or promoting the bytes failed.
    Write(io::Error),
}

impl std::fmt::Display for MaintainedWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory(error) => write!(f, "the folder could not be reached: {error}"),
            Self::Name(message) => f.write_str(message),
            Self::Write(error) => write!(f, "the file could not be written: {error}"),
        }
    }
}

/// Update the one file a document maintains in a folder the user granted
/// (REQ-PAP-125, DD-072).
///
/// This is the **single** exception to REQ-PAP-094's non-overwriting rule, and
/// the exception is a property of the file rather than a permission held by the
/// caller: the bytes on disk must still hash to what Papyrus last wrote there.
/// Anything else — a hand-edited file, a checkout's version, a directory, an
/// unreadable path — is refused untouched. Nothing here ever removes a file the
/// user could care about; the only path removed is our own temporary.
pub fn write_maintained_export(
    directory: &std::path::Path,
    file: &str,
    expected_hash: &str,
    artifact: &[u8],
) -> Result<MaintainedWrite, MaintainedWriteError> {
    use std::io::Write;

    // Name safety first, before any filesystem access: a corrupted record must
    // not be able to address a path outside the granted directory.
    let trimmed = file.trim();
    let single_component = std::path::Path::new(trimmed).components().count() == 1;
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || !single_component
    {
        return Err(MaintainedWriteError::Name(format!(
            "'{file}' is not a safe file name for a maintained folder"
        )));
    }

    let directory = directory
        .canonicalize()
        .map_err(MaintainedWriteError::Directory)?;
    if !directory.is_dir() {
        return Err(MaintainedWriteError::Directory(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the maintained destination is not a directory",
        )));
    }
    let target = directory.join(trimmed);

    // The bytes on disk are the whole authority for replacing them.
    enum Plan {
        Create,
        Replace,
    }
    let plan = match fs::read(&target) {
        Ok(existing) if crate::ledger::content_hash(&existing) == expected_hash => Plan::Replace,
        Ok(_) => return Ok(MaintainedWrite::RefusedForeign),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Plan::Create,
        // A directory, an unreadable file, a broken link: we cannot establish
        // that this is our file, so we do not write over it.
        Err(_) => return Ok(MaintainedWrite::RefusedForeign),
    };

    let (temporary_path, mut handle) =
        create_temporary_artifact(&directory).map_err(MaintainedWriteError::Write)?;
    let result = (|| {
        handle
            .write_all(artifact)
            .map_err(MaintainedWriteError::Write)?;
        handle.sync_all().map_err(MaintainedWriteError::Write)?;
        drop(handle);
        match plan {
            // Exclusive create: if the file appeared between the check and the
            // promotion, fail closed and decide once more against what is
            // actually there rather than replacing an unexamined file.
            Plan::Create => match fs::hard_link(&temporary_path, &target) {
                Ok(()) => Ok(MaintainedWrite::Created(target.clone())),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    match fs::read(&target) {
                        Ok(existing) if crate::ledger::content_hash(&existing) == expected_hash => {
                            fs::rename(&temporary_path, &target)
                                .map_err(MaintainedWriteError::Write)?;
                            Ok(MaintainedWrite::Replaced(target.clone()))
                        }
                        _ => Ok(MaintainedWrite::RefusedForeign),
                    }
                }
                Err(error) => Err(MaintainedWriteError::Write(error)),
            },
            // The only replacing promotion in Papyrus. Atomic, so a failure
            // leaves the previously written file whole.
            Plan::Replace => {
                fs::rename(&temporary_path, &target).map_err(MaintainedWriteError::Write)?;
                Ok(MaintainedWrite::Replaced(target.clone()))
            }
        }
    })();
    let _ = fs::remove_file(&temporary_path);
    result
}
