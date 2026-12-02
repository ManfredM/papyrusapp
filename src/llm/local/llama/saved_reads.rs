//! Saved reads of the llama.cpp slot (DET-PAP-416, REQ-PAP-412, issue #1685).
//!
//! After a long finished request Papyrus asks the helper to save its slot (the
//! tokens it has read and their cache). A new helper with the same read
//! identity restores it before the conversation's first request, so the
//! author's next answer starts in seconds instead of re-reading the document.
//! The helper itself reuses only the longest unchanged beginning, so a changed
//! document is read again from its first change.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// A request must have read at least this many prompt tokens to be saved,
/// and a later save of the same name must hold this many more tokens.
pub const MIN_TOKENS: u64 = 8192;
/// Upper bound for all saved reads together.
pub const MAX_TOTAL_BYTES: u64 = 20_000_000_000;
/// Saved reads unused for this long are deleted.
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

const PREFIX: &str = "pap-";
const SUFFIX: &str = ".slot";

/// The folder for saved reads: `PAPYRUS_SAVED_READS_DIR`, else this
/// computer's cache location for Papyrus.
pub fn folder() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PAPYRUS_SAVED_READS_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Caches/Papyrus/saved-reads"))
    }
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join("Papyrus").join("saved-reads"))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        std::env::var_os("XDG_CACHE_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .map(|base| base.join("papyrus").join("saved-reads"))
    }
}

/// Create the folder (owner-only on Unix) and return it, or `None` when it
/// cannot be made: the helper then starts without saved reads.
pub fn prepare_folder() -> Option<PathBuf> {
    let dir = folder()?;
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

/// The argument llama.cpp concatenates file names onto, so it ends with a separator.
pub fn slot_save_path_arg(dir: &Path) -> String {
    let mut text = dir.display().to_string();
    if !text.ends_with(std::path::MAIN_SEPARATOR) {
        text.push(std::path::MAIN_SEPARATOR);
    }
    text
}

/// Spawn arguments whose values do not change what was read.
const VOLATILE_FLAGS: &[&str] = &["--host", "--port", "--api-key", "--slot-save-path"];

/// DET-PAP-416: what must match for a saved read to be restored: the model
/// file, the helper's bytes and every launch argument except where the
/// helper listens, its key and the saved-read folder.
pub fn identity(
    model: &Path,
    model_bytes: u64,
    executable_sha256: &str,
    args: &[String],
) -> String {
    let mut hash = Sha256::new();
    hash.update(b"papyrus-saved-read-v1\0");
    hash.update(model.display().to_string().as_bytes());
    hash.update(b"\0");
    hash.update(model_bytes.to_le_bytes());
    hash.update(executable_sha256.as_bytes());
    hash.update(b"\0");
    let mut skip = false;
    for arg in args {
        if skip {
            skip = false;
            continue;
        }
        if VOLATILE_FLAGS.contains(&arg.as_str()) {
            skip = true;
            continue;
        }
        hash.update(arg.as_bytes());
        hash.update(b"\0");
    }
    hex(&hash.finalize())
}

/// DET-PAP-416: the saved-read name of a request body, from its identity and
/// its opening: the first system message and the `tools` array, which the
/// chat template renders first and every question of a session repeats
/// unchanged (issue #1687). `None` without a system message.
pub fn name(identity: &str, body: &Value) -> Option<String> {
    let system = body["messages"]
        .as_array()?
        .iter()
        .find(|message| message["role"] == "system")?;
    let mut hash = Sha256::new();
    hash.update(identity.as_bytes());
    hash.update(b"\0");
    hash.update(system.to_string().as_bytes());
    hash.update(b"\0");
    hash.update(body["tools"].to_string().as_bytes());
    let digest = hex(&hash.finalize());
    Some(format!("{PREFIX}{}{SUFFIX}", &digest[..32]))
}

/// DET-PAP-451 (issue #1810): what tells one opening from another, the first
/// system message and the `tools` array. `None` without a system message.
pub fn opening_key(body: &Value) -> Option<String> {
    let system = body["messages"]
        .as_array()?
        .iter()
        .find(|message| message["role"] == "system")?;
    let mut hash = Sha256::new();
    hash.update(system.to_string().as_bytes());
    hash.update(b"\0");
    hash.update(body["tools"].to_string().as_bytes());
    Some(hex(&hash.finalize()))
}

/// DET-PAP-451: which engine slot each opening holds in one running helper.
/// The engine picks one slot for two openings that share their system text
/// and then reads the whole opening again at every change between them.
#[derive(Debug)]
pub struct SlotBook {
    /// Per slot: the opening that holds it and when it was last used.
    held: Vec<Option<(String, u64)>>,
    clock: u64,
}

impl SlotBook {
    /// `None` for a helper with fewer than two slots: there is nothing to assign.
    pub fn new(slots: usize) -> Option<Self> {
        (slots >= 2).then(|| Self {
            held: vec![None; slots],
            clock: 0,
        })
    }

    /// The slot of `opening`: the one it holds, else the lowest free one,
    /// else the one whose opening was used least recently.
    pub fn slot_for(&mut self, opening: &str) -> usize {
        self.clock += 1;
        let slot = self
            .held
            .iter()
            .position(|held| held.as_ref().is_some_and(|(key, _)| key == opening))
            .or_else(|| self.held.iter().position(Option::is_none))
            .unwrap_or_else(|| {
                self.held
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, held)| held.as_ref().map_or(0, |(_, used)| *used))
                    .map_or(0, |(slot, _)| slot)
            });
        self.held[slot] = Some((opening.to_owned(), self.clock));
        slot
    }
}

/// True for a file name Papyrus wrote, and therefore may delete.
pub fn is_saved_read_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(SUFFIX))
        .is_some_and(|digest| {
            digest.len() == 32
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What one running helper has done with saved reads.
#[derive(Debug, Default)]
pub struct ReadState {
    pub identity: String,
    pub folder: Option<PathBuf>,
    served: HashSet<String>,
    saved: HashMap<String, u64>,
}

impl ReadState {
    pub fn new(identity: String, folder: Option<PathBuf>) -> Self {
        Self {
            identity,
            folder,
            ..Self::default()
        }
    }

    /// DET-PAP-416: restore only before this helper first serves the name,
    /// and only when a saved read of that name exists.
    pub fn wants_restore(&self, name: &str) -> bool {
        !self.served.contains(name)
            && self
                .folder
                .as_ref()
                .is_some_and(|dir| dir.join(name).is_file())
    }

    pub fn mark_served(&mut self, name: &str) {
        self.served.insert(name.to_owned());
    }

    /// DET-PAP-416: save a read of at least `MIN_TOKENS` prompt tokens, and
    /// again only once the slot holds `MIN_TOKENS` more than the last save.
    pub fn wants_save(&self, name: &str, prompt_tokens: u64, held_tokens: u64) -> bool {
        if self.folder.is_none() || prompt_tokens < MIN_TOKENS {
            return false;
        }
        match self.saved.get(name) {
            None => true,
            Some(&last) => held_tokens >= last.saturating_add(MIN_TOKENS),
        }
    }

    pub fn record_save(&mut self, name: &str, held_tokens: u64) {
        self.saved.insert(name.to_owned(), held_tokens);
    }
}

/// Mark a saved read as just used, so pruning keeps the reads in use.
pub fn touch(path: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// The space all saved reads may take: a tenth of the free space, at most 20 GB.
pub fn limit(free_bytes: u64) -> u64 {
    (free_bytes / 10).min(MAX_TOTAL_BYTES)
}

/// DET-PAP-416: delete saved reads unused for `MAX_AGE`, then the least
/// recently used until the rest fit `limit(free_bytes)`. Only names Papyrus
/// wrote are touched. Returns the names deleted.
pub fn prune(dir: &Path, now: SystemTime, free_bytes: u64) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(SystemTime, u64, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !is_saved_read_name(&name) {
                return None;
            }
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some((
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
                name,
            ))
        })
        .collect();
    files.sort();
    let mut deleted = Vec::new();
    let remove = |name: &str, deleted: &mut Vec<String>| {
        if std::fs::remove_file(dir.join(name)).is_ok() {
            deleted.push(name.to_owned());
        }
    };
    let mut kept = Vec::new();
    for (modified, bytes, name) in files {
        let age = now.duration_since(modified).unwrap_or_default();
        if age > MAX_AGE {
            remove(&name, &mut deleted);
        } else {
            kept.push((bytes, name));
        }
    }
    let budget = limit(free_bytes);
    let mut total: u64 = kept.iter().map(|(bytes, _)| bytes).sum();
    for (bytes, name) in kept {
        if total <= budget {
            break;
        }
        remove(&name, &mut deleted);
        total = total.saturating_sub(bytes);
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(system: &str, tools: &[&str], question: &str, later: &[&str]) -> Value {
        let mut list = vec![
            json!({"role": "system", "content": system}),
            json!({"role": "user", "content": question}),
        ];
        for (index, text) in later.iter().enumerate() {
            let role = if index % 2 == 0 { "assistant" } else { "user" };
            list.push(json!({"role": role, "content": text}));
        }
        let tools: Vec<Value> = tools
            .iter()
            .map(|name| json!({"type": "function", "function": {"name": name}}))
            .collect();
        json!({ "messages": list, "tools": tools })
    }

    /// CONFORMANCE: REQ-PAP-412 / UT-PAP-1021
    /// COUNTEREXAMPLE: every new question gets a new name, so a restarted
    /// helper reads the instructions and tools again, or another identity
    /// finds this read.
    #[test]
    fn ut_pap_1021_saved_read_name_follows_opening_and_identity() {
        let id = identity(
            Path::new("/m/a.gguf"),
            10,
            "exe",
            &["-ub".into(), "64".into()],
        );
        let tools = ["get_outline", "read_element"];
        let base = name(&id, &body("sys", &tools, "What is this about?", &[])).unwrap();
        let later = name(
            &id,
            &body(
                "sys",
                &tools,
                "Which invoices are missing?",
                &["ok", "and now?"],
            ),
        )
        .unwrap();
        assert_eq!(
            base, later,
            "another question and later turns keep the opening's name"
        );
        assert_ne!(
            base,
            name(
                &id,
                &body("sys", &["get_outline"], "What is this about?", &[])
            )
            .unwrap(),
            "other tools are another opening"
        );
        assert_ne!(
            base,
            name(&id, &body("other sys", &tools, "What is this about?", &[])).unwrap()
        );
        let other = identity(
            Path::new("/m/a.gguf"),
            10,
            "exe",
            &["-ub".into(), "128".into()],
        );
        assert_ne!(
            base,
            name(&other, &body("sys", &tools, "What is this about?", &[])).unwrap()
        );
        assert!(name(
            &id,
            &json!({"messages": [{"role": "user", "content": "hi"}], "tools": []})
        )
        .is_none());
        assert!(name(&id, &json!("not a body")).is_none());
        for found in [&base, &later] {
            assert!(
                is_saved_read_name(found),
                "{found} must match pap-<32 hex>.slot"
            );
        }

        // Identity ignores where the helper listens, its key and the folder,
        // but not the model, its size, the helper's bytes or launch values.
        let args = |port: &str, key: &str, ub: &str| -> Vec<String> {
            [
                "--host",
                "127.0.0.1",
                "--port",
                port,
                "--api-key",
                key,
                "-ub",
                ub,
                "--slot-save-path",
                "/tmp/x/",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect()
        };
        let model = Path::new("/m/a.gguf");
        let a = identity(model, 10, "exe", &args("1", "k1", "64"));
        assert_eq!(a, identity(model, 10, "exe", &args("2", "k2", "64")));
        assert_ne!(a, identity(model, 10, "exe", &args("1", "k1", "128")));
        assert_ne!(
            a,
            identity(Path::new("/m/b.gguf"), 10, "exe", &args("1", "k1", "64"))
        );
        assert_ne!(a, identity(model, 11, "exe", &args("1", "k1", "64")));
        assert_ne!(a, identity(model, 10, "exe2", &args("1", "k1", "64")));
    }

    /// CONFORMANCE: REQ-PAP-412 / UT-PAP-1022
    /// COUNTEREXAMPLE: every short chat turn writes a file, or every turn of a
    /// long conversation rewrites a gigabyte.
    #[test]
    fn ut_pap_1022_save_only_long_and_grown_reads() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = ReadState::new("id".into(), Some(dir.path().to_path_buf()));
        assert!(!state.wants_save("n", 8191, 8191));
        assert!(state.wants_save("n", 8192, 8192));
        state.record_save("n", 50000);
        assert!(!state.wants_save("n", 57000, 58191));
        assert!(state.wants_save("n", 57000, 58192));
        assert!(
            state.wants_save("other", 9000, 9000),
            "each name has its own history"
        );
        assert!(!ReadState::new("id".into(), None).wants_save("n", 90000, 90000));

        let file = "pap-0123456789abcdef0123456789abcdef.slot";
        assert!(
            !state.wants_restore(file),
            "no saved read, nothing to restore"
        );
        std::fs::write(dir.path().join(file), b"x").unwrap();
        assert!(state.wants_restore(file));
        state.mark_served(file);
        assert!(
            !state.wants_restore(file),
            "a served conversation is not restored again"
        );
    }

    fn put(dir: &Path, name: &str, bytes: usize, age: Duration, now: SystemTime) {
        let path = dir.join(name);
        std::fs::write(&path, vec![0u8; bytes]).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(now - age).unwrap();
    }

    fn slot(n: u8) -> String {
        format!("pap-{}.slot", format!("{n:02x}").repeat(16))
    }

    /// CONFORMANCE: REQ-PAP-426 / UT-PAP-1117
    /// COUNTEREXAMPLE: two openings share a slot while one is free, or an
    /// opening's slot changes although nothing displaced it.
    #[test]
    fn ut_pap_1117_each_opening_gets_and_keeps_a_slot() {
        let tool = |description: &str| json!([{"type": "function", "function": {"name": "file_read", "description": description}}]);
        let body = |system: &str, tools: Value, question: &str| json!({"messages": [{"role": "system", "content": system}, {"role": "user", "content": question}], "tools": tools});
        // (1) the key follows the system message and the tools, nothing else.
        let plain = opening_key(&body("Instructions.", tool("Read a file."), "First?")).unwrap();
        assert_eq!(
            opening_key(&body("Instructions.", tool("Read a file."), "Second?")).as_deref(),
            Some(plain.as_str())
        );
        let other_tool =
            opening_key(&body("Instructions.", tool("Read one file."), "First?")).unwrap();
        let other_system =
            opening_key(&body("Other instructions.", tool("Read a file."), "First?")).unwrap();
        assert_ne!(plain, other_tool);
        assert_ne!(plain, other_system);
        assert_ne!(other_tool, other_system);
        assert_eq!(
            opening_key(
                &json!({"messages": [{"role": "user", "content": "First?"}], "tools": tool("Read a file.")})
            ),
            None
        );
        assert_eq!(opening_key(&json!({"tools": []})), None);

        // (2) four openings, four slots, in the order they are first used.
        assert!(SlotBook::new(0).is_none());
        assert!(SlotBook::new(1).is_none());
        let mut book = SlotBook::new(4).unwrap();
        for (slot, key) in ["a", "b", "c", "d"].into_iter().enumerate() {
            assert_eq!(book.slot_for(key), slot, "{key} first use");
        }
        for (slot, key) in ["a", "b", "c", "d"].into_iter().enumerate().rev() {
            assert_eq!(book.slot_for(key), slot, "{key} keeps its slot");
        }
        // (3) a fifth takes the slot of the one used least recently: d, used first above.
        assert_eq!(book.slot_for("e"), 3);
        assert_eq!(book.slot_for("a"), 0, "the others are untouched");
        assert_eq!(book.slot_for("b"), 1);
        // d lost its slot and takes c's, now the least recently used.
        assert_eq!(book.slot_for("d"), 2);
        assert_eq!(book.slot_for("e"), 3);
        let mut seen = std::collections::HashSet::new();
        for key in ["a", "b", "d", "e"] {
            assert!(seen.insert(book.slot_for(key)), "{key} shares a slot");
        }

        // (4) two openings in two slots never move.
        let mut two = SlotBook::new(2).unwrap();
        for _ in 0..5 {
            assert_eq!(two.slot_for("attached"), 0);
            assert_eq!(two.slot_for("nothing attached"), 1);
        }
    }

    /// CONFORMANCE: REQ-PAP-412 / UT-PAP-1023
    /// COUNTEREXAMPLE: saved reads grow until the disk is full, or pruning
    /// deletes a file Papyrus did not write.
    #[test]
    fn ut_pap_1023_saved_reads_stay_within_limits() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let day = Duration::from_secs(86_400);
        put(dir.path(), &slot(1), 400, day * 15, now); // unused too long
        put(dir.path(), &slot(2), 400, day * 3, now); // oldest within age
        put(dir.path(), &slot(3), 400, day * 2, now);
        put(dir.path(), &slot(4), 400, day, now); // newest
        put(dir.path(), "notes.slot", 5000, day * 30, now); // not ours
        put(dir.path(), "pap-xyz.slot", 5000, day * 30, now); // not ours

        // Free space 9000 → limit 900: the 15-day file goes by age, then the
        // oldest until 800 bytes remain.
        let mut deleted = prune(dir.path(), now, 9000);
        deleted.sort();
        assert_eq!(deleted, vec![slot(1), slot(2)]);
        assert!(dir.path().join(slot(3)).exists() && dir.path().join(slot(4)).exists());
        assert!(dir.path().join("notes.slot").exists());
        assert!(dir.path().join("pap-xyz.slot").exists());

        // A single read larger than the limit goes too.
        put(dir.path(), &slot(5), 2000, Duration::ZERO, now);
        let deleted = prune(dir.path(), now, 9000);
        assert!(deleted.contains(&slot(5)), "{deleted:?}");

        assert_eq!(
            limit(1_000_000_000_000),
            MAX_TOTAL_BYTES,
            "never more than 20 GB"
        );
        assert_eq!(
            limit(50_000_000_000),
            5_000_000_000,
            "a tenth of free space"
        );
    }
}
