//! First-open chrome-guide eligibility (DET-PAP-219, DD-152, REQ-PAP-235).
//!
//! The marker lives at the data-directory root — one file for this Papyrus
//! application instance, shared by every identity. Same class as the
//! seeded-guide markers; never inside a profile folder.

use crate::library_fs as fs;
use std::io;
use std::path::Path;

use super::profiles::IdentitiesError;

pub const MARKER_FILE: &str = ".first-open-guide";
pub const PENDING: &str = "pending";
pub const DONE: &str = "done";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstOpenGuide {
    Pending,
    Done,
}

impl FirstOpenGuide {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => PENDING,
            Self::Done => DONE,
        }
    }
}

pub fn marker_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join(MARKER_FILE)
}

pub fn read(data_dir: &Path) -> FirstOpenGuide {
    match fs::read_to_string(marker_path(data_dir)) {
        Ok(body) if body.trim() == DONE => FirstOpenGuide::Done,
        _ => FirstOpenGuide::Pending,
    }
}

/// True when this process should present the sequence even if the marker is done.
pub fn resolve_force(args: &[String], env: Option<&str>) -> bool {
    if args.iter().any(|argument| argument == "--first-open-guide") {
        return true;
    }
    matches!(
        env.map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// Presentation for `GET /api/node`. Force does not rewrite the marker.
pub fn present(stored: FirstOpenGuide, force: bool) -> FirstOpenGuide {
    if force {
        FirstOpenGuide::Pending
    } else {
        stored
    }
}

/// Write `pending` only when the marker is absent (fresh first identity).
pub fn write_pending_if_absent(data_dir: &Path) -> Result<(), IdentitiesError> {
    write_if_absent(data_dir, PENDING)
}

/// Persist completion. Idempotent.
pub fn complete(data_dir: &Path) -> Result<(), IdentitiesError> {
    fs::write(marker_path(data_dir), DONE).map_err(IdentitiesError::Io)
}

impl super::IdentityRegistry {
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn first_open_guide(&self) -> FirstOpenGuide {
        read(&self.data_dir)
    }

    pub fn complete_first_open_guide(&self) -> Result<(), IdentitiesError> {
        complete(&self.data_dir)
    }
}

fn write_if_absent(data_dir: &Path, body: &str) -> Result<(), IdentitiesError> {
    let path = marker_path(data_dir);
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => {
            use std::io::Write;
            let mut file = file;
            file.write_all(body.as_bytes()).map_err(IdentitiesError::Io)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(IdentitiesError::Io(error)),
    }
}
