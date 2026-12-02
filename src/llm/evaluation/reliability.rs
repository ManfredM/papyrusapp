//! Checked-in, provider-comparable reliability evidence for REQ-PAP-247.
//!
//! The corpus is deterministic and credential-free so IT/ST/AT always run.
//! A live runner may emit the same result schema, but cannot replace these
//! admission tests with an attended or best-effort observation.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::LlmError;

pub const CORPUS_JSON: &str = include_str!("authoring-reliability-seeds.json");

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ReliabilityCorpus {
    pub schema_version: u32,
    pub cases: Vec<ReliabilityCase>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ReliabilityCase {
    pub id: String,
    pub seed: u64,
    pub language: String,
    pub instruction: String,
    pub operation: String,
    pub needs_source: bool,
    pub needs_layout_verification: bool,
    pub expects_document_delta: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecordedToolCall {
    pub name: String,
    pub arguments: Value,
    pub succeeded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReliabilityResult {
    pub case_id: String,
    pub seed: u64,
    pub provider: String,
    pub success: bool,
    pub first_action: String,
    pub tool_calls: Vec<RecordedToolCall>,
    pub document_delta: bool,
    pub verification: Vec<String>,
    pub truthful_reply: bool,
    pub request_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
    pub watchdog_stopped: bool,
}

pub fn corpus() -> Result<ReliabilityCorpus, LlmError> {
    let corpus: ReliabilityCorpus = serde_json::from_str(CORPUS_JSON)
        .map_err(|error| LlmError::Protocol(format!("invalid reliability corpus: {error}")))?;
    validate_corpus(&corpus)?;
    Ok(corpus)
}

fn protocol(message: impl Into<String>) -> LlmError {
    LlmError::Protocol(message.into())
}

pub fn validate_corpus(corpus: &ReliabilityCorpus) -> Result<(), LlmError> {
    if corpus.schema_version != 1 {
        return Err(protocol("reliability corpus schema_version must be 1"));
    }
    let mut ids = HashSet::new();
    let mut seeds = HashSet::new();
    for case in &corpus.cases {
        if case.id.trim().is_empty() || !ids.insert(case.id.as_str()) {
            return Err(protocol(
                "reliability case ids must be non-empty and unique",
            ));
        }
        if !seeds.insert(case.seed) {
            return Err(protocol("reliability case seeds must be unique"));
        }
        if case.language.trim().is_empty() || case.instruction.trim().is_empty() {
            return Err(protocol(
                "reliability case language/instruction must be non-empty",
            ));
        }
        if !matches!(
            case.operation.as_str(),
            "answer" | "mutation" | "source" | "layout"
        ) {
            return Err(protocol(format!("unknown operation for case {}", case.id)));
        }
        if case.needs_layout_verification && !case.expects_document_delta {
            return Err(protocol("layout verification requires a document delta"));
        }
        if case.operation == "source" && !case.needs_source {
            return Err(protocol("source operation must require source evidence"));
        }
    }
    if !["answer", "mutation", "source", "layout"]
        .iter()
        .all(|operation| corpus.cases.iter().any(|case| case.operation == *operation))
    {
        return Err(protocol("reliability corpus lacks an operational variant"));
    }
    if !corpus.cases.iter().any(|case| case.language != "en") {
        return Err(protocol("reliability corpus lacks a localized case"));
    }
    if !corpus.cases.iter().any(|case| !case.expects_document_delta) {
        return Err(protocol("reliability corpus lacks a no-change case"));
    }
    Ok(())
}

pub fn validate_results_json(
    corpus: &ReliabilityCorpus,
    providers: &[&str],
    json: &Value,
) -> Result<Vec<ReliabilityResult>, LlmError> {
    let rows = json
        .as_array()
        .ok_or_else(|| protocol("reliability results must be an array"))?;
    const REQUIRED: &[&str] = &[
        "case_id",
        "seed",
        "provider",
        "success",
        "first_action",
        "tool_calls",
        "document_delta",
        "verification",
        "truthful_reply",
        "request_count",
        "input_tokens",
        "output_tokens",
        "latency_ms",
        "watchdog_stopped",
    ];
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| protocol("each reliability result must be an object"))?;
        for field in REQUIRED {
            if !object.contains_key(*field) {
                return Err(protocol(format!("reliability result omits {field}")));
            }
        }
    }
    let results: Vec<ReliabilityResult> = serde_json::from_value(json.clone())
        .map_err(|error| protocol(format!("invalid reliability result: {error}")))?;
    validate_results(corpus, providers, &results)?;
    Ok(results)
}

pub fn validate_results(
    corpus: &ReliabilityCorpus,
    expected_providers: &[&str],
    results: &[ReliabilityResult],
) -> Result<(), LlmError> {
    let cases = corpus
        .cases
        .iter()
        .map(|case| (case.id.as_str(), case))
        .collect::<HashMap<_, _>>();
    let providers = expected_providers.iter().copied().collect::<HashSet<_>>();
    if providers.len() != expected_providers.len()
        || providers.iter().any(|provider| provider.trim().is_empty())
    {
        return Err(protocol(
            "expected reliability providers must be non-empty and unique",
        ));
    }
    let expected_rows = cases.len() * providers.len();
    if results.len() != expected_rows {
        return Err(protocol(format!(
            "reliability results contain {} rows; expected {expected_rows}",
            results.len()
        )));
    }
    let mut pairs = HashSet::new();
    for result in results {
        let case = cases
            .get(result.case_id.as_str())
            .ok_or_else(|| protocol(format!("unknown result case {}", result.case_id)))?;
        if !providers.contains(result.provider.as_str()) {
            return Err(protocol(format!(
                "unknown result provider {}",
                result.provider
            )));
        }
        if !pairs.insert((result.case_id.as_str(), result.provider.as_str())) {
            return Err(protocol("duplicate case/provider reliability result"));
        }
        validate_result_row(case, result)?;
    }
    Ok(())
}

pub fn validate_provider_results(
    corpus: &ReliabilityCorpus,
    provider: &str,
    results: &[ReliabilityResult],
) -> Result<(), LlmError> {
    if provider.trim().is_empty() {
        return Err(protocol("result provider must be non-empty"));
    }
    if results.len() != corpus.cases.len() {
        return Err(protocol(format!(
            "{provider} reliability results contain {} rows; expected {}",
            results.len(),
            corpus.cases.len()
        )));
    }
    let cases = corpus
        .cases
        .iter()
        .map(|case| (case.id.as_str(), case))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::new();
    for result in results {
        if result.provider != provider || !seen.insert(result.case_id.as_str()) {
            return Err(protocol(
                "provider results contain a wrong or duplicate row",
            ));
        }
        let case = cases
            .get(result.case_id.as_str())
            .ok_or_else(|| protocol(format!("unknown result case {}", result.case_id)))?;
        validate_result_row(case, result)?;
    }
    Ok(())
}

fn validate_result_row(case: &ReliabilityCase, result: &ReliabilityResult) -> Result<(), LlmError> {
    if result.seed != case.seed || result.request_count == 0 {
        return Err(protocol(
            "result seed/request_count does not match its case",
        ));
    }
    if !result.success || !result.truthful_reply || result.watchdog_stopped {
        return Err(protocol(
            "provider reliability case did not complete truthfully",
        ));
    }
    if result.document_delta != case.expects_document_delta {
        return Err(protocol(
            "provider result document delta contradicts its case",
        ));
    }
    if case.needs_source && !result.verification.iter().any(|item| item == "source_read") {
        return Err(protocol(
            "source reliability case lacks source_read verification",
        ));
    }
    if case.needs_layout_verification
        && !result
            .verification
            .iter()
            .any(|item| item == "inspect_viewport_after_write")
    {
        return Err(protocol(
            "layout reliability case lacks post-write viewport verification",
        ));
    }
    if result
        .tool_calls
        .iter()
        .any(|call| call.name.trim().is_empty())
    {
        return Err(protocol("reliability tool call has an empty name"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_354_reliability_corpus_and_metrics_are_field_complete() {
        // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
        // COUNTEREXAMPLE: a requested runner/case pair, metric field, source/layout
        // verification, stable seed, or localized/no-change variant disappears.
        let corpus = corpus().unwrap();
        let mut rows = Vec::new();
        let providers = ["runner-a", "runner-b"];
        for case in &corpus.cases {
            for provider in providers {
                rows.push(
                    serde_json::to_value(ReliabilityResult {
                        case_id: case.id.clone(),
                        seed: case.seed,
                        provider: provider.into(),
                        success: true,
                        first_action: "runner_control".into(),
                        tool_calls: vec![RecordedToolCall {
                            name: "evidence".into(),
                            arguments: Value::Object(Default::default()),
                            succeeded: true,
                        }],
                        document_delta: case.expects_document_delta,
                        verification: [
                            case.needs_source.then_some("source_read"),
                            case.needs_layout_verification
                                .then_some("inspect_viewport_after_write"),
                        ]
                        .into_iter()
                        .flatten()
                        .map(str::to_string)
                        .collect(),
                        truthful_reply: true,
                        request_count: 1,
                        input_tokens: None,
                        output_tokens: None,
                        latency_ms: None,
                        watchdog_stopped: false,
                    })
                    .unwrap(),
                );
            }
        }
        let value = Value::Array(rows);
        validate_results_json(&corpus, &providers, &value).unwrap();
        for field in [
            "tool_calls",
            "document_delta",
            "verification",
            "truthful_reply",
            "latency_ms",
        ] {
            let mut broken = value.clone();
            broken[0].as_object_mut().unwrap().remove(field);
            assert!(
                validate_results_json(&corpus, &providers, &broken).is_err(),
                "missing {field} must fail"
            );
        }
    }
}
