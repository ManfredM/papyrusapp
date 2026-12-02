//! The settled walk over the durable library, the local chunk index and the
//! chunk plan (DET-PAP-371, DD-176, REQ-PAP-372).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::chunks::{self, hex};
use super::keys::VaultKey;
use super::manifest::{self, FileEntry};

/// One walked file, from metadata only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Walked {
    pub path: String,
    pub size: u64,
    pub mtime_ns: u128,
    /// The platform's file identity (the inode on macOS).
    pub file_id: u64,
    pub mode: u32,
}

fn file_id(metadata: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        0
    }
}

fn owner_mode(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o700
    }
    #[cfg(not(unix))]
    {
        if metadata.permissions().readonly() {
            0o400
        } else {
            0o600
        }
    }
}

/// Walk the working library depth-first in byte order of names, keeping
/// exactly the durable files. A symbolic link, a path some supported system
/// cannot create, or two paths differing only in letter case fail the walk,
/// naming the path.
pub fn walk(root: &Path) -> Result<Vec<Walked>, String> {
    fn visit(root: &Path, directory: &Path, out: &mut Vec<Walked>) -> Result<(), String> {
        let mut entries: Vec<_> = match std::fs::read_dir(directory) {
            Ok(entries) => entries
                .collect::<Result<_, _>>()
                .map_err(|error| format!("cannot read the library: {error}"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("cannot read the library: {error}")),
        };
        entries.sort_by_key(|entry| entry.file_name().as_encoded_bytes().to_vec());
        for entry in entries {
            let path = entry.path();
            let relative = path.strip_prefix(root).expect("walked below the root");
            if crate::protected_library::excluded(relative) {
                continue;
            }
            let text = relative
                .to_str()
                .ok_or_else(|| {
                    format!(
                        "{} cannot be backed up: its name is not valid text",
                        relative.display()
                    )
                })?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|error| format!("cannot read {text}: {error}"))?;
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "{text} cannot be backed up: it is a link to another place"
                ));
            }
            manifest::portable(&text)?;
            if metadata.is_dir() {
                visit(root, &path, out)?;
            } else if metadata.is_file() {
                let mtime_ns = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                out.push(Walked {
                    path: text,
                    size: metadata.len(),
                    mtime_ns,
                    file_id: file_id(&metadata),
                    mode: owner_mode(&metadata),
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out)?;
    manifest::case_collision(out.iter().map(|walked| walked.path.as_str()))?;
    Ok(out)
}

/// A digest of a walk's metadata: equal walks have equal signatures.
pub fn signature(walked: &[Walked]) -> String {
    let mut hasher = Sha256::new();
    for file in walked {
        hasher.update(file.path.as_bytes());
        hasher.update([0]);
        hasher.update(file.size.to_le_bytes());
        hasher.update(file.mtime_ns.to_le_bytes());
        hasher.update(file.file_id.to_le_bytes());
        hasher.update(file.mode.to_le_bytes());
    }
    hex(&hasher.finalize())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexEntry {
    pub size: u64,
    pub mtime_ns: u128,
    pub file_id: u64,
    pub sha256: String,
    pub chunks: Vec<String>,
}

/// `vault/index.json`: path → what it hashed to when it last had this
/// size, time and identity. Rebuildable: losing it costs reading, not uploading.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalIndex {
    pub account_id: String,
    pub files: BTreeMap<String, IndexEntry>,
}

impl LocalIndex {
    pub fn load(path: &Path, account_id: &str) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<LocalIndex>(&bytes).ok())
            .filter(|index| index.account_id == account_id)
            .unwrap_or_else(|| Self {
                account_id: account_id.into(),
                files: BTreeMap::new(),
            })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let temporary = path.with_extension("json.tmp");
        std::fs::write(
            &temporary,
            serde_json::to_vec(self).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        super::state::owner_only_file(&temporary);
        std::fs::rename(&temporary, path).map_err(|error| error.to_string())
    }
}

/// Where each chunk's plaintext lives, so an upload can read it again.
#[derive(Debug, Clone)]
pub struct ChunkSource {
    pub path: PathBuf,
    pub offset: u64,
    pub length: usize,
}

pub struct Plan {
    pub files: Vec<FileEntry>,
    pub sources: HashMap<String, ChunkSource>,
    /// How many files were read (index misses).
    pub read: usize,
}

fn reusable<'a>(index: &'a LocalIndex, file: &Walked) -> Option<&'a IndexEntry> {
    index.files.get(&file.path).filter(|entry| {
        entry.size == file.size && entry.mtime_ns == file.mtime_ns && entry.file_id == file.file_id
    })
}

/// How many walked files the local index does not cover, so `plan` reads
/// them (the amount the checking phase counts, DET-PAP-371).
pub fn to_read(walked: &[Walked], index: &LocalIndex) -> usize {
    walked
        .iter()
        .filter(|file| reusable(index, file).is_none())
        .count()
}

/// Name every file's chunks, reusing the local index for files whose size,
/// time and identity are unchanged. `on_read` is called once after each file
/// that had to be read.
pub fn plan(
    root: &Path,
    walked: &[Walked],
    vault: &VaultKey,
    index: &mut LocalIndex,
    on_read: &mut dyn FnMut(),
) -> Result<Plan, String> {
    let mut files = Vec::with_capacity(walked.len());
    let mut sources = HashMap::new();
    let mut read = 0;
    let mut kept = BTreeMap::new();
    for file in walked {
        let absolute = root.join(&file.path);
        let entry = match reusable(index, file) {
            Some(entry) => entry.clone(),
            None => {
                read += 1;
                let bytes = std::fs::read(&absolute)
                    .map_err(|error| format!("cannot read {}: {error}", file.path))?;
                let ids: Vec<String> = chunks::split(&bytes)
                    .map(|piece| chunks::chunk_id(vault, piece))
                    .collect();
                let entry = IndexEntry {
                    size: bytes.len() as u64,
                    mtime_ns: file.mtime_ns,
                    file_id: file.file_id,
                    sha256: hex(&Sha256::digest(&bytes)),
                    chunks: ids,
                };
                on_read();
                entry
            }
        };
        let mut offset = 0u64;
        for id in &entry.chunks {
            let length = (entry.size - offset).min(chunks::CHUNK_SIZE as u64) as usize;
            sources.entry(id.clone()).or_insert(ChunkSource {
                path: absolute.clone(),
                offset,
                length,
            });
            offset += length as u64;
        }
        files.push(FileEntry {
            path: file.path.clone(),
            size: entry.size,
            mode: file.mode,
            sha256: entry.sha256.clone(),
            chunks: entry.chunks.clone(),
        });
        kept.insert(file.path.clone(), entry);
    }
    index.files = kept;
    Ok(Plan {
        files,
        sources,
        read,
    })
}

/// Read a chunk again for upload and check it still has its name; a
/// changed file makes the generation unsettled.
pub fn read_chunk(
    vault: &VaultKey,
    id: &str,
    source: &ChunkSource,
) -> Result<Option<Vec<u8>>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = match std::fs::File::open(&source.path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read the library: {error}")),
    };
    file.seek(SeekFrom::Start(source.offset))
        .map_err(|error| error.to_string())?;
    let mut bytes = vec![0u8; source.length];
    if file.read_exact(&mut bytes).is_err() {
        return Ok(None);
    }
    Ok((chunks::chunk_id(vault, &bytes) == id).then_some(bytes))
}
