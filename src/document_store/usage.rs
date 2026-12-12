//! DET-PAP-302: durable per-document token accounting.

use crate::library_fs as fs;
use std::collections::BTreeMap;
use std::sync::PoisonError;

use serde::{Deserialize, Serialize};

use super::repository::DocumentStore;
use crate::llm::TokenUsage;
use crate::store::StoreError;

const USAGE_SCHEMA: u32 = 1;
const ACTIVITY_SCHEMA: u32 = 1;
const MAX_CODE_MODE_RUNS: usize = 200;
const MAX_STORED_SCRIPT_BYTES: usize = 64 * 1024;
const MAX_STORED_TEXT_BYTES: usize = 32 * 1024;
const MAX_STORED_NESTED_CALLS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CategoryCoverage {
    Complete,
    Partial,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryValue {
    pub known: u64,
    pub coverage: CategoryCoverage,
}

impl CategoryValue {
    pub fn complete(known: u64) -> Self {
        Self {
            known,
            coverage: CategoryCoverage::Complete,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            known: 0,
            coverage: CategoryCoverage::Unavailable,
        }
    }

    pub fn partial(known: u64) -> Self {
        Self {
            known,
            coverage: CategoryCoverage::Partial,
        }
    }
}

impl Default for CategoryValue {
    fn default() -> Self {
        Self::unavailable()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryBreakdown {
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
}

impl CategoryBreakdown {
    fn complete_zero() -> Self {
        Self {
            input: CategoryValue::complete(0),
            thinking: CategoryValue::complete(0),
            cache: CategoryValue::complete(0),
            output: CategoryValue::complete(0),
        }
    }

    fn unavailable() -> Self {
        Self {
            input: CategoryValue::unavailable(),
            thinking: CategoryValue::unavailable(),
            cache: CategoryValue::unavailable(),
            output: CategoryValue::unavailable(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageOrigin {
    Fresh,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallObservation {
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
    #[serde(default)]
    pub consumed: CategoryValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentUsage {
    pub schema: u32,
    pub origin: UsageOrigin,
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
    #[serde(default)]
    pub consumed: CategoryValue,
    #[serde(default)]
    pub calls: BTreeMap<String, CallObservation>,
}

impl DocumentUsage {
    pub(crate) fn fresh_zero() -> Self {
        Self {
            schema: USAGE_SCHEMA,
            origin: UsageOrigin::Fresh,
            input: CategoryValue::complete(0),
            thinking: CategoryValue::complete(0),
            cache: CategoryValue::complete(0),
            output: CategoryValue::complete(0),
            consumed: CategoryValue::complete(0),
            calls: BTreeMap::new(),
        }
    }

    pub(crate) fn legacy_unavailable() -> Self {
        Self {
            schema: USAGE_SCHEMA,
            origin: UsageOrigin::Legacy,
            input: CategoryValue::unavailable(),
            thinking: CategoryValue::unavailable(),
            cache: CategoryValue::unavailable(),
            output: CategoryValue::unavailable(),
            consumed: CategoryValue::unavailable(),
            calls: BTreeMap::new(),
        }
    }

    /// Shared ledger admission for every conversation content owner (REQ-PAP-314).
    /// Validate the whole batch before mutating even an in-memory account.
    pub(crate) fn observe_calls(
        &mut self,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<(), StoreError> {
        if calls.iter().any(|(id, _)| id.is_empty()) {
            return Err(StoreError::InvalidState(
                "usage call identity must not be empty".into(),
            ));
        }
        for (id, usage) in calls {
            self.record(id, usage.as_ref(), provider, model);
        }
        Ok(())
    }

    /// Legacy migrations preserve already normalized observations; no new totals
    /// are guessed from prose or a missing provider measurement.
    pub(crate) fn from_observations(
        origin: UsageOrigin,
        calls: BTreeMap<String, CallObservation>,
    ) -> Self {
        let mut account = Self::fresh_zero();
        account.origin = origin;
        account.calls = calls;
        account.recompute();
        account
    }

    fn recompute(&mut self) {
        if self.calls.is_empty() {
            let seed = match self.origin {
                UsageOrigin::Fresh => CategoryBreakdown::complete_zero(),
                UsageOrigin::Legacy => CategoryBreakdown::unavailable(),
            };
            self.input = seed.input;
            self.thinking = seed.thinking;
            self.cache = seed.cache;
            self.output = seed.output;
            self.consumed = match self.origin {
                UsageOrigin::Fresh => CategoryValue::complete(0),
                UsageOrigin::Legacy => CategoryValue::unavailable(),
            };
            return;
        }
        let mut input = Vec::new();
        let mut thinking = Vec::new();
        let mut cache = Vec::new();
        let mut output = Vec::new();
        let mut consumed = Vec::new();
        if self.origin == UsageOrigin::Legacy {
            input.push(CategoryValue::unavailable());
            thinking.push(CategoryValue::unavailable());
            cache.push(CategoryValue::unavailable());
            output.push(CategoryValue::unavailable());
            consumed.push(CategoryValue::unavailable());
        }
        for call in self.calls.values() {
            input.push(call.input);
            thinking.push(call.thinking);
            cache.push(call.cache);
            output.push(call.output);
            consumed.push(recorded_consumed(call));
        }
        self.input = merge_category(&input);
        self.thinking = merge_category(&thinking);
        self.cache = merge_category(&cache);
        self.output = merge_category(&output);
        self.consumed = merge_category(&consumed);
    }

    fn record(
        &mut self,
        call_id: &str,
        usage: Option<&TokenUsage>,
        provider: Option<&str>,
        model: Option<&str>,
    ) {
        let breakdown = match usage {
            Some(usage) => normalize_usage(usage),
            None => CategoryBreakdown::unavailable(),
        };
        let consumed = usage
            .and_then(TokenUsage::consumed)
            .map(CategoryValue::complete)
            .unwrap_or_else(CategoryValue::unavailable);
        self.calls.insert(
            call_id.to_string(),
            CallObservation {
                input: breakdown.input,
                thinking: breakdown.thinking,
                cache: breakdown.cache,
                output: breakdown.output,
                consumed,
                provider: provider
                    .map(str::to_string)
                    .filter(|value| !value.is_empty()),
                model: model.map(str::to_string).filter(|value| !value.is_empty()),
            },
        );
        self.recompute();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageScope {
    pub kind: &'static str,
    pub name: String,
    pub fingerprint: String,
}

/// DET-PAP-302 / DET-PAP-440 (issue #2305): one observed tool invocation
/// recorded against the active identity's usage activity ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallObservation {
    pub name: String,
    pub via_code_mode: bool,
    pub failed: bool,
    pub nested_calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolUsageCounters {
    pub calls: u64,
    pub direct: u64,
    pub via_code_mode: u64,
    pub failed: u64,
    #[serde(default)]
    pub nested_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeModeNestedCall {
    pub seq: u64,
    pub tool: String,
    pub summary: String,
    pub status: String,
}

/// DET-PAP-302 / DET-PAP-440 (issue #2305): durable, bounded record of one
/// `run_script` execution persisted per identity for inspection in Settings → Usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeModeRunRecord {
    pub id: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    pub document_title: String,
    pub model: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_line: Option<u32>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub nested_count: u64,
    #[serde(default)]
    pub edits: u64,
    #[serde(default)]
    pub edits_undone: bool,
    #[serde(default)]
    pub privacy_shield: bool,
    pub script: String,
    #[serde(default)]
    pub script_truncated: bool,
    #[serde(default)]
    pub nested_calls: Vec<CodeModeNestedCall>,
    #[serde(default)]
    pub printed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_json: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UsageActivityFile {
    pub schema: u32,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolUsageCounters>,
    #[serde(default)]
    pub code_mode_runs: Vec<CodeModeRunRecord>,
}

impl Default for UsageActivityFile {
    fn default() -> Self {
        Self {
            schema: ACTIVITY_SCHEMA,
            tools: BTreeMap::new(),
            code_mode_runs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageSummary {
    pub model_calls: u64,
    pub tool_calls: u64,
    pub code_mode_runs: u64,
    pub code_mode_failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelUsageRow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub calls: u64,
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolUsageRow {
    pub name: String,
    pub calls: u64,
    pub direct: u64,
    pub via_code_mode: u64,
    pub failed: u64,
    pub nested_calls: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageOverview {
    pub scope: UsageScope,
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
    pub summary: UsageSummary,
    pub models: Vec<ModelUsageRow>,
    pub tools: Vec<ToolUsageRow>,
    pub code_mode_runs: Vec<CodeModeRunRecord>,
}

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> (String, bool) {
    if raw.len() <= max_bytes {
        return (raw.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    (raw[..end].to_string(), true)
}

fn normalize_provider_model(
    provider: Option<&str>,
    model: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    let clean_provider = provider.map(str::trim).filter(|s| !s.is_empty());
    let clean_model = model.map(str::trim).filter(|s| !s.is_empty());
    match (clean_provider, clean_model) {
        (Some(p), Some(m)) => (format!("{p}/{m}"), Some(p.to_string()), Some(m.to_string())),
        (Some(p), None) => {
            if let Some((prov, mdl)) = p.split_once('/') {
                let prov = prov.trim();
                let mdl = mdl.trim();
                if !prov.is_empty() && !mdl.is_empty() {
                    return (
                        format!("{prov}/{mdl}"),
                        Some(prov.to_string()),
                        Some(mdl.to_string()),
                    );
                }
            }
            (p.to_string(), Some(p.to_string()), None)
        }
        (None, Some(m)) => (m.to_string(), None, Some(m.to_string())),
        (None, None) => ("unattributed".to_string(), None, None),
    }
}

/// DET-PAP-302: map one provider report into disjoint Input/Thinking/Cache/Output.
pub fn normalize_usage(usage: &TokenUsage) -> CategoryBreakdown {
    let thinking = usage
        .details
        .as_ref()
        .and_then(|details| details.thinking_tokens);
    let thinking_partial = usage
        .details
        .as_ref()
        .is_some_and(|details| details.thinking_tokens_partial);
    // DET-PAP-450 (issue #1810): a local engine's unpriced reuse is what it
    // did not read again, so it files under Cache where no priced read is stated.
    let cached = usage.cached.or_else(|| {
        usage
            .details
            .as_ref()
            .and_then(|details| details.reused_prompt_tokens)
    });
    let (input, cache) = decompose_input(usage.input, cached, usage.cache_creation);
    let (mut output, mut thinking) = decompose_parent_subset(usage.output, thinking);
    if thinking_partial {
        thinking = partialize_category(thinking);
        if usage
            .details
            .as_ref()
            .and_then(|details| details.thinking_tokens)
            .is_some()
        {
            output = partialize_category(output);
        }
    }
    let mut breakdown = CategoryBreakdown {
        input,
        thinking,
        cache,
        output,
    };
    if usage.total_required && usage.total.is_none() {
        breakdown.input = partialize_category(breakdown.input);
        breakdown.thinking = partialize_category(breakdown.thinking);
        breakdown.cache = partialize_category(breakdown.cache);
        breakdown.output = partialize_category(breakdown.output);
    }
    breakdown
}

fn partialize_category(value: CategoryValue) -> CategoryValue {
    match value.coverage {
        CategoryCoverage::Complete => CategoryValue::partial(value.known),
        _ => value,
    }
}

pub(crate) fn breakdown_for_calls(
    calls: &[(String, Option<TokenUsage>)],
) -> Option<CategoryBreakdown> {
    if calls.is_empty() {
        return None;
    }
    let mut input = Vec::new();
    let mut thinking = Vec::new();
    let mut cache = Vec::new();
    let mut output = Vec::new();
    for (_, usage) in calls {
        let breakdown = match usage {
            Some(usage) => normalize_usage(usage),
            None => CategoryBreakdown::unavailable(),
        };
        input.push(breakdown.input);
        thinking.push(breakdown.thinking);
        cache.push(breakdown.cache);
        output.push(breakdown.output);
    }
    Some(CategoryBreakdown {
        input: merge_category(&input),
        thinking: merge_category(&thinking),
        cache: merge_category(&cache),
        output: merge_category(&output),
    })
}

fn decompose_input(
    input: Option<u64>,
    cached: Option<u64>,
    cache_creation: Option<u64>,
) -> (CategoryValue, CategoryValue) {
    if cache_creation.is_some() {
        let cache = match cached {
            Some(value) => CategoryValue::complete(value),
            None => CategoryValue::unavailable(),
        };
        let input = match (input, cache_creation) {
            (Some(ordinary), Some(created)) => {
                CategoryValue::complete(ordinary.saturating_add(created))
            }
            _ => CategoryValue::unavailable(),
        };
        return (input, cache);
    }
    decompose_parent_subset(input, cached)
}

fn decompose_parent_subset(
    parent: Option<u64>,
    subset: Option<u64>,
) -> (CategoryValue, CategoryValue) {
    match (parent, subset) {
        (Some(total), Some(part)) if part <= total => (
            CategoryValue::complete(total - part),
            CategoryValue::complete(part),
        ),
        (Some(_), Some(_)) => (CategoryValue::unavailable(), CategoryValue::unavailable()),
        (Some(total), None) => (CategoryValue::complete(total), CategoryValue::unavailable()),
        (None, Some(part)) => (CategoryValue::unavailable(), CategoryValue::complete(part)),
        (None, None) => (CategoryValue::unavailable(), CategoryValue::unavailable()),
    }
}

fn recorded_consumed(call: &CallObservation) -> CategoryValue {
    if call.consumed.coverage != CategoryCoverage::Unavailable {
        return call.consumed;
    }
    merge_category(&[call.input, call.thinking, call.cache, call.output])
}

pub(crate) fn merge_category(values: &[CategoryValue]) -> CategoryValue {
    let mut known = 0u64;
    let mut unavailable = false;
    let mut partial = false;
    let mut complete = false;
    for value in values {
        known = known.saturating_add(value.known);
        match value.coverage {
            CategoryCoverage::Complete => complete = true,
            CategoryCoverage::Partial => partial = true,
            CategoryCoverage::Unavailable => unavailable = true,
        }
    }
    let coverage = if unavailable && (complete || partial || known > 0) {
        CategoryCoverage::Partial
    } else if unavailable {
        CategoryCoverage::Unavailable
    } else if partial {
        CategoryCoverage::Partial
    } else {
        CategoryCoverage::Complete
    };
    CategoryValue { known, coverage }
}

impl DocumentStore {
    pub(crate) fn usage_path(&self, id: &str) -> std::path::PathBuf {
        self.dir(id).join("usage.json")
    }

    /// Load persisted accounting, or infer fresh-zero / legacy-unavailable.
    pub fn read_usage(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        Self::check_id(id)?;
        self.read_meta(id)?;
        self.load_usage_unlocked(id)
    }

    fn load_usage_unlocked(&self, id: &str) -> Result<DocumentUsage, StoreError> {
        let path = self.usage_path(id);
        if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let mut account: DocumentUsage = serde_json::from_str(&raw).map_err(|error| {
                StoreError::Corrupt(format!("unreadable usage for '{id}': {error}"))
            })?;
            if account.schema != USAGE_SCHEMA {
                return Err(StoreError::Corrupt(format!(
                    "unsupported usage schema {} for '{id}'",
                    account.schema
                )));
            }
            account.recompute();
            return Ok(account);
        }
        let history = self.read_chat(id)?;
        if history.iter().any(|turn| turn.role == "assistant") {
            Ok(DocumentUsage::legacy_unavailable())
        } else {
            Ok(DocumentUsage::fresh_zero())
        }
    }

    fn write_usage_unlocked(&self, id: &str, account: &DocumentUsage) -> Result<(), StoreError> {
        let json = serde_json::to_string_pretty(account)
            .map_err(|error| StoreError::Corrupt(format!("usage serialization failed: {error}")))?;
        self.write_atomic(&self.usage_path(id), &json)?;
        Ok(())
    }

    /// DET-PAP-302: accept several call observations under one document lock.
    pub fn account_calls(
        &self,
        id: &str,
        calls: &[(String, Option<TokenUsage>)],
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        Self::check_id(id)?;
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.read_meta(id)?;
        let mut account = self.load_usage_unlocked(id)?;
        account.observe_calls(calls, provider, model)?;
        self.write_usage_unlocked(id, &account)?;
        Ok(account)
    }

    /// DET-PAP-302: accept one call observation, replacing a prior report with
    /// the same id. A missing usage report marks coverage incomplete.
    pub fn account_call(
        &self,
        id: &str,
        call_id: &str,
        usage: Option<&TokenUsage>,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<DocumentUsage, StoreError> {
        Self::check_id(id)?;
        if call_id.is_empty() {
            return Err(StoreError::InvalidState(
                "usage call identity must not be empty".into(),
            ));
        }
        let guard = self.lock_doc(id);
        let _held = guard.lock().unwrap_or_else(PoisonError::into_inner);
        self.read_meta(id)?;
        let mut account = self.load_usage_unlocked(id)?;
        account.record(call_id, usage, provider, model);
        self.write_usage_unlocked(id, &account)?;
        Ok(account)
    }

    pub fn copy_usage(
        &self,
        source_id: &str,
        destination: &DocumentStore,
        destination_id: &str,
    ) -> Result<(), StoreError> {
        Self::check_id(source_id)?;
        DocumentStore::check_id(destination_id)?;
        let source_path = self.usage_path(source_id);
        if !source_path.exists() {
            return Ok(());
        }
        let account = self.read_usage(source_id)?;
        destination.write_usage_unlocked(destination_id, &account)
    }

    pub(crate) fn usage_activity_path(&self) -> std::path::PathBuf {
        self.root.join("usage-activity.json")
    }

    fn load_usage_activity_unlocked(&self) -> Result<UsageActivityFile, StoreError> {
        let path = self.usage_activity_path();
        if !path.exists() {
            return Ok(UsageActivityFile::default());
        }
        let raw = fs::read_to_string(&path)?;
        let activity: UsageActivityFile = serde_json::from_str(&raw)
            .map_err(|error| StoreError::Corrupt(format!("unreadable usage activity: {error}")))?;
        if activity.schema != ACTIVITY_SCHEMA {
            return Err(StoreError::Corrupt(format!(
                "unsupported usage activity schema {}",
                activity.schema
            )));
        }
        Ok(activity)
    }

    fn write_usage_activity_unlocked(
        &self,
        activity: &UsageActivityFile,
    ) -> Result<(), StoreError> {
        fs::create_dir_all(&self.root)?;
        let json = serde_json::to_string_pretty(activity).map_err(|error| {
            StoreError::Corrupt(format!("usage activity serialization failed: {error}"))
        })?;
        self.write_atomic(&self.usage_activity_path(), &json)?;
        Ok(())
    }

    pub(crate) fn read_usage_activity(&self) -> Result<UsageActivityFile, StoreError> {
        let _held = self
            .usage_activity_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.load_usage_activity_unlocked()
    }

    /// DET-PAP-302 / DET-PAP-440 (issue #2305): record direct and code-mode
    /// tool invocations atomically in the active identity's usage activity ledger.
    pub fn record_tool_calls(
        &self,
        observations: &[ToolCallObservation],
    ) -> Result<(), StoreError> {
        if observations.is_empty() {
            return Ok(());
        }
        let _held = self
            .usage_activity_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut activity = self.load_usage_activity_unlocked()?;
        for obs in observations {
            if obs.name.trim().is_empty() {
                continue;
            }
            let entry = activity.tools.entry(obs.name.clone()).or_default();
            entry.calls = entry.calls.saturating_add(1);
            if obs.via_code_mode {
                entry.via_code_mode = entry.via_code_mode.saturating_add(1);
            } else {
                entry.direct = entry.direct.saturating_add(1);
            }
            if obs.failed {
                entry.failed = entry.failed.saturating_add(1);
            }
            entry.nested_calls = entry.nested_calls.saturating_add(obs.nested_calls);
        }
        self.write_usage_activity_unlocked(&activity)
    }

    /// DET-PAP-302 / DET-PAP-440 (issue #2305): persist one bounded
    /// `CodeModeRunRecord` newest-first in the identity's usage activity ledger.
    pub fn record_code_mode_run(&self, mut run: CodeModeRunRecord) -> Result<(), StoreError> {
        let (script, truncated) = truncate_utf8_bytes(&run.script, MAX_STORED_SCRIPT_BYTES);
        run.script = script;
        run.script_truncated |= truncated;
        run.printed = truncate_utf8_bytes(&run.printed, MAX_STORED_TEXT_BYTES).0;
        run.result_json = run
            .result_json
            .map(|v| truncate_utf8_bytes(&v, MAX_STORED_TEXT_BYTES).0);
        run.error_text = run
            .error_text
            .map(|v| truncate_utf8_bytes(&v, MAX_STORED_TEXT_BYTES).0);
        run.error_message = run
            .error_message
            .map(|v| truncate_utf8_bytes(&v, MAX_STORED_TEXT_BYTES).0);
        if run.nested_calls.len() > MAX_STORED_NESTED_CALLS {
            run.nested_calls.truncate(MAX_STORED_NESTED_CALLS);
        }

        let _held = self
            .usage_activity_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut activity = self.load_usage_activity_unlocked()?;
        activity.code_mode_runs.insert(0, run);
        if activity.code_mode_runs.len() > MAX_CODE_MODE_RUNS {
            activity.code_mode_runs.truncate(MAX_CODE_MODE_RUNS);
        }
        self.write_usage_activity_unlocked(&activity)
    }

    pub fn usage_overview(
        &self,
        name: &str,
        fingerprint: &str,
    ) -> Result<UsageOverview, StoreError> {
        struct ModelBucket {
            provider: Option<String>,
            model: Option<String>,
            calls: u64,
            input: Vec<CategoryValue>,
            thinking: Vec<CategoryValue>,
            cache: Vec<CategoryValue>,
            output: Vec<CategoryValue>,
        }

        let metas = self.list()?;
        let mut doc_count = 0usize;
        let mut input = Vec::new();
        let mut thinking = Vec::new();
        let mut cache = Vec::new();
        let mut output = Vec::new();
        let mut buckets: BTreeMap<String, ModelBucket> = BTreeMap::new();

        for meta in metas {
            doc_count += 1;
            let usage = self.read_usage(&meta.id)?;
            input.push(usage.input);
            thinking.push(usage.thinking);
            cache.push(usage.cache);
            output.push(usage.output);
            for call in usage.calls.values() {
                let (key, provider, model) =
                    normalize_provider_model(call.provider.as_deref(), call.model.as_deref());
                let bucket = buckets.entry(key).or_insert_with(|| ModelBucket {
                    provider,
                    model,
                    calls: 0,
                    input: Vec::new(),
                    thinking: Vec::new(),
                    cache: Vec::new(),
                    output: Vec::new(),
                });
                bucket.calls = bucket.calls.saturating_add(1);
                bucket.input.push(call.input);
                bucket.thinking.push(call.thinking);
                bucket.cache.push(call.cache);
                bucket.output.push(call.output);
            }
        }

        let mut models: Vec<ModelUsageRow> = buckets
            .into_iter()
            .map(|(id, bucket)| ModelUsageRow {
                id,
                provider: bucket.provider,
                model: bucket.model,
                calls: bucket.calls,
                input: merge_category(&bucket.input),
                thinking: merge_category(&bucket.thinking),
                cache: merge_category(&bucket.cache),
                output: merge_category(&bucket.output),
            })
            .collect();
        models.sort_by(|a, b| {
            let a_unattr = a.id == "unattributed";
            let b_unattr = b.id == "unattributed";
            a_unattr
                .cmp(&b_unattr)
                .then_with(|| b.calls.cmp(&a.calls))
                .then_with(|| a.id.cmp(&b.id))
        });

        let activity = self.read_usage_activity()?;
        let mut tools: Vec<ToolUsageRow> = activity
            .tools
            .iter()
            .map(|(tool_name, counters)| ToolUsageRow {
                name: tool_name.clone(),
                calls: counters.calls,
                direct: counters.direct,
                via_code_mode: counters.via_code_mode,
                failed: counters.failed,
                nested_calls: counters.nested_calls,
            })
            .collect();
        tools.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));

        let model_calls = models.iter().map(|m| m.calls).sum();
        let tool_calls = tools.iter().map(|t| t.calls).sum();
        let (code_mode_runs, code_mode_failed) = match activity.tools.get("run_script") {
            Some(counters) => (counters.calls, counters.failed),
            None => (
                activity.code_mode_runs.len() as u64,
                activity
                    .code_mode_runs
                    .iter()
                    .filter(|run| run.outcome == "failed")
                    .count() as u64,
            ),
        };

        Ok(UsageOverview {
            scope: UsageScope {
                kind: "selected_identity",
                name: name.to_string(),
                fingerprint: fingerprint.to_string(),
            },
            input: if doc_count == 0 {
                CategoryValue::complete(0)
            } else {
                merge_category(&input)
            },
            thinking: if doc_count == 0 {
                CategoryValue::complete(0)
            } else {
                merge_category(&thinking)
            },
            cache: if doc_count == 0 {
                CategoryValue::complete(0)
            } else {
                merge_category(&cache)
            },
            output: if doc_count == 0 {
                CategoryValue::complete(0)
            } else {
                merge_category(&output)
            },
            summary: UsageSummary {
                model_calls,
                tool_calls,
                code_mode_runs,
                code_mode_failed,
            },
            models,
            tools,
            code_mode_runs: activity.code_mode_runs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ProviderUsageDetails, TokenUsage};
    use tempfile::TempDir;

    const NODE: &str = "4a24b7a6586c7223eff4cee5dbfd1a1608ef1fe58c73ef9490c8d2d06e37453f";
    const CSS: &str = "body { font-family: sans-serif; }";

    fn sample(
        input: Option<u64>,
        output: Option<u64>,
        cached: Option<u64>,
        thinking: Option<u64>,
        cache_creation: Option<u64>,
    ) -> TokenUsage {
        TokenUsage {
            input,
            output,
            total: None,
            total_required: false,
            cached,
            cache_creation,
            details: thinking.map(|value| ProviderUsageDetails {
                thinking_tokens: Some(value),
                ..ProviderUsageDetails::default()
            }),
        }
    }

    fn store() -> (TempDir, DocumentStore) {
        let dir = TempDir::new().unwrap();
        let store = DocumentStore::new(dir.path().join("documents"), NODE.to_string()).unwrap();
        (dir, store)
    }

    /// CONFORMANCE: REQ-PAP-308 / UT-PAP-556
    /// COUNTEREXAMPLE: inclusive 100/30 and 50/20 stay raw overlapping counts,
    /// absent reports become measured zero, or a replayed call increments twice.
    #[test]
    fn ut_pap_556_usage_normalization_and_accounting() {
        let inclusive = normalize_usage(&sample(Some(100), Some(50), Some(30), Some(20), None));
        assert_eq!(inclusive.input, CategoryValue::complete(70), "input");
        assert_eq!(inclusive.cache, CategoryValue::complete(30), "cache");
        assert_eq!(inclusive.thinking, CategoryValue::complete(20), "thinking");
        assert_eq!(inclusive.output, CategoryValue::complete(30), "output");

        let zero = normalize_usage(&sample(Some(0), Some(0), Some(0), Some(0), None));
        assert_eq!(zero.input, CategoryValue::complete(0));
        assert_eq!(zero.thinking, CategoryValue::complete(0));
        assert_eq!(zero.cache, CategoryValue::complete(0));
        assert_eq!(zero.output, CategoryValue::complete(0));

        let absent = normalize_usage(&sample(Some(40), Some(10), None, None, None));
        assert_eq!(absent.input, CategoryValue::complete(40));
        assert_eq!(absent.output, CategoryValue::complete(10));
        assert_eq!(
            absent.cache,
            CategoryValue::unavailable(),
            "absent cache is not zero"
        );
        assert_eq!(
            absent.thinking,
            CategoryValue::unavailable(),
            "absent thinking is not zero"
        );

        let inconsistent = normalize_usage(&sample(Some(10), Some(5), Some(40), Some(9), None));
        assert_eq!(inconsistent.input, CategoryValue::unavailable());
        assert_eq!(inconsistent.cache, CategoryValue::unavailable());
        assert_eq!(inconsistent.thinking, CategoryValue::unavailable());
        assert_eq!(inconsistent.output, CategoryValue::unavailable());

        let exclusive = normalize_usage(&sample(Some(70), Some(50), Some(30), Some(20), Some(10)));
        assert_eq!(exclusive.input, CategoryValue::complete(80));
        assert_eq!(exclusive.cache, CategoryValue::complete(30));
        assert_eq!(exclusive.thinking, CategoryValue::complete(20));
        assert_eq!(exclusive.output, CategoryValue::complete(30));

        let mut unknown_total = sample(Some(10), Some(2), Some(0), Some(2), Some(4));
        unknown_total.total = None;
        unknown_total.total_required = true;
        let partial = normalize_usage(&unknown_total);
        assert_eq!(partial.input.known, 14);
        assert_eq!(partial.input.coverage, CategoryCoverage::Partial);
        assert_eq!(partial.cache.known, 0);
        assert_eq!(partial.cache.coverage, CategoryCoverage::Partial);
        assert_eq!(partial.output.known, 0);
        assert_eq!(partial.output.coverage, CategoryCoverage::Partial);
        assert_eq!(partial.thinking.known, 2);
        assert_eq!(partial.thinking.coverage, CategoryCoverage::Partial);

        let mut thinking_omitted = sample(Some(30), Some(30), Some(0), Some(2), Some(0));
        thinking_omitted.total = Some(60);
        thinking_omitted.total_required = true;
        thinking_omitted
            .details
            .as_mut()
            .unwrap()
            .thinking_tokens_partial = true;
        let mixed_thinking = normalize_usage(&thinking_omitted);
        assert_eq!(mixed_thinking.thinking.known, 2);
        assert_eq!(mixed_thinking.thinking.coverage, CategoryCoverage::Partial);
        assert_eq!(mixed_thinking.output.known, 28);
        assert_ne!(mixed_thinking.output.coverage, CategoryCoverage::Complete);
        assert_eq!(thinking_omitted.consumed(), Some(60));

        let (_dir, store) = store();
        let no_cache = store.create("NoCache", "plain", CSS).unwrap();
        store
            .account_call(
                &no_cache.id,
                "plain-call",
                Some(&sample(Some(40), Some(10), None, None, None)),
                None,
                None,
            )
            .unwrap();
        let isolated = store.read_usage(&no_cache.id).unwrap();
        assert_eq!(isolated.input, CategoryValue::complete(40));
        assert_eq!(isolated.output, CategoryValue::complete(10));
        assert_eq!(isolated.cache, CategoryValue::unavailable());
        assert_eq!(isolated.thinking, CategoryValue::unavailable());
        assert_eq!(isolated.consumed, CategoryValue::complete(50));
        let answer = breakdown_for_calls(&[(
            "plain-call".into(),
            Some(sample(Some(40), Some(10), None, None, None)),
        )])
        .expect("this-answer breakdown");
        assert_eq!(answer.input, CategoryValue::complete(40));
        assert_eq!(answer.output, CategoryValue::complete(10));

        let fresh = store.create("Fresh", "plain", CSS).unwrap();
        let loaded = store.read_usage(&fresh.id).unwrap();
        assert_eq!(loaded.origin, UsageOrigin::Fresh);
        assert_eq!(loaded.input, CategoryValue::complete(0));
        assert!(!store.usage_path(&fresh.id).exists());

        store
            .account_call(
                &fresh.id,
                "call-a",
                Some(&sample(Some(100), Some(50), Some(30), Some(20), None)),
                Some("openai"),
                Some("gpt-test"),
            )
            .unwrap();
        store
            .account_call(
                &fresh.id,
                "call-a",
                Some(&sample(Some(120), Some(60), Some(40), Some(25), None)),
                Some("openai"),
                Some("gpt-test"),
            )
            .unwrap();
        let replaced = store.read_usage(&fresh.id).unwrap();
        assert_eq!(replaced.calls.len(), 1, "stream replace keeps one call");
        assert_eq!(replaced.input, CategoryValue::complete(80));
        assert_eq!(replaced.cache, CategoryValue::complete(40));
        assert_eq!(replaced.thinking, CategoryValue::complete(25));
        assert_eq!(replaced.output, CategoryValue::complete(35));
        assert_eq!(replaced.consumed, CategoryValue::complete(180));

        let again = store
            .account_call(
                &fresh.id,
                "call-a",
                Some(&sample(Some(120), Some(60), Some(40), Some(25), None)),
                Some("openai"),
                Some("gpt-test"),
            )
            .unwrap();
        assert_eq!(
            again.input.known, replaced.input.known,
            "duplicate delivery is inert"
        );

        store
            .account_call(
                &fresh.id,
                "retry-b",
                Some(&sample(Some(10), Some(4), Some(0), Some(0), None)),
                None,
                None,
            )
            .unwrap();
        let added = store.read_usage(&fresh.id).unwrap();
        assert_eq!(added.calls.len(), 2, "retries are separate calls");
        assert_eq!(added.input, CategoryValue::complete(90));
        assert_eq!(added.cache, CategoryValue::complete(40));
        assert_eq!(added.output, CategoryValue::complete(39));

        store
            .account_call(&fresh.id, "unknown-c", None, None, None)
            .unwrap();
        let mixed = store.read_usage(&fresh.id).unwrap();
        assert_eq!(mixed.input.coverage, CategoryCoverage::Partial);
        assert_eq!(mixed.input.known, 90);
        assert_eq!(mixed.cache.coverage, CategoryCoverage::Partial);
        assert_ne!(mixed.input.coverage, CategoryCoverage::Complete);

        let legacy_doc = store.create("Legacy", "plain", CSS).unwrap();
        store
            .append_chat(
                &legacy_doc.id,
                &[crate::store::ChatTurn::now("assistant", "prior work")],
            )
            .unwrap();
        let legacy = store.read_usage(&legacy_doc.id).unwrap();
        assert_eq!(legacy.origin, UsageOrigin::Legacy);
        assert_eq!(legacy.input, CategoryValue::unavailable());
        store
            .account_call(
                &legacy_doc.id,
                "new-1",
                Some(&sample(Some(8), Some(2), Some(0), Some(0), None)),
                None,
                None,
            )
            .unwrap();
        let continued = store.read_usage(&legacy_doc.id).unwrap();
        assert_eq!(continued.input.coverage, CategoryCoverage::Partial);
        assert_eq!(continued.input.known, 8);
        assert_eq!(continued.output.known, 2);

        let overview = store.usage_overview("Personal", NODE).unwrap();
        assert_eq!(overview.scope.kind, "selected_identity");
        assert_eq!(overview.scope.name, "Personal");
        assert_eq!(overview.input.coverage, CategoryCoverage::Partial);
        assert_eq!(overview.input.known, 138);
        assert_eq!(overview.summary.model_calls, 5);
        assert_eq!(overview.models.len(), 2);

        let mut legacy_call: DocumentUsage = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "origin": "fresh",
            "input": {"known": 70, "coverage": "complete"},
            "thinking": {"known": 0, "coverage": "unavailable"},
            "cache": {"known": 30, "coverage": "complete"},
            "output": {"known": 30, "coverage": "complete"},
            "calls": {
                "old": {
                    "input": {"known": 70, "coverage": "complete"},
                    "thinking": {"known": 0, "coverage": "unavailable"},
                    "cache": {"known": 30, "coverage": "complete"},
                    "output": {"known": 30, "coverage": "complete"}
                }
            }
        }))
        .unwrap();
        legacy_call.recompute();
        assert_eq!(
            legacy_call.consumed.known, 130,
            "pre-consumed observations still contribute a running total"
        );
        assert_eq!(legacy_call.consumed.coverage, CategoryCoverage::Partial);
    }

    #[test]
    fn ut_pap_556_accounted_and_missing_usage_survive_reopen() {
        // CONFORMANCE: REQ-PAP-308 / UT-PAP-556
        // COUNTEREXAMPLE: a null turn total drops both summaries, or missing
        // usage becomes a complete zero, or reload hides known totals.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("documents");
        let store = DocumentStore::new(path.clone(), NODE.to_string()).unwrap();
        let doc = store.create("Reload", "plain", CSS).unwrap();
        store
            .account_call(
                &doc.id,
                "exec-1",
                Some(&sample(Some(40), Some(10), None, None, None)),
                Some("openai"),
                Some("gpt-test"),
            )
            .unwrap();
        store
            .account_call(&doc.id, "missing-1", None, Some("openai"), None)
            .unwrap();
        let before = store.read_usage(&doc.id).unwrap();
        assert_eq!(before.calls.len(), 2);
        assert!(!before.calls.contains_key("local-intent"));
        assert_eq!(before.input.known, 40);
        assert_eq!(before.input.coverage, CategoryCoverage::Partial);
        assert_eq!(before.consumed.known, 50);
        assert_eq!(before.consumed.coverage, CategoryCoverage::Partial);
        drop(store);

        let reopened = DocumentStore::new(path, NODE.to_string()).unwrap();
        let after = reopened.read_usage(&doc.id).unwrap();
        assert_eq!(after.calls.len(), 2);
        assert_eq!(after.input.known, 40);
        assert_eq!(after.input.coverage, CategoryCoverage::Partial);
        assert_eq!(after.output.known, 10);
        assert_eq!(after.consumed.known, 50);
        assert_eq!(after.consumed.coverage, CategoryCoverage::Partial);
        assert_ne!(after.consumed.coverage, CategoryCoverage::Complete);
        assert_ne!(after.input.known, 0);
    }

    #[test]
    fn ut_pap_556_models_tools_and_code_mode_history() {
        // CONFORMANCE: REQ-PAP-308 / UT-PAP-556
        // COUNTEREXAMPLE: usage_overview drops per-model rows, omits unattributed
        // bucket ordering, fails to split provider/model slashes, loses tool counters,
        // or exceeds bounded 200-run / 64 KiB code mode storage caps.
        let dir = TempDir::new().unwrap();
        let store = DocumentStore::new(dir.path().join("documents"), NODE.to_string()).unwrap();
        let doc = store.create("Metrics", "plain", CSS).unwrap();

        store
            .account_call(
                &doc.id,
                "call-anthropic-1",
                Some(&sample(Some(120), Some(30), Some(10), Some(4), Some(15))),
                Some("anthropic/claude-sonnet-4"),
                None,
            )
            .unwrap();
        store
            .account_call(
                &doc.id,
                "call-anthropic-2",
                Some(&sample(Some(80), Some(20), None, None, None)),
                Some("anthropic"),
                Some("claude-sonnet-4"),
            )
            .unwrap();
        store
            .account_call(
                &doc.id,
                "call-unattr-1",
                Some(&sample(Some(10), Some(5), Some(0), Some(0), Some(0))),
                None,
                None,
            )
            .unwrap();

        store
            .record_tool_calls(&[
                ToolCallObservation {
                    name: "run_script".into(),
                    via_code_mode: false,
                    failed: false,
                    nested_calls: 2,
                },
                ToolCallObservation {
                    name: "replace_element".into(),
                    via_code_mode: true,
                    failed: false,
                    nested_calls: 0,
                },
                ToolCallObservation {
                    name: "replace_element".into(),
                    via_code_mode: false,
                    failed: true,
                    nested_calls: 0,
                },
            ])
            .unwrap();

        let huge_script = "a".repeat(70 * 1024);
        let huge_printed = "b".repeat(40 * 1024);
        let many_nested: Vec<CodeModeNestedCall> = (0..250)
            .map(|i| CodeModeNestedCall {
                seq: i + 1,
                tool: format!("tool_{i}"),
                summary: "x=1".into(),
                status: "ok".into(),
            })
            .collect();
        for idx in 0..205 {
            store
                .record_code_mode_run(CodeModeRunRecord {
                    id: format!("run-{idx}"),
                    timestamp: format!("2026-12-12T00:{idx:04}Z"),
                    document_id: Some(doc.id.clone()),
                    document_title: "Metrics".into(),
                    model: "anthropic/claude-sonnet-4".into(),
                    outcome: if idx % 2 == 0 {
                        "finished".into()
                    } else {
                        "failed".into()
                    },
                    failure_kind: None,
                    error_message: None,
                    error_line: None,
                    duration_ms: 42,
                    nested_count: 250,
                    edits: 1,
                    edits_undone: false,
                    privacy_shield: false,
                    script: if idx == 204 {
                        huge_script.clone()
                    } else {
                        format!("print({idx})")
                    },
                    script_truncated: false,
                    nested_calls: if idx == 204 {
                        many_nested.clone()
                    } else {
                        Vec::new()
                    },
                    printed: if idx == 204 {
                        huge_printed.clone()
                    } else {
                        String::new()
                    },
                    result_json: None,
                    error_text: None,
                })
                .unwrap();
        }

        let overview = store.usage_overview("Default", "fp-default").unwrap();
        assert_eq!(overview.summary.model_calls, 3);
        assert_eq!(overview.summary.tool_calls, 3);
        assert_eq!(overview.summary.code_mode_runs, 1);
        assert_eq!(overview.summary.code_mode_failed, 0);

        assert_eq!(overview.models.len(), 2);
        assert_eq!(overview.models[0].id, "anthropic/claude-sonnet-4");
        assert_eq!(overview.models[0].calls, 2);
        assert_eq!(overview.models[0].input.known, 215);
        assert_eq!(overview.models[0].output.known, 46);
        assert_eq!(overview.models[1].id, "unattributed");
        assert_eq!(overview.models[1].calls, 1);

        assert_eq!(overview.tools.len(), 2);
        assert_eq!(overview.tools[0].name, "replace_element");
        assert_eq!(overview.tools[0].calls, 2);
        assert_eq!(overview.tools[0].direct, 1);
        assert_eq!(overview.tools[0].via_code_mode, 1);
        assert_eq!(overview.tools[0].failed, 1);
        assert_eq!(overview.tools[1].name, "run_script");
        assert_eq!(overview.tools[1].nested_calls, 2);

        assert_eq!(overview.code_mode_runs.len(), MAX_CODE_MODE_RUNS);
        let newest = &overview.code_mode_runs[0];
        assert_eq!(newest.id, "run-204");
        assert!(newest.script_truncated);
        assert_eq!(newest.script.len(), MAX_STORED_SCRIPT_BYTES);
        assert_eq!(newest.printed.len(), MAX_STORED_TEXT_BYTES);
        assert_eq!(newest.nested_calls.len(), MAX_STORED_NESTED_CALLS);
    }
}
