//! DET-PAP-302: durable per-document token accounting.

use crate::library_fs as fs;
use std::collections::BTreeMap;
use std::sync::PoisonError;

use serde::{Deserialize, Serialize};

use super::repository::DocumentStore;
use crate::llm::TokenUsage;
use crate::store::StoreError;

const USAGE_SCHEMA: u32 = 1;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentUsageRow {
    pub id: String,
    pub title: String,
    pub archived: bool,
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageOverview {
    pub scope: UsageScope,
    pub input: CategoryValue,
    pub thinking: CategoryValue,
    pub cache: CategoryValue,
    pub output: CategoryValue,
    pub documents: Vec<DocumentUsageRow>,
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

    pub fn usage_overview(
        &self,
        name: &str,
        fingerprint: &str,
    ) -> Result<UsageOverview, StoreError> {
        let mut documents = Vec::new();
        let mut input = Vec::new();
        let mut thinking = Vec::new();
        let mut cache = Vec::new();
        let mut output = Vec::new();
        for meta in self.list()? {
            let usage = self.read_usage(&meta.id)?;
            input.push(usage.input);
            thinking.push(usage.thinking);
            cache.push(usage.cache);
            output.push(usage.output);
            documents.push(DocumentUsageRow {
                id: meta.id,
                title: meta.title,
                archived: meta.archived,
                input: usage.input,
                thinking: usage.thinking,
                cache: usage.cache,
                output: usage.output,
            });
        }
        Ok(UsageOverview {
            scope: UsageScope {
                kind: "selected_identity",
                name: name.to_string(),
                fingerprint: fingerprint.to_string(),
            },
            input: if documents.is_empty() {
                CategoryValue::complete(0)
            } else {
                merge_category(&input)
            },
            thinking: if documents.is_empty() {
                CategoryValue::complete(0)
            } else {
                merge_category(&thinking)
            },
            cache: if documents.is_empty() {
                CategoryValue::complete(0)
            } else {
                merge_category(&cache)
            },
            output: if documents.is_empty() {
                CategoryValue::complete(0)
            } else {
                merge_category(&output)
            },
            documents,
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
        assert_eq!(overview.documents.len(), 3);
        assert_eq!(overview.input.coverage, CategoryCoverage::Partial);
        assert_eq!(overview.input.known, 138);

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
}
