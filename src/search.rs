//! Identity-local persistent document search (SREQ-PAP-123, SYS-PAP-172).

mod catalogue;
pub(crate) mod changes;
mod grouped;
mod lifecycle;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
pub(crate) use lifecycle::profile_probe;
pub(crate) use lifecycle::{
    admit_factory, promote_profile, ProfileAuthority, SearchClose, SearchFactory,
};
use lifecycle::{JoinedWriter, WorkOwner, WorkPermit};
mod window;

use crate::library_fs as fs;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tantivy::collector::TopDocs;
use tantivy::query::QueryParser;
use tantivy::schema::{Schema, Value, FAST, STORED, STRING, TEXT};
use tantivy::{doc, Index, TantivyDocument};
use unicode_normalization::UnicodeNormalization;

use crate::library_folders::FolderIndex;
use crate::store::{DocumentMeta, DocumentStore};

const SCHEMA_VERSION: u32 = 3;
// REQ-PAP-304: rebuild generations that excluded large persisted HTML.
const PROJECTION_VERSION: u32 = 3;
const TOKENIZER_VERSION: u32 = 2;
const INDEX_NAME: &str = "search-v1";
const MANIFEST_NAME: &str = "manifest.json";
const PASSAGE_WORDS: usize = 384;
const MAX_DOCUMENT_TOKENS: usize = 262_144;
const MAX_PASSAGE_BYTES: usize = 64 * 1024;
const MAX_QUERY_CHARS: usize = 256;
const MAX_RESULTS: usize = 50;
const MAX_SNIPPET_CHARS: usize = 320;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchHealth {
    Ready,
    Partial,
    Rebuilding,
    Dirty,
    Failed,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchPhase {
    Discovering,
    Indexing,
    Committing,
    Publishing,
}

impl SearchPhase {
    fn rank(&self) -> u8 {
        match self {
            Self::Discovering => 0,
            Self::Indexing => 1,
            Self::Committing => 2,
            Self::Publishing => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    Unreadable,
    TooLarge,
    TokenLimit,
    PassageLimit,
    ProjectionFailed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExclusionCounts {
    pub unreadable: usize,
    pub too_large: usize,
    pub token_limit: usize,
    pub passage_limit: usize,
    pub projection_failed: usize,
}

impl ExclusionCounts {
    fn from_reasons(reasons: impl Iterator<Item = ExclusionReason>) -> Self {
        let mut counts = Self::default();
        for reason in reasons {
            match reason {
                ExclusionReason::Unreadable => counts.unreadable += 1,
                ExclusionReason::TooLarge => counts.too_large += 1,
                ExclusionReason::TokenLimit => counts.token_limit += 1,
                ExclusionReason::PassageLimit => counts.passage_limit += 1,
                ExclusionReason::ProjectionFailed => counts.projection_failed += 1,
            }
        }
        counts
    }

    pub fn total(&self) -> usize {
        self.unreadable
            + self.too_large
            + self.token_limit
            + self.passage_limit
            + self.projection_failed
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchFailureCategory {
    StorageUnavailable,
    IndexCorrupt,
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SearchStatus {
    pub health: SearchHealth,
    pub generation: u64,
    pub phase: Option<SearchPhase>,
    pub processed_documents: usize,
    pub total_documents: Option<usize>,
    pub excluded_documents: usize,
    pub exclusion_reasons: ExclusionCounts,
    pub retryable: bool,
    pub failure_category: Option<SearchFailureCategory>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnippetFragment {
    pub text: String,
    pub highlighted: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub document_id: String,
    pub title: String,
    pub identity_ref: String,
    pub identity_label: String,
    pub folder_path: String,
    pub modified_at: String,
    pub archived: bool,
    pub immutable: bool,
    pub match_kind: String,
    pub score: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<Vec<SnippetFragment>>,
}

#[derive(Debug, Clone)]
pub(crate) struct MentionOffer {
    pub ready: bool,
    pub documents: Vec<DocumentMeta>,
    pub has_more: bool,
    pub next_offset: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResolvedMention {
    pub start: usize,
    pub end: usize,
    pub document_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct MentionResolution {
    pub ready: bool,
    pub mentions: Vec<ResolvedMention>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdentitySearchResponse {
    pub health: SearchHealth,
    pub status: SearchStatus,
    pub content_complete: bool,
    pub has_more: bool,
    pub results: Vec<SearchResult>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    schema_version: u32,
    projection_version: u32,
    tokenizer_version: u32,
    total_documents: usize,
    exclusion_reasons: ExclusionCounts,
}

/// REQ-PAP-346: index and reader have one lifetime and are published together.
#[derive(Clone)]
struct CommittedIndex {
    index: Index,
    reader: tantivy::IndexReader,
}
impl CommittedIndex {
    fn new(index: Index) -> Result<Self, String> {
        let reader = index
            .reader_builder()
            .reload_policy(tantivy::ReloadPolicy::Manual)
            .try_into()
            .map_err(|e: tantivy::TantivyError| e.to_string())?;
        Ok(Self { index, reader })
    }
    fn reader(&self) -> Result<tantivy::IndexReader, String> {
        Ok(self.reader.clone())
    }
}
impl std::ops::Deref for CommittedIndex {
    type Target = Index;
    fn deref(&self) -> &Index {
        &self.index
    }
}

struct State {
    health: SearchHealth,
    index: Option<CommittedIndex>,
    scheduled: bool,
    follow_up: bool,
    last_error: Option<String>,
    generation: u64,
    phase: Option<SearchPhase>,
    processed_documents: usize,
    total_documents: Option<usize>,
    exclusion_reasons: ExclusionCounts,
}

fn body_health(state: &State) -> SearchHealth {
    if state.index.is_none() {
        SearchHealth::Dirty
    } else if state.exclusion_reasons.total() > 0 {
        SearchHealth::Partial
    } else {
        SearchHealth::Ready
    }
}

/// The persistent index is derived state. All source reads go through the
/// authoritative identity-local stores; failures therefore degrade search but
/// can never damage a document (REQ-PAP-301/302).
pub struct DocumentSearchService {
    profile_dir: PathBuf,
    derived_dir: PathBuf,
    fingerprint: String,
    store: Arc<DocumentStore>,
    folders: Arc<FolderIndex>,
    state: Mutex<State>,
    catalogue: Mutex<Option<catalogue::MetadataIndex>>,
    // REQ-PAP-301/302: one writer spans commit, manifest and reader publication.
    operation: Arc<Mutex<()>>,
    work: Arc<WorkOwner>,
}

#[derive(Clone)]
pub(crate) struct QueryBudget {
    deadline: Option<std::time::Instant>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}
impl QueryBudget {
    #[cfg(test)]
    pub(crate) fn new(duration: std::time::Duration) -> Self {
        Self {
            deadline: Some(std::time::Instant::now() + duration),
            cancelled: Default::default(),
        }
    }
    pub(crate) fn interactive() -> Self {
        Self {
            deadline: None,
            cancelled: Default::default(),
        }
    }
    pub(crate) fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(std::sync::atomic::Ordering::Acquire)
            || self
                .deadline
                .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            Err("search query deadline exceeded".into())
        } else {
            Ok(())
        }
    }
}
pub(crate) struct CancelQuery(pub(crate) QueryBudget);
impl Drop for CancelQuery {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn search_nonce() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    crate::store::hex(&bytes)
}

/// Move the legacy identity-local search cache outside the protected library.
/// Search data is disposable and device-local; keeping it beside authoritative
/// documents makes a rebuild look like an external library mutation.
fn prepare_local_derived(
    profile_dir: &Path,
    derived_dir: &Path,
    owned: &WorkPermit,
) -> Result<(), String> {
    let legacy = profile_dir.join("derived");
    if legacy == derived_dir {
        return Ok(());
    }
    let parent = derived_dir
        .parent()
        .ok_or_else(|| "the local search directory has no parent".to_string())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    if !legacy.exists() {
        return Ok(());
    }
    if !derived_dir.exists() {
        fs::rename(&legacy, derived_dir).map_err(|error| {
            format!(
                "cannot move the local search cache from {} to {}: {error}",
                legacy.display(),
                derived_dir.display()
            )
        })?;
        return Ok(());
    }

    // A newer local cache already won. Move the obsolete legacy tree out of
    // the protected root atomically before removing it in the background.
    let obsolete = parent.join(format!(".obsolete-{}", search_nonce()));
    fs::rename(&legacy, &obsolete).map_err(|error| {
        format!(
            "cannot retire the old local search cache {}: {error}",
            legacy.display()
        )
    })?;
    let cleanup = owned.child();
    std::thread::spawn(move || {
        let _cleanup = cleanup;
        #[cfg(test)]
        _cleanup.owner().observe("migration-cleanup");
        let _ = fs::remove_dir_all(obsolete);
    });
    Ok(())
}

fn pasted_at_tokens(text: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '@' && (index == 0 || chars[index - 1].is_whitespace()) {
            let start = index;
            index += 1;
            let from = index;
            while index < chars.len()
                && chars[index] != '@'
                && chars[index] != '\n'
                && chars[index] != '\r'
            {
                index += 1;
            }
            let query: String = chars[from..index].iter().collect();
            if !query.trim().is_empty() {
                out.push((start, query));
            }
            continue;
        }
        index += 1;
    }
    out
}

fn prefix_char_len(query: &str, words: usize) -> usize {
    let mut seen = 0;
    let mut count = 0;
    let mut chars = query.chars().peekable();
    while seen < words && chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
            count += 1;
        }
        if chars.peek().is_none() {
            break;
        }
        while chars.peek().is_some_and(|c| !c.is_whitespace()) {
            chars.next();
            count += 1;
        }
        seen += 1;
    }
    count
}

fn pending_exact(pending: &HashMap<String, DocumentMeta>, key: &str) -> Option<DocumentMeta> {
    let mut found = pending
        .values()
        .filter(|meta| !meta.archived && normalized_lower(&meta.title) == key)
        .collect::<Vec<_>>();
    found.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then(left.id.cmp(&right.id))
    });
    found.first().cloned().cloned()
}

fn longest_exact_title(
    query: &str,
    pending: &HashMap<String, DocumentMeta>,
    pending_ids: &std::collections::HashSet<String>,
    index: Option<&catalogue::MetadataIndex>,
) -> Result<Option<(usize, DocumentMeta)>, String> {
    let words = query.split_whitespace().collect::<Vec<_>>();
    for count in (1..=words.len()).rev() {
        let phrase = words[..count].join(" ");
        let key = normalized_lower(&phrase);
        if let Some(meta) = pending_exact(pending, &key) {
            return Ok(Some((prefix_char_len(query, count), meta)));
        }
        if let Some(index) = index {
            if let Some(meta) = catalogue::exact_title(index, &key, pending_ids)? {
                return Ok(Some((prefix_char_len(query, count), meta)));
            }
        }
    }
    Ok(None)
}

fn resolve_against(
    text: &str,
    pending: &HashMap<String, DocumentMeta>,
    pending_ids: &std::collections::HashSet<String>,
    index: Option<&catalogue::MetadataIndex>,
) -> Result<Vec<ResolvedMention>, String> {
    let mut mentions = Vec::new();
    for (start, query) in pasted_at_tokens(text).into_iter().take(32) {
        if let Some((prefix_len, meta)) = longest_exact_title(&query, pending, pending_ids, index)?
        {
            mentions.push(ResolvedMention {
                start,
                end: start + 1 + prefix_len,
                document_id: meta.id,
                title: meta.title,
            });
        }
    }
    Ok(mentions)
}

/// Ranked slice of one offer phase. Pending rows are merged by catalogue order
/// without reading packages that this page does not return.
fn mention_window(
    index: &catalogue::MetadataIndex,
    query: &str,
    prefix: bool,
    pending_ids: &std::collections::HashSet<String>,
    pending_rows: &[DocumentMeta],
    offset: usize,
    limit: usize,
) -> Result<Vec<DocumentMeta>, String> {
    let catalogue_count = catalogue::title_count(index, query, prefix, pending_ids)?;
    let start = offset
        .saturating_sub(pending_rows.len())
        .min(catalogue_count);
    let fetch = limit + pending_rows.len() + 1;
    let cats = catalogue::title_page(index, query, prefix, fetch, start, pending_ids)?;
    let boundary = cats.first().map(catalogue::sort_key);
    let early: Vec<&DocumentMeta> = pending_rows
        .iter()
        .filter(|meta| {
            boundary
                .as_ref()
                .is_none_or(|bound| catalogue::sort_key(meta).as_str() < bound.as_str())
        })
        .collect();
    let merged_base = start + early.len();
    if merged_base > offset {
        let extra = merged_base - offset;
        let mut rows: Vec<DocumentMeta> = early
            .iter()
            .rev()
            .take(extra)
            .rev()
            .map(|meta| (*meta).clone())
            .collect();
        if rows.len() < limit {
            rows.extend(merge_offer_rows(
                &cats,
                pending_rows
                    .iter()
                    .filter(|meta| {
                        boundary.as_ref().is_some_and(|bound| {
                            catalogue::sort_key(meta).as_str() >= bound.as_str()
                        })
                    })
                    .cloned()
                    .collect(),
            ));
        }
        return Ok(rows.into_iter().take(limit).collect());
    }
    let skip = offset - merged_base;
    let local_pending: Vec<DocumentMeta> = pending_rows
        .iter()
        .filter(|meta| {
            boundary
                .as_ref()
                .is_none_or(|bound| catalogue::sort_key(meta).as_str() >= bound.as_str())
        })
        .cloned()
        .collect();
    Ok(merge_offer_rows(&cats, local_pending)
        .into_iter()
        .skip(skip)
        .take(limit)
        .collect())
}

fn merge_offer_rows(cats: &[DocumentMeta], pending: Vec<DocumentMeta>) -> Vec<DocumentMeta> {
    let mut merged = Vec::with_capacity(cats.len() + pending.len());
    let mut i = 0;
    let mut j = 0;
    while i < cats.len() || j < pending.len() {
        let take_pending = match (cats.get(i), pending.get(j)) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(cat), Some(row)) => {
                catalogue::sort_key(row).as_str() < catalogue::sort_key(cat).as_str()
            }
            (None, None) => break,
        };
        if take_pending {
            merged.push(pending[j].clone());
            j += 1;
        } else {
            merged.push(cats[i].clone());
            i += 1;
        }
    }
    merged
}

impl DocumentSearchService {
    pub fn open(
        profile_dir: &Path,
        fingerprint: String,
        store: Arc<DocumentStore>,
        folders: Arc<FolderIndex>,
    ) -> Arc<Self> {
        Self::open_at(
            profile_dir,
            &profile_dir.join("derived"),
            fingerprint,
            store,
            folders,
        )
    }

    pub(crate) fn open_at(
        profile_dir: &Path,
        derived_dir: &Path,
        fingerprint: String,
        store: Arc<DocumentStore>,
        folders: Arc<FolderIndex>,
    ) -> Arc<Self> {
        // Unsafe engine ownership is sticky in-process. A factory cannot
        // migrate caches or remap invalidation authority around that refusal.
        let work = WorkOwner::new(profile_dir);
        let factory = work.admit();
        let refused = factory.is_err();
        #[cfg(test)]
        if !refused {
            work.observe("search-factory");
        }
        let operation = work.operation.clone();
        let _operation =
            (!refused).then(|| operation.lock().expect("search operation lock poisoned"));
        let migration = if refused {
            Err("Search engine shutdown is unproven".into())
        } else {
            prepare_local_derived(
                profile_dir,
                derived_dir,
                factory.as_ref().expect("admitted factory"),
            )
        };
        if !refused {
            let _ = changes::register(profile_dir, derived_dir);
        }
        let index_path = derived_dir.join(INDEX_NAME);
        let opened = if refused {
            Err("Search engine shutdown is unproven".into())
        } else {
            open_healthy(&index_path)
        };
        let opened = migration.and(opened);
        let opened_exclusions = opened
            .as_ref()
            .ok()
            .map(|_| manifest_exclusions(&index_path));
        let service = Arc::new(Self {
            profile_dir: profile_dir.to_path_buf(),
            derived_dir: derived_dir.to_path_buf(),
            fingerprint,
            catalogue: Mutex::new(if refused {
                None
            } else {
                catalogue::open(&derived_dir.join(catalogue::NAME)).ok()
            }),
            operation: operation.clone(),
            work,
            store,
            folders,
            state: Mutex::new(match opened {
                Ok((index, partial)) => State {
                    health: if partial {
                        SearchHealth::Partial
                    } else {
                        SearchHealth::Ready
                    },
                    index: Some(index),
                    scheduled: false,
                    follow_up: false,
                    last_error: None,
                    generation: 0,
                    phase: None,
                    processed_documents: 0,
                    total_documents: None,
                    exclusion_reasons: opened_exclusions.flatten().unwrap_or_default(),
                },
                Err(error) => State {
                    health: SearchHealth::Dirty,
                    index: None,
                    scheduled: false,
                    follow_up: false,
                    last_error: Some(error),
                    generation: 0,
                    phase: None,
                    processed_documents: 0,
                    total_documents: None,
                    exclusion_reasons: ExclusionCounts::default(),
                },
            }),
        });
        // Issue #1169: a drained close releases every service of the profile.
        service.work.register(&service);
        service
    }

    pub fn schedule_rebuild(self: &Arc<Self>) {
        // REQ-PAP-173 / REQ-PAP-301: ownership starts before enqueue.
        let Ok(owned) = self.work.admit() else {
            return;
        };
        // Metadata repair never rereads healthy body projections.
        let missing_catalogue = self.catalogue.lock().expect("catalogue lock").is_none();
        if missing_catalogue && self.has_usable_index() {
            self.schedule_catalogue_repair_owned(owned);
            return;
        }
        {
            let mut state = self.state.lock().expect("search state lock poisoned");
            if state.scheduled {
                // Seeding can record invalidations while this pass is already
                // running. One later pass drains whatever that pass missed.
                state.follow_up = true;
                return;
            }
            if state.index.is_some() && self.catalogue.lock().expect("catalogue lock").is_some() {
                state.scheduled = true;
                drop(state);
                let service = self.clone();
                tokio::task::spawn_blocking(move || {
                    let result = service.drain_pending_owned(&owned);
                    service.finish_incremental(result);
                });
                return;
            }
            state.scheduled = true;
            state.health = SearchHealth::Rebuilding;
            state.generation = state.generation.saturating_add(1);
            state.phase = Some(SearchPhase::Discovering);
            state.processed_documents = 0;
            state.total_documents = None;
            state.exclusion_reasons = ExclusionCounts::default();
            state.last_error = None;
        }
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _operation = service
                .operation
                .lock()
                .expect("search operation lock poisoned");
            let result = service.rebuild_owned(&owned);
            let mut state = service.state.lock().expect("search state lock poisoned");
            state.scheduled = false;
            match result {
                Ok((index, partial)) => {
                    let exclusions = manifest_exclusions(&service.derived_dir.join(INDEX_NAME))
                        .unwrap_or_default();
                    state.index = Some(index);
                    state.health = if partial {
                        SearchHealth::Partial
                    } else {
                        SearchHealth::Ready
                    };
                    state.last_error = None;
                    state.phase = None;
                    state.exclusion_reasons = exclusions;
                    drop(state);
                    drop(_operation);
                    if let Err(error) = service.drain_pending_owned(&owned) {
                        service.fail_incremental(error);
                    }
                    if service.take_follow_up() {
                        service.schedule_pending_follow_up();
                    }
                }
                Err(error) => {
                    state.index = None;
                    state.health = SearchHealth::Failed;
                    state.last_error = Some(error);
                    state.phase = None;
                    drop(state);
                    if service.take_follow_up() {
                        service.schedule_pending_follow_up();
                    }
                }
            }
        });
    }

    fn schedule_catalogue_repair(self: &Arc<Self>) {
        let Ok(owned) = self.work.admit() else {
            return;
        };
        self.schedule_catalogue_repair_owned(owned);
    }
    fn schedule_catalogue_repair_owned(self: &Arc<Self>, owned: WorkPermit) {
        {
            let mut state = self.state.lock().expect("search state lock");
            if state.scheduled {
                state.follow_up = true;
                return;
            }
            state.scheduled = true;
            state.health = SearchHealth::Rebuilding;
            state.generation = state.generation.saturating_add(1);
            state.phase = Some(SearchPhase::Discovering);
            state.processed_documents = 0;
            state.total_documents = None;
        }
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let operation = service.operation.lock().expect("search operation lock");
            let result = service
                .store
                .list()
                .map_err(|e| e.to_string())
                .and_then(|documents| service.rebuild_catalogue_owned(&owned, &documents));
            let mut state = service.state.lock().expect("search state lock");
            let follow_up = state.follow_up;
            state.follow_up = false;
            state.scheduled = false;
            state.phase = None;
            let succeeded = result.is_ok();
            match result {
                Ok(_) => {
                    state.health = body_health(&state);
                    state.last_error = None;
                }
                Err(error) => {
                    state.health = SearchHealth::Failed;
                    state.last_error = Some(error);
                }
            }
            drop(state);
            drop(operation);
            if succeeded {
                if let Err(error) = service.drain_pending_owned(&owned) {
                    service.fail_incremental(error);
                }
            }
            if follow_up {
                service.schedule_pending_follow_up();
            }
        });
    }

    /// Queue an incremental replacement after an authoritative mutation. The
    /// committed old reader remains usable until the new commit reloads.
    pub fn schedule_upsert(self: &Arc<Self>, document_id: String) {
        let Ok(owned) = self.work.admit() else {
            return;
        };
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = service.upsert_owned(&owned, &document_id) {
                service.fail_incremental(error);
            }
        });
    }

    pub fn schedule_delete(self: &Arc<Self>, document_id: String) {
        let Ok(owned) = self.work.admit() else {
            return;
        };
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = service.delete_owned(&owned, &document_id) {
                service.fail_incremental(error);
            }
        });
    }

    pub fn schedule_folder_refresh(self: &Arc<Self>) {
        // Current folder labels are resolved from membership at query time.
        // Renaming/reparenting a folder never rereads document bodies.
    }

    #[cfg(test)]
    fn drain_pending(&self) -> Result<(), String> {
        let owned = self.work.admit()?;
        self.drain_pending_owned(&owned)
    }
    fn drain_pending_owned(&self, owned: &WorkPermit) -> Result<(), String> {
        for (id, _) in changes::snapshot(&self.profile_dir).map_err(|e| e.to_string())? {
            self.upsert_owned(owned, &id)?;
        }
        Ok(())
    }

    pub fn retry(self: &Arc<Self>) {
        self.schedule_rebuild();
    }

    fn fail_incremental(&self, error: String) {
        let mut state = self.state.lock().expect("search state lock");
        state.health = SearchHealth::Failed;
        state.last_error = Some(error);
        state.phase = None;
    }
    fn take_follow_up(&self) -> bool {
        let mut state = self.state.lock().expect("search state lock");
        let follow_up = state.follow_up;
        state.follow_up = false;
        follow_up
    }

    fn finish_incremental(self: &Arc<Self>, result: Result<(), String>) {
        let mut state = self.state.lock().expect("search state lock");
        let follow_up = state.follow_up;
        state.follow_up = false;
        state.scheduled = false;
        state.phase = None;
        match result {
            Ok(()) => {
                state.health = body_health(&state);
                state.last_error = None;
            }
            Err(e) => {
                state.health = SearchHealth::Failed;
                state.last_error = Some(e);
            }
        }
        drop(state);
        if follow_up {
            self.schedule_pending_follow_up();
        }
    }

    fn schedule_pending_follow_up(self: &Arc<Self>) {
        #[cfg(test)]
        self.work.observe("follow-up");
        if changes::has_pending(&self.profile_dir).unwrap_or(true) {
            self.schedule_rebuild();
        }
    }

    pub fn status(&self) -> SearchStatus {
        let state = self.state.lock().expect("search state lock poisoned");
        let unsafe_shutdown = self.work.unsafe_shutdown();
        SearchStatus {
            health: if unsafe_shutdown {
                SearchHealth::Failed
            } else if matches!(state.health, SearchHealth::Ready)
                && changes::has_pending(&self.profile_dir).unwrap_or(true)
            {
                SearchHealth::Partial
            } else {
                state.health.clone()
            },
            generation: state.generation,
            phase: if unsafe_shutdown {
                None
            } else {
                state.phase.clone()
            },
            processed_documents: state.processed_documents,
            total_documents: state.total_documents,
            excluded_documents: state.exclusion_reasons.total(),
            exclusion_reasons: state.exclusion_reasons.clone(),
            retryable: !unsafe_shutdown && matches!(state.health, SearchHealth::Failed),
            failure_category: if unsafe_shutdown {
                Some(SearchFailureCategory::Unknown)
            } else {
                state.last_error.as_deref().map(classify_failure)
            },
        }
    }

    pub fn search(
        self: &Arc<Self>,
        raw_query: &str,
        include_archived: bool,
        limit: usize,
        identity_label: &str,
    ) -> Result<IdentitySearchResponse, String> {
        self.search_with_budget(
            raw_query,
            include_archived,
            limit,
            identity_label,
            &QueryBudget::interactive(),
        )
    }

    pub(crate) fn search_with_budget(
        self: &Arc<Self>,
        raw_query: &str,
        include_archived: bool,
        limit: usize,
        identity_label: &str,
        budget: &QueryBudget,
    ) -> Result<IdentitySearchResponse, String> {
        let _read_scope = crate::protected_library::index_read_scope();
        budget.check()?;
        if raw_query.chars().count() > MAX_QUERY_CHARS {
            return Err(format!("search is limited to {MAX_QUERY_CHARS} characters"));
        }
        let normalized_query = raw_query.trim().nfc().collect::<String>();
        let query = normalized_query.as_str();
        if query.is_empty() || query_terms(query).is_empty() {
            let status = self.status();
            return Ok(IdentitySearchResponse {
                health: status.health.clone(),
                content_complete: matches!(status.health, SearchHealth::Ready),
                status,
                has_more: false,
                results: Vec::new(),
            });
        }
        let terms = query_terms(query);
        let mut candidates = BTreeMap::<String, Candidate>::new();
        let pending = changes::snapshot_checked(&self.profile_dir, || {
            budget.check().map_err(std::io::Error::other)
        })
        .map_err(|e| e.to_string())?;
        let pending_ids = pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<std::collections::HashSet<_>>();
        #[cfg(test)]
        tests::observe_captured_query();
        let catalogue = self.catalogue.lock().expect("catalogue lock").clone();
        let mut candidate_metadata = HashMap::new();
        if let Some(index) = catalogue.as_ref() {
            for meta in catalogue::search(
                index,
                &self.folders,
                query,
                include_archived,
                limit.clamp(1, MAX_RESULTS) + 1,
                &pending_ids,
            )? {
                let exact =
                    normalized_lower(&meta.title) == normalized_lower(query.trim_matches('"'));
                candidate_metadata.insert(meta.id.clone(), meta.clone());
                candidates.insert(
                    meta.id,
                    Candidate {
                        score: if exact { 10_000.0 } else { 5_000.0 },
                        kind: if exact {
                            "exact_title"
                        } else {
                            "title_or_folder"
                        },
                        passage: None,
                    },
                );
            }
        }
        let mut pending_metadata = HashMap::new();
        for (id, _) in pending {
            budget.check()?;
            match self.store.read_meta_published(&id) {
                Ok(meta) => {
                    let title = normalized_lower(&meta.title);
                    let folder = normalized_lower(&self.folder_path(&id)?);
                    if (include_archived || !meta.archived)
                        && !terms.is_empty()
                        && terms
                            .iter()
                            .all(|t| title.contains(t) || folder.contains(t))
                    {
                        let exact = title == normalized_lower(query.trim_matches('"'));
                        candidates.insert(
                            id.clone(),
                            Candidate {
                                score: if exact { 10_000.0 } else { 5_000.0 },
                                kind: if exact {
                                    "exact_title"
                                } else {
                                    "title_or_folder"
                                },
                                passage: None,
                            },
                        );
                    } else {
                        candidates.remove(&id);
                    }
                    pending_metadata.insert(id, meta);
                }
                Err(crate::store::StoreError::NotFound) => {
                    candidates.remove(&id);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if self.has_usable_index() && !self.commit_is_readable() {
            self.mark_dirty("search commit is unavailable".to_string());
            self.schedule_rebuild();
        }
        let index = self.state.lock().expect("search state lock").index.clone();
        if let Some(index) = index {
            budget.check()?;
            let mut body_candidates = BTreeMap::new();
            self.add_content_candidates(
                &index,
                query,
                include_archived,
                &pending_ids,
                limit.clamp(1, MAX_RESULTS) + 1,
                budget,
                &mut body_candidates,
            )?;
            for (id, body) in body_candidates {
                if pending_ids.contains(&id) {
                    continue;
                }
                let candidate = candidates.entry(id).or_insert(body.clone());
                if body.score > candidate.score {
                    *candidate = body;
                }
            }
            budget.check()?;
        }
        // REQ-PAP-346 / DET-PAP-341: rank disposable metadata before crossing
        // the authenticated source boundary. Body matches are bounded, but
        // authenticating all of them before truncation multiplies cloud reads.
        if let Some(index) = catalogue.as_ref() {
            let missing = candidates
                .keys()
                .filter(|id| {
                    !candidate_metadata.contains_key(*id) && !pending_metadata.contains_key(*id)
                })
                .cloned();
            candidate_metadata.extend(catalogue::record_metas(index, missing)?);
        }
        let mut ranked = Vec::new();
        for (id, candidate) in candidates {
            budget.check()?;
            DocumentStore::check_id(&id).map_err(|e| e.to_string())?;
            let meta = if let Some(meta) = pending_metadata.get(&id) {
                Some(meta.clone())
            } else if let Some(meta) = candidate_metadata.remove(&id) {
                Some(meta)
            } else if catalogue.is_some() {
                None
            } else {
                // Explicit metadata repair may leave the healthy body reader
                // usable. Its fixed candidate bound is never a package scan.
                match self.store.read_meta_published(&id) {
                    Ok(meta) => Some(meta),
                    Err(crate::store::StoreError::NotFound) => None,
                    Err(error) => return Err(error.to_string()),
                }
            };
            if let Some(meta) = meta.filter(|meta| include_archived || !meta.archived) {
                ranked.push((meta, candidate));
            }
        }
        ranked.sort_by(|(a, ac), (b, bc)| {
            bc.score
                .total_cmp(&ac.score)
                .then(b.modified.cmp(&a.modified))
                .then(a.id.cmp(&b.id))
        });
        let has_more = ranked.len() > limit.clamp(1, MAX_RESULTS);
        let mut results = Vec::new();
        for (meta, candidate) in ranked.into_iter().take(limit.clamp(1, MAX_RESULTS)) {
            budget.check()?;
            match pending_metadata
                .remove(&meta.id)
                .map(Ok)
                .unwrap_or_else(|| self.store.read_meta_published(&meta.id))
            {
                Ok(meta) if include_archived || !meta.archived => {
                    results.push(self.project_result(&meta, identity_label, candidate, &terms)?)
                }
                Ok(_) | Err(crate::store::StoreError::NotFound) => (),
                Err(error) => return Err(error.to_string()),
            }
        }
        budget.check()?;
        let mut status = self.status();
        // REQ-PAP-301 / UT-PAP-535: this query omitted captured pending bodies.
        // A later acknowledgement cannot complete work that this query skipped.
        // Keep current global status authoritative for the next query.
        if status.health == SearchHealth::Ready && !pending_ids.is_empty() {
            status.health = SearchHealth::Partial;
        }
        Ok(IdentitySearchResponse {
            content_complete: matches!(status.health, SearchHealth::Ready),
            health: status.health.clone(),
            status,
            has_more,
            results,
        })
    }

    /// DET-PAP-135: the `@` offer. Catalogue rows only, plus metadata for
    /// outstanding changes. Never `DocumentStore::list`.
    #[cfg(test)]
    pub(crate) fn mention_offer(
        self: &Arc<Self>,
        raw_query: &str,
        limit: usize,
    ) -> Result<MentionOffer, String> {
        self.mention_offer_from(raw_query, limit, 0)
    }

    /// One page of the `@` offer. `offset` counts ranked matches, not packages.
    /// Metadata is read only for the rows this page returns.
    pub(crate) fn mention_offer_from(
        self: &Arc<Self>,
        raw_query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<MentionOffer, String> {
        let _read_scope = crate::protected_library::index_read_scope();
        if !(1..=MAX_RESULTS).contains(&limit) {
            return Err("mention offer limit must be between 1 and 50".into());
        }
        if raw_query.chars().count() > MAX_QUERY_CHARS {
            return Err(format!("search is limited to {MAX_QUERY_CHARS} characters"));
        }
        let normalized = normalized_lower(raw_query.trim());
        let pending = changes::snapshot(&self.profile_dir).map_err(|e| e.to_string())?;
        let pending_ids = pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<std::collections::HashSet<_>>();
        let mut pending_metadata = HashMap::new();
        let mut prefix_pending = Vec::new();
        let mut contains_pending = Vec::new();
        for (id, _) in &pending {
            match self.store.read_meta_published(id) {
                Ok(meta) => {
                    pending_metadata.insert(id.clone(), meta.clone());
                    if meta.archived {
                        continue;
                    }
                    let title = normalized_lower(&meta.title);
                    let kind = if normalized.is_empty() {
                        Some(true)
                    } else {
                        title.find(&normalized).map(|at| at == 0)
                    };
                    match kind {
                        Some(true) => prefix_pending.push(meta),
                        Some(false) => contains_pending.push(meta),
                        None => {}
                    }
                }
                Err(crate::store::StoreError::NotFound) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let by_catalogue = |left: &DocumentMeta, right: &DocumentMeta| {
            catalogue::sort_key(left).cmp(&catalogue::sort_key(right))
        };
        prefix_pending.sort_by(by_catalogue);
        contains_pending.sort_by(by_catalogue);
        let catalogue = self.catalogue.lock().expect("catalogue lock").clone();
        let mut ready = true;
        let index = if let Some(index) = catalogue.as_ref() {
            Some(index)
        } else if self.status().health == SearchHealth::Failed {
            return Err("Library catalogue preparation failed. Retry indexing from search.".into());
        } else {
            self.schedule_catalogue_repair();
            ready = false;
            None
        };
        let phases: Vec<(bool, Vec<DocumentMeta>)> = if normalized.is_empty() {
            vec![(true, prefix_pending)]
        } else {
            vec![(true, prefix_pending), (false, contains_pending)]
        };
        let mut phase_lens = Vec::with_capacity(phases.len());
        for (prefix, pending_rows) in &phases {
            let catalogue_count = match index {
                Some(index) => catalogue::title_count(index, &normalized, *prefix, &pending_ids)?,
                None => 0,
            };
            phase_lens.push(catalogue_count + pending_rows.len());
        }
        let mut rest = offset;
        let mut need = limit;
        let mut chosen = Vec::new();
        let mut has_more = false;
        for (index_phase, ((prefix, pending_rows), phase_len)) in
            phases.iter().zip(phase_lens.iter()).enumerate()
        {
            if rest >= *phase_len {
                rest -= *phase_len;
                continue;
            }
            let available = *phase_len - rest;
            let take = need.min(available);
            if take > 0 {
                if let Some(index) = index {
                    chosen.extend(mention_window(
                        index,
                        &normalized,
                        *prefix,
                        &pending_ids,
                        pending_rows,
                        rest,
                        take,
                    )?);
                } else {
                    chosen.extend(pending_rows.iter().skip(rest).take(take).cloned());
                }
            }
            need -= take;
            let later = phase_lens.iter().skip(index_phase + 1).any(|len| *len > 0);
            if need == 0 {
                has_more = available > take || later;
                break;
            }
            rest = 0;
            has_more = later;
        }
        let consumed = chosen.len();
        let mut documents = Vec::new();
        for meta in chosen {
            let fresh = if let Some(meta) = pending_metadata.remove(&meta.id) {
                meta
            } else {
                match self.store.read_meta_published(&meta.id) {
                    Ok(meta) => meta,
                    Err(crate::store::StoreError::NotFound) => continue,
                    Err(error) => return Err(error.to_string()),
                }
            };
            if fresh.archived {
                continue;
            }
            let title = normalized_lower(&fresh.title);
            if normalized.is_empty() || title.contains(&normalized) {
                documents.push(fresh);
            }
        }
        Ok(MentionOffer {
            ready,
            documents,
            has_more,
            next_offset: offset + consumed,
        })
    }

    /// DET-PAP-135: a pasted sentence already containing `@Title` resolves the
    /// longest exact title. Catalogue lookups only, then one metadata read per
    /// match. Never `DocumentStore::list`.
    pub(crate) fn resolve_pasted_mentions(
        self: &Arc<Self>,
        text: &str,
    ) -> Result<MentionResolution, String> {
        let _read_scope = crate::protected_library::index_read_scope();
        if text.chars().count() > 8_000 {
            return Err("pasted mention text is limited to 8000 characters".into());
        }
        let pending = changes::snapshot(&self.profile_dir).map_err(|e| e.to_string())?;
        let pending_ids = pending
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<std::collections::HashSet<_>>();
        let mut pending_metadata = HashMap::new();
        for (id, _) in &pending {
            match self.store.read_meta_published(id) {
                Ok(meta) => {
                    pending_metadata.insert(id.clone(), meta);
                }
                Err(crate::store::StoreError::NotFound) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let catalogue = self.catalogue.lock().expect("catalogue lock").clone();
        let mut ready = true;
        let index = if let Some(index) = catalogue {
            index
        } else if self.status().health == SearchHealth::Failed {
            return Err("Library catalogue preparation failed. Retry indexing from search.".into());
        } else {
            self.schedule_catalogue_repair();
            ready = false;
            // Pending titles remain recognizable. No package listing.
            let mentions = resolve_against(text, &pending_metadata, &pending_ids, None)?;
            return Ok(MentionResolution { ready, mentions });
        };
        let mentions = resolve_against(text, &pending_metadata, &pending_ids, Some(&index))?;
        let mut authenticated = Vec::new();
        for mention in mentions {
            let fresh = if pending_metadata.contains_key(&mention.document_id) {
                pending_metadata.get(&mention.document_id).cloned()
            } else {
                match self.store.read_meta_published(&mention.document_id) {
                    Ok(meta) => Some(meta),
                    Err(crate::store::StoreError::NotFound) => None,
                    Err(error) => return Err(error.to_string()),
                }
            };
            if let Some(meta) = fresh {
                if !meta.archived
                    && normalized_lower(&meta.title) == normalized_lower(&mention.title)
                {
                    authenticated.push(ResolvedMention {
                        title: meta.title,
                        document_id: meta.id,
                        ..mention
                    });
                }
            }
        }
        Ok(MentionResolution {
            ready,
            mentions: authenticated,
        })
    }

    #[cfg(test)]
    fn health(&self) -> SearchHealth {
        self.state
            .lock()
            .expect("search state lock poisoned")
            .health
            .clone()
    }

    fn has_usable_index(&self) -> bool {
        self.state
            .lock()
            .expect("search state lock")
            .index
            .is_some()
    }

    fn mark_dirty(&self, error: String) {
        let mut state = self.state.lock().expect("search state lock poisoned");
        state.health = SearchHealth::Dirty;
        state.index = None;
        state.last_error = Some(error);
        state.phase = None;
        state.processed_documents = 0;
        state.total_documents = None;
        state.exclusion_reasons = ExclusionCounts::default();
    }

    fn publish_rebuild_progress(
        &self,
        phase: SearchPhase,
        processed_documents: usize,
        total_documents: Option<usize>,
        exclusions: &BTreeMap<String, ExclusionReason>,
    ) {
        let mut state = self.state.lock().expect("search state lock poisoned");
        if !matches!(state.health, SearchHealth::Rebuilding) {
            return;
        }
        if state
            .phase
            .as_ref()
            .is_some_and(|current| phase.rank() < current.rank())
        {
            return;
        }
        state.phase = Some(phase);
        state.total_documents = state.total_documents.or(total_documents);
        let bounded_processed = state
            .total_documents
            .map_or(processed_documents, |total| processed_documents.min(total));
        state.processed_documents = state.processed_documents.max(bounded_processed);
        state.exclusion_reasons = ExclusionCounts::from_reasons(exclusions.values().copied());
    }

    #[cfg(test)]
    fn rebuild(&self) -> Result<(CommittedIndex, bool), String> {
        let owned = self.work.admit()?;
        let _operation = self.operation.lock().expect("search operation lock");
        self.rebuild_owned(&owned)
    }
    fn rebuild_owned(&self, owned: &WorkPermit) -> Result<(CommittedIndex, bool), String> {
        #[cfg(test)]
        self.work.observe("rebuild");
        let derived = self.derived_dir.clone();
        // REQ-PAP-301: retirement owns profile roots; a stale worker must not recreate one.
        match fs::create_dir(&derived) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
        let nonce = format!(
            "{}-{}",
            std::process::id(),
            crate::store::now_rfc3339().replace(':', "")
        );
        let staging = derived.join(format!("{INDEX_NAME}.rebuild-{nonce}"));
        fs::create_dir(&staging).map_err(|error| error.to_string())?;
        let index = Index::create_in_dir(&staging, schema()).map_err(|error| error.to_string())?;
        let mut writer = JoinedWriter::new(
            index
                .writer(50_000_000)
                .map_err(|error| error.to_string())?,
            &self.work,
        );
        #[cfg(test)]
        self.work.observe("writer-opened");
        let documents = self.store.list().map_err(|error| error.to_string())?;
        let total = documents.len();
        let metadata_tokens = if self.catalogue.lock().expect("catalogue lock").is_none() {
            self.rebuild_catalogue_owned(owned, &documents)?
        } else {
            HashMap::new()
        };
        let mut captured = Vec::new();
        let mut incomplete_reasons = BTreeMap::new();
        self.publish_rebuild_progress(SearchPhase::Indexing, 0, Some(total), &incomplete_reasons);
        for (offset, meta) in documents.into_iter().enumerate() {
            // REQ-PAP-360 / DET-PAP-353 (issue #2403): match DocumentStore writers' lock order
            // (lock_doc before changes::locked) to avoid ABBA deadlock during publication.
            let doc_lock = self.store.lock_doc(&meta.id);
            let _doc_guard = doc_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (reason, token) = changes::locked(&self.profile_dir, &meta.id, |key| {
                let current = self
                    .store
                    .read_meta(&meta.id)
                    .map_err(std::io::Error::other)?;
                let reason = add_document(
                    &mut writer,
                    &index.schema(),
                    &self.store,
                    &self.folders,
                    &current,
                )
                .map_err(std::io::Error::other)?;
                let token = changes::read(key)?;
                if token.is_some() && metadata_tokens.get(&meta.id) != Some(&token) {
                    let catalogue = self
                        .catalogue
                        .lock()
                        .expect("catalogue lock")
                        .clone()
                        .ok_or_else(|| {
                            std::io::Error::other("catalogue unavailable during rebuild")
                        })?;
                    catalogue::replace(
                        &catalogue,
                        &current.id,
                        Some(&current),
                        &self.folders,
                        &self.work,
                    )
                    .map_err(std::io::Error::other)?;
                }
                Ok((reason, token))
            })
            .map_err(|e| e.to_string())?;
            if let Some(reason) = reason {
                incomplete_reasons.insert(meta.id.clone(), reason);
            }
            if let Some(token) = token {
                captured.push((meta.id.clone(), token));
            }
            self.publish_rebuild_progress(
                SearchPhase::Indexing,
                offset + 1,
                Some(total),
                &incomplete_reasons,
            );
        }
        self.publish_rebuild_progress(
            SearchPhase::Committing,
            total,
            Some(total),
            &incomplete_reasons,
        );
        let manifest = Manifest::new(
            total,
            ExclusionCounts::from_reasons(incomplete_reasons.values().copied()),
        );
        commit_manifest(&mut writer, &manifest)?;
        writer.finish()?;
        // Issue #1169: close the staging generation before it moves; Windows
        // cannot rename a folder whose files are open or mapped.
        drop(writer);
        drop(index);
        write_header(&staging)?;
        open_healthy(&staging)?;
        self.publish_rebuild_progress(
            SearchPhase::Publishing,
            total,
            Some(total),
            &incomplete_reasons,
        );
        let active = derived.join(INDEX_NAME);
        let old = derived.join(format!("{INDEX_NAME}.old-{nonce}"));
        // Windows also needs the live generation closed while it moves aside.
        #[cfg(windows)]
        drop(
            self.state
                .lock()
                .expect("search state lock poisoned")
                .index
                .take(),
        );
        swap_generation(&staging, &active, &old).inspect_err(|_| {
            // Windows released the live generation above; put it back.
            #[cfg(windows)]
            if let Ok((index, _)) = open_healthy(&active) {
                self.state.lock().expect("search state lock poisoned").index = Some(index);
            }
        })?;
        let reopened = open_healthy(&active)?;
        for (id, token) in captured {
            changes::locked(&self.profile_dir, &id, |key| {
                changes::acknowledge(key, &token)
            })
            .map_err(|e| e.to_string())?;
        }
        Ok(reopened)
    }

    #[cfg(test)]
    fn rebuild_catalogue(
        &self,
        documents: &[DocumentMeta],
    ) -> Result<HashMap<String, Option<changes::Change>>, String> {
        let owned = self.work.admit()?;
        let _operation = self.operation.lock().expect("search operation lock");
        self.rebuild_catalogue_owned(&owned, documents)
    }
    fn rebuild_catalogue_owned(
        &self,
        _owned: &WorkPermit,
        documents: &[DocumentMeta],
    ) -> Result<HashMap<String, Option<changes::Change>>, String> {
        #[cfg(test)]
        self.work.observe("catalogue");
        let derived = self.derived_dir.clone();
        let staging = derived.join(format!("{}.rebuild-{}", catalogue::NAME, search_nonce()));
        fs::create_dir(&staging).map_err(|e| e.to_string())?;
        let index =
            Index::create_in_dir(&staging, catalogue::schema()).map_err(|e| e.to_string())?;
        let mut writer = JoinedWriter::new(
            index.writer(20_000_000).map_err(|e| e.to_string())?,
            &self.work,
        );
        let mut tokens = HashMap::new();
        let mut browse_records = BTreeMap::new();
        for meta in documents {
            // REQ-PAP-360 / DET-PAP-353 (issue #2403): match DocumentStore writers' lock order
            // (lock_doc before changes::locked) to avoid ABBA deadlock during publication.
            let doc_lock = self.store.lock_doc(&meta.id);
            let _doc_guard = doc_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let token = changes::locked(&self.profile_dir, &meta.id, |key| {
                let meta = self
                    .store
                    .read_meta(&meta.id)
                    .map_err(std::io::Error::other)?;
                catalogue::add(&mut writer, &meta, &self.folders).map_err(std::io::Error::other)?;
                browse_records.extend(
                    catalogue::browse_records(&meta, &self.folders)
                        .map_err(std::io::Error::other)?,
                );
                changes::read(key)
            })
            .map_err(|e| e.to_string())?;
            tokens.insert(meta.id.clone(), token);
        }
        catalogue::commit(&mut writer)?;
        writer.finish()?;
        // Issue #1169: as for the body index, close before moving folders.
        drop(writer);
        drop(index);
        catalogue::prepare_browse(&staging, browse_records)?;
        catalogue::open(&staging)?;
        let active = derived.join(catalogue::NAME);
        let old = derived.join(format!("{}.old-{}", catalogue::NAME, search_nonce()));
        #[cfg(windows)]
        let released = self.catalogue.lock().expect("catalogue lock").take();
        #[cfg(windows)]
        drop(released);
        swap_generation(&staging, &active, &old).inspect_err(|_| {
            #[cfg(windows)]
            if let Ok(catalogue) = catalogue::open(&active) {
                *self.catalogue.lock().expect("catalogue lock") = Some(catalogue);
            }
        })?;
        *self.catalogue.lock().expect("catalogue lock") = Some(catalogue::open(&active)?);
        Ok(tokens)
    }

    #[cfg(test)]
    fn upsert(&self, id: &str) -> Result<(), String> {
        let owned = self.work.admit()?;
        self.upsert_owned(&owned, id)
    }
    fn upsert_owned(&self, _owned: &WorkPermit, id: &str) -> Result<(), String> {
        let _operation = self
            .operation
            .lock()
            .expect("search operation lock poisoned");
        #[cfg(test)]
        self.work.observe("incremental");
        // REQ-PAP-360 / DET-PAP-353 (issue #2403): match DocumentStore writers' lock order
        // (lock_doc before changes::locked) to avoid ABBA deadlock during publication.
        let doc_lock = self.store.lock_doc(id);
        let _doc_guard = doc_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        changes::locked(&self.profile_dir, id, |key| {
            self.replace_locked(id, key).map_err(std::io::Error::other)
        })
        .map_err(|e| e.to_string())
    }

    fn replace_locked(&self, id: &str, pending_key: &Path) -> Result<(), String> {
        let index = self.ready_index()?;
        let pending = changes::read(pending_key).map_err(|e| e.to_string())?;
        if pending.is_none() && coverage(&index, id)?.is_some() {
            return Ok(());
        }
        // upsert_owned already holds lock_doc(id) before changes::locked (issue #2403).
        let meta = match self.store.read_meta(id) {
            Ok(meta) => Some(meta),
            Err(crate::store::StoreError::NotFound) => None,
            Err(error) => return Err(error.to_string()),
        };
        let catalogue = self
            .catalogue
            .lock()
            .expect("catalogue lock")
            .clone()
            .ok_or("metadata catalogue is not ready")?;
        catalogue::replace(&catalogue, id, meta.as_ref(), &self.folders, &self.work)?;
        let old = coverage(&index, id)?;
        if meta.is_none() || old.is_none() || pending.as_ref().is_none_or(|p| p.body) {
            let mut manifest = read_manifest(&self.derived_dir.join(INDEX_NAME))?;
            let mut writer = JoinedWriter::new(
                index.writer(20_000_000).map_err(|e| e.to_string())?,
                &self.work,
            );
            writer.delete_term(tantivy::Term::from_field_text(
                index.schema().get_field("document_key").unwrap(),
                id,
            ));
            if let Some(reason) = old {
                manifest.total_documents = manifest
                    .total_documents
                    .checked_sub(1)
                    .ok_or("invalid search coverage count")?;
                if let Some(reason) = reason {
                    manifest.exclusion_reasons.adjust(reason, false)?;
                }
            }
            if let Some(meta) = &meta {
                let reason = add_document(
                    &mut writer,
                    &index.schema(),
                    &self.store,
                    &self.folders,
                    meta,
                )?;
                manifest.total_documents += 1;
                if let Some(reason) = reason {
                    manifest.exclusion_reasons.adjust(reason, true)?;
                }
            }
            commit_manifest(&mut writer, &manifest)?;
            writer.finish()?;
            index.reader.reload().map_err(|e| e.to_string())?;
            let mut state = self.state.lock().expect("search state lock");
            state.health = if manifest.exclusion_reasons.total() == 0 {
                SearchHealth::Ready
            } else {
                SearchHealth::Partial
            };
            state.exclusion_reasons = manifest.exclusion_reasons;
        } else if let Some(meta) = meta.as_ref() {
            replace_passage_metadata(&index, meta, &self.folders, &self.work)?;
        }
        if let Some(pending) = pending {
            changes::acknowledge(pending_key, &pending).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn delete(&self, id: &str) -> Result<(), String> {
        self.upsert(id)
    }
    fn delete_owned(&self, owned: &WorkPermit, id: &str) -> Result<(), String> {
        self.upsert_owned(owned, id)
    }

    fn ready_index(&self) -> Result<CommittedIndex, String> {
        self.state
            .lock()
            .expect("search state lock poisoned")
            .index
            .clone()
            .ok_or_else(|| "content index is not ready".to_string())
    }

    // Each argument is a distinct query boundary: authenticated index,
    // user query, visibility, pending mutations, cap, cancellation and output.
    #[allow(clippy::too_many_arguments)]
    fn add_content_candidates(
        &self,
        index: &CommittedIndex,
        raw: &str,
        include_archived: bool,
        pending: &std::collections::HashSet<String>,
        limit: usize,
        budget: &QueryBudget,
        out: &mut BTreeMap<String, Candidate>,
    ) -> Result<(), String> {
        let schema = index.schema();
        let title = schema.get_field("title").map_err(|e| e.to_string())?;
        let folder = schema.get_field("folder").map_err(|e| e.to_string())?;
        let body = schema.get_field("body").map_err(|e| e.to_string())?;
        let key = schema
            .get_field("document_key")
            .map_err(|e| e.to_string())?;
        let passage = schema
            .get_field("passage_text")
            .map_err(|e| e.to_string())?;
        let mut parser = QueryParser::for_index(index, vec![body]);
        // REQ-PAP-300 / UT-PAP-531: ordinary terms narrow eligibility;
        // explicit Boolean operators and positional phrases remain supported.
        parser.set_conjunction_by_default();
        parser.set_field_boost(title, 4.0);
        parser.set_field_boost(folder, 2.0);
        let safe = raw
            .chars()
            .map(|character| {
                if character.is_alphanumeric() || character.is_whitespace() || character == '"' {
                    character
                } else {
                    ' '
                }
            })
            .collect::<String>();
        if safe.is_empty() {
            return Ok(());
        }
        use tantivy::query::{BooleanQuery, Occur, Query, QueryClone, TermQuery, TermSetQuery};
        let parsed = parser.parse_query(&safe).map_err(|e| e.to_string())?;
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(Occur::Must, parsed)];
        if !include_archived {
            clauses.push((
                Occur::Must,
                Box::new(TermQuery::new(
                    tantivy::Term::from_field_text(schema.get_field("archived").unwrap(), "false"),
                    tantivy::schema::IndexRecordOption::Basic,
                )),
            ));
        }
        if !pending.is_empty() {
            clauses.push((
                Occur::MustNot,
                Box::new(TermSetQuery::new(
                    pending
                        .iter()
                        .map(|id| tantivy::Term::from_field_text(key, id)),
                )),
            ));
        }
        let query = BooleanQuery::new(clauses);
        let searcher = index.reader().map_err(|e| e.to_string())?.searcher();
        let collector = grouped::GroupedTop {
            limit,
            budget: budget.clone(),
        };
        let mut tiers = vec![(
            false,
            searcher
                .search(&query, &collector)
                .map_err(|e| e.to_string())?,
        )];
        let phrases = quoted_phrases(raw);
        if !phrases.is_empty() {
            let phrase_queries = phrases
                .iter()
                .map(|phrase| {
                    parser
                        .parse_query(&format!("\"{phrase}\""))
                        .map(|q| (Occur::Should, q))
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            let exact = BooleanQuery::new(vec![
                (Occur::Must, query.box_clone()),
                (Occur::Must, Box::new(BooleanQuery::new(phrase_queries))),
            ]);
            tiers.push((
                true,
                searcher
                    .search(&exact, &collector)
                    .map_err(|e| e.to_string())?,
            ));
        }
        for (exact_phrase, hits) in tiers {
            for hit in hits {
                budget.check()?;
                let stored: TantivyDocument =
                    searcher.doc(hit.address).map_err(|e| e.to_string())?;
                let id = stored
                    .get_first(key)
                    .and_then(|v| v.as_str())
                    .ok_or("missing document key")?;
                let text = stored
                    .get_first(passage)
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let score = if exact_phrase {
                    4_000.0 + hit.score
                } else {
                    hit.score
                };
                let entry = out.entry(id.into()).or_insert(Candidate {
                    score,
                    kind: if exact_phrase { "exact_phrase" } else { "body" },
                    passage: text.clone(),
                });
                if score > entry.score && entry.score < 5_000.0 {
                    entry.score = score;
                    entry.kind = if exact_phrase { "exact_phrase" } else { "body" };
                    entry.passage = text;
                }
            }
        }
        Ok(())
    }

    fn project_result(
        &self,
        meta: &DocumentMeta,
        identity_label: &str,
        candidate: Candidate,
        terms: &[String],
    ) -> Result<SearchResult, String> {
        Ok(SearchResult {
            document_id: meta.id.clone(),
            title: meta.title.clone(),
            identity_ref: self.fingerprint.clone(),
            identity_label: identity_label.to_string(),
            folder_path: self.folder_path(&meta.id)?,
            modified_at: meta.modified.clone(),
            archived: meta.archived,
            immutable: meta.immutable,
            match_kind: candidate.kind.to_string(),
            score: candidate.score,
            snippet: candidate
                .passage
                .as_deref()
                .map(|text| snippet(text, terms)),
        })
    }

    fn folder_path(&self, document_id: &str) -> Result<String, String> {
        let Some(folder_id) = self
            .folders
            .folder_for(document_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(String::new());
        };
        self.folders
            .ancestors_including(Some(&folder_id))
            .map(|path| {
                path.into_iter()
                    .map(|folder| folder.name)
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .map_err(|e| e.to_string())
    }

    fn commit_is_readable(&self) -> bool {
        read_manifest(&self.derived_dir.join(INDEX_NAME)).is_ok()
    }
}

#[derive(Clone)]
struct Candidate {
    score: f32,
    kind: &'static str,
    passage: Option<String>,
}

fn schema() -> Schema {
    let mut builder = Schema::builder();
    builder.add_text_field("document_key", STRING | STORED);
    builder.add_text_field("document_order", STRING | FAST);
    builder.add_text_field("archived", STRING);
    builder.add_text_field("title", TEXT);
    builder.add_text_field("folder", TEXT);
    builder.add_text_field("body", TEXT);
    builder.add_text_field("passage_text", STORED);
    builder.add_text_field("coverage", STRING | STORED);
    builder.build()
}

fn add_document(
    writer: &mut tantivy::IndexWriter,
    schema: &Schema,
    store: &DocumentStore,
    folders: &FolderIndex,
    meta: &DocumentMeta,
) -> Result<Option<ExclusionReason>, String> {
    let key = schema
        .get_field("document_key")
        .map_err(|e| e.to_string())?;
    let title = schema.get_field("title").map_err(|e| e.to_string())?;
    let folder = schema.get_field("folder").map_err(|e| e.to_string())?;
    let body = schema.get_field("body").map_err(|e| e.to_string())?;
    let passage = schema
        .get_field("passage_text")
        .map_err(|e| e.to_string())?;
    let folder_path = folders
        .folder_for(&meta.id)
        .map_err(|e| e.to_string())?
        .map(|id| folders.ancestors_including(Some(&id)))
        .transpose()
        .map_err(|e| e.to_string())?
        .map(|items| {
            items
                .into_iter()
                .map(|item| item.name)
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();
    let body_result = store.read_body_for_search(&meta.id);
    let passages = match body_result {
        Ok(body) => {
            let visible = crate::document_text::body_text(&body)
                .nfc()
                .collect::<String>();
            bounded_passages(&visible)
        }
        Err(_) => Err(ExclusionReason::Unreadable),
    };
    let reason = passages.as_ref().err().copied();
    let order = schema.get_field("document_order").unwrap();
    let archived = schema.get_field("archived").unwrap();
    let coverage = schema.get_field("coverage").unwrap();
    writer.add_document(doc!(key => meta.id.clone(), order => catalogue::sort_key(meta), archived => if meta.archived {"true"} else {"false"}, coverage => serde_json::to_string(&reason).map_err(|e| e.to_string())?)).map_err(|e| e.to_string())?;
    let passages = match passages {
        Ok(passages) => passages,
        Err(reason) => return Ok(Some(reason)),
    };
    if passages.is_empty() {
        writer
            .add_document(
                doc!(key => meta.id.clone(), order => catalogue::sort_key(meta), archived => if meta.archived {"true"} else {"false"}, title => meta.title.nfc().collect::<String>(), folder => folder_path.nfc().collect::<String>()),
            )
            .map_err(|error| error.to_string())?;
    } else {
        for text in passages {
            writer
                .add_document(doc!(key => meta.id.clone(), order => catalogue::sort_key(meta), archived => if meta.archived {"true"} else {"false"}, title => meta.title.nfc().collect::<String>(), folder => folder_path.nfc().collect::<String>(), body => text.clone(), passage => text))
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(None)
}

// Metadata edits replay only this document's bounded derived records.
// REQ-PAP-301 / DET-PAP-296: never reread authoritative body bytes.
fn replace_passage_metadata(
    index: &CommittedIndex,
    meta: &DocumentMeta,
    folders: &FolderIndex,
    work: &Arc<WorkOwner>,
) -> Result<(), String> {
    use tantivy::query::TermQuery;
    let schema = index.schema();
    let f = |name| schema.get_field(name).unwrap();
    let key = tantivy::Term::from_field_text(f("document_key"), &meta.id);
    let query = TermQuery::new(key.clone(), tantivy::schema::IndexRecordOption::Basic);
    let searcher = index.reader().map_err(|e| e.to_string())?.searcher();
    // Folder membership/labels are resolved separately; preserve body segments
    // when the only body-side metadata (order and archive state) is unchanged.
    let unchanged = tantivy::query::BooleanQuery::intersection(vec![
        Box::new(TermQuery::new(
            key.clone(),
            tantivy::schema::IndexRecordOption::Basic,
        )),
        Box::new(TermQuery::new(
            tantivy::Term::from_field_text(f("document_order"), &catalogue::sort_key(meta)),
            tantivy::schema::IndexRecordOption::Basic,
        )),
        Box::new(TermQuery::new(
            tantivy::Term::from_field_text(
                f("archived"),
                if meta.archived { "true" } else { "false" },
            ),
            tantivy::schema::IndexRecordOption::Basic,
        )),
    ]);
    if !searcher
        .search(&unchanged, &TopDocs::with_limit(1).order_by_score())
        .map_err(|e| e.to_string())?
        .is_empty()
    {
        return Ok(());
    }
    let records = searcher
        .search(
            &query,
            &TopDocs::with_limit(MAX_DOCUMENT_TOKENS.div_ceil(PASSAGE_WORDS) + 2).order_by_score(),
        )
        .map_err(|e| e.to_string())?;
    let folder = folders
        .folder_for(&meta.id)
        .map_err(|e| e.to_string())?
        .map(|id| folders.ancestors_including(Some(&id)))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.name)
        .collect::<Vec<_>>()
        .join(" / ");
    let mut writer = JoinedWriter::new(index.writer(20_000_000).map_err(|e| e.to_string())?, work);
    writer.delete_term(key);
    for (_, address) in records {
        let old: TantivyDocument = searcher.doc(address).map_err(|e| e.to_string())?;
        let mut record = doc!(f("document_key")=>meta.id.clone(),f("document_order")=>catalogue::sort_key(meta),f("archived")=>if meta.archived{"true"}else{"false"});
        if let Some(coverage) = old.get_first(f("coverage")).and_then(|v| v.as_str()) {
            record.add_text(f("coverage"), coverage);
        } else {
            record.add_text(f("title"), meta.title.nfc().collect::<String>());
            record.add_text(f("folder"), folder.nfc().collect::<String>());
            if let Some(text) = old.get_first(f("passage_text")).and_then(|v| v.as_str()) {
                record.add_text(f("body"), text);
                record.add_text(f("passage_text"), text);
            }
        }
        writer.add_document(record).map_err(|e| e.to_string())?;
    }
    let payload = index
        .load_metas()
        .map_err(|e| e.to_string())?
        .payload
        .ok_or("missing coverage payload")?;
    let manifest: Manifest = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
    commit_manifest(&mut writer, &manifest)?;
    writer.finish()?;
    index.reader.reload().map_err(|e| e.to_string())
}

/// Split canonical visible prose on the same alphanumeric token boundary used
/// by Tantivy's simple tokenizer. Both token cardinality and individual
/// passage bytes are bounded before any record reaches the writer.
fn bounded_passages(text: &str) -> Result<Vec<String>, ExclusionReason> {
    let mut tokens = Vec::<(usize, usize)>::new();
    let mut start = None;
    for (offset, character) in text.char_indices() {
        if character.is_alphanumeric() {
            start.get_or_insert(offset);
        } else if let Some(token_start) = start.take() {
            tokens.push((token_start, offset));
            if tokens.len() > MAX_DOCUMENT_TOKENS {
                return Err(ExclusionReason::TokenLimit);
            }
        }
    }
    if let Some(token_start) = start {
        tokens.push((token_start, text.len()));
    }
    if tokens.len() > MAX_DOCUMENT_TOKENS {
        return Err(ExclusionReason::TokenLimit);
    }
    let mut passages = Vec::with_capacity(tokens.len().div_ceil(PASSAGE_WORDS));
    for chunk in tokens.chunks(PASSAGE_WORDS) {
        let passage = &text[chunk[0].0..chunk[chunk.len() - 1].1];
        if passage.len() > MAX_PASSAGE_BYTES {
            return Err(ExclusionReason::PassageLimit);
        }
        passages.push(passage.to_string());
    }
    Ok(passages)
}

fn query_terms(query: &str) -> Vec<String> {
    query
        .trim_matches('"')
        .split_whitespace()
        .map(|term| {
            term.trim_matches(|c: char| !c.is_alphanumeric())
                .nfc()
                .collect::<String>()
                .to_lowercase()
        })
        .filter(|term| !term.is_empty())
        .collect()
}

fn quoted_phrases(query: &str) -> Vec<String> {
    let mut phrases = Vec::new();
    let mut remainder = query;
    while let Some(start) = remainder.find('"') {
        remainder = &remainder[start + 1..];
        let Some(end) = remainder.find('"') else {
            break;
        };
        let phrase = normalized_lower(remainder[..end].trim());
        if !phrase.is_empty() {
            phrases.push(phrase);
        }
        remainder = &remainder[end + 1..];
    }
    phrases
}

fn normalized_lower(value: &str) -> String {
    value.nfc().collect::<String>().to_lowercase()
}

fn snippet(text: &str, terms: &[String]) -> Vec<SnippetFragment> {
    let lower = text.to_lowercase();
    let Some((start, term)) = terms
        .iter()
        .filter_map(|term| lower.find(term).map(|start| (start, term)))
        .min_by_key(|(start, _)| *start)
    else {
        let chars = text.chars().take(MAX_SNIPPET_CHARS).collect::<String>();
        return vec![SnippetFragment {
            text: chars,
            highlighted: false,
        }];
    };
    let end = start + term.len();
    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        let chars = text.chars().take(MAX_SNIPPET_CHARS).collect::<String>();
        return vec![SnippetFragment {
            text: chars,
            highlighted: false,
        }];
    }
    let match_start = text[..start].chars().count();
    let match_len = text[start..end].chars().count();
    let total = text.chars().count();
    let before = (MAX_SNIPPET_CHARS.saturating_sub(match_len)) / 2;
    let window_start = match_start.saturating_sub(before);
    let window_end = (window_start + MAX_SNIPPET_CHARS).min(total);
    let window_start = window_end.saturating_sub(MAX_SNIPPET_CHARS);
    let chars = text.chars().collect::<Vec<_>>();
    let prefix = chars[window_start..match_start].iter().collect::<String>();
    let matched = chars[match_start..match_start + match_len]
        .iter()
        .collect::<String>();
    let suffix = chars[match_start + match_len..window_end]
        .iter()
        .collect::<String>();
    vec![
        SnippetFragment {
            text: prefix,
            highlighted: false,
        },
        SnippetFragment {
            text: matched,
            highlighted: true,
        },
        SnippetFragment {
            text: suffix,
            highlighted: false,
        },
    ]
}

impl Manifest {
    fn new(total_documents: usize, exclusion_reasons: ExclusionCounts) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            projection_version: PROJECTION_VERSION,
            tokenizer_version: TOKENIZER_VERSION,
            total_documents,
            exclusion_reasons,
        }
    }
    fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION
            || self.projection_version != PROJECTION_VERSION
            || self.tokenizer_version != TOKENIZER_VERSION
            || self.exclusion_reasons.total() > self.total_documents
        {
            return Err("search index version or coverage is incompatible".into());
        }
        Ok(())
    }
}

impl ExclusionCounts {
    fn adjust(&mut self, reason: ExclusionReason, add: bool) -> Result<(), String> {
        let slot = match reason {
            ExclusionReason::Unreadable => &mut self.unreadable,
            ExclusionReason::TooLarge => &mut self.too_large,
            ExclusionReason::TokenLimit => &mut self.token_limit,
            ExclusionReason::PassageLimit => &mut self.passage_limit,
            ExclusionReason::ProjectionFailed => &mut self.projection_failed,
        };
        *slot = if add {
            slot.checked_add(1)
        } else {
            slot.checked_sub(1)
        }
        .ok_or("invalid search exclusion count")?;
        Ok(())
    }
}

fn commit_manifest(writer: &mut tantivy::IndexWriter, manifest: &Manifest) -> Result<(), String> {
    manifest.validate()?;
    let mut commit = writer.prepare_commit().map_err(|e| e.to_string())?;
    commit.set_payload(&serde_json::to_string(manifest).map_err(|e| e.to_string())?);
    commit.commit().map_err(|e| e.to_string())?;
    Ok(())
}

// Static compatibility header is written once per rebuilt generation. Dynamic
// coverage lives only in the atomic Tantivy commit payload, never a second file.
fn write_header(path: &Path) -> Result<(), String> {
    fs::write(
        path.join(MANIFEST_NAME),
        serde_json::to_vec(&Manifest::new(0, ExclusionCounts::default()))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn read_manifest(path: &Path) -> Result<Manifest, String> {
    let header: Manifest =
        serde_json::from_slice(&fs::read(path.join(MANIFEST_NAME)).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    header.validate()?;
    let index = Index::open_in_dir(path).map_err(|e| e.to_string())?;
    let payload = index
        .load_metas()
        .map_err(|e| e.to_string())?
        .payload
        .ok_or("search commit has no coverage")?;
    let manifest: Manifest = serde_json::from_str(&payload).map_err(|e| e.to_string())?;
    manifest.validate()?;
    Ok(manifest)
}

fn coverage(index: &CommittedIndex, id: &str) -> Result<Option<Option<ExclusionReason>>, String> {
    use tantivy::query::{BooleanQuery, Occur, RegexQuery, TermQuery};
    let schema = index.schema();
    let field = schema.get_field("coverage").unwrap();
    let query = BooleanQuery::new(vec![
        (
            Occur::Must,
            Box::new(TermQuery::new(
                tantivy::Term::from_field_text(schema.get_field("document_key").unwrap(), id),
                tantivy::schema::IndexRecordOption::Basic,
            )),
        ),
        (
            Occur::Must,
            Box::new(RegexQuery::from_pattern(".*", field).map_err(|e| e.to_string())?),
        ),
    ]);
    let searcher = index.reader().map_err(|e| e.to_string())?.searcher();
    let matches = searcher
        .search(&query, &TopDocs::with_limit(1).order_by_score())
        .map_err(|e| e.to_string())?;
    let Some((_, address)) = matches.first() else {
        return Ok(None);
    };
    let record: TantivyDocument = searcher.doc(*address).map_err(|e| e.to_string())?;
    let reason = serde_json::from_str(
        record
            .get_first(field)
            .and_then(|v| v.as_str())
            .ok_or("missing document coverage")?,
    )
    .map_err(|e| e.to_string())?;
    Ok(Some(reason))
}

fn manifest_exclusions(path: &Path) -> Option<ExclusionCounts> {
    read_manifest(path).ok().map(|m| m.exclusion_reasons)
}

fn classify_failure(error: &str) -> SearchFailureCategory {
    let lower = error.to_ascii_lowercase();
    if lower.contains("permission")
        || lower.contains("read-only")
        || lower.contains("no such file")
        || lower.contains("not a directory")
    {
        SearchFailureCategory::StorageUnavailable
    } else if lower.contains("index")
        || lower.contains("manifest")
        || lower.contains("schema")
        || lower.contains("tantivy")
    {
        SearchFailureCategory::IndexCorrupt
    } else {
        SearchFailureCategory::Unknown
    }
}

impl DocumentSearchService {
    /// Issue #1169: Windows cannot move or remove a profile folder while the
    /// search index or catalogue keeps its files mapped. A profile kept
    /// closed releases both; recovery schedules the rebuild that reopens them.
    pub(crate) fn release_files(&self) {
        #[cfg(windows)]
        {
            let released = self
                .state
                .lock()
                .expect("search state lock poisoned")
                .index
                .take();
            drop(released);
            let released = self.catalogue.lock().expect("catalogue lock").take();
            drop(released);
        }
    }
}

/// Publish a rebuilt generation: the active folder moves aside, the staging
/// folder takes its name, and the old one is removed when nothing holds it.
fn swap_generation(staging: &Path, active: &Path, old: &Path) -> Result<(), String> {
    if active.exists() {
        rename_settled(active, old)?;
    }
    if let Err(error) = rename_settled(staging, active) {
        if old.exists() {
            let _ = rename_settled(old, active);
        }
        return Err(error);
    }
    if old.exists() {
        // A search still reading the old generation keeps it on Windows; the
        // next start removes what is left.
        let _ = fs::remove_dir_all(old);
    }
    Ok(())
}

/// Issue #1169: Windows refuses to rename a folder while a search that began
/// before the swap still maps its files; such a search ends within moments.
fn rename_settled(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut attempt = 0;
        loop {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(error)
                    if error.kind() == std::io::ErrorKind::PermissionDenied && attempt < 50 =>
                {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to).map_err(|error| error.to_string())
    }
}

fn open_healthy(path: &Path) -> Result<(CommittedIndex, bool), String> {
    let manifest = read_manifest(path)?;
    if manifest.schema_version != SCHEMA_VERSION
        || manifest.projection_version != PROJECTION_VERSION
        || manifest.tokenizer_version != TOKENIZER_VERSION
    {
        return Err("search index version is incompatible".to_string());
    }
    let partial = manifest.exclusion_reasons.total() != 0;
    Index::open_in_dir(path)
        .map_err(|error| error.to_string())
        .and_then(|index| CommittedIndex::new(index).map(|index| (index, partial)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    // Test-only one-shot observation of the actual captured pending-ID phase.
    // It has no shipped state, API, wait or retry policy.
    thread_local! {
        static CAPTURED_QUERY_OBSERVER: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }
    pub(super) fn observe_captured_query() {
        CAPTURED_QUERY_OBSERVER.with(|slot| {
            let observer = slot.borrow_mut().take();
            if let Some(observer) = observer {
                observer();
            }
        });
    }

    fn fixture() -> (
        TempDir,
        Arc<DocumentStore>,
        Arc<FolderIndex>,
        Arc<DocumentSearchService>,
        String,
    ) {
        let root = TempDir::new().expect("temporary identity");
        let store = Arc::new(
            DocumentStore::new(root.path().join("documents"), "identity-a".into()).expect("store"),
        );
        let folders = Arc::new(FolderIndex::new(root.path()).expect("folders"));
        let folder = folders.create(None, "Plans").expect("folder");
        let meta = store
            .create("Quarterly roadmap", "plain", "")
            .expect("document");
        folders
            .assign(&meta.id, Some(&folder.id))
            .expect("assignment");
        store.update(&meta.id, None, Some("<p>The launch sequence has a silver compass.</p><script>javascriptsearchpoison</script>"), "", None).expect("body");
        let service = DocumentSearchService::open(
            root.path(),
            "identity-a".into(),
            store.clone(),
            folders.clone(),
        );
        (root, store, folders, service, meta.id)
    }

    #[test]
    fn ut_pap_535_captured_pending_body_cannot_become_complete_after_acknowledgement() {
        // CONFORMANCE: REQ-PAP-301 / UT-PAP-535
        // COUNTEREXAMPLE: the actual query excludes a captured pending body,
        // then a real archive upsert/ack makes its empty result falsely complete.
        fn status(health: SearchHealth) -> SearchStatus {
            SearchStatus {
                health,
                generation: 0,
                phase: None,
                processed_documents: 0,
                total_documents: None,
                excluded_documents: 0,
                exclusion_reasons: ExclusionCounts::default(),
                retryable: false,
                failure_category: None,
            }
        }
        fn response_fields(response: &IdentitySearchResponse, health: SearchHealth) {
            assert_eq!(response.health, health);
            assert_eq!(response.status, status(health.clone()));
            assert_eq!(response.content_complete, health == SearchHealth::Ready);
            assert!(!response.has_more);
            let value = serde_json::to_value(response).unwrap();
            let mut keys = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            keys.sort();
            assert_eq!(
                keys,
                [
                    "content_complete",
                    "has_more",
                    "health",
                    "results",
                    "status"
                ]
            );
            assert_eq!(
                value["status"],
                serde_json::json!({"health":health,"generation":0,"phase":null,
                "processed_documents":0,"total_documents":null,"excluded_documents":0,
                "exclusion_reasons":{"unreadable":0,"too_large":0,"token_limit":0,"passage_limit":0,"projection_failed":0},
                "retryable":false,"failure_category":null})
            );
            let complete = crate::library_search::search_identity_completeness(
                &response.status,
                &crate::library_search::SearchQueryOutcome::Complete,
            );
            assert_eq!(
                complete,
                (response.content_complete, response.content_complete)
            );
        }
        fn result_fields(
            result: &SearchResult,
            id: &str,
            label: &str,
            modified: &str,
            kind: &str,
            archived: bool,
        ) {
            assert_eq!(result.document_id, id);
            assert_eq!(result.title, "Quarterly roadmap");
            assert_eq!(result.identity_ref, "identity-a");
            assert_eq!(result.identity_label, label);
            assert_eq!(result.folder_path, "Plans");
            assert_eq!(result.modified_at, modified);
            assert_eq!(result.archived, archived);
            assert!(!result.immutable);
            assert_eq!(result.match_kind, kind);
            assert!(result.score.is_finite() && result.score > 0.0);
            let value = serde_json::to_value(result).unwrap();
            let mut keys = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            keys.sort();
            let mut expected = vec![
                "archived",
                "document_id",
                "folder_path",
                "identity_label",
                "identity_ref",
                "immutable",
                "match_kind",
                "modified_at",
                "score",
                "title",
            ];
            if kind == "body" {
                expected.push("snippet");
                expected.sort();
                let fragments = result
                    .snippet
                    .as_ref()
                    .expect("complete structured snippet");
                assert_eq!(
                    fragments
                        .iter()
                        .map(|f| f.text.as_str())
                        .collect::<String>(),
                    "The launch sequence has a silver compass"
                );
                assert_eq!(
                    fragments
                        .iter()
                        .filter(|f| f.highlighted)
                        .map(|f| f.text.as_str())
                        .collect::<Vec<_>>(),
                    ["silver"]
                );
                assert_eq!(
                    serde_json::to_value(fragments).unwrap(),
                    serde_json::json!([
                        {"text":"The launch sequence has a ","highlighted":false},
                        {"text":"silver","highlighted":true},
                        {"text":" compass","highlighted":false}
                    ])
                );
            } else {
                assert_eq!(result.score, 10_000.0);
                assert!(result.snippet.is_none());
            }
            assert_eq!(keys, expected);
        }
        fn package(path: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
            fn read(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
                for entry in fs::read_dir(path).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        read(root, &path, files);
                    } else {
                        files.insert(
                            path.strip_prefix(root).unwrap().to_path_buf(),
                            fs::read(path).unwrap(),
                        );
                    }
                }
            }
            let mut files = BTreeMap::new();
            read(path, path, &mut files);
            files
        }
        for (query, include_archived, label, kind) in [
            ("silver compass", true, "Personal", "body"),
            ("silver compass", true, "Work identity", "body"),
            ("Quarterly roadmap", true, "Work identity", "exact_title"),
            ("silver compass", false, "Personal", "body"),
        ] {
            let (root, store, folders, initial, id) = fixture();
            initial.rebuild().unwrap();
            let service = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders,
            );
            assert_eq!(service.status(), status(SearchHealth::Ready));
            let before = service.search(query, include_archived, 20, label).unwrap();
            response_fields(&before, SearchHealth::Ready);
            assert_eq!(before.results.len(), 1);
            let original = store.read_meta(&id).unwrap();
            result_fields(
                &before.results[0],
                &id,
                label,
                &original.modified,
                kind,
                false,
            );
            store.set_archived(&id, true, None).unwrap();
            assert_eq!(changes::snapshot(root.path()).unwrap().len(), 1);
            let saved = package(&root.path().join("documents").join(&id));
            let archive = store.read_meta(&id).unwrap();
            let timeline = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let observed = timeline.clone();
            let maintain = service.clone();
            let document_id = id.clone();
            let profile = root.path().to_path_buf();
            CAPTURED_QUERY_OBSERVER.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    observed.borrow_mut().push("captured pending query");
                    assert_eq!(changes::snapshot(&profile).unwrap().len(), 1);
                    maintain.upsert(&document_id).unwrap();
                    assert!(changes::snapshot(&profile).unwrap().is_empty());
                    assert_eq!(maintain.status(), status(SearchHealth::Ready));
                    observed
                        .borrow_mut()
                        .push("actual archive commit acknowledged");
                }))
            });
            let captured = service.search(query, include_archived, 20, label).unwrap();
            assert_eq!(
                *timeline.borrow(),
                [
                    "captured pending query",
                    "actual archive commit acknowledged"
                ]
            );
            assert!(
                !captured.content_complete,
                "captured skipped body cannot become complete after live acknowledgement"
            );
            response_fields(&captured, SearchHealth::Partial);
            assert_eq!(service.status(), status(SearchHealth::Ready));
            if kind == "exact_title" {
                assert_eq!(captured.results.len(), 1);
                result_fields(
                    &captured.results[0],
                    &id,
                    label,
                    &archive.modified,
                    kind,
                    true,
                );
            } else {
                assert!(captured.results.is_empty());
            }
            let subsequent = service.search(query, include_archived, 20, label).unwrap();
            response_fields(&subsequent, SearchHealth::Ready);
            if include_archived {
                assert_eq!(subsequent.results.len(), 1);
                result_fields(
                    &subsequent.results[0],
                    &id,
                    label,
                    &archive.modified,
                    kind,
                    true,
                );
            } else {
                assert!(subsequent.results.is_empty());
            }
            assert_eq!(
                package(&root.path().join("documents").join(&id)),
                saved,
                "query and index maintenance preserve every authored/style/history byte"
            );
        }
        // Existing non-Ready status and failure diagnostics remain authoritative.
        for health in [SearchHealth::Dirty, SearchHealth::Failed] {
            let (root, store, folders, initial, id) = fixture();
            initial.rebuild().unwrap();
            let service = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders,
            );
            store.set_archived(&id, true, None).unwrap();
            let saved = package(&root.path().join("documents").join(&id));
            let maintain = service.clone();
            let document_id = id.clone();
            let terminal = health.clone();
            CAPTURED_QUERY_OBSERVER.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    maintain.upsert(&document_id).unwrap();
                    if terminal == SearchHealth::Failed {
                        maintain.fail_incremental("permission denied".into());
                    } else {
                        maintain.mark_dirty("permission denied".into());
                    }
                }))
            });
            let response = service
                .search("silver compass", true, 20, "Work identity")
                .unwrap();
            let mut expected = status(health.clone());
            expected.retryable = health == SearchHealth::Failed;
            expected.failure_category = Some(SearchFailureCategory::StorageUnavailable);
            assert_eq!(response.status, expected);
            assert_eq!(response.health, health);
            assert!(!response.content_complete);
            assert!(!response.has_more);
            assert!(response.results.is_empty());
            assert_eq!(
                serde_json::to_value(&response).unwrap(),
                serde_json::json!({
                    "health":health,"status":{"health":health,"generation":0,"phase":null,
                    "processed_documents":0,"total_documents":null,"excluded_documents":0,
                    "exclusion_reasons":{"unreadable":0,"too_large":0,"token_limit":0,"passage_limit":0,"projection_failed":0},
                    "retryable":health==SearchHealth::Failed,"failure_category":"storage_unavailable"},
                    "content_complete":false,"has_more":false,"results":[]
                })
            );
            assert_eq!(service.status(), expected);
            assert_eq!(
                crate::library_search::search_identity_completeness(
                    &response.status,
                    &crate::library_search::SearchQueryOutcome::Complete
                ),
                (false, false)
            );
            assert!(changes::snapshot(root.path()).unwrap().is_empty());
            assert_eq!(package(&root.path().join("documents").join(&id)), saved);
        }
        for pending in [false, true] {
            let (root, store, folders, initial, id) = fixture();
            initial.rebuild().unwrap();
            let service = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders,
            );
            if pending {
                store.set_archived(&id, true, None).unwrap();
            }
            let saved = package(&root.path().join("documents").join(&id));
            for query in ["", " \n\t ", "???"] {
                let called = std::rc::Rc::new(std::cell::Cell::new(false));
                let observed = called.clone();
                CAPTURED_QUERY_OBSERVER
                    .with(|slot| *slot.borrow_mut() = Some(Box::new(move || observed.set(true))));
                let empty = service.search(query, true, 20, "Work identity").unwrap();
                response_fields(
                    &empty,
                    if pending {
                        SearchHealth::Partial
                    } else {
                        SearchHealth::Ready
                    },
                );
                assert!(empty.results.is_empty());
                assert!(!called.get());
                assert!(CAPTURED_QUERY_OBSERVER
                    .with(|slot| slot.borrow_mut().take())
                    .is_some());
            }
            assert!(service
                .search(&"x".repeat(MAX_QUERY_CHARS + 1), true, 20, "Personal")
                .unwrap_err()
                .contains("256"));
            let before_refusal = service.status();
            assert!(service
                .search("\"unfinished", true, 20, "Work identity")
                .is_err());
            assert_eq!(service.status(), before_refusal);
            let budget = QueryBudget::interactive();
            budget.cancel();
            assert!(service
                .search_with_budget("silver compass", true, 20, "Work identity", &budget)
                .unwrap_err()
                .contains("deadline exceeded"));
            assert_eq!(package(&root.path().join("documents").join(&id)), saved);
            assert_eq!(changes::has_pending(root.path()).unwrap(), pending);
        }
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: failed metadata repair discards the healthy body reader,
    // acknowledges pending membership, or Retry replaces body-index files.
    #[tokio::test]
    async fn ut_pap_628_metadata_failure_retry_preserves_body_reader() {
        let (root, store, folders, service, id) = fixture();
        service.rebuild().unwrap();
        // One search service owns a profile; the builder closes before the
        // reopened one repairs (Windows cannot move folders another holds).
        drop(service);
        let service =
            DocumentSearchService::open(root.path(), "identity-a".into(), store, folders.clone());
        let body_path = root.path().join("derived/search-v1/meta.json");
        let body_before = std::fs::read(&body_path).unwrap();
        let metadata = root.path().join("documents").join(&id).join("meta.json");
        let original = std::fs::read(&metadata).unwrap();
        folders.assign(&id, None).unwrap();
        *service.catalogue.lock().unwrap() = None;
        std::fs::write(&metadata, b"invalid metadata").unwrap();
        service.schedule_catalogue_repair();
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if !service.state.lock().unwrap().scheduled {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(service.status().health, SearchHealth::Failed);
        assert!(
            service.state.lock().unwrap().index.is_some(),
            "metadata failure retains body reader"
        );
        assert!(changes::has_pending(root.path()).unwrap());
        std::fs::write(metadata, original).unwrap();
        service.retry();
        for _ in 0..500 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if !service.state.lock().unwrap().scheduled
                && !changes::has_pending(root.path()).unwrap()
            {
                break;
            }
        }
        assert_eq!(service.status().health, SearchHealth::Ready);
        assert!(!changes::has_pending(root.path()).unwrap());
        assert_eq!(
            std::fs::read(body_path).unwrap(),
            body_before,
            "Retry never rebuilds healthy document bodies"
        );
        assert!(service
            .search("silver compass", false, 20, "Personal")
            .unwrap()
            .results
            .iter()
            .any(|r| r.document_id == id));
    }

    #[test]
    fn ut_pap_629_moves_legacy_search_state_outside_the_library() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: production search writes catalogue or pending bytes
        // beneath the protected identity root after one-time migration.
        let profile = TempDir::new().unwrap();
        let local = TempDir::new().unwrap();
        let legacy = profile.path().join("derived");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("migration-marker"), b"legacy").unwrap();
        let derived = local.path().join("fingerprint");
        let store = Arc::new(
            DocumentStore::new(profile.path().join("documents"), "identity-a".into()).unwrap(),
        );
        let folders = Arc::new(FolderIndex::new(profile.path()).unwrap());
        let _service = DocumentSearchService::open_at(
            profile.path(),
            &derived,
            "identity-a".into(),
            store,
            folders,
        );
        assert!(!legacy.exists());
        assert_eq!(
            fs::read(derived.join("migration-marker")).unwrap(),
            b"legacy"
        );
        changes::locked(profile.path(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", |key| {
            changes::record(key, true).map(|_| ())
        })
        .unwrap();
        assert!(derived.join("search-pending-v1").exists());
        assert!(!profile.path().join("derived").exists());
    }

    #[tokio::test]
    async fn ut_pap_629_missing_catalogue_rebuilds_without_failing_startup() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-629
        // COUNTEREXAMPLE: deleting disposable catalogue bytes propagates raw
        // ENOENT into startup or presents an empty library as ready.
        let (root, store, folders, service, id) = fixture();
        service.rebuild().unwrap();
        let folder = folders.folder_for(&id).unwrap().unwrap();
        let service = DocumentSearchService::open(root.path(), "identity-a".into(), store, folders);
        assert!(service
            .window(Some(&folder), false, None, 50)
            .unwrap()
            .documents
            .iter()
            .any(|document| document.id == id));
        std::fs::remove_dir_all(root.path().join("derived/search-catalogue-v2")).unwrap();

        let rebuilding = service
            .window(Some(&folder), false, None, 50)
            .expect("catalogue loss is a rebuildable not-ready state");
        assert!(!rebuilding.ready);
        assert!(rebuilding.documents.is_empty());
        assert!(rebuilding.folders.is_empty());
        assert!(rebuilding.next_cursor.is_none());

        for _ in 0..500 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if !service.state.lock().unwrap().scheduled {
                break;
            }
        }
        let ready = service.window(Some(&folder), false, None, 50).unwrap();
        assert!(ready.ready);
        assert!(ready.documents.iter().any(|document| document.id == id));
    }

    #[test]
    fn ut_pap_535_interactive_search_waits_until_completion_or_cancellation() {
        // CONFORMANCE: REQ-PAP-304 / UT-PAP-535
        // COUNTEREXAMPLE: the 100 ms performance target expires a useful query,
        // or explicit cancellation fails to stop subsequent work.
        let budget = QueryBudget::interactive();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(budget.check().is_ok());
        budget.cancel();
        assert!(budget.check().is_err());
    }

    #[test]
    fn ut_pap_628_common_terms_authenticate_only_ranked_results() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a three-result request authenticates 200 body matches
        // before ranking, drops the precise title, or shows unauthenticated data.
        use crate::document_store::repository::take_search_work;
        let (root, store, folders, service, id) = fixture();
        let template = store.read_meta(&id).unwrap();
        let mut oracle = Vec::new();
        for n in 0..220 {
            let mut meta = template.clone();
            meta.id = format!("01234567-{n:032x}");
            meta.title = format!("Common document {n:05}");
            let dir = root.path().join("documents").join(&meta.id);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("meta.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
            std::fs::write(
                dir.join("document.html"),
                crate::document_store::render::render_standalone(
                    &meta,
                    &format!("<p>{}</p>", "common document content ".repeat(5000)),
                    "",
                ),
            )
            .unwrap();
            oracle.push(meta);
        }
        service.rebuild().unwrap();
        let service =
            DocumentSearchService::open(root.path(), "identity-a".into(), store.clone(), folders);
        assert_eq!(service.status().health, SearchHealth::Ready);
        assert_eq!(
            service.status().excluded_documents,
            0,
            "all real stored bodies must be indexed"
        );
        take_search_work();
        let broad = service.search("content", false, 50, "Personal").unwrap();
        assert_eq!(
            broad.results.len(),
            50,
            "body-only common term exercises the full result limit"
        );
        assert!(broad.has_more, "distinct unreturned matches are disclosed");
        assert_eq!(
            broad
                .results
                .iter()
                .map(|r| &r.document_id)
                .collect::<Vec<_>>(),
            oracle[..50].iter().map(|m| &m.id).collect::<Vec<_>>(),
            "repeated passages cannot suppress stable document ties"
        );
        assert!(broad
            .results
            .iter()
            .all(|r| r.match_kind == "body" && r.snippet.is_some()));
        assert_eq!(
            take_search_work(),
            [0, 50, 0],
            "broad queries read only selected metadata, no bodies or listings"
        );
        let found = service
            .search("Common document", false, 3, "Personal")
            .unwrap();
        assert_eq!(
            take_search_work(),
            [0, 3, 0],
            "only requested metadata may cross source boundary"
        );
        for (result, expected) in found.results.iter().zip(oracle.iter()) {
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::json!({
                    "document_id": expected.id, "title": expected.title, "identity_ref":"identity-a",
                    "identity_label":"Personal", "folder_path":"", "modified_at":expected.modified,
                    "archived":false, "immutable":false, "match_kind":"title_or_folder", "score":5000.0,
                })
            );
        }
        assert_eq!(found.results.len(), 3);
        take_search_work();
        // CONFORMANCE: REQ-PAP-300 / UT-PAP-531
        // COUNTEREXAMPLE: OR eligibility returns 49 unrelated common-word
        // bodies for one precise title and spends its authentication budget.
        let exact = service
            .search("Common document 00219", false, 50, "Personal")
            .unwrap();
        assert_eq!(
            exact.results.len(),
            1,
            "all ordinary query terms are required"
        );
        assert!(
            !exact.has_more,
            "exactly the available results do not invent overflow"
        );
        assert!(
            !service
                .search("absentword", false, 50, "Personal")
                .unwrap()
                .has_more
        );
        assert_eq!(take_search_work(), [0, 1, 0]);
        assert_eq!(exact.results[0].document_id, oracle[219].id);
        assert_eq!(exact.results[0].match_kind, "exact_title");
        assert!(service
            .search("content absentword", false, 50, "Personal")
            .unwrap()
            .results
            .is_empty());
        let phrase = service
            .search("\"silver compass\"", false, 50, "Personal")
            .unwrap();
        assert_eq!(phrase.results.len(), 1);
        assert_eq!(phrase.results[0].document_id, id);
        assert!(service
            .search("\"compass silver\"", false, 50, "Personal")
            .unwrap()
            .results
            .is_empty());
        assert_eq!(
            service
                .search("silver OR content", false, 50, "Personal")
                .unwrap()
                .results
                .len(),
            50
        );
        store.set_archived(&oracle[0].id, true, None).unwrap();
        take_search_work();
        let active = service
            .search("Common document", false, 3, "Personal")
            .unwrap();
        assert_eq!(
            active
                .results
                .iter()
                .map(|r| &r.document_id)
                .collect::<Vec<_>>(),
            oracle[1..4].iter().map(|m| &m.id).collect::<Vec<_>>()
        );
        assert_eq!(
            take_search_work(),
            [0, 4, 0],
            "one pending change plus three selected results"
        );
        // CONFORMANCE: REQ-PAP-300 / UT-PAP-531
        // COUNTEREXAMPLE: archived leaders consume distinct result capacity,
        // or metadata-only archive rereads the authoritative body.
        service.upsert(&oracle[0].id).unwrap();
        assert_eq!(take_search_work(), [0, 1, 0]);
        let filtered = service.search("content", false, 50, "Personal").unwrap();
        assert_eq!(
            filtered
                .results
                .iter()
                .map(|r| &r.document_id)
                .collect::<Vec<_>>(),
            oracle[1..51].iter().map(|m| &m.id).collect::<Vec<_>>()
        );
        assert!(filtered.has_more);
        assert!(
            !service
                .search("Common document 00219", false, 1, "Personal")
                .unwrap()
                .has_more
        );

        std::fs::write(
            root.path()
                .join("documents")
                .join(&oracle[1].id)
                .join("meta.json"),
            "corrupt selected metadata",
        )
        .unwrap();
        assert!(service
            .search("Common document", false, 3, "Personal")
            .is_err());
    }

    #[test]
    fn ut_pap_628_search_reads_only_candidates_and_changed_document() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: query or single replacement enumerates the library,
        // reads an unrelated body, rewrites the growing manifest, loses an edit
        // across restart, or archive/folder rename rereads document bodies.
        use crate::document_store::repository::take_search_work;
        for count in [8, 1024] {
            let (root, store, folders, service, id) = fixture();
            let template = store.read_meta(&id).unwrap();
            for n in 1..count {
                let mut meta = template.clone();
                meta.id = format!("01234567-{n:032x}");
                meta.title = format!("Unrelated item {n}");
                let directory = root.path().join("documents").join(&meta.id);
                std::fs::create_dir(&directory).unwrap();
                std::fs::write(
                    directory.join("meta.json"),
                    serde_json::to_vec(&meta).unwrap(),
                )
                .unwrap();
                std::fs::write(
                    directory.join("document.html"),
                    crate::document_store::render::render_standalone(&meta, "<p>unrelated</p>", ""),
                )
                .unwrap();
            }
            service.rebuild().unwrap();
            // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
            // COUNTEREXAMPLE: browsing reads every package/body, duplicates a
            // cursor page, hides folders, or treats an archived row as active.
            take_search_work();
            let first = service.window(None, false, None, 3).unwrap();
            // The extra read confirms the next package exists, so an absent
            // sentinel cannot advertise an empty following page.
            assert_eq!(take_search_work(), [0, 4, 0], "{count}: first window");
            assert!(first.ready);
            assert_eq!(first.documents.len(), 3);
            assert_eq!(first.folders.len(), 1);
            assert_eq!(first.folders[0].name, "Plans");
            assert_eq!(first.folders[0].count, 1);
            assert!(!first.folders[0].has_children);
            let next = service
                .window(None, false, first.next_cursor.as_deref(), 3)
                .unwrap();
            assert_eq!(take_search_work(), [0, 4, 0]);
            assert!(next
                .documents
                .iter()
                .all(|m| first.documents.iter().all(|f| f.id != m.id)));
            let folder_window = service
                .window(Some(&first.folders[0].id), false, None, 50)
                .unwrap();
            assert_eq!(take_search_work(), [0, 1, 0]);
            assert_eq!(folder_window.documents[0].id, id);
            assert!(folder_window.next_cursor.is_none());
            assert!(folder_window.folders.is_empty());
            assert!(service.window(None, false, None, 0).is_err());
            assert!(service.window(None, false, Some("../escape"), 3).is_err());
            let service = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders.clone(),
            );
            let header = root.path().join("derived/search-v1/manifest.json");
            let before = std::fs::read(&header).unwrap();
            assert!(before.len() < 512);
            take_search_work();
            let found = service
                .search("Quarterly roadmap", false, 20, "Personal")
                .unwrap();
            assert_eq!(take_search_work(), [0, 1, 0], "{count}: query work");
            assert_eq!(found.results.len(), 1);
            assert_eq!(
                serde_json::to_value(&found.results[0]).unwrap(),
                serde_json::json!({
                    "document_id": id, "title": template.title, "identity_ref": "identity-a",
                    "identity_label": "Personal", "folder_path": "Plans", "modified_at": template.modified,
                    "archived": false, "immutable": false, "match_kind": "exact_title", "score": 10000.0,
                })
            );
            // An unrelated malformed package cannot turn an indexed query into a
            // complete-library parse or prevent the requested result from opening.
            let unrelated = root
                .path()
                .join("documents/01234567-00000000000000000000000000000001/meta.json");
            std::fs::write(&unrelated, "broken unrelated metadata").unwrap();
            take_search_work();
            assert_eq!(
                service
                    .search("roadmap", false, 20, "Personal")
                    .unwrap()
                    .results[0]
                    .document_id,
                id
            );
            assert_eq!(take_search_work(), [0, 1, 0]);
            store
                .update(
                    &id,
                    None,
                    Some("<p>replacement aurora beacon</p>"),
                    "",
                    None,
                )
                .unwrap();
            drop(service);
            let service = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders.clone(),
            );
            take_search_work();
            service.drain_pending().unwrap();
            assert_eq!(take_search_work(), [0, 1, 1], "{count}: restart replay");
            assert!(changes::snapshot(root.path()).unwrap().is_empty());
            assert_eq!(
                std::fs::read(&header).unwrap(),
                before,
                "static header never rewritten for mutation"
            );
            assert!(service
                .search("silver compass", false, 20, "Personal")
                .unwrap()
                .results
                .is_empty());
            assert_eq!(
                service
                    .search("aurora", false, 20, "Personal")
                    .unwrap()
                    .results[0]
                    .document_id,
                id
            );
            store.set_archived(&id, true, None).unwrap();
            take_search_work();
            let pending_archived = service
                .window(Some(&first.folders[0].id), false, None, 50)
                .unwrap();
            assert!(pending_archived.documents.is_empty());
            assert_eq!(take_search_work(), [0, 1, 0]);
            let included = service
                .window(Some(&first.folders[0].id), true, None, 50)
                .unwrap();
            assert_eq!(included.documents[0].id, id);
            assert!(included.documents[0].archived);
            assert_eq!(take_search_work(), [0, 1, 0]);
            service.upsert(&id).unwrap();
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: archive is metadata only"
            );
            assert!(service
                .search("roadmap", false, 20, "Personal")
                .unwrap()
                .results
                .is_empty());
            assert!(
                service
                    .search("roadmap", true, 20, "Personal")
                    .unwrap()
                    .results[0]
                    .archived
            );
            let folder = folders.folders().unwrap()[0].clone();
            folders.rename(&folder.id, "New folder").unwrap();
            take_search_work();
            service.schedule_folder_refresh();
            assert_eq!(
                service
                    .search("New folder", true, 20, "Personal")
                    .unwrap()
                    .results[0]
                    .folder_path,
                "New folder"
            );
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "folder labels do not reindex bodies"
            );
            let budget = QueryBudget::new(std::time::Duration::from_secs(1));
            budget.cancel();
            take_search_work();
            assert!(service
                .search_with_budget("roadmap", true, 20, "Personal", &budget)
                .is_err());
            assert_eq!(take_search_work(), [0, 0, 0]);
            store.delete(&id).unwrap();
            take_search_work();
            service.delete(&id).unwrap();
            assert_eq!(take_search_work(), [0, 1, 0]);
            assert!(service
                .search("roadmap", true, 20, "Personal")
                .unwrap()
                .results
                .is_empty());
            assert_eq!(
                read_manifest(&root.path().join("derived/search-v1"))
                    .unwrap()
                    .total_documents,
                count - 1
            );
        }
    }

    #[test]
    fn ut_pap_628_mention_offer_does_not_list_the_library() {
        // CONFORMANCE: REQ-PAP-153 / UT-PAP-628
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: typing @ lists every package, hides a folder document,
        // ranks a newer contains match ahead of an older prefix, or the next
        // page repeats the first page and rereads its packages.
        use crate::document_store::repository::take_search_work;
        for count in [8, 1024] {
            let (root, store, folders, service, existing) = fixture();
            let template = store.read_meta(&existing).unwrap();
            let folder = folders.folders().unwrap()[0].id.clone();
            let write = |id: &str, title: &str, modified: &str, archived: bool| {
                let mut meta = template.clone();
                meta.id = id.to_string();
                meta.title = title.to_string();
                meta.modified = modified.to_string();
                meta.archived = archived;
                let directory = root.path().join("documents").join(id);
                std::fs::create_dir(&directory).unwrap();
                std::fs::write(
                    directory.join("meta.json"),
                    serde_json::to_vec(&meta).unwrap(),
                )
                .unwrap();
                std::fs::write(
                    directory.join("document.html"),
                    crate::document_store::render::render_standalone(&meta, "<p>offer</p>", ""),
                )
                .unwrap();
            };
            let notes = "01234567-0000000000000000000000000000aa01";
            let contains = "01234567-0000000000000000000000000000aa02";
            let shelf = "01234567-0000000000000000000000000000aa03";
            let archived = "01234567-0000000000000000000000000000aa04";
            write(notes, "Notes from the shelf", "1000-01-01T00:00:00Z", false);
            write(contains, "Do not open", "9000-01-01T00:00:00Z", false);
            write(shelf, "Shelf copy", "8999-01-01T00:00:00Z", false);
            write(archived, "Notes archived", "9999-01-01T00:00:00Z", true);
            folders.assign(shelf, Some(&folder)).unwrap();
            for n in 1..=count {
                write(
                    &format!("01234567-{n:032x}"),
                    &format!("Unrelated item {n}"),
                    &format!("{:04}-06-01T00:00:00Z", 1000 + n),
                    false,
                );
            }
            service.rebuild().unwrap();
            let root_window = service.window(None, false, None, 8).unwrap();
            assert!(
                root_window.documents.iter().all(|meta| meta.id != shelf),
                "{count}: a folder document is not a root-window row"
            );
            take_search_work();
            let empty = service.mention_offer("", 8).unwrap();
            assert!(empty.ready);
            assert_eq!(empty.documents.len(), 8, "{count}: empty offer is bounded");
            assert_eq!(empty.documents[0].id, contains);
            assert_eq!(
                empty.documents[1].id, shelf,
                "{count}: folder documents are offered"
            );
            assert!(empty
                .documents
                .iter()
                .all(|meta| meta.id != archived && meta.id != notes));
            assert_eq!(
                take_search_work(),
                [0, 8, 0],
                "{count}: empty @ reads eight metadata files"
            );
            let typed = service.mention_offer("Not", 8).unwrap();
            assert_eq!(
                typed
                    .documents
                    .iter()
                    .map(|meta| meta.id.as_str())
                    .collect::<Vec<_>>(),
                vec![notes, contains],
                "{count}: older prefix outranks newer contains"
            );
            assert_eq!(
                take_search_work(),
                [0, 2, 0],
                "{count}: typed @ reads the two matches"
            );
            // CONFORMANCE: REQ-PAP-153 / UT-PAP-628
            // COUNTEREXAMPLE: the next page repeats the prefix match or reads every earlier package.
            let first_page = service.mention_offer_from("Not", 1, 0).unwrap();
            assert_eq!(first_page.documents[0].id, notes);
            assert!(
                first_page.has_more,
                "{count}: the prefix page has a following match"
            );
            assert_eq!(first_page.next_offset, 1);
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: the first page reads one metadata file"
            );
            let second_page = service
                .mention_offer_from("Not", 1, first_page.next_offset)
                .unwrap();
            assert_eq!(second_page.documents.len(), 1);
            assert_eq!(second_page.documents[0].id, contains);
            assert!(
                !second_page.has_more,
                "{count}: the contains page is the last match"
            );
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: the next page reads only its own metadata"
            );
            let spaced = service.mention_offer("notes from", 8).unwrap();
            assert_eq!(
                spaced
                    .documents
                    .iter()
                    .map(|meta| meta.id.as_str())
                    .collect::<Vec<_>>(),
                vec![notes]
            );
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: a spaced title reads one metadata file"
            );
            let pasted = service
                .resolve_pasted_mentions(
                    "See @Notes from the shelf today, and write name@example.com",
                )
                .unwrap();
            assert!(pasted.ready);
            assert_eq!(pasted.mentions.len(), 1);
            assert_eq!(pasted.mentions[0].title, "Notes from the shelf");
            assert_eq!(pasted.mentions[0].document_id, notes);
            let original = "See @Notes from the shelf today, and write name@example.com";
            let span = original
                .chars()
                .skip(pasted.mentions[0].start)
                .take(pasted.mentions[0].end - pasted.mentions[0].start)
                .collect::<String>();
            assert_eq!(span, "@Notes from the shelf");
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: a pasted title does not list the library"
            );
            std::fs::write(
                root.path()
                    .join("documents/01234567-00000000000000000000000000000001/meta.json"),
                "broken unrelated metadata",
            )
            .unwrap();
            assert_eq!(
                service.mention_offer("Not", 8).unwrap().documents[0].id,
                notes
            );
            assert_eq!(
                take_search_work(),
                [0, 2, 0],
                "{count}: an unread package cannot fail the offer"
            );
            changes::locked(root.path(), contains, |key| {
                changes::record(key, false).map(|_| ())
            })
            .unwrap();
            let mut renamed = store.read_meta(contains).unwrap();
            renamed.title = "Closed file".into();
            std::fs::write(
                root.path()
                    .join("documents")
                    .join(contains)
                    .join("meta.json"),
                serde_json::to_vec(&renamed).unwrap(),
            )
            .unwrap();
            take_search_work();
            let pending = service.mention_offer("closed", 8).unwrap();
            assert_eq!(pending.documents.len(), 1);
            assert_eq!(pending.documents[0].title, "Closed file");
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: a pending title is one metadata read"
            );
            let still_prefix = service.mention_offer("Not", 8).unwrap();
            assert_eq!(still_prefix.documents.len(), 1);
            assert_eq!(still_prefix.documents[0].id, notes);
            assert_eq!(
                take_search_work(),
                [0, 2, 0],
                "{count}: the stale catalogue title is not offered"
            );
            service.state.lock().unwrap().scheduled = true;
            *service.catalogue.lock().unwrap() = None;
            take_search_work();
            let preparing = service.mention_offer("", 8).unwrap();
            assert!(!preparing.ready);
            assert_eq!(preparing.documents.len(), 1);
            assert_eq!(preparing.documents[0].id, contains);
            assert_eq!(
                take_search_work(),
                [0, 1, 0],
                "{count}: a missing catalogue does not list packages"
            );
            assert!(service.mention_offer("Not", 0).is_err());
        }
    }

    #[test]
    fn ut_pap_628_mention_offer_on_ten_thousand_documents() {
        // CONFORMANCE: REQ-PAP-153 / UT-PAP-628
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an empty @, a spaced title, a pasted "@Research note 0159",
        // or the next page lists all 10,000 packages or rereads the first page.
        use crate::document_store::repository::take_search_work;
        let (root, store, _folders, service, existing) = fixture();
        let template = store.read_meta(&existing).unwrap();
        let write = |id: &str, title: &str, modified: &str| {
            let mut meta = template.clone();
            meta.id = id.to_string();
            meta.title = title.to_string();
            meta.modified = modified.to_string();
            let directory = root.path().join("documents").join(id);
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(
                directory.join("meta.json"),
                serde_json::to_vec(&meta).unwrap(),
            )
            .unwrap();
            std::fs::write(
                directory.join("document.html"),
                crate::document_store::render::render_standalone(&meta, "<p>offer</p>", ""),
            )
            .unwrap();
        };
        let research = "01234567-0000000000000000000000000000bb01";
        let collection = "01234567-0000000000000000000000000000bb02";
        write(research, "Research note 0159", "9999-12-31T00:00:00Z");
        write(collection, "Collection note 4708", "9999-12-30T00:00:00Z");
        for n in 1..=10_000 {
            write(
                &format!("01234567-{n:032x}"),
                &format!("Unrelated volume {n}"),
                &format!("{:04}-06-01T00:00:00Z", 1000 + n),
            );
        }
        service.rebuild().unwrap();
        take_search_work();
        let empty = service.mention_offer("", 8).unwrap();
        assert!(empty.ready);
        assert_eq!(empty.documents.len(), 8);
        assert_eq!(empty.documents[0].id, research);
        assert_eq!(empty.documents[1].id, collection);
        assert_eq!(
            take_search_work(),
            [0, 8, 0],
            "10,000 documents: empty @ reads eight metadata files"
        );
        let more = service
            .mention_offer_from("", 8, empty.next_offset)
            .unwrap();
        assert_eq!(more.documents.len(), 8);
        assert!(more.has_more);
        assert!(more
            .documents
            .iter()
            .all(|meta| meta.id != research && meta.id != collection));
        assert_eq!(
            take_search_work(),
            [0, 8, 0],
            "10,000 documents: the next page reads eight new metadata files"
        );
        let spaced = service.mention_offer("Research note 0159", 8).unwrap();
        assert_eq!(spaced.documents.len(), 1);
        assert_eq!(spaced.documents[0].id, research);
        assert_eq!(
            take_search_work(),
            [0, 1, 0],
            "10,000 documents: a spaced title reads one metadata file"
        );
        std::fs::write(
            root.path()
                .join("documents/01234567-00000000000000000000000000000001/meta.json"),
            "broken unrelated metadata",
        )
        .unwrap();
        let pasted = service
            .resolve_pasted_mentions(
                "Please compare @Research note 0159 with @Collection note 4708 now",
            )
            .unwrap();
        assert_eq!(pasted.mentions.len(), 2);
        assert_eq!(pasted.mentions[0].document_id, research);
        assert_eq!(pasted.mentions[1].document_id, collection);
        assert_eq!(
            "Please compare @Research note 0159 with @Collection note 4708 now"
                .chars()
                .skip(pasted.mentions[0].start)
                .take(pasted.mentions[0].end - pasted.mentions[0].start)
                .collect::<String>(),
            "@Research note 0159"
        );
        assert_eq!(
            take_search_work(),
            [0, 2, 0],
            "10,000 documents: pasted titles do not list the library"
        );
        assert!(service
            .resolve_pasted_mentions("mail name@example.com")
            .unwrap()
            .mentions
            .is_empty());
        assert_eq!(take_search_work(), [0, 0, 0]);
    }

    #[test]
    fn ut_pap_628_absent_package_does_not_fail_the_next_page() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: the second page returns "document not found" and
        // every later document stays unreachable.
        let (root, store, _folders, service, _id) = fixture();
        for title in ["Page A", "Page B", "Page C", "Page D"] {
            store.create(title, "plain", "").expect("document");
        }
        service.rebuild().unwrap();
        let first = service.window(None, false, None, 2).unwrap();
        assert_eq!(first.documents.len(), 2, "first page");
        let second = service
            .window(None, false, first.next_cursor.as_deref(), 2)
            .unwrap();
        assert_eq!(second.documents.len(), 2, "second page before the gap");
        let absent = second.documents[0].id.clone();
        let survivor = second.documents[1].id.clone();
        let package = root.path().join("documents").join(&absent);
        std::fs::remove_file(package.join("meta.json")).unwrap();
        std::fs::remove_file(package.join("document.html")).unwrap();
        let repaired = service
            .window(None, false, first.next_cursor.as_deref(), 2)
            .expect("an absent package must not fail the page");
        assert!(
            repaired.documents.iter().any(|meta| meta.id == survivor),
            "later document missing"
        );
        assert!(
            repaired.documents.iter().all(|meta| meta.id != absent),
            "absent package was returned"
        );
    }

    #[test]
    fn ut_pap_531_it_pap_205_large_html_indexes_only_text() {
        // CONFORMANCE: REQ-PAP-304 / UT-PAP-531
        // CONFORMANCE: REQ-PAP-303 / IT-PAP-205
        // COUNTEREXAMPLE: a file above 4 MiB is excluded, payload/code matches,
        // incremental replacement leaves stale terms, or warm reopen loses text.
        let (root, store, folders, service, id) = fixture();
        let payload = "imagepayloadpoison".repeat(300_000);
        let large_body = |phrase: &str| {
            format!(
                "<img src=\"data:image/png;base64,{payload}\"><script>scriptpayloadpoison</script>\
             <style>.stylepayloadpoison {{ color: red }}</style>\
             <p title=\"attributepayloadpoison\">{phrase}</p>"
            )
        };
        store
            .update(
                &id,
                None,
                Some(&large_body("copper aurora horizon")),
                "",
                None,
            )
            .unwrap();
        let source = root
            .path()
            .join("documents")
            .join(&id)
            .join("document.html");
        let before = fs::read(&source).unwrap();
        assert!(before.len() > 4 * 1024 * 1024);
        let (_, partial) = service.rebuild().unwrap();
        assert!(
            !partial,
            "persisted file size must not exclude visible text"
        );
        let reopened = DocumentSearchService::open(
            root.path(),
            "identity-a".into(),
            store.clone(),
            folders.clone(),
        );
        let result = reopened
            .search("copper aurora horizon", false, 20, "Personal")
            .unwrap();
        assert!(result.content_complete);
        assert_eq!(result.results.len(), 1);
        assert_eq!(result.results[0].document_id, id);
        assert_eq!(result.results[0].match_kind, "body");
        let snippet = result.results[0].snippet.as_ref().unwrap();
        assert_eq!(
            snippet.iter().map(|f| f.text.as_str()).collect::<String>(),
            "copper aurora horizon"
        );
        assert!(snippet.iter().any(|f| f.highlighted));
        assert_eq!(reopened.status().excluded_documents, 0);
        assert_eq!(
            reopened.status().exclusion_reasons,
            ExclusionCounts::default()
        );
        for poison in [
            "imagepayloadpoison",
            "scriptpayloadpoison",
            "stylepayloadpoison",
            "attributepayloadpoison",
        ] {
            let result = reopened.search(poison, false, 20, "Personal").unwrap();
            assert!(result.content_complete);
            assert!(
                result.results.is_empty(),
                "excluded source matched: {poison}"
            );
        }
        assert_eq!(fs::read(&source).unwrap(), before);
        store
            .update(
                &id,
                None,
                Some(&large_body("violet glacier beacon")),
                "",
                None,
            )
            .unwrap();
        reopened.upsert(&id).unwrap();
        assert!(reopened
            .search("copper aurora horizon", false, 20, "Personal")
            .unwrap()
            .results
            .is_empty());
        let warm = DocumentSearchService::open(root.path(), "identity-a".into(), store, folders);
        let result = warm
            .search("violet glacier beacon", false, 20, "Personal")
            .unwrap();
        assert!(result.content_complete);
        assert_eq!(result.results.len(), 1);
        assert_eq!(result.results[0].document_id, id);
    }

    #[test]
    fn ut_pap_532_old_size_exclusion_rebuilds_without_source_changes() {
        // CONFORMANCE: REQ-PAP-302 / UT-PAP-532
        // CONFORMANCE: REQ-PAP-304 / UT-PAP-532
        // COUNTEREXAMPLE: a projection-v2 id-only exclusion reopens Partial forever,
        // or migration changes authoritative HTML instead of only rebuilding search.
        let (root, store, folders, service, id) = fixture();
        let body = format!(
            "<img src=\"data:image/png;base64,{}\"><p>migration aurora beacon</p>",
            "A".repeat(5 * 1024 * 1024)
        );
        store.update(&id, None, Some(&body), "", None).unwrap();
        service.rebuild().unwrap();
        let source = root
            .path()
            .join("documents")
            .join(&id)
            .join("document.html");
        let before = fs::read(&source).unwrap();
        let index_path = root.path().join("derived").join(INDEX_NAME);
        let manifest_path = index_path.join(MANIFEST_NAME);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["projection_version"] = 2.into();
        manifest["incomplete_documents"] = serde_json::json!([id]);
        manifest
            .as_object_mut()
            .unwrap()
            .remove("incomplete_reasons");
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let stale = DocumentSearchService::open(
            root.path(),
            "identity-a".into(),
            store.clone(),
            folders.clone(),
        );
        assert_eq!(stale.health(), SearchHealth::Dirty);
        let (_, partial) = stale.rebuild().unwrap();
        assert!(!partial);
        let warm = DocumentSearchService::open(root.path(), "identity-a".into(), store, folders);
        assert_eq!(warm.health(), SearchHealth::Ready);
        assert_eq!(warm.status().exclusion_reasons, ExclusionCounts::default());
        let result = warm
            .search("migration aurora beacon", false, 20, "Personal")
            .unwrap();
        assert!(result.content_complete);
        assert_eq!(result.results.len(), 1);
        assert_eq!(result.results[0].document_id, id);
        assert_eq!(fs::read(source).unwrap(), before);
    }

    #[test]
    fn ut_pap_532_retirement_never_recreates_profile_root() {
        // CONFORMANCE: REQ-PAP-301 / UT-PAP-532
        // COUNTEREXAMPLE: a queued rebuild recreates a retired profile directory, blocking same-fingerprint restoration.
        let (root, _store, _folders, service, id) = fixture();
        let retired = TempDir::new().unwrap();
        let body = PathBuf::from("documents").join(id).join("document.html");
        let before = fs::read(root.path().join(&body)).unwrap();
        let destination = retired.path().join("profile");
        fs::rename(root.path(), &destination).unwrap();
        let result = service.rebuild();
        assert!(
            !root.path().exists(),
            "derived worker resurrected retired identity"
        );
        assert!(result.is_err());
        assert_eq!(fs::read(destination.join(body)).unwrap(), before);
    }

    #[test]
    fn ut_pap_533_integration_regression_concurrent_writers() {
        // CONFORMANCE: REQ-PAP-301, REQ-PAP-302 / UT-PAP-533
        // COUNTEREXAMPLE: concurrent replacements collide on the writer lock, lose partial coverage, or remove healthy body hits.
        let (_root, store, _folders, service, healthy) = fixture();
        let large = store.create("Oversized appendix", "plain", "").unwrap();
        store
            .update(
                &large.id,
                None,
                Some(&format!(
                    "<p>{}</p>",
                    "oversizedsearchsecret ".repeat(MAX_DOCUMENT_TOKENS + 1)
                )),
                "",
                None,
            )
            .unwrap();
        let (index, _) = service.rebuild().unwrap();
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = SearchHealth::Partial;
        }
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let jobs: Vec<_> = (0..8)
            .map(|_| {
                let service = service.clone();
                let barrier = barrier.clone();
                let id = large.id.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    service.upsert(&id)
                })
            })
            .collect();
        let outcomes: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
        assert!(outcomes.iter().all(Result::is_ok), "{outcomes:?}");
        let response = service
            .search("silver compass", false, 20, "Personal")
            .unwrap();
        assert_eq!(response.health, SearchHealth::Partial);
        assert!(!response.content_complete);
        assert_eq!(response.results.len(), 1);
        assert_eq!(response.results[0].document_id, healthy);
        assert!(service
            .search("oversizedsearchsecret", false, 20, "Personal")
            .unwrap()
            .results
            .is_empty());
        assert_eq!(
            coverage(&service.ready_index().unwrap(), &large.id).unwrap(),
            Some(Some(ExclusionReason::TokenLimit))
        );
    }

    #[test]
    // TEST-EVIDENCE: UT-PAP-531
    // TEST-EVIDENCE: UT-PAP-532
    fn ut_pap_531_532_projection_ranking_and_degraded_rebuild() {
        // CONFORMANCE: REQ-PAP-300, REQ-PAP-302, REQ-PAP-303 / UT-PAP-531, UT-PAP-532
        // COUNTEREXAMPLE: a dirty index hides title search, script text matches, or a rebuilt index cannot find canonical visible prose.
        let (_root, _store, _folders, service, id) = fixture();
        fs::create_dir(service.profile_dir.join("derived")).ok();
        service
            .rebuild_catalogue(&service.store.list().unwrap())
            .unwrap();
        let degraded = service
            .search("Quarterly roadmap", false, 20, "Personal")
            .expect("metadata search");
        assert!(!degraded.content_complete);
        assert_eq!(degraded.results[0].document_id, id);
        assert_eq!(degraded.results[0].match_kind, "exact_title");

        let (index, partial) = service.rebuild().expect("rebuild");
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = if partial {
                SearchHealth::Partial
            } else {
                SearchHealth::Ready
            };
        }
        let visible = service
            .search("silver compass", false, 20, "Personal")
            .expect("content search");
        assert!(visible.content_complete);
        assert_eq!(visible.results[0].document_id, id);
        assert!(service
            .search("javascriptsearchpoison", false, 20, "Personal")
            .unwrap()
            .results
            .is_empty());
    }

    #[test]
    fn ut_pap_531_532_late_phrase_and_oversized_document_are_bounded() {
        // CONFORMANCE: REQ-PAP-304 / UT-PAP-531
        // CONFORMANCE: REQ-PAP-302 / UT-PAP-532
        // COUNTEREXAMPLE: a match beyond the first 320 characters has no highlighted
        // context, or one oversized package prevents healthy indexed results.
        let (root, store, folders, service, healthy) = fixture();
        let late = store
            .create("Late phrase", "plain", "")
            .expect("late document");
        let late_body = format!(
            "<p>{}the exact lunar compass phrase closes this passage.</p>",
            "ordinary preface ".repeat(80)
        );
        store
            .update(&late.id, None, Some(&late_body), "", None)
            .expect("late body");
        let oversized = store
            .create("Oversized appendix", "plain", "")
            .expect("oversized document");
        let oversized_body = format!(
            "<p>{}</p>",
            "oversizedsearchsecret ".repeat(MAX_DOCUMENT_TOKENS + 1)
        );
        store
            .update(&oversized.id, None, Some(&oversized_body), "", None)
            .expect("oversized body remains authoritative");

        let (index, partial) = service.rebuild().expect("bounded rebuild");
        assert!(partial);
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = SearchHealth::Partial;
        }

        let phrase = service
            .search("\"exact lunar compass phrase\"", false, 20, "Personal")
            .expect("quoted phrase");
        assert!(!phrase.content_complete);
        assert_eq!(phrase.results[0].document_id, late.id);
        assert_eq!(phrase.results[0].match_kind, "exact_phrase");
        let snippet = phrase.results[0].snippet.as_ref().expect("safe snippet");
        assert!(snippet.iter().any(|fragment| {
            fragment.highlighted && fragment.text.eq_ignore_ascii_case("exact")
        }));
        assert!(
            snippet
                .iter()
                .map(|fragment| fragment.text.chars().count())
                .sum::<usize>()
                <= MAX_SNIPPET_CHARS
        );

        assert_eq!(
            service
                .search("silver compass", false, 20, "Personal")
                .expect("healthy result")
                .results[0]
                .document_id,
            healthy
        );
        assert!(service
            .search("oversizedsearchsecret", false, 20, "Personal")
            .expect("oversized content is skipped")
            .results
            .is_empty());
        assert_eq!(
            service
                .search("Oversized appendix", false, 20, "Personal")
                .expect("oversized title remains searchable")
                .results[0]
                .document_id,
            oversized.id
        );
        assert_eq!(
            bounded_passages(&"token ".repeat(PASSAGE_WORDS + 1))
                .unwrap()
                .len(),
            2
        );

        let reopened =
            DocumentSearchService::open(root.path(), "identity-a".into(), store, folders);
        assert_eq!(reopened.health(), SearchHealth::Partial);
        let status = reopened.status();
        assert_eq!(status.health, SearchHealth::Partial, "health");
        assert_eq!(status.generation, 0, "generation");
        assert_eq!(status.phase, None, "phase");
        assert_eq!(status.processed_documents, 0, "processed_documents");
        assert_eq!(status.total_documents, None, "total_documents");
        assert_eq!(status.excluded_documents, 1, "excluded_documents");
        assert_eq!(status.exclusion_reasons.unreadable, 0, "unreadable");
        assert_eq!(status.exclusion_reasons.too_large, 0, "too_large");
        assert_eq!(status.exclusion_reasons.token_limit, 1, "token_limit");
        assert_eq!(status.exclusion_reasons.passage_limit, 0, "passage_limit");
        assert_eq!(
            status.exclusion_reasons.projection_failed, 0,
            "projection_failed"
        );
        assert!(!status.retryable, "retryable");
        assert_eq!(status.failure_category, None, "failure_category");
        let warm = reopened
            .search("silver compass", false, 20, "Personal")
            .expect("warm partial index");
        assert!(!warm.content_complete);
        assert_eq!(warm.results[0].document_id, healthy);
    }

    #[tokio::test]
    async fn ut_pap_532_status_progress_is_monotonic_and_field_complete() {
        // CONFORMANCE: REQ-PAP-302 / UT-PAP-532
        // COUNTEREXAMPLE: progress invents a total, regresses, reaches Ready before publication, or duplicate scheduling advances the generation.
        let (_root, _store, _folders, service, _id) = fixture();
        let operation = service.operation.lock().expect("operation lock");
        service.schedule_rebuild();
        let scheduled = service.status();
        assert_eq!(scheduled.health, SearchHealth::Rebuilding, "health");
        assert_eq!(scheduled.generation, 1, "generation");
        assert_eq!(scheduled.phase, Some(SearchPhase::Discovering), "phase");
        assert_eq!(scheduled.processed_documents, 0, "processed_documents");
        assert_eq!(scheduled.total_documents, None, "total_documents");
        assert_eq!(scheduled.excluded_documents, 0, "excluded_documents");
        assert!(!scheduled.retryable, "retryable");
        service.schedule_rebuild();
        assert_eq!(service.status().generation, 1, "duplicate generation");

        let reasons = BTreeMap::new();
        service.publish_rebuild_progress(SearchPhase::Indexing, 0, Some(3), &reasons);
        let indexing = service.status();
        assert_eq!(
            indexing.phase,
            Some(SearchPhase::Indexing),
            "indexing phase"
        );
        assert_eq!(indexing.processed_documents, 0, "indexing processed");
        assert_eq!(indexing.total_documents, Some(3), "indexing total");
        service.publish_rebuild_progress(SearchPhase::Committing, 3, Some(3), &reasons);
        let committing = service.status();
        assert_eq!(committing.health, SearchHealth::Rebuilding, "commit health");
        assert_eq!(
            committing.phase,
            Some(SearchPhase::Committing),
            "commit phase"
        );
        assert_eq!(committing.processed_documents, 3, "commit processed");
        service.publish_rebuild_progress(SearchPhase::Publishing, 3, Some(3), &reasons);
        assert_eq!(
            service.status().phase,
            Some(SearchPhase::Publishing),
            "publish phase"
        );
        service.publish_rebuild_progress(SearchPhase::Indexing, 1, None, &reasons);
        let no_regression = service.status();
        assert_eq!(
            no_regression.phase,
            Some(SearchPhase::Publishing),
            "phase regression"
        );
        assert_eq!(no_regression.processed_documents, 3, "processed regression");
        assert_eq!(no_regression.total_documents, Some(3), "total regression");
        drop(operation);
    }

    // Removes the live generation's folder while it is open, which Windows
    // refuses; the loss it simulates cannot happen there (issue #1169).
    #[cfg(not(windows))]
    #[tokio::test]
    async fn ut_pap_532_partial_generation_loss_enters_repairable_rebuild() {
        // CONFORMANCE: REQ-PAP-302 / UT-PAP-532
        // COUNTEREXAMPLE: losing a committed Partial index is misreported as a query failure and offers Retry search instead of entering the index-repair lifecycle.
        let (root, store, _folders, service, healthy) = fixture();
        let oversized = store.create("Oversized appendix", "plain", "").unwrap();
        store
            .update(
                &oversized.id,
                None,
                Some(&format!("<p>{}</p>", "oversized ".repeat(500_000))),
                "",
                None,
            )
            .unwrap();
        let (index, partial) = service.rebuild().expect("partial generation");
        assert!(partial);
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = SearchHealth::Partial;
        }
        let active = root.path().join("derived").join(INDEX_NAME);
        fs::rename(&active, root.path().join("derived/search-v1.missing")).unwrap();
        let operation = service.operation.lock().expect("hold repair worker");

        let response = service
            .search("Quarterly roadmap", false, 20, "Personal")
            .expect("metadata remains searchable while repair starts");
        assert_eq!(response.results[0].document_id, healthy);
        assert_eq!(response.status.health, SearchHealth::Rebuilding);
        assert!(!response.content_complete);
        drop(operation);
    }

    #[test]
    fn ut_pap_532_every_index_contract_version_invalidates_warm_open() {
        // CONFORMANCE: REQ-PAP-302, REQ-PAP-304 / UT-PAP-532
        // COUNTEREXAMPLE: an old schema, projection, or tokenizer is accepted as
        // current and returns stale passages instead of scheduling reconstruction.
        let (root, store, folders, service, _id) = fixture();
        service.rebuild().expect("baseline index");
        let path = root.path().join("derived").join(INDEX_NAME);
        let baseline = fs::read(path.join(MANIFEST_NAME)).expect("baseline manifest");
        for field in ["schema_version", "projection_version", "tokenizer_version"] {
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&baseline).expect("manifest JSON");
            manifest[field] = serde_json::json!(0);
            fs::write(
                path.join(MANIFEST_NAME),
                serde_json::to_vec(&manifest).expect("changed manifest"),
            )
            .expect("write changed manifest");
            let reopened = DocumentSearchService::open(
                root.path(),
                "identity-a".into(),
                store.clone(),
                folders.clone(),
            );
            assert_eq!(reopened.health(), SearchHealth::Dirty, "{field}");
            fs::write(path.join(MANIFEST_NAME), &baseline).expect("restore manifest");
        }
    }

    #[test]
    fn ut_pap_533_incremental_archive_replaces_exact_document() {
        // CONFORMANCE: REQ-PAP-301 / UT-PAP-533
        // COUNTEREXAMPLE: an archive mutation leaves the old searchable record or alters another document.
        let (_root, store, _folders, service, id) = fixture();
        let (index, partial) = service.rebuild().expect("rebuild");
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = if partial {
                SearchHealth::Partial
            } else {
                SearchHealth::Ready
            };
        }
        store.set_archived(&id, true, None).expect("archive");
        service.upsert(&id).expect("incremental replacement");
        assert!(service
            .search("silver", false, 20, "Personal")
            .unwrap()
            .results
            .is_empty());
        assert_eq!(
            service
                .search("silver", true, 20, "Personal")
                .unwrap()
                .results[0]
                .document_id,
            id
        );
    }

    #[tokio::test]
    async fn ut_pap_534_archive_scope_identity_keys_and_ties_are_deterministic() {
        // CONFORMANCE: REQ-PAP-299, REQ-PAP-300, REQ-PAP-303 / UT-PAP-534
        // COUNTEREXAMPLE: archived content leaks by default, identity ownership is lost, or equal-score results reorder between queries.
        let (_root, store, _folders, service, first) = fixture();
        let second = store
            .create("Quarterly roadmap", "plain", "")
            .expect("second document")
            .id;
        let (index, partial) = service.rebuild().expect("rebuild");
        {
            let mut state = service.state.lock().unwrap();
            state.index = Some(index);
            state.health = if partial {
                SearchHealth::Partial
            } else {
                SearchHealth::Ready
            };
        }
        let before = service
            .search("Quarterly roadmap", false, 50, "Personal")
            .expect("first query");
        let after = service
            .search("Quarterly roadmap", false, 50, "Personal")
            .expect("repeat query");
        assert_eq!(before.results.len(), 2);
        assert_eq!(
            before
                .results
                .iter()
                .map(|result| (&result.document_id, &result.identity_ref))
                .collect::<Vec<_>>(),
            after
                .results
                .iter()
                .map(|result| (&result.document_id, &result.identity_ref))
                .collect::<Vec<_>>()
        );
        assert!(before
            .results
            .iter()
            .all(|result| result.identity_ref == "identity-a"));
        store.set_archived(&first, true, None).expect("archive");
        service.upsert(&first).expect("archive projection");
        assert_eq!(
            service
                .search("Quarterly roadmap", false, 50, "Personal")
                .unwrap()
                .results
                .iter()
                .map(|result| result.document_id.as_str())
                .collect::<Vec<_>>(),
            vec![second.as_str()]
        );
        assert_eq!(
            service
                .search("Quarterly roadmap", true, 50, "Personal")
                .unwrap()
                .results
                .len(),
            2
        );
        let decomposed = store
            .create("Cafe\u{301} archive", "plain", "")
            .expect("decomposed Unicode title");
        assert_eq!(
            service
                .search("Café", false, 50, "Personal")
                .unwrap()
                .results[0]
                .document_id,
            decomposed.id
        );
    }

    // CONFORMANCE: REQ-PAP-360 / UT-PAP-1270
    // COUNTEREXAMPLE: DocumentSearchService::upsert acquires search::changes::locked before
    // DocumentStore::lock_doc (via read_meta_published), creating an ABBA deadlock with
    // DocumentStore::create when create enters changes::with_source_changes while holding lock_doc.
    #[test]
    fn ut_pap_1270_search_indexing_obeys_document_lock_order() {
        let (root, store, folders, service, _existing) = fixture();
        service.rebuild().expect("initial search index");
        let service =
            DocumentSearchService::open(root.path(), "identity-a".into(), store.clone(), folders);
        let (hook_hit_tx, hook_hit_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (writer_done_tx, writer_done_rx) = std::sync::mpsc::channel();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (indexer_done_tx, indexer_done_rx) = std::sync::mpsc::channel();

        let writer_store = Arc::clone(&store);
        let writer = std::thread::spawn(move || {
            crate::document_store::repository::PACKAGE_PUBLICATION_HOOK.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |id| {
                    hook_hit_tx.send(id.to_owned()).unwrap();
                    release_rx.recv().unwrap();
                }));
            });
            let created = writer_store.create("Lock order title", "plain", "");
            crate::document_store::repository::PACKAGE_PUBLICATION_HOOK
                .with(|hook| *hook.borrow_mut() = None);
            let _ = writer_done_tx.send(created);
        });

        let doc_id = hook_hit_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect(
                "PACKAGE_PUBLICATION_HOOK must pause create between document.html and meta.json",
            );

        let indexer_service = Arc::clone(&service);
        let indexer_id = doc_id.clone();
        let indexer = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let _ = indexer_done_tx.send(indexer_service.upsert(&indexer_id));
        });

        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("indexer thread must start");
        std::thread::sleep(std::time::Duration::from_millis(50));
        release_tx.send(()).unwrap();

        let created = writer_done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("DocumentStore::create must not deadlock with search::upsert")
            .expect("create must succeed");
        indexer_done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("DocumentSearchService::upsert must not deadlock with DocumentStore::create")
            .expect("upsert must succeed");
        writer.join().unwrap();
        indexer.join().unwrap();

        let found = service
            .search("Lock order title", false, 50, "Personal")
            .expect("search after concurrent create and upsert");
        assert!(
            found.results.iter().any(|r| r.document_id == created.id),
            "expected newly created document {} in search results: {:?}",
            created.id,
            found.results
        );
    }
}
