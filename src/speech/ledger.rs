//! The download ledger (DET-PAP-149, REQ-PAP-167).
//!
//! `<data_dir>/speech-downloads.json` records every checkpoint Papyrus
//! itself fetched for dictation. Removal candidates are exactly the ledger
//! rows that are not the current pin: a snapshot present in the cache
//! without a ledger row is the user's, whatever its name, and is never a
//! candidate — the cache analogue of REQ-PAP-125's rule for files Papyrus
//! places in the user's folders. An unreadable ledger fails with the fact
//! and must neither widen nor mute removal (the fallback-safety rule).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::pin::{files_resident, PinnedFile, SpeechPin};

const LEDGER_FILE: &str = "speech-downloads.json";

/// A row archives the pin it downloaded — repo, revision, and the file
/// declaration — because a later release ships only its *own* pin, yet the
/// superseded checkpoint must stay verifiable while its successor downloads
/// (REQ-PAP-167): the ledger is where the old declaration survives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LedgerRow {
    pub repo: String,
    pub revision: String,
    pub completed_at: i64,
    pub files: Vec<PinnedFile>,
    pub total_bytes: u64,
}

impl LedgerRow {
    /// The archived declaration's residency, checked exactly as the current
    /// pin's is.
    pub fn resident_snapshot(&self, hub_cache: &Path) -> Option<PathBuf> {
        let snapshot = hub_cache
            .join(format!("models--{}", self.repo.replace('/', "--")))
            .join("snapshots")
            .join(&self.revision);
        files_resident(&snapshot, &self.files).then_some(snapshot)
    }
}

#[derive(Serialize, Deserialize)]
struct LedgerFile {
    schema: u32,
    downloads: Vec<LedgerRow>,
}

fn ledger_path(data_dir: &Path) -> PathBuf {
    data_dir.join(LEDGER_FILE)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Read every recorded download. A missing ledger is an empty one — a fresh
/// profile has downloaded nothing. A present-but-unreadable ledger is an
/// error with its fact, never an empty list: reading damage as "nothing was
/// ever downloaded" would strand superseded snapshots forever, and reading
/// it as anything else could delete what Papyrus does not own.
pub fn read(data_dir: &Path) -> Result<Vec<LedgerRow>, String> {
    let path = ledger_path(data_dir);
    let bytes = match crate::library_fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "cannot read the speech download ledger at {}: {error}",
                path.display()
            ))
        }
    };
    let parsed: LedgerFile = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "the speech download ledger at {} is not readable: {error}",
            path.display()
        )
    })?;
    if parsed.schema != 1 {
        return Err(format!(
            "the speech download ledger at {} declares unsupported schema {}",
            path.display(),
            parsed.schema
        ));
    }
    Ok(parsed.downloads)
}

fn write(data_dir: &Path, rows: Vec<LedgerRow>) -> Result<(), String> {
    crate::library_fs::create_dir_all(data_dir)
        .map_err(|error| format!("cannot create {}: {error}", data_dir.display()))?;
    let path = ledger_path(data_dir);
    let temporary = data_dir.join(format!("{LEDGER_FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(&LedgerFile {
        schema: 1,
        downloads: rows,
    })
    .map_err(|error| format!("cannot serialize the speech download ledger: {error}"))?;
    crate::library_fs::write(&temporary, &bytes)
        .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
    crate::library_fs::rename(&temporary, &path)
        .map_err(|error| format!("cannot replace {}: {error}", path.display()))
}

/// Record a completed download, archiving the pin's declaration in the row.
/// Recording the same (repo, revision) twice is an idempotent no-op, so a
/// re-verified resident checkpoint never inflates the ledger.
pub fn record(data_dir: &Path, pin: &SpeechPin) -> Result<(), String> {
    let mut rows = read(data_dir)?;
    if rows
        .iter()
        .any(|row| row.repo == pin.repo && row.revision == pin.revision)
    {
        return Ok(());
    }
    rows.push(LedgerRow {
        repo: pin.repo.clone(),
        revision: pin.revision.clone(),
        completed_at: unix_now(),
        files: pin.files.clone(),
        total_bytes: pin.total_bytes,
    });
    write(data_dir, rows)
}

/// Forget a row once its snapshot has actually been removed, so a candidate
/// is never re-offered against a directory that no longer exists.
pub fn forget(data_dir: &Path, repo: &str, revision: &str) -> Result<(), String> {
    let rows = read(data_dir)?;
    let remaining: Vec<LedgerRow> = rows
        .into_iter()
        .filter(|row| !(row.repo == repo && row.revision == revision))
        .collect();
    write(data_dir, remaining)
}

/// The removal rule of REQ-PAP-167: superseded revisions of the *same* repo,
/// so distinct speech backends (Voxtral and Nemotron) never evict each other.
/// Nothing outside the ledger is ever a candidate.
pub fn removal_candidates(rows: &[LedgerRow], pin: &SpeechPin) -> Vec<LedgerRow> {
    rows.iter()
        .filter(|row| row.repo == pin.repo && row.revision != pin.revision)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin_at(revision: &str) -> SpeechPin {
        SpeechPin::parse(&format!(
            r#"{{ "schema": 1, "repo": "acme/tiny-asr", "revision": "{revision}",
                 "files": [ {{ "name": "params.json", "bytes": 8 }} ],
                 "total_bytes": 8 }}"#
        ))
        .unwrap()
    }

    /// UT-PAP-191 (ledger half): rows append atomically and idempotently, an
    /// unreadable ledger fails with the fact, and removal candidates are
    /// exactly the ledgered non-pin rows — never a decoy outside the ledger.
    #[test]
    fn ut_pap_191_ledger_remembers_and_removal_reaches_only_papyrus_downloads() {
        let temp = tempfile::TempDir::new().unwrap();
        let rev_a = "a".repeat(40);
        let rev_b = "b".repeat(40);

        // A fresh profile has downloaded nothing.
        assert_eq!(read(temp.path()).unwrap(), Vec::new());

        // Rows append and archive the pin's declaration; the same pin twice
        // is a no-op.
        record(temp.path(), &pin_at(&rev_a)).unwrap();
        record(temp.path(), &pin_at(&rev_a)).unwrap();
        record(temp.path(), &pin_at(&rev_b)).unwrap();
        let rows = read(temp.path()).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.completed_at > 0));
        assert_eq!(rows[0].files, pin_at(&rev_a).files);
        assert_eq!(rows[0].total_bytes, 8);

        // Candidates: everything ledgered that is not the pin — and only
        // that. A decoy snapshot in the cache has no row and can never
        // appear here, whatever its name.
        let pin = pin_at(&rev_b);
        let candidates = removal_candidates(&rows, &pin);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].revision, rev_a);

        // Forgetting a removed row leaves the rest.
        forget(temp.path(), "acme/tiny-asr", &rev_a).unwrap();
        let rows = read(temp.path()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].revision, rev_b);

        // An unreadable ledger is an error carrying its path — not an empty
        // list, which would let damage widen or mute removal.
        crate::library_fs::write(temp.path().join(LEDGER_FILE), b"not json").unwrap();
        let refusal = read(temp.path()).unwrap_err();
        assert!(refusal.contains(LEDGER_FILE), "{refusal}");
        assert!(record(temp.path(), &pin_at(&rev_a)).is_err());

        // An unsupported schema is likewise a fact, not a default.
        crate::library_fs::write(
            temp.path().join(LEDGER_FILE),
            br#"{ "schema": 9, "downloads": [] }"#,
        )
        .unwrap();
        assert!(read(temp.path()).unwrap_err().contains("schema 9"));

        // REQ-PAP-164 / issue #2159: rows for another speech repo (Voxtral vs Nemotron)
        // are never eviction candidates when checking a different repo's pin.
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-191
        // COUNTEREXAMPLE: activating Nemotron treats the resident Voxtral ledger row as a removal candidate and deletes Voxtral's weights.
        let iso = tempfile::TempDir::new().unwrap();
        let mut other = SpeechPin::shipped().unwrap();
        other.repo = "nvidia/nemotron-3.5-asr-streaming-0.6b".into();
        other.revision = rev_a.clone();
        record(iso.path(), &pin_at(&rev_a)).unwrap();
        record(iso.path(), &pin_at(&rev_b)).unwrap();
        record(iso.path(), &other).unwrap();
        let rows = read(iso.path()).unwrap();
        let candidates = removal_candidates(&rows, &pin_at(&rev_b));
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].repo, "acme/tiny-asr");
        assert_eq!(candidates[0].revision, rev_a);
    }
}
