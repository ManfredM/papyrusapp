//! REQ-PAP-432 / DET-PAP-445 / DD-205 (issue #1739): per-path entry times,
//! age placement across device clocks, and replay detection.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library_fs as fs;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) entered_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct EntryTimes {
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) floor_ms: u64,
    #[serde(default)]
    pub(crate) paths: BTreeMap<String, Stamp>,
}

impl Default for EntryTimes {
    fn default() -> Self {
        Self {
            version: 1,
            floor_ms: 0,
            paths: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Replay,
    Superseded,
    Apply,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn path_key(path: &[String]) -> String {
    serde_json::to_string(path).unwrap_or_else(|_| "[]".to_string())
}

fn decode_path(key: &str) -> Option<Vec<String>> {
    serde_json::from_str(key).ok()
}

fn is_proper_prefix(prefix: &[String], full: &[String]) -> bool {
    prefix.len() < full.len() && full.starts_with(prefix)
}

impl EntryTimes {
    /// Latest entered time of `path`, any path above it, any path below it,
    /// and `floor_ms`.
    pub(crate) fn latest(&self, path: &[String]) -> u64 {
        let mut latest = self.floor_ms;
        for (key, stamp) in &self.paths {
            let Some(other) = decode_path(key) else {
                continue;
            };
            if other == path || is_proper_prefix(&other, path) || is_proper_prefix(path, &other) {
                latest = latest.max(stamp.entered_ms);
            }
        }
        latest
    }

    pub(crate) fn decide(&self, path: &[String], entered_ms: u64, id: Option<&str>) -> Decision {
        if let Some(op_id) = id {
            if self
                .paths
                .get(&path_key(path))
                .and_then(|stamp| stamp.id.as_deref())
                == Some(op_id)
            {
                return Decision::Replay;
            }
        }
        if entered_ms < self.latest(path) {
            Decision::Superseded
        } else {
            Decision::Apply
        }
    }

    pub(crate) fn record(&mut self, path: &[String], entered_ms: u64, id: Option<String>) {
        self.paths
            .retain(|key, _| decode_path(key).is_none_or(|other| !is_proper_prefix(path, &other)));
        self.paths.insert(path_key(path), Stamp { entered_ms, id });
    }

    pub(crate) fn raise_floor(&mut self, ms: u64) {
        self.floor_ms = self.floor_ms.max(ms);
        self.paths.clear();
    }
}

/// Convert the phone's entry clock into the computer's clock using its age.
/// Never returns a time in the future relative to `received_ms`.
pub(crate) fn place(received_ms: u64, sent_ms: u64, entered_ms: u64) -> u64 {
    let age = sent_ms.saturating_sub(entered_ms);
    received_ms.saturating_sub(age)
}

pub(crate) fn file_path(dir: &Path, doc_key: &str) -> PathBuf {
    let digest = Sha256::digest(doc_key.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    dir.join(format!("{hex}.json"))
}

fn report_unreadable_once(path: &Path) {
    static REPORTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let set = REPORTED.get_or_init(|| Mutex::new(HashSet::new()));
    if set
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(path.to_path_buf())
    {
        eprintln!("papyrus: entry times record is unreadable; treating as empty");
    }
}

pub(crate) fn load_file(dir: &Path, doc_key: &str) -> EntryTimes {
    let path = file_path(dir, doc_key);
    let Ok(bytes) = fs::read(&path) else {
        return EntryTimes::default();
    };
    match serde_json::from_slice::<EntryTimes>(&bytes) {
        Ok(record) if record.version == 1 => record,
        _ => {
            report_unreadable_once(&path);
            EntryTimes::default()
        }
    }
}

pub(crate) fn save_file(dir: &Path, doc_key: &str, record: &EntryTimes) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let _ = crate::private_fs::owner_only_directory(dir);
    let path = file_path(dir, doc_key);
    let tmp = path.with_extension("tmp");
    let bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    fs::write(&tmp, bytes)?;
    crate::private_fs::owner_only_file(&tmp)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub(crate) fn remove_file(dir: &Path, doc_key: &str) -> io::Result<()> {
    let path = file_path(dir, doc_key);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn ut_pap_1107_entry_times_precedence_and_age_placement() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1107
        // COUNTEREXAMPLE: comparing only the exact path lets an older parent erase a
        // newer child, comparing wall clocks lets a skewed phone overwrite newer
        // entries, or segment boundaries collapse ["a","b"] with ["a,b"].
        let mut times = EntryTimes::default();
        times.record(&p(&["a", "b"]), 1000, Some("op-1".into()));

        // Step (1): exact, below, above, sibling, and unrelated paths.
        assert_eq!(
            times.decide(&p(&["a", "b"]), 999, None),
            Decision::Superseded
        );
        assert_eq!(times.decide(&p(&["a", "b"]), 1000, None), Decision::Apply);
        assert_eq!(times.decide(&p(&["a", "b"]), 1001, None), Decision::Apply);
        assert_eq!(times.decide(&p(&["a"]), 999, None), Decision::Superseded);
        assert_eq!(
            times.decide(&p(&["a", "b", "c"]), 999, None),
            Decision::Superseded
        );
        assert_eq!(times.decide(&p(&["a", "x"]), 1, None), Decision::Apply);
        assert_eq!(times.decide(&p(&["z"]), 1, None), Decision::Apply);

        // Step (2): floor_ms = 2000 with no stamps.
        let mut floored = EntryTimes::default();
        floored.raise_floor(2000);
        assert_eq!(
            floored.decide(&p(&["any", "path"]), 1999, None),
            Decision::Superseded
        );
        assert_eq!(
            floored.decide(&p(&["any", "path"]), 2000, None),
            Decision::Apply
        );

        // Step (3): Replay matches id on exact path even below floor, not on another path.
        times.paths.insert(
            path_key(&p(&["r"])),
            Stamp {
                entered_ms: 50,
                id: Some("replay-id".into()),
            },
        );
        times.floor_ms = 5000;
        assert_eq!(
            times.decide(&p(&["r"]), 10, Some("replay-id")),
            Decision::Replay
        );
        assert_eq!(
            times.decide(&p(&["other"]), 10, Some("replay-id")),
            Decision::Superseded
        );

        // Step (4): record(["a"], t, id) removes ["a","b"] and ["a","c","d"], keeps ["ab"] and ["z"].
        let mut scoped = EntryTimes::default();
        scoped.record(&p(&["a", "b"]), 100, Some("1".into()));
        scoped.record(&p(&["a", "c", "d"]), 200, Some("2".into()));
        scoped.record(&p(&["ab"]), 300, Some("3".into()));
        scoped.record(&p(&["z"]), 400, Some("4".into()));
        scoped.record(&p(&["a"]), 500, Some("5".into()));
        assert!(!scoped.paths.contains_key(&path_key(&p(&["a", "b"]))));
        assert!(!scoped.paths.contains_key(&path_key(&p(&["a", "c", "d"]))));
        assert!(scoped.paths.contains_key(&path_key(&p(&["ab"]))));
        assert!(scoped.paths.contains_key(&path_key(&p(&["z"]))));
        assert_eq!(
            scoped.paths.get(&path_key(&p(&["a"]))),
            Some(&Stamp {
                entered_ms: 500,
                id: Some("5".into()),
            })
        );

        // Step (5): raise_floor clears all stamps and updates floor_ms.
        scoped.raise_floor(900);
        assert_eq!(scoped.floor_ms, 900);
        assert!(scoped.paths.is_empty());

        // Step (6): place(received, sent, entered).
        assert_eq!(place(50_000, 9_000, 4_000), 45_000);
        assert_eq!(place(50_000, 9_000, 9_000), 50_000);
        assert_eq!(place(50_000, 9_000, 12_000), 50_000);

        // Step (7): segment boundaries stay distinct.
        let mut seg = EntryTimes::default();
        seg.record(&p(&["a", "b"]), 500, None);
        assert_ne!(path_key(&p(&["a", "b"])), path_key(&p(&["a,b"])));
        assert_eq!(seg.decide(&p(&["a,b"]), 1, None), Decision::Apply);

        // Step (8): missing and unreadable stored records both load as empty.
        let dir = tempfile::tempdir().unwrap();
        let entry_dir = dir.path().join("entry-times");
        let missing = load_file(&entry_dir, "doc-missing");
        assert_eq!(missing, EntryTimes::default());

        std::fs::create_dir_all(&entry_dir).unwrap();
        std::fs::write(file_path(&entry_dir, "doc-bad"), b"{corrupt").unwrap();
        assert_eq!(load_file(&entry_dir, "doc-bad"), EntryTimes::default());

        save_file(&entry_dir, "doc-bad", &seg).unwrap();
        assert_eq!(load_file(&entry_dir, "doc-bad"), seg);
        assert!(crate::private_fs::is_owner_only(&file_path(&entry_dir, "doc-bad")).unwrap());
        remove_file(&entry_dir, "doc-bad").unwrap();
        assert!(!file_path(&entry_dir, "doc-bad").exists());
    }
}
