//! Immutable, bounded package staging (DET-PAP-192, REQ-PAP-213/227).

use crate::library_fs::{File, Metadata};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::limits::{MAX_PACKAGE_ENTRIES, MAX_PLUGIN_BYTES};

const MAX_DEPTH: usize = 64;
const COPY_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct SelectedDirectory {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMetadata {
    pub display_name: String,
    pub canonical_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPlugin {
    pub review_id: String,
    pub provisional_installation_id: String,
    pub review_root: PathBuf,
    pub staged_root: PathBuf,
    pub source: SourceMetadata,
    pub inventory_digest: String,
    pub entry_count: usize,
    pub total_bytes: u64,
}

impl StagedPlugin {
    pub fn cancel(self) -> Result<(), SnapshotError> {
        crate::library_fs::remove_dir_all(&self.review_root).map_err(|error| SnapshotError::Io {
            path: self.review_root,
            message: error.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    Source(String),
    Containment { path: PathBuf },
    SpecialFile { path: PathBuf },
    Cycle { path: PathBuf },
    Changed { path: PathBuf },
    Cancelled,
    Depth { path: PathBuf, maximum: usize },
    Entries { found: usize, maximum: usize },
    Bytes { found: u64, maximum: u64 },
    Io { path: PathBuf, message: String },
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source(message) => formatter.write_str(message),
            Self::Containment { path } => {
                write!(
                    formatter,
                    "package path '{}' escapes the selected root",
                    path.display()
                )
            }
            Self::SpecialFile { path } => {
                write!(
                    formatter,
                    "package path '{}' is not a regular file or directory",
                    path.display()
                )
            }
            Self::Cycle { path } => {
                write!(formatter, "package directory cycle at '{}'", path.display())
            }
            Self::Changed { path } => write!(
                formatter,
                "package source changed while copying '{}'",
                path.display()
            ),
            Self::Cancelled => formatter.write_str("package staging was cancelled"),
            Self::Depth { path, maximum } => {
                write!(
                    formatter,
                    "package path '{}' exceeds depth {maximum}",
                    path.display()
                )
            }
            Self::Entries { found, maximum } => {
                write!(
                    formatter,
                    "package has {found} entries; the maximum is {maximum}"
                )
            }
            Self::Bytes { found, maximum } => {
                write!(
                    formatter,
                    "package has {found} bytes; the maximum is {maximum}"
                )
            }
            Self::Io { path, message } => write!(formatter, "{}: {message}", path.display()),
        }
    }
}

impl std::error::Error for SnapshotError {}

#[derive(Debug, Clone)]
pub struct PackageIntake {
    support_root: PathBuf,
}

impl PackageIntake {
    pub fn new(support_root: impl Into<PathBuf>) -> Self {
        Self {
            support_root: support_root.into(),
        }
    }

    pub fn stage(
        &self,
        selected: SelectedDirectory,
        cancelled: &AtomicBool,
    ) -> Result<StagedPlugin, SnapshotError> {
        check_cancelled(cancelled)?;
        let source_root = selected.path.canonicalize().map_err(|error| {
            SnapshotError::Source(format!(
                "cannot resolve selected plugin directory '{}': {error}",
                selected.path.display()
            ))
        })?;
        if !source_root.is_dir() {
            return Err(SnapshotError::Source(format!(
                "selected plugin path '{}' is not a directory",
                selected.path.display()
            )));
        }
        let review_id = random_id()?;
        let provisional_installation_id = random_id()?;
        let review_root = self
            .support_root
            .join("plugins")
            .join("staging")
            .join(&review_id);
        let staged_root = review_root.join("package");
        crate::library_fs::create_dir_all(&staged_root).map_err(|error| SnapshotError::Io {
            path: staged_root.clone(),
            message: error.to_string(),
        })?;

        let result = (|| {
            let mut state = CopyState::default();
            let mut ancestors = HashSet::new();
            ancestors.insert(source_root.clone());
            copy_directory_contents(
                &source_root,
                &source_root,
                &staged_root,
                0,
                &mut ancestors,
                &mut state,
                cancelled,
            )?;
            sync_tree(&staged_root)?;
            let inventory_digest = inventory_digest(&staged_root, cancelled)?;
            Ok(StagedPlugin {
                review_id,
                provisional_installation_id,
                review_root: review_root.clone(),
                staged_root,
                source: SourceMetadata {
                    display_name: source_root
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "plugin".to_string()),
                    canonical_path: source_root.to_string_lossy().into_owned(),
                },
                inventory_digest,
                entry_count: state.entries,
                total_bytes: state.bytes,
            })
        })();
        if result.is_err() {
            let _ = crate::library_fs::remove_dir_all(&review_root);
        }
        result
    }
}

#[derive(Default)]
struct CopyState {
    entries: usize,
    bytes: u64,
}

#[allow(clippy::too_many_arguments)]
fn copy_directory_contents(
    canonical_root: &Path,
    source_directory: &Path,
    destination_directory: &Path,
    depth: usize,
    ancestors: &mut HashSet<PathBuf>,
    state: &mut CopyState,
    cancelled: &AtomicBool,
) -> Result<(), SnapshotError> {
    check_cancelled(cancelled)?;
    if depth > MAX_DEPTH {
        return Err(SnapshotError::Depth {
            path: source_directory.to_path_buf(),
            maximum: MAX_DEPTH,
        });
    }
    let mut entries = crate::library_fs::read_dir(source_directory)
        .map_err(|error| SnapshotError::Io {
            path: source_directory.to_path_buf(),
            message: error.to_string(),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| SnapshotError::Io {
            path: source_directory.to_path_buf(),
            message: error.to_string(),
        })?;
    entries.sort_by_key(crate::library_fs::DirEntry::file_name);
    for entry in entries {
        check_cancelled(cancelled)?;
        state.entries += 1;
        if state.entries > MAX_PACKAGE_ENTRIES {
            return Err(SnapshotError::Entries {
                found: state.entries,
                maximum: MAX_PACKAGE_ENTRIES,
            });
        }
        let visible_source = entry.path();
        let visible_destination = destination_directory.join(entry.file_name());
        let link_metadata =
            crate::library_fs::symlink_metadata(&visible_source).map_err(|error| {
                SnapshotError::Io {
                    path: visible_source.clone(),
                    message: error.to_string(),
                }
            })?;
        let resolved = visible_source
            .canonicalize()
            .map_err(|error| SnapshotError::Io {
                path: visible_source.clone(),
                message: error.to_string(),
            })?;
        if !resolved.starts_with(canonical_root) {
            return Err(SnapshotError::Containment {
                path: visible_source,
            });
        }
        let resolved_metadata =
            crate::library_fs::metadata(&resolved).map_err(|error| SnapshotError::Io {
                path: resolved.clone(),
                message: error.to_string(),
            })?;
        if resolved_metadata.is_dir() {
            if !ancestors.insert(resolved.clone()) {
                return Err(SnapshotError::Cycle {
                    path: visible_source,
                });
            }
            crate::library_fs::create_dir(&visible_destination).map_err(|error| {
                SnapshotError::Io {
                    path: visible_destination.clone(),
                    message: error.to_string(),
                }
            })?;
            copy_directory_contents(
                canonical_root,
                &resolved,
                &visible_destination,
                depth + 1,
                ancestors,
                state,
                cancelled,
            )?;
            ancestors.remove(&resolved);
            sync_directory(&visible_destination)?;
        } else if resolved_metadata.is_file() {
            state.bytes =
                state
                    .bytes
                    .checked_add(resolved_metadata.len())
                    .ok_or(SnapshotError::Bytes {
                        found: u64::MAX,
                        maximum: MAX_PLUGIN_BYTES,
                    })?;
            if state.bytes > MAX_PLUGIN_BYTES {
                return Err(SnapshotError::Bytes {
                    found: state.bytes,
                    maximum: MAX_PLUGIN_BYTES,
                });
            }
            copy_file_verified(
                &visible_source,
                &resolved,
                &visible_destination,
                &link_metadata,
                &resolved_metadata,
                cancelled,
            )?;
        } else {
            return Err(SnapshotError::SpecialFile {
                path: visible_source,
            });
        }
    }
    Ok(())
}

fn copy_file_verified(
    visible_source: &Path,
    resolved_source: &Path,
    destination: &Path,
    before_link: &Metadata,
    before: &Metadata,
    cancelled: &AtomicBool,
) -> Result<(), SnapshotError> {
    let before_target = if before_link.file_type().is_symlink() {
        Some(
            crate::library_fs::read_link(visible_source).map_err(|error| SnapshotError::Io {
                path: visible_source.to_path_buf(),
                message: error.to_string(),
            })?,
        )
    } else {
        None
    };
    let mut input = File::open(resolved_source).map_err(|error| SnapshotError::Io {
        path: visible_source.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut output = File::create(destination).map_err(|error| SnapshotError::Io {
        path: destination.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut buffer = [0_u8; COPY_BUFFER_BYTES];
    let mut copied = 0_u64;
    let mut copied_digest = Sha256::new();
    loop {
        check_cancelled(cancelled)?;
        let read = input.read(&mut buffer).map_err(|error| SnapshotError::Io {
            path: visible_source.to_path_buf(),
            message: error.to_string(),
        })?;
        if read == 0 {
            break;
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| SnapshotError::Io {
                path: destination.to_path_buf(),
                message: error.to_string(),
            })?;
        copied_digest.update(&buffer[..read]);
        copied += read as u64;
    }
    output.sync_all().map_err(|error| SnapshotError::Io {
        path: destination.to_path_buf(),
        message: error.to_string(),
    })?;

    let after_link = crate::library_fs::symlink_metadata(visible_source).map_err(|_| {
        SnapshotError::Changed {
            path: visible_source.to_path_buf(),
        }
    })?;
    let after_target = if after_link.file_type().is_symlink() {
        crate::library_fs::read_link(visible_source).ok()
    } else {
        None
    };
    let after =
        crate::library_fs::metadata(resolved_source).map_err(|_| SnapshotError::Changed {
            path: visible_source.to_path_buf(),
        })?;
    let observed_digest = digest_file(resolved_source, visible_source, cancelled)?;
    if copied != before.len()
        || after.len() != before.len()
        || after.modified().ok() != before.modified().ok()
        || after.file_type().is_file() != before.file_type().is_file()
        || !same_file_identity(before, &after)
        || before_target != after_target
        || copied_digest.finalize().as_slice() != observed_digest.as_slice()
    {
        return Err(SnapshotError::Changed {
            path: visible_source.to_path_buf(),
        });
    }
    apply_snapshot_permissions(destination, before)?;
    Ok(())
}

fn digest_file(
    resolved_source: &Path,
    visible_source: &Path,
    cancelled: &AtomicBool,
) -> Result<[u8; 32], SnapshotError> {
    let mut file = File::open(resolved_source).map_err(|error| SnapshotError::Io {
        path: visible_source.to_path_buf(),
        message: error.to_string(),
    })?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; COPY_BUFFER_BYTES];
    loop {
        check_cancelled(cancelled)?;
        let read = file.read(&mut buffer).map_err(|error| SnapshotError::Io {
            path: visible_source.to_path_buf(),
            message: error.to_string(),
        })?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(digest.finalize().into())
}

fn inventory_digest(root: &Path, cancelled: &AtomicBool) -> Result<String, SnapshotError> {
    let mut entries = Vec::new();
    collect_inventory(root, root, 0, &mut entries, cancelled)?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut digest = Sha256::new();
    for (relative, path, metadata) in entries {
        check_cancelled(cancelled)?;
        hash_field(&mut digest, relative.as_bytes());
        hash_field(&mut digest, b"file");
        hash_field(&mut digest, &[executable_bit(&metadata)]);
        hash_field(&mut digest, &metadata.len().to_be_bytes());
        let mut file = File::open(&path).map_err(|error| SnapshotError::Io {
            path: path.clone(),
            message: error.to_string(),
        })?;
        let mut buffer = [0_u8; COPY_BUFFER_BYTES];
        loop {
            check_cancelled(cancelled)?;
            let read = file.read(&mut buffer).map_err(|error| SnapshotError::Io {
                path: path.clone(),
                message: error.to_string(),
            })?;
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
    }
    Ok(digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn collect_inventory(
    root: &Path,
    directory: &Path,
    depth: usize,
    output: &mut Vec<(String, PathBuf, Metadata)>,
    cancelled: &AtomicBool,
) -> Result<(), SnapshotError> {
    check_cancelled(cancelled)?;
    if depth > MAX_DEPTH {
        return Err(SnapshotError::Depth {
            path: directory.to_path_buf(),
            maximum: MAX_DEPTH,
        });
    }
    let mut entries = crate::library_fs::read_dir(directory)
        .map_err(|error| SnapshotError::Io {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| SnapshotError::Io {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?;
    entries.sort_by_key(crate::library_fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let metadata = crate::library_fs::metadata(&path).map_err(|error| SnapshotError::Io {
            path: path.clone(),
            message: error.to_string(),
        })?;
        if metadata.is_dir() {
            collect_inventory(root, &path, depth + 1, output, cancelled)?;
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| SnapshotError::Containment { path: path.clone() })?
                .to_string_lossy()
                .replace('\\', "/");
            output.push((relative, path, metadata));
        } else {
            return Err(SnapshotError::SpecialFile { path });
        }
    }
    Ok(())
}

fn hash_field(digest: &mut Sha256, value: &[u8]) {
    digest.update((value.len() as u64).to_be_bytes());
    digest.update(value);
}

fn random_id() -> Result<String, SnapshotError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| SnapshotError::Source(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), SnapshotError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(SnapshotError::Cancelled)
    } else {
        Ok(())
    }
}

fn sync_tree(root: &Path) -> Result<(), SnapshotError> {
    sync_directory(root)?;
    if let Some(parent) = root.parent() {
        sync_directory(parent)?;
    }
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), SnapshotError> {
    crate::library_fs::sync_path(path).map_err(|error| SnapshotError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

#[cfg(not(unix))]
fn apply_snapshot_permissions(path: &Path, _: &Metadata) -> Result<(), SnapshotError> {
    let mut permissions = crate::library_fs::metadata(path)
        .map_err(|error| SnapshotError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?
        .permissions();
    permissions.set_readonly(true);
    crate::library_fs::set_permissions(path, permissions).map_err(|error| SnapshotError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

#[cfg(unix)]
fn apply_snapshot_permissions(path: &Path, source: &Metadata) -> Result<(), SnapshotError> {
    use std::os::unix::fs::PermissionsExt;

    let mode = if executable_bit(source) == 1 {
        0o555
    } else {
        0o444
    };
    crate::library_fs::set_permissions(path, crate::library_fs::Permissions::from_mode(mode))
        .map_err(|error| SnapshotError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        })
}

#[cfg(unix)]
fn executable_bit(metadata: &Metadata) -> u8 {
    use std::os::unix::fs::PermissionsExt;
    u8::from(metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(unix)]
fn same_file_identity(before: &Metadata, after: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev() && before.ino() == after.ino()
}

#[cfg(not(unix))]
fn executable_bit(_: &Metadata) -> u8 {
    0
}

#[cfg(not(unix))]
fn same_file_identity(_: &Metadata, _: &Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            crate::library_fs::create_dir_all(parent).unwrap();
        }
        crate::library_fs::write(path, bytes).unwrap();
    }

    // CONFORMANCE: REQ-PAP-213 / UT-PAP-243
    // COUNTEREXAMPLE: staging preserves a pointer to mutable source, produces
    // unstable identity, writes outside its review root, or cancel deletes a sibling.
    #[test]
    fn ut_pap_243_stage_is_owned_immutable_and_deterministic() {
        let support = tempfile::TempDir::new().unwrap();
        let source_a = tempfile::TempDir::new().unwrap();
        write(&source_a.path().join("plugin.json"), b"manifest");
        write(&source_a.path().join("skills/a/SKILL.md"), b"skill");
        let intake = PackageIntake::new(support.path());
        let cancelled = AtomicBool::new(false);
        let staged_a = intake
            .stage(
                SelectedDirectory {
                    path: source_a.path().to_path_buf(),
                },
                &cancelled,
            )
            .unwrap();
        assert_eq!(staged_a.review_id.len(), 32);
        assert_eq!(staged_a.provisional_installation_id.len(), 32);
        assert_ne!(staged_a.review_id, staged_a.provisional_installation_id);
        assert_eq!(staged_a.entry_count, 4);
        assert_eq!(staged_a.total_bytes, 13);
        assert_eq!(staged_a.inventory_digest.len(), 64);
        assert_eq!(staged_a.staged_root, staged_a.review_root.join("package"));
        assert!(staged_a
            .review_root
            .starts_with(support.path().join("plugins/staging")));
        assert_eq!(
            crate::library_fs::read(staged_a.staged_root.join("plugin.json")).unwrap(),
            b"manifest"
        );
        assert!(
            crate::library_fs::metadata(staged_a.staged_root.join("plugin.json"))
                .unwrap()
                .permissions()
                .readonly()
        );

        let source_b = tempfile::TempDir::new().unwrap();
        write(&source_b.path().join("skills/a/SKILL.md"), b"skill");
        write(&source_b.path().join("plugin.json"), b"manifest");
        let staged_b = intake
            .stage(
                SelectedDirectory {
                    path: source_b.path().to_path_buf(),
                },
                &cancelled,
            )
            .unwrap();
        assert_eq!(staged_a.inventory_digest, staged_b.inventory_digest);
        assert_ne!(staged_a.review_id, staged_b.review_id);

        let sibling = staged_b.review_root.clone();
        let selected_source = source_a.path().to_path_buf();
        staged_a.cancel().unwrap();
        assert!(sibling.exists());
        assert!(selected_source.exists());
        staged_b.cancel().unwrap();
    }

    // CONFORMANCE: REQ-PAP-227 / UT-PAP-243
    // COUNTEREXAMPLE: a pre-cancelled, escaping, cyclic, special, or over-deep
    // package is copied, or failed staging leaves a review directory behind.
    #[test]
    fn ut_pap_243_staging_failure_boundaries_are_narrow() {
        let support = tempfile::TempDir::new().unwrap();
        let source = tempfile::TempDir::new().unwrap();
        write(&source.path().join("plugin.json"), b"manifest");
        let intake = PackageIntake::new(support.path());
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            intake.stage(
                SelectedDirectory {
                    path: source.path().to_path_buf()
                },
                &cancelled
            ),
            Err(SnapshotError::Cancelled)
        );
        assert!(!support.path().join("plugins/staging").exists());

        let deep = tempfile::TempDir::new().unwrap();
        let mut directory = deep.path().to_path_buf();
        for _ in 0..=MAX_DEPTH {
            directory.push("d");
        }
        write(&directory.join("file"), b"x");
        let result = intake.stage(
            SelectedDirectory {
                path: deep.path().to_path_buf(),
            },
            &AtomicBool::new(false),
        );
        assert!(matches!(result, Err(SnapshotError::Depth { .. })));
        assert_eq!(
            crate::library_fs::read_dir(support.path().join("plugins/staging"))
                .unwrap()
                .count(),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_243_links_materialize_only_inside_the_source() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let support = tempfile::TempDir::new().unwrap();
        let source = tempfile::TempDir::new().unwrap();
        write(&source.path().join("bin/tool"), b"tool");
        let mut permissions = crate::library_fs::metadata(source.path().join("bin/tool"))
            .unwrap()
            .permissions();
        permissions.set_mode(0o755);
        crate::library_fs::set_permissions(source.path().join("bin/tool"), permissions).unwrap();
        symlink("bin/tool", source.path().join("tool-link")).unwrap();
        let intake = PackageIntake::new(support.path());
        let staged = intake
            .stage(
                SelectedDirectory {
                    path: source.path().to_path_buf(),
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            crate::library_fs::read(staged.staged_root.join("tool-link")).unwrap(),
            b"tool"
        );
        assert!(
            !crate::library_fs::symlink_metadata(staged.staged_root.join("tool-link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        crate::library_fs::remove_file(source.path().join("bin/tool")).unwrap();
        assert_eq!(
            crate::library_fs::read(staged.staged_root.join("tool-link")).unwrap(),
            b"tool"
        );
        staged.cancel().unwrap();

        let escaping = tempfile::TempDir::new().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        symlink(outside.path(), escaping.path().join("outside")).unwrap();
        assert!(matches!(
            intake.stage(
                SelectedDirectory {
                    path: escaping.path().to_path_buf()
                },
                &AtomicBool::new(false)
            ),
            Err(SnapshotError::Containment { .. })
        ));

        let cyclic = tempfile::TempDir::new().unwrap();
        crate::library_fs::create_dir(cyclic.path().join("dir")).unwrap();
        symlink("..", cyclic.path().join("dir/loop")).unwrap();
        assert!(matches!(
            intake.stage(
                SelectedDirectory {
                    path: cyclic.path().to_path_buf()
                },
                &AtomicBool::new(false)
            ),
            Err(SnapshotError::Cycle { .. })
        ));
    }
}
