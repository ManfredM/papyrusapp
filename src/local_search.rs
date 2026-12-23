//! Bounded in-process search across one approved local root
//! (REQ-PAP-152, SYS-PAP-081, DET-PAP-133).
//!
//! This module is deliberately a leaf. It receives a root path that the
//! capability layer has already resolved and contained, a request, and a
//! budget; it holds no document id, no capability, and no consent state, so it
//! has no authority it could widen. Everything the user granted — and every
//! disclosure of what was done with it — stays in `local_sources`.
//!
//! Papyrus performs the search itself. Nothing here spawns a process or calls
//! an external binary (REQ-PAP-152), so the behaviour is identical on a machine
//! that has never had `grep` or `ripgrep` installed.

use crate::library_fs as fs;
use std::cmp::Ordering;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use regex::bytes::{Regex, RegexBuilder};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// Bytes of a file examined for a NUL before deciding it is not text.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
/// Lines between wall-clock checks, so one enormous line cannot outlive the
/// elapsed budget while the walk sits inside a single file.
const ELAPSED_CHECK_LINES: u64 = 64;
/// Serialized overhead of one match beyond the text it carries: the surrounding
/// JSON keys, offsets, and separators. Deliberately generous — this estimate
/// only decides when to stop collecting; `trim_to_result_bytes` is what
/// actually enforces the cap.
const MATCH_OVERHEAD_BYTES: usize = 220;

/// How a query is matched. One language serves content and path alike, so the
/// model never has to learn a second one (REQ-PAP-152).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchMode {
    Literal,
    CaseInsensitive,
    Regex,
}

impl MatchMode {
    pub fn parse(value: &str) -> Result<Self, SearchError> {
        match value {
            "literal" => Ok(Self::Literal),
            "case_insensitive" => Ok(Self::CaseInsensitive),
            "regex" => Ok(Self::Regex),
            other => Err(SearchError::InvalidMode(other.to_string())),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::CaseInsensitive => "case_insensitive",
            Self::Regex => "regex",
        }
    }
}

/// Every ceiling a search runs under. All of them come from required
/// `papyrus.yaml` fields (REQ-PAP-152) — none is a Rust default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchLimits {
    pub max_directories: usize,
    pub max_files: usize,
    pub max_bytes: u64,
    pub max_file_bytes: u64,
    pub max_matches: usize,
    pub max_elapsed: Duration,
    pub max_result_bytes: usize,
    pub max_line_bytes: usize,
    pub max_context_lines: usize,
    pub max_pattern_bytes: usize,
    pub max_pattern_program_bytes: usize,
}

impl SearchLimits {
    /// The block shipped in `papyrus.yaml`, for tests and fixtures that need a
    /// search to work but are not about its ceilings. **Production never calls
    /// this**: `Config::from_file` resolves every field from configuration and
    /// fails startup on a missing one, because a bound Papyrus chose for itself
    /// is not a bound the deployment agreed to. `shipped_limits_match_config`
    /// fails if this and `papyrus.yaml` ever disagree.
    pub fn shipped() -> Self {
        Self {
            max_directories: 5_000,
            max_files: 20_000,
            max_bytes: 64 * 1024 * 1024,
            max_file_bytes: 8 * 1024 * 1024,
            max_matches: 200,
            max_elapsed: Duration::from_millis(3_000),
            max_result_bytes: 128 * 1024,
            max_line_bytes: 512,
            max_context_lines: 5,
            max_pattern_bytes: 1_024,
            max_pattern_program_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchRequest {
    /// Path relative to the approved root at which the walk begins.
    pub relative: String,
    /// Matched against file content. Absent means no file is opened.
    pub query: Option<String>,
    /// Matched against the slash-joined path relative to the approved root.
    pub name_pattern: Option<String>,
    pub mode: MatchMode,
    pub context_lines: usize,
    pub max_results: usize,
    pub modified_after: Option<SystemTime>,
    pub modified_before: Option<SystemTime>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub cursor: Option<String>,
    /// Opaque to this module: the capability layer puts the document and source
    /// identity here so a cursor cannot be replayed into another chat or
    /// against another folder. The engine only hashes it.
    pub scope: String,
}

impl SearchRequest {
    /// What a cursor is bound to. Every criterion participates, so a cursor
    /// answers only the question that produced it.
    fn fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        for part in [
            self.scope.as_str(),
            self.relative.as_str(),
            self.query.as_deref().unwrap_or(""),
            self.name_pattern.as_deref().unwrap_or(""),
            self.mode.label(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0]);
        }
        for value in [self.modified_after, self.modified_before] {
            match value.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok()) {
                Some(since) => hasher.update(since.as_nanos().to_le_bytes()),
                None => hasher.update([0xff]),
            }
        }
        for value in [self.min_size, self.max_size] {
            match value {
                Some(size) => hasher.update(size.to_le_bytes()),
                None => hasher.update([0xff]),
            }
        }
        hasher.update(self.context_lines.to_le_bytes());
        hasher.finalize().into()
    }
}

/// Why a search ended before exhausting the tree. Always reported, never
/// silent: an incomplete answer that looks complete is worse than no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Matches,
    ResultBytes,
    Bytes,
    Files,
    Directories,
    Elapsed,
}

impl StopReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Matches => "match_limit",
            Self::ResultBytes => "result_size_limit",
            Self::Bytes => "byte_limit",
            Self::Files => "file_limit",
            Self::Directories => "directory_limit",
            Self::Elapsed => "time_limit",
        }
    }
}

/// What the walk passed over. Reported so that "no matches" and "did not look"
/// are distinguishable (REQ-PAP-152).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SkipCounts {
    pub binary: usize,
    pub too_large: usize,
    pub unreadable: usize,
    pub symlink: usize,
    /// A path Papyrus cannot name back to the model as text, so it could not be
    /// read afterwards even if it were reported.
    pub unnamable: usize,
}

impl SkipCounts {
    fn any(&self) -> bool {
        self.binary + self.too_large + self.unreadable + self.symlink + self.unnamable > 0
    }
}

/// One source a search covers (REQ-PAP-153, DD-101). The engine is still a
/// leaf: it receives already-resolved roots and already-projected buffers, and
/// learns nothing about capabilities from being handed several instead of one.
#[derive(Debug, Clone)]
pub struct SearchSource<'a> {
    /// Empty for a single-source search, which then behaves exactly as it did
    /// before a search could span sources — same order, same paths, no
    /// `source_id` on any match. A non-empty id becomes the **leading
    /// component** of the walk order, so the total order the cursor is a
    /// position in simply grows one component and DET-PAP-133's exactly-once
    /// argument carries over unchanged.
    pub id: &'a str,
    pub content: SourceContent<'a>,
}

#[derive(Debug, Clone)]
pub enum SourceContent<'a> {
    /// A directory to walk, already resolved and contained by the caller.
    Directory(&'a Path),
    /// One file on disk, reported under `name`.
    File { name: &'a str, path: &'a Path },
    /// One text buffer already in memory — a document's projection — reported
    /// under `name`. Nothing is opened for it, so no containment question
    /// arises: the caller decided what these bytes are before handing them over.
    Text {
        name: &'a str,
        bytes: &'a [u8],
        modified: Option<SystemTime>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchMatch {
    /// Which source this match came from. Present only when the search covered
    /// more than one, so a single-source result keeps the shape it shipped with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_byte_offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_start: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_end: Option<usize>,
    #[serde(skip_serializing_if = "is_false")]
    pub line_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub matches: Vec<SearchMatch>,
    pub files_matched: usize,
    pub files_visited: usize,
    pub directories_visited: usize,
    pub bytes_inspected: u64,
    pub skipped: SkipCounts,
    pub stopped: Option<StopReason>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    NoCriteria,
    InvalidMode(String),
    PatternTooLong { limit: usize },
    PatternTooComplex { limit: usize },
    InvalidPattern(String),
    InvalidCursor,
    CursorMismatch,
    InvalidArgument(String),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCriteria => write!(
                f,
                "give at least one of query (searches file contents) or name_pattern (searches file paths)"
            ),
            Self::InvalidMode(mode) => write!(
                f,
                "unknown mode '{mode}'; use literal, case_insensitive, or regex"
            ),
            Self::PatternTooLong { limit } => {
                write!(f, "pattern is longer than the {limit}-byte limit")
            }
            Self::PatternTooComplex { limit } => write!(
                f,
                "pattern compiles to more than the {limit}-byte program limit; use a simpler pattern"
            ),
            Self::InvalidPattern(message) => write!(f, "pattern is not valid: {message}"),
            Self::InvalidCursor => write!(f, "cursor is not a cursor this search issued"),
            Self::CursorMismatch => write!(
                f,
                "cursor belongs to a different search; repeat the original search to start again"
            ),
            Self::InvalidArgument(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SearchError {}

/// A position in the walk's total order. `line` is the last line reported in
/// `path`, so resuming means "files after `path`, plus `path` after `line`".
/// Zero resumes the whole of `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cursor {
    path: Vec<Vec<u8>>,
    line: u64,
    fingerprint: [u8; 32],
}

impl Cursor {
    fn encode(&self) -> String {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let payload = serde_json::json!({
            "p": self.path.iter().map(|part| engine.encode(part)).collect::<Vec<_>>(),
            "l": self.line,
            "f": engine.encode(self.fingerprint),
        });
        engine.encode(payload.to_string())
    }

    fn decode(value: &str, expected: [u8; 32]) -> Result<Self, SearchError> {
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let raw = engine
            .decode(value)
            .map_err(|_| SearchError::InvalidCursor)?;
        let parsed: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|_| SearchError::InvalidCursor)?;
        let path = parsed
            .get("p")
            .and_then(|value| value.as_array())
            .ok_or(SearchError::InvalidCursor)?
            .iter()
            .map(|part| {
                part.as_str()
                    .and_then(|part| engine.decode(part).ok())
                    .ok_or(SearchError::InvalidCursor)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let line = parsed
            .get("l")
            .and_then(serde_json::Value::as_u64)
            .ok_or(SearchError::InvalidCursor)?;
        let fingerprint: [u8; 32] = parsed
            .get("f")
            .and_then(|value| value.as_str())
            .and_then(|value| engine.decode(value).ok())
            .and_then(|value| value.try_into().ok())
            .ok_or(SearchError::InvalidCursor)?;
        // A cursor that does not answer this question is refused rather than
        // silently answering a different one.
        if fingerprint != expected {
            return Err(SearchError::CursorMismatch);
        }
        Ok(Self {
            path,
            line,
            fingerprint,
        })
    }
}

/// Compare two relative paths the way the walk visits them: component by
/// component, each component as raw bytes. This is the total order the cursor
/// is a position in, which is what makes exactly-once delivery a property
/// rather than a hope (DET-PAP-133).
fn compare_paths(left: &[Vec<u8>], right: &[Vec<u8>]) -> Ordering {
    for (a, b) in left.iter().zip(right.iter()) {
        match a.cmp(b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    left.len().cmp(&right.len())
}

fn compile(pattern: &str, mode: MatchMode, limits: &SearchLimits) -> Result<Regex, SearchError> {
    if pattern.len() > limits.max_pattern_bytes {
        return Err(SearchError::PatternTooLong {
            limit: limits.max_pattern_bytes,
        });
    }
    let source = match mode {
        MatchMode::Literal | MatchMode::CaseInsensitive => regex::escape(pattern),
        MatchMode::Regex => pattern.to_string(),
    };
    RegexBuilder::new(&source)
        .case_insensitive(matches!(mode, MatchMode::CaseInsensitive))
        // Matching is linear in the haystack whatever the pattern, because the
        // engine never backtracks (DD-095). Compilation is the one hostile
        // cost left, and these bound it into an ordinary error.
        .size_limit(limits.max_pattern_program_bytes)
        .dfa_size_limit(limits.max_pattern_program_bytes)
        .build()
        .map_err(|error| match error {
            regex::Error::CompiledTooBig(limit) => SearchError::PatternTooComplex { limit },
            other => SearchError::InvalidPattern(single_line(&other.to_string())),
        })
}

fn single_line(message: &str) -> String {
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Search every `source` — roots the caller has already resolved and contained,
/// and buffers it has already projected.
///
/// Sources are visited in the byte order of their ids, which is what makes the
/// order across sources total and deterministic, and therefore what makes a
/// cursor a position in it (DD-101). One budget covers the whole run: ten
/// sources searched under ten independent budgets would be a tenfold ceiling
/// wearing the same name.
pub fn search(
    sources: &[SearchSource],
    request: &SearchRequest,
    limits: &SearchLimits,
) -> Result<SearchOutcome, SearchError> {
    if request.query.is_none() && request.name_pattern.is_none() {
        return Err(SearchError::NoCriteria);
    }
    if request.context_lines > limits.max_context_lines {
        return Err(SearchError::InvalidArgument(format!(
            "context_lines must be {} or fewer",
            limits.max_context_lines
        )));
    }
    if request.max_results == 0 {
        return Err(SearchError::InvalidArgument(
            "max_results must be at least 1".into(),
        ));
    }
    let content = request
        .query
        .as_deref()
        .map(|pattern| compile(pattern, request.mode, limits))
        .transpose()?;
    let name = request
        .name_pattern
        .as_deref()
        .map(|pattern| compile(pattern, request.mode, limits))
        .transpose()?;
    let cursor = request
        .cursor
        .as_deref()
        .map(|value| Cursor::decode(value, request.fingerprint()))
        .transpose()?;

    // A single-source search pushes no leading component, so its paths, its
    // order, and its cursor are byte-for-byte what they were before a search
    // could span sources.
    let prefix = usize::from(sources.iter().any(|source| !source.id.is_empty()));
    let mut walk = Walk {
        limits,
        request,
        root: std::path::PathBuf::new(),
        prefix,
        current_source: String::new(),
        content,
        name,
        cursor,
        started: Instant::now(),
        max_results: request.max_results.min(limits.max_matches),
        result_bytes: 0,
        resume: None,
        resume_positions: Vec::new(),
        stop: None,
        outcome: SearchOutcome {
            matches: Vec::new(),
            files_matched: 0,
            files_visited: 0,
            directories_visited: 0,
            bytes_inspected: 0,
            skipped: SkipCounts::default(),
            stopped: None,
            cursor: None,
        },
    };
    let mut ordered = sources.iter().collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.id.as_bytes().cmp(right.id.as_bytes()));
    for source in ordered {
        if walk.stop.is_some() {
            break;
        }
        walk.visit_source(source);
    }
    Ok(walk.finish(request))
}

struct Walk<'a> {
    limits: &'a SearchLimits,
    request: &'a SearchRequest,
    /// Canonical approved root of the source being visited. Nothing outside it
    /// is ever read. Empty while an in-memory source is being searched, which
    /// opens nothing and so asks no containment question.
    root: std::path::PathBuf,
    /// 1 when the source id leads every relative path, 0 when it does not.
    prefix: usize,
    current_source: String,
    content: Option<Regex>,
    name: Option<Regex>,
    cursor: Option<Cursor>,
    started: Instant,
    max_results: usize,
    result_bytes: usize,
    /// Where the next page begins, whenever a ceiling ends this one.
    resume: Option<(Vec<Vec<u8>>, u64)>,
    /// The walk position of each collected match, in step with
    /// `outcome.matches`. Kept rather than re-derived from the reported path,
    /// which no longer carries the source component — and which was always the
    /// more fragile of the two ways to know where a dropped match sat.
    resume_positions: Vec<(Vec<Vec<u8>>, u64)>,
    stop: Option<StopReason>,
    outcome: SearchOutcome,
}

impl Walk<'_> {
    fn finish(mut self, request: &SearchRequest) -> SearchOutcome {
        self.trim_to_result_bytes();
        self.outcome.files_matched = self
            .outcome
            .matches
            .iter()
            .map(|found| (found.source_id.as_deref(), found.path.as_str()))
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        self.outcome.stopped = self.stop;
        if self.stop.is_some() {
            if let Some((path, line)) = self.resume.clone() {
                self.outcome.cursor = Some(
                    Cursor {
                        path,
                        line,
                        fingerprint: request.fingerprint(),
                    }
                    .encode(),
                );
            }
        }
        self.outcome
    }

    /// The result cap is enforced twice: estimated while collecting, and
    /// measured here. The second pass is what makes it a guarantee.
    fn trim_to_result_bytes(&mut self) {
        while !self.outcome.matches.is_empty() {
            let size = serde_json::to_string(&self.outcome.matches)
                .map(|text| text.len())
                .unwrap_or(usize::MAX);
            if size <= self.limits.max_result_bytes {
                break;
            }
            self.outcome.matches.pop();
            let (path, line) = self.resume_positions.pop().expect("kept in step");
            self.stop = Some(StopReason::ResultBytes);
            self.resume = Some((path, line.saturating_sub(1)));
        }
    }

    /// Visit one source from its root, under the shared budget.
    fn visit_source(&mut self, source: &SearchSource) {
        let mut relative = Vec::new();
        if self.prefix == 1 {
            relative.push(source.id.as_bytes().to_vec());
            // A source lying entirely before the cursor costs no reads at all.
            if !self.descend_past_cursor(&relative) {
                return;
            }
        }
        self.current_source = source.id.to_string();
        match &source.content {
            SourceContent::Directory(directory) => {
                // The third containment layer, and the only one that survives a
                // race. The caller already resolved and contained this root, and
                // the walk already refuses to follow links — but between reading
                // a directory entry and opening what it names, another process
                // can replace a real directory with a link. Canonicalizing
                // against this root before each read is what makes "search
                // cannot leave the approved folder" a checked invariant rather
                // than an argument about the other two layers (REQ-PAP-152).
                let Ok(canonical) = directory.canonicalize() else {
                    // One unreadable source never ends the search of the others
                    // (REQ-PAP-153).
                    self.outcome.skipped.unreadable += 1;
                    return;
                };
                self.root = canonical;
                self.visit_directory(directory, &mut relative);
            }
            SourceContent::File { name, path } => {
                let Ok(canonical) = path.canonicalize() else {
                    self.outcome.skipped.unreadable += 1;
                    return;
                };
                self.root = canonical;
                relative.push(name.as_bytes().to_vec());
                self.visit_file(path, &relative);
            }
            SourceContent::Text {
                name,
                bytes,
                modified,
            } => {
                self.root = std::path::PathBuf::new();
                relative.push(name.as_bytes().to_vec());
                self.visit_text(bytes, *modified, &relative);
            }
        }
    }

    /// A source already in memory — a referenced document's projection. The
    /// shape is `visit_file`'s minus everything that touches the filesystem, so
    /// the ceilings, the cursor, and the criteria mean exactly the same thing
    /// here as they do over a folder.
    fn visit_text(&mut self, bytes: &[u8], modified: Option<SystemTime>, relative: &[Vec<u8>]) {
        if let Some(cursor) = &self.cursor {
            if compare_paths(relative, &cursor.path) == Ordering::Less {
                return;
            }
        }
        if self.outcome.files_visited >= self.limits.max_files {
            self.stop_at(StopReason::Files, relative, 0);
            return;
        }
        self.outcome.files_visited += 1;
        if self.out_of_time() {
            self.stop_at(StopReason::Elapsed, relative, 0);
            return;
        }
        if !self.criteria_match(bytes.len() as u64, modified) {
            return;
        }
        let Some(display) = self.display_path(relative) else {
            self.outcome.skipped.unnamable += 1;
            return;
        };
        if let Some(pattern) = &self.name {
            if !pattern.is_match(display.as_bytes()) {
                return;
            }
        }
        let Some(content) = self.content.as_ref() else {
            self.push_match(relative, name_only_match(display), 0);
            return;
        };
        if bytes.len() as u64 > self.limits.max_file_bytes {
            self.outcome.skipped.too_large += 1;
            return;
        }
        if self.outcome.bytes_inspected + bytes.len() as u64 > self.limits.max_bytes {
            self.stop_at(StopReason::Bytes, relative, 0);
            return;
        }
        if is_binary(bytes) {
            self.outcome.skipped.binary += 1;
            return;
        }
        self.outcome.bytes_inspected += bytes.len() as u64;
        self.search_content(bytes, &display, relative, content.clone());
    }

    /// The path reported to the model: the walk position without the leading
    /// source component, which travels in `source_id` instead so that a path
    /// stays something `file_read` accepts unchanged.
    fn display_path(&self, relative: &[Vec<u8>]) -> Option<String> {
        join_path(&relative[self.prefix.min(relative.len())..])
    }

    fn stop_at(&mut self, reason: StopReason, path: &[Vec<u8>], line: u64) {
        if self.stop.is_none() {
            self.stop = Some(reason);
            self.resume = Some((path.to_vec(), line));
        }
    }

    fn out_of_time(&self) -> bool {
        self.started.elapsed() >= self.limits.max_elapsed
    }

    /// Resolve what this path is *now* and refuse anything that does not land
    /// under the approved root. Checked immediately before each read, so a
    /// directory or file swapped for a link after its entry was read is
    /// refused rather than followed.
    fn contained(&self, path: &Path) -> bool {
        path.canonicalize()
            .is_ok_and(|canonical| canonical.starts_with(&self.root))
    }

    /// Descend only where the cursor's page can still lie. A subtree entirely
    /// before the cursor costs no reads at all.
    fn descend_past_cursor(&self, relative: &[Vec<u8>]) -> bool {
        let Some(cursor) = &self.cursor else {
            return true;
        };
        let depth = relative.len().min(cursor.path.len());
        compare_paths(relative, &cursor.path[..depth]) != Ordering::Less
    }

    fn visit_directory(&mut self, directory: &Path, relative: &mut Vec<Vec<u8>>) {
        if self.stop.is_some() {
            return;
        }
        if self.outcome.directories_visited >= self.limits.max_directories {
            self.stop_at(StopReason::Directories, relative, 0);
            return;
        }
        self.outcome.directories_visited += 1;
        if self.out_of_time() {
            self.stop_at(StopReason::Elapsed, relative, 0);
            return;
        }
        if !self.contained(directory) {
            self.outcome.skipped.unreadable += 1;
            return;
        }
        // A directory Papyrus cannot list is not a reason to abandon the ones
        // it can (REQ-PAP-152).
        let Ok(reader) = fs::read_dir(directory) else {
            self.outcome.skipped.unreadable += 1;
            return;
        };
        let mut entries = reader
            .filter_map(Result::ok)
            .map(|entry| (entry.file_name().into_encoded_bytes(), entry))
            .collect::<Vec<_>>();
        entries.sort_by(|(left, _), (right, _)| left.cmp(right));

        for (name, entry) in entries {
            if self.stop.is_some() {
                return;
            }
            let Ok(kind) = entry.file_type() else {
                self.outcome.skipped.unreadable += 1;
                continue;
            };
            relative.push(name);
            // DD-096: a link met on the way is skipped and counted, never
            // followed and never prompted for. It also means the walk cannot
            // cycle and cannot leave the root by construction.
            if kind.is_symlink() {
                self.outcome.skipped.symlink += 1;
            } else if kind.is_dir() {
                if self.descend_past_cursor(relative) {
                    let child = entry.path();
                    self.visit_directory(&child, relative);
                }
            } else if kind.is_file() {
                self.visit_file(&entry.path(), relative);
            }
            relative.pop();
        }
    }

    fn visit_file(&mut self, path: &Path, relative: &[Vec<u8>]) {
        if let Some(cursor) = &self.cursor {
            // Files before the cursor are never opened.
            if compare_paths(relative, &cursor.path) == Ordering::Less {
                return;
            }
        }
        if self.outcome.files_visited >= self.limits.max_files {
            self.stop_at(StopReason::Files, relative, 0);
            return;
        }
        self.outcome.files_visited += 1;
        if self.out_of_time() {
            self.stop_at(StopReason::Elapsed, relative, 0);
            return;
        }
        let Ok(metadata) = entry_metadata(path) else {
            self.outcome.skipped.unreadable += 1;
            return;
        };
        if !self.criteria_match(metadata.len(), metadata.modified().ok()) {
            return;
        }
        let Some(display) = self.display_path(relative) else {
            self.outcome.skipped.unnamable += 1;
            return;
        };
        if let Some(name) = &self.name {
            if !name.is_match(display.as_bytes()) {
                return;
            }
        }
        let Some(content) = self.content.as_ref() else {
            // Name and metadata criteria alone: the file is the answer, and
            // nothing is opened (REQ-PAP-152).
            self.push_match(relative, name_only_match(display), 0);
            return;
        };
        if metadata.len() > self.limits.max_file_bytes {
            self.outcome.skipped.too_large += 1;
            return;
        }
        if self.outcome.bytes_inspected + metadata.len() > self.limits.max_bytes {
            // Stop before the file rather than half-inspecting it, so the next
            // page starts here cleanly.
            self.stop_at(StopReason::Bytes, relative, 0);
            return;
        }
        // Checked here rather than at the top of the function: a name-only
        // search opens nothing, and a path reported from directory entries
        // alone can leak no content whatever it points at.
        if !self.contained(path) {
            self.outcome.skipped.unreadable += 1;
            return;
        }
        let Ok(bytes) = read_bounded(path, self.limits.max_file_bytes) else {
            self.outcome.skipped.unreadable += 1;
            return;
        };
        if is_binary(&bytes) {
            self.outcome.skipped.binary += 1;
            return;
        }
        self.outcome.bytes_inspected += bytes.len() as u64;
        self.search_content(&bytes, &display, relative, content.clone());
    }

    /// Size and time criteria, taken from whatever knows them — a directory
    /// entry's metadata, or a projection's length and its document's stored
    /// modification time — so the criteria mean the same thing everywhere.
    fn criteria_match(&self, size: u64, modified: Option<SystemTime>) -> bool {
        if self.request.min_size.is_some_and(|min| size < min) {
            return false;
        }
        if self.request.max_size.is_some_and(|max| size > max) {
            return false;
        }
        if self.request.modified_after.is_some() || self.request.modified_before.is_some() {
            let Some(modified) = modified else {
                return false;
            };
            if self
                .request
                .modified_after
                .is_some_and(|after| modified < after)
            {
                return false;
            }
            if self
                .request
                .modified_before
                .is_some_and(|before| modified > before)
            {
                return false;
            }
        }
        true
    }

    fn search_content(
        &mut self,
        bytes: &[u8],
        display: &str,
        relative: &[Vec<u8>],
        pattern: Regex,
    ) {
        let lines = split_lines(bytes);
        let resume_line = self
            .cursor
            .as_ref()
            .filter(|cursor| compare_paths(relative, &cursor.path) == Ordering::Equal)
            .map(|cursor| cursor.line)
            .unwrap_or(0);
        let context = self.request.context_lines;
        for (index, (offset, line)) in lines.iter().enumerate() {
            let number = index as u64 + 1;
            if number <= resume_line {
                continue;
            }
            if number.is_multiple_of(ELAPSED_CHECK_LINES) && self.out_of_time() {
                self.stop_at(StopReason::Elapsed, relative, number.saturating_sub(1));
                return;
            }
            let Some(found) = pattern.find(line) else {
                continue;
            };
            let (text, truncated) = truncate_line(line, self.limits.max_line_bytes);
            let before = lines[index.saturating_sub(context)..index]
                .iter()
                .map(|(_, line)| truncate_line(line, self.limits.max_line_bytes).0)
                .collect::<Vec<_>>();
            let after = lines[(index + 1).min(lines.len())..(index + 1 + context).min(lines.len())]
                .iter()
                .map(|(_, line)| truncate_line(line, self.limits.max_line_bytes).0)
                .collect::<Vec<_>>();
            let found_match = SearchMatch {
                source_id: None,
                path: display.to_string(),
                line: Some(number),
                byte_offset: Some(*offset as u64 + found.start() as u64),
                line_byte_offset: Some(*offset as u64),
                text: Some(text),
                match_start: Some(found.start()),
                match_end: Some(found.end()),
                line_truncated: truncated,
                before,
                after,
            };
            if !self.push_match(relative, found_match, number) {
                return;
            }
        }
    }

    /// Returns false when this match ended the search.
    fn push_match(&mut self, relative: &[Vec<u8>], mut found: SearchMatch, line: u64) -> bool {
        if self.prefix == 1 {
            found.source_id = Some(self.current_source.clone());
        }
        let cost = MATCH_OVERHEAD_BYTES
            + found.path.len()
            + found.source_id.as_ref().map_or(0, String::len)
            + found.text.as_ref().map_or(0, String::len)
            + found.before.iter().map(String::len).sum::<usize>()
            + found.after.iter().map(String::len).sum::<usize>();
        if self.result_bytes + cost > self.limits.max_result_bytes
            && !self.outcome.matches.is_empty()
        {
            self.stop_at(StopReason::ResultBytes, relative, line.saturating_sub(1));
            return false;
        }
        self.result_bytes += cost;
        self.outcome.matches.push(found);
        self.resume_positions.push((relative.to_vec(), line));
        self.resume = Some((relative.to_vec(), line));
        if self.outcome.matches.len() >= self.max_results {
            self.stop = Some(StopReason::Matches);
            return false;
        }
        true
    }
}

/// A match found without opening anything: the file itself is the answer.
fn name_only_match(display: String) -> SearchMatch {
    SearchMatch {
        source_id: None,
        path: display,
        line: None,
        byte_offset: None,
        line_byte_offset: None,
        text: None,
        match_start: None,
        match_end: None,
        line_truncated: false,
        before: Vec::new(),
        after: Vec::new(),
    }
}

fn entry_metadata(path: &Path) -> std::io::Result<fs::Metadata> {
    fs::symlink_metadata(path)
}

fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Binary sniff over the leading 8 KiB window: detects NUL bytes, `%PDF-`, and
/// raster image headers so pictures and uncompressed PDFs are skipped unread.
fn is_binary(bytes: &[u8]) -> bool {
    crate::sources::managed_files::is_binary_sniff(
        true,
        &bytes[..bytes.len().min(BINARY_SNIFF_BYTES)],
    )
}

/// Byte offset and content of every line, `\n`-separated with a trailing `\r`
/// removed. Offsets are into the original buffer, so they stay usable as
/// `file_read` byte offsets.
fn split_lines(bytes: &[u8]) -> Vec<(usize, &[u8])> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            let mut end = index;
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push((start, &bytes[start..end]));
            start = index + 1;
        }
    }
    if start < bytes.len() {
        lines.push((start, &bytes[start..]));
    }
    lines
}

/// Truncate at a UTF-8 boundary so a cut line is still text.
fn truncate_line(line: &[u8], limit: usize) -> (String, bool) {
    if line.len() <= limit {
        return (String::from_utf8_lossy(line).into_owned(), false);
    }
    let mut end = limit;
    while end > 0 && (line[end] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    (String::from_utf8_lossy(&line[..end]).into_owned(), true)
}

fn join_path(relative: &[Vec<u8>]) -> Option<String> {
    let mut parts = Vec::with_capacity(relative.len());
    for part in relative {
        parts.push(std::str::from_utf8(part).ok()?);
    }
    Some(parts.join("/"))
}

/// The tool result the model receives. Kept here beside the outcome so the
/// shape and its size cap stay in one place (DET-PAP-133).
pub fn result_json(
    source_id: Option<&str>,
    path: &str,
    request: &SearchRequest,
    outcome: &SearchOutcome,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "path": path,
        "mode": request.mode.label(),
        "matches": outcome.matches,
        "files_matched": outcome.files_matched,
        "files_visited": outcome.files_visited,
        "bytes_inspected": outcome.bytes_inspected,
        "complete": outcome.stopped.is_none(),
    });
    let map = body.as_object_mut().expect("object literal");
    // Omitted rather than null when the search covered every source: each match
    // then names the source it came from, and no single id describes the call.
    if let Some(source_id) = source_id {
        map.insert("source_id".into(), source_id.into());
    }
    if outcome.skipped.any() {
        map.insert(
            "skipped".into(),
            serde_json::to_value(outcome.skipped).expect("counts serialize"),
        );
    }
    if let Some(reason) = outcome.stopped {
        map.insert("stopped".into(), reason.label().into());
    }
    if let Some(cursor) = &outcome.cursor {
        map.insert("cursor".into(), cursor.clone().into());
    }
    let mut notes = Vec::new();
    if outcome.cursor.is_some() {
        notes.push(
            "More may remain: call search_files again with this cursor and the same arguments."
                .to_string(),
        );
    }
    if outcome.skipped.symlink > 0 {
        notes.push(
            "Symbolic links were not entered. Name one as path to search it; the user is asked before it is followed."
                .to_string(),
        );
    }
    if outcome.skipped.binary > 0 || outcome.skipped.too_large > 0 {
        notes.push(
            "Files that are not text (such as PDFs or images), or larger than the inspection limit, were passed over unread; use upload_file to inspect PDFs or images.".to_string(),
        );
    }
    if !notes.is_empty() {
        map.insert("note".into(), notes.join(" ").into());
    }
    body
}

/// What a search of a folder would have to walk (DD-131). Papyrus does not
/// decide which of an author's directories are worth entering — it measures
/// what the folder costs and lets them decide, before they approve it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct FolderMeasurement {
    /// Files a search would consider. A **floor**, not a total, once
    /// `exceeds_search` is true: counting stops at the ceiling.
    pub files: usize,
    pub directories: usize,
    /// Whether a single search can cover this folder at all.
    pub exceeds_search: bool,
}

/// Count what `root` holds, stopping the moment a search ceiling is passed.
///
/// The early stop is what makes this affordable to run while a person waits:
/// the walk costs at most what one search's traversal costs, however enormous
/// the folder actually is. Symbolic links are not followed, exactly as in
/// `search`, so this cannot cycle and cannot count anything outside the tree —
/// and the number it reports is therefore the number a search would meet.
pub fn measure_folder(root: &Path, limits: &SearchLimits) -> FolderMeasurement {
    let mut measured = FolderMeasurement::default();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if measured.files > limits.max_files || measured.directories > limits.max_directories {
            measured.exceeds_search = true;
            return measured;
        }
        measured.directories += 1;
        // An unreadable directory is not a reason to abandon the rest, and its
        // contents are unknown rather than zero — the same judgment the walk
        // itself makes.
        let Ok(reader) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in reader.filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                measured.files += 1;
                if measured.files > limits.max_files {
                    measured.exceeds_search = true;
                    return measured;
                }
            }
        }
    }
    measured
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "quarterly budget";

    fn limits() -> SearchLimits {
        SearchLimits::shipped()
    }

    fn ask(query: Option<&str>, mode: MatchMode) -> SearchRequest {
        SearchRequest {
            relative: String::new(),
            query: query.map(str::to_string),
            name_pattern: None,
            mode,
            context_lines: 1,
            max_results: 50,
            modified_after: None,
            modified_before: None,
            min_size: None,
            max_size: None,
            cursor: None,
            scope: "doc\u{0}src".into(),
        }
    }

    /// A tree with one of everything the walk has to judge.
    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        crate::library_fs::write(
            root.join("notes.md"),
            format!("first line\nthe {SENTINEL} is late\nthird line\n"),
        )
        .unwrap();
        crate::library_fs::create_dir(root.join("deep")).unwrap();
        crate::library_fs::write(
            root.join("deep/plan.txt"),
            format!("alpha\nbeta\n{SENTINEL} again\n"),
        )
        .unwrap();
        crate::library_fs::write(root.join("photo.png"), [0x89, b'P', 0, b'N', b'G', 0, 1, 2])
            .unwrap();
        crate::library_fs::write(root.join("latin1.txt"), b"caf\xe9 budget notes\n").unwrap();
        dir
    }

    /// The single-source form. Shadows the module's `search` deliberately: a
    /// search over one folder must keep behaving exactly as it did before a
    /// search could span sources, and the cheapest way to keep proving that is
    /// to leave every case that was written against it untouched.
    fn search(
        root: &Path,
        request: &SearchRequest,
        limits: &SearchLimits,
    ) -> Result<SearchOutcome, SearchError> {
        super::search(
            &[SearchSource {
                id: "",
                content: SourceContent::Directory(root),
            }],
            request,
            limits,
        )
    }

    fn paths(outcome: &SearchOutcome) -> Vec<String> {
        outcome
            .matches
            .iter()
            .map(|found| format!("{}:{}", found.path, found.line.unwrap_or(0)))
            .collect()
    }

    /// TEST-EVIDENCE: UT-PAP-207
    /// UT-PAP-207: a tree with 43 files across four directories, two of them
    /// the kind a walk used to be told to avoid. Nothing avoids them now — the
    /// point is that the whole of it is counted and reported.
    fn big_tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        crate::library_fs::write(root.join("notes.md"), format!("the {SENTINEL} is here\n"))
            .unwrap();
        crate::library_fs::create_dir(root.join("plain")).unwrap();
        crate::library_fs::write(root.join("plain/more.md"), format!("{SENTINEL} again\n"))
            .unwrap();
        crate::library_fs::create_dir(root.join("node_modules")).unwrap();
        for index in 0..40 {
            crate::library_fs::write(
                root.join(format!("node_modules/dep{index}.js")),
                format!("{SENTINEL} vendored\n"),
            )
            .unwrap();
        }
        crate::library_fs::create_dir(root.join(".cache")).unwrap();
        crate::library_fs::write(
            root.join(".cache/state.txt"),
            format!("{SENTINEL} cached\n"),
        )
        .unwrap();
        dir
    }

    /// UT-PAP-207 (DD-131): the measurement that replaces judging directories.
    /// Papyrus never decides that `node_modules` or `.cache` do not matter — it
    /// counts what a search would meet and says whether it can cover it.
    #[test]
    fn a_folder_is_measured_against_what_a_search_could_cover() {
        let dir = big_tree();
        let roomy = measure_folder(dir.path(), &limits());
        assert_eq!(roomy.files, 43, "every file is counted, none is judged");
        assert_eq!(roomy.directories, 4, "root plus its three subdirectories");
        assert!(
            !roomy.exceeds_search,
            "43 files sit far below the shipped ceiling"
        );

        // The case the warning exists for. Counting stops at the ceiling, so
        // this stays affordable however enormous the folder actually is: the
        // reported count is a floor, and the walk is bounded by the same number
        // a search is.
        let mut tight = limits();
        tight.max_files = 10;
        let crowded = measure_folder(dir.path(), &tight);
        assert!(crowded.exceeds_search, "a search could not cover this");
        assert!(
            crowded.files <= tight.max_files + 1,
            "counting stopped at the ceiling rather than walking the whole tree, got {}",
            crowded.files
        );

        // A directory ceiling ends it too — a folder can be too deep as well as
        // too full, and either is a folder a search cannot answer about.
        let mut shallow = limits();
        shallow.max_directories = 1;
        assert!(measure_folder(dir.path(), &shallow).exceeds_search);

        // An empty folder is measurable, not an error.
        let empty = tempfile::tempdir().unwrap();
        let nothing = measure_folder(empty.path(), &limits());
        assert_eq!(nothing.files, 0);
        assert!(!nothing.exceeds_search);
    }

    /// UT-PAP-207 (DD-131): the measurement walks exactly what a search walks —
    /// otherwise the warning would describe a different folder from the one the
    /// author is about to attach.
    #[test]
    #[cfg(unix)]
    fn measuring_never_follows_a_link_or_leaves_the_folder() {
        let outside = tempfile::tempdir().unwrap();
        for index in 0..50 {
            crate::library_fs::write(outside.path().join(format!("f{index}.txt")), "elsewhere")
                .unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(dir.path().join("inside.txt"), "here").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        // A link back to the root: a measurement that followed links would not
        // terminate, exactly as a walk would not.
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();

        let measured = measure_folder(dir.path(), &limits());
        assert_eq!(
            measured.files, 1,
            "only what is really inside the folder is counted"
        );
        assert_eq!(measured.directories, 1);
        assert!(!measured.exceeds_search);
    }

    /// UT-PAP-207 (REQ-PAP-152): the two counts that separate "looked and found
    /// nothing" from "never looked" — the pair the reported row could not tell
    /// apart, because it showed only the second.
    #[test]
    fn a_search_that_matches_nothing_still_says_how_much_it_checked() {
        let dir = big_tree();
        let empty = search(
            dir.path(),
            &ask(Some("nothing occurs here"), MatchMode::Literal),
            &limits(),
        )
        .unwrap();
        assert_eq!(empty.files_matched, 0, "nothing matched");
        assert_eq!(
            empty.files_visited, 43,
            "but every file was examined, which is what makes the emptiness honest"
        );
        assert!(empty.stopped.is_none());

        let mut names = ask(None, MatchMode::Literal);
        names.name_pattern = Some("notes".into());
        let by_name = search(dir.path(), &names, &limits()).unwrap();
        assert!(by_name.files_visited > 0, "candidates were considered");
        assert_eq!(by_name.bytes_inspected, 0, "and none of them was opened");
    }

    #[test]
    fn literal_case_insensitive_and_regex_locate_the_same_lines() {
        let dir = tree();
        let found = search(
            dir.path(),
            &ask(Some(SENTINEL), MatchMode::Literal),
            &limits(),
        )
        .expect("search runs");
        assert_eq!(
            paths(&found),
            vec!["deep/plan.txt:3", "notes.md:2"],
            "walk order is component-wise, and both files match"
        );
        let first = &found.matches[1];
        assert_eq!(first.text.as_deref(), Some("the quarterly budget is late"));
        assert_eq!(first.match_start, Some(4), "byte offset within the line");
        assert_eq!(
            first.line_byte_offset,
            Some(11),
            "offset of the line itself"
        );
        assert_eq!(
            first.byte_offset,
            Some(15),
            "offset of the match in the file"
        );
        assert_eq!(first.before, vec!["first line"], "one line of context");
        assert_eq!(first.after, vec!["third line"]);

        let shouted = SENTINEL.to_uppercase();
        assert!(
            search(
                dir.path(),
                &ask(Some(&shouted), MatchMode::Literal),
                &limits()
            )
            .unwrap()
            .matches
            .is_empty(),
            "literal is exact"
        );
        assert_eq!(
            search(
                dir.path(),
                &ask(Some(&shouted), MatchMode::CaseInsensitive),
                &limits()
            )
            .unwrap()
            .matches
            .len(),
            2,
            "case-insensitive finds both"
        );
        assert_eq!(
            search(
                dir.path(),
                &ask(Some(r"quarterly\s+budget"), MatchMode::Regex),
                &limits()
            )
            .unwrap()
            .matches
            .len(),
            2,
            "regex finds both"
        );
    }

    #[test]
    fn literal_mode_never_interprets_metacharacters() {
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(dir.path().join("f.txt"), "abc\na.c\n").unwrap();
        let literal = search(dir.path(), &ask(Some("a.c"), MatchMode::Literal), &limits()).unwrap();
        assert_eq!(
            paths(&literal),
            vec!["f.txt:2"],
            "the dot is a dot, not any character"
        );
        let expression =
            search(dir.path(), &ask(Some("a.c"), MatchMode::Regex), &limits()).unwrap();
        assert_eq!(expression.matches.len(), 2, "as a regex it matches both");
    }

    #[test]
    fn case_folding_is_unicode_not_ascii() {
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(dir.path().join("f.txt"), "GRÜNE ÄPFEL\n").unwrap();
        let found = search(
            dir.path(),
            &ask(Some("grüne äpfel"), MatchMode::CaseInsensitive),
            &limits(),
        )
        .unwrap();
        assert_eq!(found.matches.len(), 1, "non-ASCII case folds too");
    }

    #[test]
    fn a_hostile_pattern_finishes_instead_of_hanging() {
        // The input that makes a backtracking engine take exponential time.
        // Here it is linear, which is the whole reason DD-095 chose this engine
        // rather than defending against the pattern.
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(dir.path().join("f.txt"), format!("{}!\n", "a".repeat(4096)))
            .unwrap();
        let started = Instant::now();
        let found = search(
            dir.path(),
            &ask(Some("(a+)+$"), MatchMode::Regex),
            &limits(),
        )
        .expect("compiles and runs");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "took {:?}",
            started.elapsed()
        );
        assert!(found.matches.is_empty(), "no line ends in a run of a");
    }

    #[test]
    fn an_oversized_pattern_is_refused_before_anything_is_opened() {
        let dir = tree();
        let mut limits = limits();
        limits.max_pattern_bytes = 8;
        assert_eq!(
            search(
                dir.path(),
                &ask(Some("far too long"), MatchMode::Literal),
                &limits
            )
            .unwrap_err(),
            SearchError::PatternTooLong { limit: 8 }
        );
        let mut limits = limits.clone();
        limits.max_pattern_bytes = 1024;
        limits.max_pattern_program_bytes = 64;
        let error = search(
            dir.path(),
            &ask(Some(r"\p{Greek}+\p{Cyrillic}+\p{Han}+"), MatchMode::Regex),
            &limits,
        )
        .expect_err("compiled program exceeds the ceiling");
        assert!(
            matches!(error, SearchError::PatternTooComplex { .. }),
            "named the ceiling rather than reporting no matches: {error}"
        );
    }

    #[test]
    fn names_and_metadata_answer_without_opening_a_file() {
        // CONFORMANCE: REQ-PAP-152 / UT-PAP-207
        // COUNTEREXAMPLE: filename matches are returned while files_matched remains zero.
        let dir = tree();
        let mut request = ask(None, MatchMode::Literal);
        request.name_pattern = Some(r"\.txt$".into());
        request.mode = MatchMode::Regex;
        let found = search(dir.path(), &request, &limits()).unwrap();
        assert_eq!(
            paths(&found),
            vec!["deep/plan.txt:0", "latin1.txt:0"],
            "both returned paths are filename matches"
        );
        assert_eq!(
            found.files_matched, 2,
            "every returned filename match contributes one matching file"
        );
        assert_eq!(found.matches[0].line, None, "a name match has no line");
        assert_eq!(
            found.bytes_inspected, 0,
            "a name-only search opens nothing at all"
        );

        let memory = b"projected document text";
        let projected = super::search(
            &[SearchSource {
                id: "",
                content: SourceContent::Text {
                    name: "Marketing Plan",
                    bytes: memory,
                    modified: None,
                },
            }],
            &SearchRequest {
                name_pattern: Some("Marketing".into()),
                mode: MatchMode::Literal,
                ..ask(None, MatchMode::Literal)
            },
            &limits(),
        )
        .unwrap();
        assert_eq!(projected.matches.len(), 1, "the projected path matched");
        assert_eq!(
            projected.files_matched, 1,
            "an in-memory filename match contributes one matching file"
        );
        assert_eq!(
            projected.bytes_inspected, 0,
            "the projected content was not searched"
        );

        let mut sized = ask(None, MatchMode::Literal);
        sized.name_pattern = Some(r"\.txt$".into());
        sized.mode = MatchMode::Regex;
        sized.min_size = Some(1_000_000);
        assert!(
            search(dir.path(), &sized, &limits())
                .unwrap()
                .matches
                .is_empty(),
            "criteria are conjunctive"
        );

        assert_eq!(
            search(dir.path(), &ask(None, MatchMode::Literal), &limits()).unwrap_err(),
            SearchError::NoCriteria,
            "neither criterion is an error naming both"
        );
    }

    #[test]
    fn unsearchable_files_are_counted_and_their_neighbours_still_answer() {
        let dir = tree();
        let mut limits = limits();
        limits.max_file_bytes = 24;
        let found = search(
            dir.path(),
            &ask(Some("budget"), MatchMode::Literal),
            &limits,
        )
        .unwrap();
        assert_eq!(found.skipped.binary, 1, "the PNG is not searched");
        assert!(
            found.skipped.too_large >= 1,
            "the long files are passed over"
        );
        assert!(
            found.matches.iter().any(|m| m.path == "latin1.txt"),
            "a Latin-1 file is ordinary text and is searched: {:?}",
            paths(&found)
        );
    }

    #[test]
    fn ut_pap_163_uncompressed_pdf_is_skipped_as_binary_with_upload_guidance() {
        // CONFORMANCE: REQ-PAP-152 / UT-PAP-163
        // COUNTEREXAMPLE: an uncompressed %PDF- file returns PDF syntax matches
        // or the skipped-binary note fails to mention upload_file.
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(
            dir.path().join("report.pdf"),
            "%PDF-1.4\n1 0 obj << /Type /Catalog /Note (budget) >> endobj\n%%EOF\n",
        )
        .unwrap();
        crate::library_fs::write(dir.path().join("notes.txt"), "quarterly budget summary\n")
            .unwrap();
        let request = ask(Some("budget"), MatchMode::Literal);
        let found = search(dir.path(), &request, &limits()).unwrap();
        assert_eq!(found.skipped.binary, 1, "the PDF is skipped unread");
        assert_eq!(paths(&found), vec!["notes.txt:1"]);
        let body = result_json(Some("src-1"), "", &request, &found);
        let note = body["note"].as_str().unwrap_or("");
        assert!(
            note.contains("upload_file"),
            "skipped binary note must direct to upload_file: {note}"
        );
    }

    #[test]
    fn a_long_line_comes_back_cut_and_flagged_rather_than_dropped() {
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(
            dir.path().join("wide.txt"),
            format!("budget {}\n", "x".repeat(4096)),
        )
        .unwrap();
        let mut limits = limits();
        limits.max_line_bytes = 32;
        let found = search(
            dir.path(),
            &ask(Some("budget"), MatchMode::Literal),
            &limits,
        )
        .unwrap();
        assert_eq!(found.matches.len(), 1, "the match is reported, not omitted");
        assert!(found.matches[0].line_truncated, "and marked as cut");
        assert!(found.matches[0].text.as_ref().unwrap().len() <= 32);
    }

    #[test]
    fn every_ceiling_ends_the_search_and_says_which_one() {
        let dir = tree();
        for (name, adjust) in [
            (
                "matches",
                (|l: &mut SearchLimits| l.max_matches = 1) as fn(&mut SearchLimits),
            ),
            ("files", |l: &mut SearchLimits| l.max_files = 1),
            ("directories", |l: &mut SearchLimits| l.max_directories = 1),
            ("bytes", |l: &mut SearchLimits| l.max_bytes = 1),
            ("result", |l: &mut SearchLimits| l.max_result_bytes = 1),
        ] {
            let mut limits = limits();
            adjust(&mut limits);
            let found = search(
                dir.path(),
                &ask(Some("budget"), MatchMode::Literal),
                &limits,
            )
            .unwrap();
            assert!(found.stopped.is_some(), "{name} ceiling must stop the walk");
            assert!(
                found.cursor.is_some(),
                "{name}: an incomplete answer must be continuable"
            );
            let size = serde_json::to_string(&found.matches).unwrap().len();
            assert!(
                size <= limits.max_result_bytes || found.matches.is_empty(),
                "{name}: the result cap is a guarantee, got {size}"
            );
        }
    }

    #[test]
    fn paging_delivers_every_match_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..6 {
            crate::library_fs::write(
                dir.path().join(format!("file{index}.txt")),
                "budget one\nfiller\nbudget two\nbudget three\n",
            )
            .unwrap();
        }
        let whole = search(
            dir.path(),
            &ask(Some("budget"), MatchMode::Literal),
            &limits(),
        )
        .unwrap();
        assert_eq!(whole.matches.len(), 18, "six files, three matches each");
        assert!(whole.stopped.is_none(), "one call was enough");

        let mut paged = Vec::new();
        let mut cursor = None;
        for _ in 0..40 {
            let mut request = ask(Some("budget"), MatchMode::Literal);
            request.max_results = 2;
            request.cursor = cursor.clone();
            let page = search(dir.path(), &request, &limits()).unwrap();
            paged.extend(paths(&page));
            match page.cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(
            paged,
            paths(&whole),
            "the pages concatenate to the single-shot answer: none lost, none repeated"
        );
    }

    #[test]
    fn a_cursor_answers_only_the_question_that_made_it() {
        let dir = tree();
        let mut request = ask(Some("budget"), MatchMode::Literal);
        request.max_results = 1;
        let first = search(dir.path(), &request, &limits()).unwrap();
        let cursor = first.cursor.expect("truncated, so continuable");

        let mut changed = ask(Some("something else"), MatchMode::Literal);
        changed.cursor = Some(cursor.clone());
        assert_eq!(
            search(dir.path(), &changed, &limits()).unwrap_err(),
            SearchError::CursorMismatch,
            "a different query must not silently reuse the position"
        );
        let mut elsewhere = ask(Some("budget"), MatchMode::Literal);
        elsewhere.scope = "other-doc\u{0}other-source".into();
        elsewhere.cursor = Some(cursor.clone());
        assert_eq!(
            search(dir.path(), &elsewhere, &limits()).unwrap_err(),
            SearchError::CursorMismatch,
            "a cursor cannot be replayed into another chat or folder"
        );
        let mut nonsense = ask(Some("budget"), MatchMode::Literal);
        nonsense.cursor = Some("not-a-cursor".into());
        assert_eq!(
            search(dir.path(), &nonsense, &limits()).unwrap_err(),
            SearchError::InvalidCursor
        );
    }

    #[test]
    #[cfg(unix)]
    fn the_walk_never_leaves_the_approved_root() {
        let outside = tempfile::tempdir().unwrap();
        crate::library_fs::write(
            outside.path().join("secret.txt"),
            "budget of the neighbours\n",
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        crate::library_fs::write(dir.path().join("inside.txt"), "budget of ours\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("escape.txt"),
        )
        .unwrap();
        // A link back to the root: a walk that followed links would not stop.
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();

        let found = search(
            dir.path(),
            &ask(Some("budget"), MatchMode::Literal),
            &limits(),
        )
        .unwrap();
        assert_eq!(
            paths(&found),
            vec!["inside.txt:1"],
            "only what is really inside the root"
        );
        assert_eq!(
            found.skipped.symlink, 3,
            "and every link is counted, not hidden"
        );
        assert!(
            !found
                .matches
                .iter()
                .any(|m| m.text.as_deref().unwrap_or("").contains("neighbours")),
            "nothing outside the root reaches the result"
        );
    }

    /// UT-PAP-163: `shipped()` exists so fixtures need not restate eleven
    /// ceilings, and it is a liability the moment it disagrees with what
    /// Papyrus actually ships. Resolved from the working directory, never
    /// through a compile-time path (DD-094).
    #[test]
    fn shipped_limits_match_config() {
        let yaml = crate::library_fs::read_to_string("papyrus.yaml")
            .expect("papyrus.yaml at the package root");
        let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml).expect("papyrus.yaml parses");
        let search = parsed
            .get("sources")
            .and_then(|value| value.get("search"))
            .expect("papyrus.yaml declares sources.search");
        let number = |key: &str| {
            search
                .get(key)
                .and_then(serde_yaml::Value::as_u64)
                .unwrap_or_else(|| panic!("sources.search.{key} is a number"))
        };
        let shipped = SearchLimits::shipped();
        assert_eq!(number("max_directories"), shipped.max_directories as u64);
        assert_eq!(number("max_files"), shipped.max_files as u64);
        assert_eq!(number("max_bytes"), shipped.max_bytes);
        assert_eq!(number("max_file_bytes"), shipped.max_file_bytes);
        assert_eq!(number("max_matches"), shipped.max_matches as u64);
        assert_eq!(
            number("max_elapsed_ms"),
            shipped.max_elapsed.as_millis() as u64
        );
        assert_eq!(number("max_result_bytes"), shipped.max_result_bytes as u64);
        assert_eq!(number("max_line_bytes"), shipped.max_line_bytes as u64);
        assert_eq!(
            number("max_context_lines"),
            shipped.max_context_lines as u64
        );
        assert_eq!(
            number("max_pattern_bytes"),
            shipped.max_pattern_bytes as u64
        );
        assert_eq!(
            number("max_pattern_program_bytes"),
            shipped.max_pattern_program_bytes as u64
        );
    }

    /// UT-PAP-163 / REQ-PAP-152: Papyrus does the searching. The acceptance
    /// criterion is that behaviour is identical on a machine with no `grep` or
    /// `ripgrep`, and the way to guarantee that — rather than observe it once —
    /// is that no code on this path can start a program at all. Tokens are
    /// assembled at run time so this guard cannot match itself, and the
    /// repository-wide half fails if a search path ever gains one indirectly.
    #[test]
    /// CONFORMANCE: REQ-PAP-152 / UT-PAP-320
    /// COUNTEREXAMPLE: a new process spawn appears in src/ without joining this
    /// list, or search itself starts a program.
    fn ut_pap_320_closed_spawn_inventory_includes_test_keychain() {
        let tokens = [
            format!("std::{}", "process"),
            format!("Comm{}", "and::new"),
            format!("sp{}", "awn("),
        ];
        let engine =
            crate::library_fs::read_to_string("src/local_search.rs").expect("the engine source");
        for token in &tokens {
            assert!(
                !engine.contains(token.as_str()),
                "the search engine must not be able to start a program, found {token}"
            );
        }
        // Every file in the server that can start a program, so that a new one
        // on any path — including this one — has to be looked at deliberately.
        fn collect(directory: &Path, found: &mut Vec<String>, needle: &str) {
            for entry in crate::library_fs::read_dir(directory).expect("readable source directory")
            {
                let path = entry.expect("directory entry").path();
                if path.is_dir() {
                    collect(&path, found, needle);
                } else if path.extension().is_some_and(|ext| ext == "rs")
                    && crate::library_fs::read_to_string(&path)
                        .expect("readable source file")
                        .contains(needle)
                {
                    found.push(path.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut owners = Vec::new();
        collect(Path::new("src"), &mut owners, &tokens[1]);
        owners.sort();
        // CONFORMANCE: REQ-PAP-152 / UT-PAP-320
        // CONFORMANCE: REQ-PAP-298 / UT-PAP-320
        // COUNTEREXAMPLE: exempting a directory hides an unreviewed launcher;
        // only these specific non-search owners and the isolated benchmark belong.
        assert_eq!(
            owners,
            vec![
                "src/app/bootstrap.rs",
                // CONFORMANCE: REQ-PAP-152 / UT-PAP-320
                // COUNTEREXAMPLE: the exact-test bootstrap child is omitted,
                // or a broad exemption silently admits another launcher.
                "src/app/tests.rs",
                // CONFORMANCE: REQ-PAP-431 / UT-PAP-320
                // COUNTEREXAMPLE: the by-hand measurement IT-PAP-377, which asks
                // the system for the processor's name, evades the inventory.
                "src/authoring/script_measurement_tests.rs", // test-only: names the computer measured
                "src/authoring/tests.rs",
                "src/bin/document-search-storage-spike.rs",
                // CONFORMANCE: REQ-PAP-440 / UT-PAP-320
                // COUNTEREXAMPLE: the local illustration helper is omitted, or an
                // unreviewed launcher enters src/ without review.
                "src/illustrations/local.rs",
                // CONFORMANCE: REQ-PAP-152 / UT-PAP-320
                // COUNTEREXAMPLE: an omitted renderer or broad exemption loses
                // the exact reviewed non-search process inventory.
                "src/library_thumbnails/renderer.rs",
                // CONFORMANCE: REQ-PAP-446 / UT-PAP-320
                // COUNTEREXAMPLE: the Vault browser-handoff launcher is omitted, or an
                // unreviewed launcher enters src/ without review.
                "src/library_vault/pairing.rs",
                "src/llm/local/llama/server.rs",
                "src/llm/local/mistralrs.rs",
                // CONFORMANCE: REQ-PAP-152 / UT-PAP-320
                // COUNTEREXAMPLE: omitting the exact test-only private stderr
                // owner rejects its reviewed subprocess; exempting it hides others.
                "src/llm/providers/ollama.rs", // UT-PAP-012 diagnostics child only
                "src/llm/speech/worker.rs",
                "src/llm/speech/worker_tests.rs",
                "src/macos_keychain.rs",
                "src/native_paths.rs",
                "src/native_paths/chooser.rs",
                // CONFORMANCE: REQ-PAP-474 / UT-PAP-320
                // COUNTEREXAMPLE: the shared OAuth browser launcher is omitted, or an
                // unreviewed launcher enters src/ without review.
                "src/oauth_core.rs",
                "src/pdf_renderer.rs",
                "src/plugins/mcp/confinement.rs", // actual child boundary regression
                "src/plugins/mcp/connection.rs",
                // CONFORMANCE: REQ-PAP-152 / UT-PAP-320
                // COUNTEREXAMPLE: the explicit OAuth browser owner evades the
                // closed inventory, or a broader directory exemption hides spawns.
                "src/plugins/mcp/oauth.rs",
                "src/protected_library.rs",
                // CONFORMANCE: REQ-PAP-290 / UT-PAP-792
                // COUNTEREXAMPLE: startup discovery asks the signed storage
                // coordinator for iCloud status outside the reviewed inventory.
                "src/protected_library/discovery.rs", // storage coordinator status/download
                // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
                // COUNTEREXAMPLE: the isolated external-writer regression
                // bypasses the exact reviewed child-process inventory.
                "src/protected_library/indexed.rs", // test-only external writer
                // CONFORMANCE: REQ-PAP-431 / UT-PAP-320
                // COUNTEREXAMPLE: the runner that starts the `papyrus-script`
                // helper for one `run_script` call evades the closed inventory,
                // or a second file gains the right to start it.
                "src/script_tool/runner.rs", // the script helper, one process per call
                "src/share.rs",
            ],
            "these start a program for reasons unrelated to search — the \
             app launcher, test-only chooser harness, Papyrus-llama child, in-process \
             model runtime, test-only Ollama diagnostics and Keychain listing, Finder reveal adapter, \
             plugin-owned stdio MCP servers, explicit OAuth browser sign-in, the signed macOS storage coordinator, PDFKit and offline thumbnail renderers, \
             sharing, supervised speech and its test fixture, the script helper of `run_script` and \
             its by-hand measurement, plus the development-only \
             isolated BM25 benchmark. Nothing else may, and \
             none of them may do it from a search"
        );
    }
}
