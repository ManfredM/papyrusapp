//! Per-app helper job store keyed by document id (SYS-PAP-130).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;

use super::{
    assign_jobs, finish_ready, stop_job, submit_report, AssignError, HelperFact, HelperState, Job,
    JobHandle, JobSpec, JobStatus, ModelKind, Scope, StopError,
};
use crate::llm::LlmClient;

const EVENT_CAPACITY: usize = 64;

type SpawnHook = Arc<dyn Fn(String, Vec<JobHandle>) + Send + Sync>;

#[derive(Clone)]
pub struct HelperOrchestrator {
    inner: Arc<Inner>,
}

struct Inner {
    states: Mutex<HashMap<String, HelperState>>,
    tasks: Mutex<HashMap<String, JoinHandle<()>>>,
    helper_llms: Mutex<HashMap<String, Arc<dyn LlmClient>>>,
    compose_llms: Mutex<HashMap<String, Arc<dyn LlmClient>>>,
    compose_loops: Mutex<HashMap<String, crate::config::ToolLoopConfig>>,
    destinations: Mutex<HashMap<String, HelperTurnCapabilities>>,
    events: broadcast::Sender<HelperEvent>,
    spawn_hook: Mutex<Option<SpawnHook>>,
    coordinated: Mutex<HashMap<String, SpawnHook>>,
    parent_leases: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    saved_versions: Mutex<HashMap<String, (String, crate::store::VersionToken)>>,
    /// Issue #1659: the body a report batch's writer adopted at settlement.
    adopted_bodies: Mutex<HashMap<String, String>>,
    cancelled: Mutex<std::collections::HashSet<String>>,
    finished_workers: Mutex<std::collections::HashSet<String>>,
    research_context: Mutex<HashMap<String, (String, Vec<crate::llm::ToolSpec>)>>,

    consents: Mutex<HashMap<String, Option<bool>>>,
    consent_prompts: Mutex<HashMap<String, Value>>,
    consent_notify: Notify,
    persist: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

#[derive(Debug, Clone)]
pub struct HelperEvent {
    pub document_id: String,
    pub payload: Value,
}

/// Originating-turn model and session capabilities for helper fill and compose.
#[derive(Clone)]
pub struct HelperTurnCapabilities {
    pub model_id: String,
    pub model_label: String,
    pub provider: String,
    pub file_upload: Option<crate::config::FileUploadCapability>,
    pub native_website_browser: bool,
    pub native_document_screenshot: bool,
}

tokio::task_local! {
    static CURRENT: HelperOrchestrator;
    static CURRENT_JOB: String;
    static SPLIT: std::cell::RefCell<Option<crate::helpers::SplitDecision>>;
}

impl Default for HelperOrchestrator {
    fn default() -> Self {
        Self::new()
    }
}

impl HelperOrchestrator {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            inner: Arc::new(Inner {
                states: Mutex::new(HashMap::new()),
                tasks: Mutex::new(HashMap::new()),
                helper_llms: Mutex::new(HashMap::new()),
                compose_llms: Mutex::new(HashMap::new()),
                compose_loops: Mutex::new(HashMap::new()),
                destinations: Mutex::new(HashMap::new()),
                events,
                spawn_hook: Mutex::new(None),
                coordinated: Mutex::new(HashMap::new()),
                parent_leases: Mutex::new(HashMap::new()),
                saved_versions: Mutex::new(HashMap::new()),
                adopted_bodies: Mutex::new(HashMap::new()),
                cancelled: Mutex::new(std::collections::HashSet::new()),
                finished_workers: Mutex::new(std::collections::HashSet::new()),
                research_context: Mutex::new(HashMap::new()),
                consents: Mutex::new(HashMap::new()),
                consent_prompts: Mutex::new(HashMap::new()),
                consent_notify: Notify::new(),
                persist: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn persist_lock(&self, document_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.inner
            .persist
            .lock()
            .expect("helper persist")
            .entry(document_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn reset_consent(&self, document_id: &str) {
        self.inner
            .consents
            .lock()
            .expect("helper consent")
            .remove(document_id);
        self.inner
            .consent_prompts
            .lock()
            .expect("helper consent")
            .remove(document_id);
    }

    /// Inserts an undecided entry. Returns true if this caller should emit
    /// the one `consent_required` event for the run.
    pub fn begin_consent_if_needed(&self, document_id: &str) -> bool {
        let mut consents = self.inner.consents.lock().expect("helper consent");
        if consents.contains_key(document_id) {
            return false;
        }
        consents.insert(document_id.to_string(), None);
        true
    }

    pub fn remember_consent_prompt(&self, document_id: &str, payload: Value) {
        self.inner
            .consent_prompts
            .lock()
            .expect("helper consent")
            .insert(document_id.to_string(), payload);
    }

    pub fn decide_consent(&self, document_id: &str, allow: bool) {
        self.inner
            .consents
            .lock()
            .expect("helper consent")
            .insert(document_id.to_string(), Some(allow));
        self.inner
            .consent_prompts
            .lock()
            .expect("helper consent")
            .remove(document_id);
        self.inner.consent_notify.notify_waiters();
    }

    pub async fn await_consent(&self, document_id: &str) -> bool {
        loop {
            if let Some(decision) = self
                .inner
                .consents
                .lock()
                .expect("helper consent")
                .get(document_id)
                .copied()
                .flatten()
            {
                return decision;
            }
            self.inner.consent_notify.notified().await;
        }
    }

    pub fn consent_helpers(&self, document_id: &str) -> (Vec<Value>, &'static str) {
        self.with_state(document_id, "", |state| {
            let mut jobs: Vec<&Job> = state
                .jobs()
                .filter(|job| {
                    matches!(
                        job.status,
                        JobStatus::Started | JobStatus::Queued | JobStatus::Running
                    )
                })
                .collect();
            jobs.sort_by(|a, b| {
                a.helper_name
                    .cmp(&b.helper_name)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let whole = jobs
                .iter()
                .any(|job| job.scope == Scope::WholeDocument && !job.anchors.is_empty());
            let helpers = jobs
                .iter()
                .map(|job| {
                    let passages = if job.anchors.is_empty() {
                        let title = job.title.trim();
                        vec![if title.is_empty() {
                            "a draft".to_string()
                        } else {
                            title.to_string()
                        }]
                    } else if job.scope == Scope::WholeDocument {
                        vec!["the whole document".to_string()]
                    } else {
                        job.anchors
                            .iter()
                            .map(|anchor| passage_label(state.body(), anchor))
                            .collect()
                    };
                    json!({
                        "name": job.helper_name,
                        "anchors": job.anchors,
                        "passages": passages,
                    })
                })
                .collect();
            (helpers, if whole { "document" } else { "passages" })
        })
    }

    pub fn stop_active(&self, document_id: &str, body: &str) {
        if self.is_coordinated(document_id) {
            self.inner
                .cancelled
                .lock()
                .expect("cancelled")
                .insert(document_id.into());
        }
        self.abort_task(document_id, COMPOSE_TASK);
        let was_composing = self.with_state(document_id, body, |state| state.composing());
        self.with_state(document_id, body, |state| state.finish_compose());
        if was_composing {
            self.emit(document_id, json!({ "type": "composed", "stopped": true }));
        }
        let ids: Vec<String> = self.with_state(document_id, body, |state| {
            state
                .jobs()
                .filter(|job| {
                    matches!(
                        job.status,
                        JobStatus::Started | JobStatus::Queued | JobStatus::Running
                    )
                })
                .map(|job| job.id.clone())
                .collect()
        });
        for job_id in ids {
            let _ = self.stop(document_id, body, &job_id);
        }
    }

    pub fn set_spawn_hook(&self, hook: Option<SpawnHook>) {
        *self.inner.spawn_hook.lock().expect("helper spawn hook") = hook;
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HelperEvent> {
        self.inner.events.subscribe()
    }

    pub fn inject_helper_llm(&self, name: impl Into<String>, llm: Arc<dyn LlmClient>) {
        self.inner
            .helper_llms
            .lock()
            .expect("helper llm registry")
            .insert(name.into(), llm);
    }

    pub fn remember_compose_llm(
        &self,
        document_id: &str,
        llm: Arc<dyn LlmClient>,
        loop_config: crate::config::ToolLoopConfig,
    ) {
        self.inner
            .compose_llms
            .lock()
            .expect("compose llm")
            .insert(document_id.to_string(), llm);
        self.inner
            .compose_loops
            .lock()
            .expect("compose loop")
            .insert(document_id.to_string(), loop_config);
    }

    pub fn remember_destination(
        &self,
        document_id: &str,
        label: impl Into<String>,
        provider: impl Into<String>,
    ) {
        self.remember_capabilities(
            document_id,
            HelperTurnCapabilities {
                model_id: String::new(),
                model_label: label.into(),
                provider: provider.into(),
                file_upload: None,
                native_website_browser: false,
                native_document_screenshot: false,
            },
        );
    }

    pub fn remember_capabilities(&self, document_id: &str, capabilities: HelperTurnCapabilities) {
        self.inner
            .destinations
            .lock()
            .expect("helper destination")
            .insert(document_id.to_string(), capabilities);
    }

    pub fn capabilities(&self, document_id: &str) -> Option<HelperTurnCapabilities> {
        self.inner
            .destinations
            .lock()
            .expect("helper destination")
            .get(document_id)
            .cloned()
    }

    pub fn destination(&self, document_id: &str) -> Option<(String, String)> {
        self.capabilities(document_id)
            .map(|caps| (caps.model_label, caps.provider))
    }

    pub fn take_compose_run(
        &self,
        document_id: &str,
    ) -> Option<(Arc<dyn LlmClient>, crate::config::ToolLoopConfig)> {
        let llm = self
            .inner
            .compose_llms
            .lock()
            .expect("compose llm")
            .remove(document_id)?;
        let loop_config = self
            .inner
            .compose_loops
            .lock()
            .expect("compose loop")
            .remove(document_id)
            .unwrap_or(crate::config::ToolLoopConfig {
                max_iterations: 60,
                max_identical_calls: 3,
                max_stale_reads: 6,
                max_no_progress_writes: 3,
                max_request_chars: 0,
            });
        Some((llm, loop_config))
    }

    pub fn llm_for(&self, helper: &str, fallback: &Arc<dyn LlmClient>) -> Arc<dyn LlmClient> {
        self.inner
            .helper_llms
            .lock()
            .expect("helper llm registry")
            .get(helper)
            .cloned()
            .unwrap_or_else(|| fallback.clone())
    }

    pub fn store_task(&self, document_id: &str, job_id: &str, handle: JoinHandle<()>) {
        self.inner
            .tasks
            .lock()
            .expect("helper tasks")
            .insert(task_key(document_id, job_id), handle);
    }

    pub fn abort_task(&self, document_id: &str, job_id: &str) {
        if let Some(handle) = self
            .inner
            .tasks
            .lock()
            .expect("helper tasks")
            .remove(&task_key(document_id, job_id))
        {
            handle.abort();
            self.worker_finished(document_id, job_id);
        }
    }

    pub fn emit(&self, document_id: &str, payload: Value) {
        let _ = self.inner.events.send(HelperEvent {
            document_id: document_id.to_string(),
            payload,
        });
    }

    pub fn with_state<T>(
        &self,
        document_id: &str,
        body: &str,
        f: impl FnOnce(&mut HelperState) -> T,
    ) -> T {
        let mut map = self.inner.states.lock().expect("helper registry");
        let state = map
            .entry(document_id.to_string())
            .or_insert_with(|| HelperState::new(body));
        f(state)
    }

    pub fn sync_body(&self, document_id: &str, body: &str) {
        if let Some(state) = self
            .inner
            .states
            .lock()
            .expect("helper registry")
            .get_mut(document_id)
        {
            state.set_body(body);
        }
    }

    pub fn write_overlaps_holds(&self, document_id: &str, previous: &str, next: &str) -> bool {
        self.inner
            .states
            .lock()
            .expect("helper registry")
            .get(document_id)
            .is_some_and(|state| state.write_overlaps_holds(previous, next))
    }

    pub fn has_active(&self, document_id: &str) -> bool {
        self.inner
            .states
            .lock()
            .expect("helper registry")
            .get(document_id)
            .is_some_and(HelperState::is_active)
    }

    pub fn occupancy(&self, document_id: &str) -> Vec<Value> {
        self.with_state(document_id, "", |state| {
            state
                .jobs()
                .filter(|job| {
                    matches!(
                        job.status,
                        JobStatus::Started | JobStatus::Queued | JobStatus::Running
                    )
                })
                .map(|job| {
                    json!({
                        "name": job.helper_name,
                        "anchors": job.anchors,
                        "job_id": job.id,
                    })
                })
                .collect()
        })
    }

    pub fn list_jobs(&self, document_id: &str, body: &str) -> Value {
        self.with_state(document_id, body, |state| {
            let jobs: Vec<Value> = state
                .jobs()
                .map(|job| {
                    json!({
                        "job_id": job.id,
                        "helper": job.helper_name,
                        "title": job.title,
                        "anchors": job.anchors,
                        "status": status_name(job.status),
                        "started_at": job.started_at,
                        "error": job.error,
                        "report_available": job.report.is_some(),
                        "because": proposed_because(state, &job.id),
                        "reasons": proposed_reasons(state, &job.id),
                    })
                })
                .collect();
            json!({ "jobs": jobs, "composing": state.composing() })
        })
    }

    pub fn backlog_events(&self, document_id: &str, body: &str) -> Vec<Value> {
        let mut events = self.with_state(document_id, body, |state| {
            state
                .facts()
                .iter()
                .map(|fact| {
                    let mut value = fact_payload(fact, state);
                    if let Some(job) = value["job_id"].as_str().and_then(|id| state.job(id)) {
                        value["error"] = json!(job.error);
                        value["report_available"] = json!(job.report.is_some());
                    }
                    value
                })
                .collect::<Vec<_>>()
        });
        let undecided = self
            .inner
            .consents
            .lock()
            .expect("helper consent")
            .get(document_id)
            .copied()
            == Some(None);
        if undecided {
            if let Some(prompt) = self
                .inner
                .consent_prompts
                .lock()
                .expect("helper consent")
                .get(document_id)
                .cloned()
            {
                events.push(prompt);
            }
        }
        events
    }

    pub fn assign_from_json(
        &self,
        document_id: &str,
        body: &str,
        jobs: &Value,
    ) -> Result<Value, String> {
        let specs = parse_job_specs(jobs)?;
        self.with_state(document_id, body, |state| {
            assign_jobs(state, specs, Instant::now()).map(|handles| {
                let value = json!({
                    "jobs": handles.iter().map(|h| json!({
                        "job_id": h.job_id,
                        "helper": h.helper_name,
                        "anchors": h.anchors,
                        "status": status_name(h.status),
                    })).collect::<Vec<_>>(),
                });
                for handle in &handles {
                    let title = state
                        .job(&handle.job_id)
                        .map(|job| {
                            if job.title.is_empty() {
                                job.helper_name.clone()
                            } else {
                                job.title.clone()
                            }
                        })
                        .unwrap_or_else(|| handle.helper_name.clone());
                    self.emit(
                        document_id,
                        json!({
                            "type": "started",
                            "job_id": handle.job_id,
                            "helper": handle.helper_name,
                            "title": title,
                            "anchors": handle.anchors,
                        }),
                    );
                }
                (handles, value)
            })
        })
        .map(|(handles, value)| {
            // A successful direct assignment is also a decomposition decision.
            // Record ownership before spawning workers, never on a failed plan.
            if handles.iter().all(|handle| handle.anchors.is_empty()) {
                set_split(crate::helpers::SplitDecision::Drafts);
                self.emit(document_id, json!({ "type": "composing" }));
            } else {
                set_split(crate::helpers::SplitDecision::Passages);
            }
            self.reset_consent(document_id);
            spawn_assigned(self, document_id, handles);
            value
        })
        .map_err(assign_error)
    }

    pub fn plan_from_json(
        &self,
        document_id: &str,
        body: &str,
        arguments: &Value,
    ) -> Result<Value, String> {
        let split = arguments
            .get("split")
            .and_then(Value::as_bool)
            .ok_or_else(|| "plan_work requires split".to_string())?;
        let reason = arguments
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !split {
            if matches!(
                current_split(),
                Some(
                    crate::helpers::SplitDecision::Drafts
                        | crate::helpers::SplitDecision::Passages
                        | crate::helpers::SplitDecision::ReportsSettled
                )
            ) {
                return Err(
                    "parallel work already owns this turn; do not switch to serial writing".into(),
                );
            }
            let slices = arguments
                .get("independent_slices")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    "plan_work requires independent_slices; resubmit with the count of distinct requested pieces. split:false only when that count is 1."
                        .to_string()
                })?;
            if slices >= 2 {
                return Err(format!(
                    "{slices} independent slices cannot use split:false; resubmit plan_work with split:true and at least {slices} report tasks. Do not write the body this turn."
                ));
            }
            if slices != 1 || reason.trim().is_empty() {
                return Err(
                    "split:false requires exactly one independent slice and a non-empty reason"
                        .into(),
                );
            }
            set_split(crate::helpers::SplitDecision::Serial);
            return Ok(json!({ "split": false, "reason": reason, "independent_slices": slices }));
        }
        let tasks = arguments
            .get("tasks")
            .and_then(Value::as_array)
            .ok_or_else(|| "split:true requires a tasks array".to_string())?;
        if tasks.len() < 2 {
            return Err("split:true needs at least two tasks".into());
        }
        let any_anchors = tasks.iter().any(|task| {
            task.get("anchors")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        });
        let all_anchors = tasks.iter().all(|task| {
            task.get("anchors")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
        });
        if any_anchors && !all_anchors {
            return Err("report tasks and live passages cannot mix in one plan".into());
        }
        if all_anchors {
            let lists: Vec<Vec<String>> = tasks
                .iter()
                .map(|task| {
                    task.get("anchors")
                        .and_then(Value::as_array)
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .collect();
            let tree = super::hold::anchor_tree(body);
            for (i, a) in lists.iter().enumerate() {
                for b in lists.iter().skip(i + 1) {
                    if a.iter()
                        .any(|aa| b.iter().any(|bb| super::tree_overlap(&tree, aa, bb)))
                    {
                        return Err(
                            "those passages sit inside each other; name sibling places".into()
                        );
                    }
                }
            }
        }
        let jobs = Value::Array(tasks.to_vec());
        let assigned = self.assign_from_json(document_id, body, &jobs)?;
        Ok(json!({
            "split": true,
            "reason": reason,
            "mode": if all_anchors { "passages" } else { "reports" },
            "jobs": assigned.get("jobs").cloned().unwrap_or(Value::Array(vec![])),
        }))
    }

    pub fn begin_compose_if_ready(&self, document_id: &str) -> bool {
        if self.is_coordinated(document_id) {
            return false;
        }
        self.with_state(document_id, "", |state| state.begin_compose_if_ready())
    }

    pub fn finish_compose(&self, document_id: &str) {
        self.with_state(document_id, "", |state| state.finish_compose());
    }

    /// DET-PAP-227 (issue #1659): what compose's opening request carries —
    /// one index entry per settled report, never the report texts.
    pub fn settled_report_index_json(&self, document_id: &str) -> Value {
        self.with_state(document_id, "", |state| {
            json!(state
                .settled_reports()
                .into_iter()
                .map(report_index)
                .collect::<Vec<_>>())
        })
    }

    /// DET-PAP-227 (issue #1659): one part of a helper's report within the
    /// read budget, so every byte stays reachable without the whole report
    /// entering the writer's context.
    pub fn read_report(
        &self,
        document_id: &str,
        job_id: &str,
        offset: usize,
    ) -> Result<String, String> {
        self.with_state(document_id, "", |state| {
            let job = state.job(job_id).ok_or_else(|| {
                format!("no helper job has id '{job_id}' — use a job_id from the settled helpers")
            })?;
            let report = job
                .report
                .as_deref()
                .filter(|report| !report.is_empty())
                .ok_or_else(|| format!("helper job '{job_id}' has no report"))?;
            crate::tools::text_page(
                &format!("report '{job_id}'"),
                &format!("Report {job_id}"),
                report,
                offset,
                |end| {
                    format!(
                        "Call read_report with job_id=\"{job_id}\" and offset={end} for the next part."
                    )
                },
            )
        })
    }

    pub fn submit_from_json(
        &self,
        document_id: &str,
        body: &str,
        _job_id: &str,
        _records: &Value,
    ) -> Result<(), String> {
        self.with_state(document_id, body, |_| ());
        Err(
            "parallel helpers gather and prepare information; they do not write the live document. Submit a report instead."
                .into(),
        )
    }

    pub fn submit_report_from_json(
        &self,
        document_id: &str,
        body: &str,
        job_id: &str,
        report: &str,
    ) -> Result<(), String> {
        self.with_state(document_id, body, |state| {
            submit_report(state, job_id, report.to_string()).map_err(|e| format!("{e:?}"))
        })
    }

    pub fn finish_document(&self, document_id: &str, body: &str) -> Result<String, String> {
        self.with_state(document_id, body, |state| {
            finish_ready(state).map(|_| state.body().to_string())
        })
        .map_err(|e| format!("{e:?}"))
    }

    pub fn stop(&self, document_id: &str, body: &str, job_id: &str) -> Result<(), String> {
        self.abort_task(document_id, job_id);
        self.with_state(document_id, body, |state| {
            stop_job(state, job_id).map_err(|e| match e {
                StopError::UnknownJob => "unknown job".to_string(),
            })
        })?;
        self.emit(
            document_id,
            json!({
                "type": "stopped",
                "job_id": job_id,
            }),
        );
        Ok(())
    }
}

const COMPOSE_TASK: &str = "__compose__";

fn task_key(document_id: &str, job_id: &str) -> String {
    format!("{document_id}:{job_id}")
}

/// DET-PAP-227 (issue #1659): most section headings one index entry lists.
pub const REPORT_SECTIONS: usize = 40;
const SECTION_HEADING_CHARS: usize = 120;

/// DET-PAP-227 (issue #1659): a report's sections — each Markdown heading or
/// whole-line bold title with the byte offset at which its line starts, so
/// `read_report` can start right there.
fn report_sections(report: &str) -> Vec<Value> {
    let mut sections = Vec::new();
    let mut offset = 0usize;
    for line in report.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let text = line.trim();
        let bold = text.len() > 4 && text.starts_with("**") && text.ends_with("**");
        if !(text.starts_with('#') || bold) {
            continue;
        }
        let heading: String = text.chars().take(SECTION_HEADING_CHARS).collect();
        sections.push(json!({ "heading": heading, "offset": start }));
        if sections.len() == REPORT_SECTIONS {
            break;
        }
    }
    sections
}

/// DET-PAP-227 (issue #1659): the index entry the writer receives for one
/// job instead of its report text.
fn report_index(job: &Job) -> Value {
    let report = job.report.as_deref().unwrap_or_default();
    json!({
        "job_id": job.id,
        "helper": job.helper_name,
        "title": job.title,
        "status": status_name(job.status),
        "error": job.error,
        "report_available": job.report.is_some(),
        "report_bytes": report.len(),
        "sections": report_sections(report),
    })
}

fn status_name(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "queued",
        JobStatus::Started => "started",
        JobStatus::Running => "running",
        JobStatus::Completed => "completed",
        JobStatus::Proposed => "proposed",
        JobStatus::Stopped => "stopped",
        JobStatus::Expired => "expired",
    }
}

fn job_label(job: Option<&Job>) -> (String, String, Vec<String>) {
    match job {
        Some(job) => (
            job.helper_name.clone(),
            if job.title.is_empty() {
                job.helper_name.clone()
            } else {
                job.title.clone()
            },
            job.anchors.clone(),
        ),
        None => (String::new(), String::new(), Vec::new()),
    }
}

fn fact_payload(fact: &HelperFact, state: &HelperState) -> Value {
    match fact {
        HelperFact::Started { job_id } => {
            let (helper, title, anchors) = job_label(state.job(job_id));
            json!({
                "type": "started",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
            })
        }
        HelperFact::Running { job_id } => {
            let (helper, title, anchors) = job_label(state.job(job_id));
            json!({
                "type": "running",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
            })
        }
        HelperFact::Completed { job_id } => {
            let (helper, title, anchors) = job_label(state.job(job_id));
            json!({
                "type": "completed",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
            })
        }
        HelperFact::Proposed { job_id, anchors } => {
            let (helper, title, _) = job_label(state.job(job_id));
            json!({
                "type": "proposed",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
                "because": proposed_because(state, job_id),
                "reasons": proposed_reasons(state, job_id),
            })
        }
        HelperFact::Stopped { job_id } => {
            let (helper, title, anchors) = job_label(state.job(job_id));
            json!({
                "type": "stopped",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
            })
        }
        HelperFact::Expired { job_id } => {
            let (helper, title, anchors) = job_label(state.job(job_id));
            json!({
                "type": "expired",
                "job_id": job_id,
                "helper": helper,
                "title": title,
                "anchors": anchors,
            })
        }
    }
}

fn passage_label(body: &str, anchor: &str) -> String {
    let needle = format!("data-papyrus-anchor=\"{anchor}\"");
    let Some(at) = body.find(&needle) else {
        return anchor.to_string();
    };
    let open = body[..at].rfind('<').unwrap_or(at);
    let rest = &body[open..];
    let Some(gt) = rest.find('>') else {
        return anchor.to_string();
    };
    let tag = rest[1..gt].split_whitespace().next().unwrap_or("");
    let inner = &rest[gt + 1..];
    let close = format!("</{tag}");
    let region = inner.split(&close).next().unwrap_or(inner);
    let mut text = String::new();
    let mut chars = region.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for next in chars.by_ref() {
                if next == '>' {
                    break;
                }
            }
            continue;
        }
        text.push(c);
        if text.len() > 120 {
            break;
        }
    }
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        anchor.to_string()
    } else {
        collapsed.chars().take(80).collect()
    }
}

fn proposed_because(state: &HelperState, job_id: &str) -> Vec<String> {
    state
        .job(job_id)
        .map(|job| job.records.iter().map(|r| r.because.clone()).collect())
        .unwrap_or_default()
}

fn proposed_reasons(state: &HelperState, job_id: &str) -> Vec<Value> {
    state
        .job(job_id)
        .map(|job| {
            job.records
                .iter()
                .map(|r| {
                    json!({
                        "anchor": r.target,
                        "because": r.because,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn assign_error(e: AssignError) -> String {
    match e {
        AssignError::UnknownHelper(n) => format!("unknown helper '{n}'"),
        AssignError::OverlappingTargets => {
            "those passages sit inside each other; name places first".into()
        }
        AssignError::Hold(h) => format!("could not hold passage ({:?})", h.reason),
        AssignError::HostedOnly => "Several helpers is only available with a company model".into(),
        AssignError::MissingPassage => "that passage is not in the document".into(),
        AssignError::MixedModes => "report tasks and live passages cannot mix in one assign".into(),
    }
}

fn parse_job_specs(jobs: &Value) -> Result<Vec<JobSpec>, String> {
    let list = jobs
        .as_array()
        .ok_or_else(|| "assign_helpers requires a jobs array".to_string())?;
    let mut specs = Vec::new();
    for job in list {
        let helper = job
            .get("helper")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let anchors = job
            .get("anchors")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let instruction = job
            .get("instruction")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let depends_on = job
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let scope = match job.get("scope").and_then(Value::as_str) {
            Some("whole_document") => Scope::WholeDocument,
            _ => Scope::Passages,
        };
        let model_kind = match job.get("model_kind").and_then(Value::as_str) {
            Some("local") => ModelKind::Local,
            _ => ModelKind::Hosted,
        };
        specs.push(JobSpec {
            helper_name: helper.to_string(),
            anchors,
            instruction,
            depends_on,
            scope,
            model_kind,
            insert_html: job.get("html").and_then(Value::as_str).map(str::to_string),
            title: job
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    Ok(specs)
}

fn spawn_assigned(orch: &HelperOrchestrator, document_id: &str, handles: Vec<JobHandle>) {
    if handles.is_empty() {
        return;
    }
    let hook = orch
        .inner
        .coordinated
        .lock()
        .expect("coordinator")
        .get(document_id)
        .cloned()
        .or_else(|| {
            orch.inner
                .spawn_hook
                .lock()
                .expect("helper spawn hook")
                .clone()
        });
    if let Some(hook) = hook {
        hook(document_id.to_string(), handles);
    }
}

fn current() -> HelperOrchestrator {
    CURRENT
        .try_with(|orch| orch.clone())
        .unwrap_or_else(|_| FALLBACK.clone())
}

static FALLBACK: std::sync::LazyLock<HelperOrchestrator> =
    std::sync::LazyLock::new(HelperOrchestrator::new);

pub async fn scope<F, T>(orch: HelperOrchestrator, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    CURRENT.scope(orch, fut).await
}

pub async fn scope_job<F, T>(job_id: String, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    CURRENT_JOB.scope(job_id, fut).await
}

pub async fn split_scope<F, T>(fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    SPLIT.scope(std::cell::RefCell::new(None), fut).await
}

pub fn current_split() -> Option<crate::helpers::SplitDecision> {
    SPLIT.try_with(|slot| *slot.borrow()).ok().flatten()
}

/// True only inside `split_scope`, which production wraps around a Several-helpers turn.
pub fn several_helpers_turn() -> bool {
    SPLIT.try_with(|_| ()).is_ok()
}

pub fn set_split(decision: crate::helpers::SplitDecision) {
    let _ = SPLIT.try_with(|slot| {
        *slot.borrow_mut() = Some(decision);
    });
}

pub fn assign_from_json(document_id: &str, body: &str, jobs: &Value) -> Result<Value, String> {
    current().assign_from_json(document_id, body, jobs)
}

pub fn submit_from_json(
    document_id: &str,
    body: &str,
    job_id: &str,
    records: &Value,
) -> Result<(), String> {
    current().submit_from_json(document_id, body, job_id, records)
}

pub fn finish_document(document_id: &str, body: &str) -> Result<String, String> {
    current().finish_document(document_id, body)
}

pub fn stop(document_id: &str, body: &str, job_id: &str) -> Result<(), String> {
    current().stop(document_id, body, job_id)
}

pub fn list_jobs(document_id: &str, body: &str) -> Value {
    current().list_jobs(document_id, body)
}

pub fn dispatch_helper_tool(
    name: &str,
    arguments: &Value,
    document_id: Option<&str>,
    body: &str,
) -> Option<Result<String, String>> {
    let document_id = document_id?;
    let orch = current();
    match name {
        "plan_work" => Some(
            orch.plan_from_json(document_id, body, arguments)
                .map(|v| v.to_string()),
        ),
        "assign_helpers" => {
            let jobs = arguments.get("jobs").cloned().unwrap_or(Value::Null);
            Some(
                orch.assign_from_json(document_id, body, &jobs)
                    .map(|v| v.to_string()),
            )
        }
        "list_helper_jobs" => Some(Ok(orch.list_jobs(document_id, body).to_string())),
        "read_report" => {
            let job_id = arguments
                .get("job_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            let offset = arguments
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            Some(orch.read_report(document_id, job_id, offset))
        }
        "submit_report" => {
            let job_id = CURRENT_JOB.try_with(|id| id.clone()).ok().or_else(|| {
                arguments
                    .get("job_id")
                    .and_then(Value::as_str)
                    .map(|id| {
                        id.trim()
                            .trim_end_matches(|c: char| !c.is_ascii_hexdigit())
                            .to_string()
                    })
                    .filter(|id| !id.is_empty())
            })?;
            let report = arguments.get("report").and_then(Value::as_str)?;
            Some(
                orch.submit_report_from_json(document_id, body, &job_id, report)
                    .map(|()| json!({ "ok": true }).to_string()),
            )
        }
        "submit_changes" | "passage_generation" | "heartbeat_hold" => Some(Err(
            "parallel helpers gather and prepare information; they do not write the live document. Call submit_report with findings or proposed edits".into(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "aaaaaaaaaaaaaaaa";
    const D: &str = "dddddddddddddddd";

    fn sibling_body() -> String {
        format!("<h1 data-papyrus-anchor=\"{A}\">Title</h1><table data-papyrus-anchor=\"{D}\"><caption>Sales</caption></table>")
    }

    #[test]
    fn ut_pap_330_consent_lists_passages_not_the_whole_file() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-330
        // COUNTEREXAMPLE: a table-only job's consent names the whole file, or
        // two waiters each win the emit race.
        let orch = HelperOrchestrator::new();
        let jobs = json!([
            {"helper":"Writer","anchors":[A],"instruction":"fill title"},
            {"helper":"Tables","anchors":[D],"instruction":"fill table"}
        ]);
        orch.assign_from_json("doc", &sibling_body(), &jobs)
            .expect("assign");
        assert!(orch.begin_consent_if_needed("doc"));
        assert!(
            !orch.begin_consent_if_needed("doc"),
            "sibling must wait on the same undecided run"
        );
        let (helpers, scope) = orch.consent_helpers("doc");
        assert_eq!(scope, "passages");
        assert_eq!(helpers.len(), 2);
        let tables = helpers
            .iter()
            .find(|helper| helper["name"] == "Tables")
            .expect("Tables");
        assert_eq!(tables["anchors"][0], D);
        assert_eq!(tables["passages"][0], "Sales");
        let writer = helpers
            .iter()
            .find(|helper| helper["name"] == "Writer")
            .expect("Writer");
        assert_eq!(writer["passages"][0], "Title");
        let blob = serde_json::to_string(&helpers).unwrap();
        assert!(
            !blob.to_lowercase().contains("whole"),
            "table-only consent must not name the whole file: {blob}"
        );

        orch.decide_consent("doc", false);
        orch.stop_active("doc", &sibling_body());
        let stopped = orch.list_jobs("doc", &sibling_body());
        assert!(
            stopped["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|job| job["status"] == "stopped"),
            "stop_active must stop every helper: {stopped}"
        );
        assert!(orch.occupancy("doc").is_empty());
        assert!(!orch.write_overlaps_holds(
            "doc",
            &sibling_body(),
            &format!("<h1 data-papyrus-anchor=\"{A}\">changed</h1><table data-papyrus-anchor=\"{D}\"><caption>Sales</caption></table>")
        ));

        orch.assign_from_json(
            "doc",
            &sibling_body(),
            &json!([{"helper":"Writer","anchors":[A],"instruction":"again"}]),
        )
        .expect("reassign");
        assert!(
            orch.begin_consent_if_needed("doc"),
            "a new assign must clear the previous decision"
        );

        let whole = HelperOrchestrator::new();
        whole
            .assign_from_json(
                "doc2",
                &sibling_body(),
                &json!([{
                    "helper":"Writer",
                    "anchors":[A],
                    "instruction":"all",
                    "scope":"whole_document"
                }]),
            )
            .expect("whole");
        let (helpers, scope) = whole.consent_helpers("doc2");
        assert_eq!(scope, "document");
        assert_eq!(helpers[0]["name"], "Writer");
        assert_eq!(helpers[0]["passages"][0], "the whole document");
        assert_eq!(helpers[0]["anchors"][0], A);

        let drafts = HelperOrchestrator::new();
        drafts
            .assign_from_json(
                "doc3",
                "",
                &json!([
                    {"helper":"Writer","title":"Critical view","instruction":"a"},
                    {"helper":"Writer","title":"Optimistic view","instruction":"b","scope":"whole_document"}
                ]),
            )
            .expect("drafts");
        let listed = drafts.list_jobs("doc3", "");
        assert_eq!(
            listed["composing"], true,
            "Mode A drafts report composing so the composer stays locked"
        );
        let (helpers, scope) = drafts.consent_helpers("doc3");
        assert_eq!(scope, "passages");
        let blob = serde_json::to_string(&helpers).unwrap();
        assert!(blob.contains("Critical view"), "{blob}");
        assert!(blob.contains("Optimistic view"), "{blob}");
        assert!(
            !blob.to_lowercase().contains("whole"),
            "draft jobs must not be named as the whole document: {blob}"
        );
    }

    #[tokio::test]
    async fn ut_pap_334_submit_report_uses_current_job_when_job_id_is_punctuated() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: a trailing period on job_id drops the report, or
        // Mode A submit_changes stores unpublished HTML.
        let orch = HelperOrchestrator::new();
        let assigned = orch
            .assign_from_json(
                "doc",
                "",
                &json!([{"helper":"Writer","title":"Critical view","instruction":"report"}]),
            )
            .expect("assign");
        let job_id = assigned["jobs"][0]["job_id"].as_str().unwrap().to_string();
        let listed = orch.list_jobs("doc", "");
        let started = listed["jobs"][0]["started_at"].as_str().unwrap_or("");
        assert!(
            started.contains('T') && started.ends_with('Z'),
            "list_jobs must include started_at: {}",
            listed["jobs"][0]
        );
        let punctuated = format!("{job_id}.");
        let arguments = json!({
            "job_id": punctuated,
            "report": "kritische Sicht: facts and critique"
        });
        let result = super::scope(
            orch.clone(),
            super::scope_job(job_id.clone(), async {
                super::dispatch_helper_tool("submit_report", &arguments, Some("doc"), "")
            }),
        )
        .await;
        assert_eq!(result, Some(Ok(json!({ "ok": true }).to_string())));
        orch.with_state("doc", "", |state| {
            let job = state.job(&job_id).expect("job");
            assert_eq!(
                job.report.as_deref(),
                Some("kritische Sicht: facts and critique"),
                "punctuated job_id must not drop the report"
            );
        });
        let html = json!({
            "job_id": job_id,
            "records": [{
                "target": "document",
                "edit": {"op": "replace", "html": "<p>optimistische Sicht</p>"},
                "expected_generation": 0,
                "intent": "fill_empty",
                "because": "optimistic view"
            }]
        });
        let stored = super::scope(
            orch.clone(),
            super::scope_job(job_id.clone(), async {
                super::dispatch_helper_tool("submit_changes", &html, Some("doc"), "")
            }),
        )
        .await;
        let err = stored
            .expect("dispatched")
            .expect_err("Mode A HTML refused");
        assert!(
            err.contains("submit_report"),
            "Mode A submit_changes must be refused: {err}"
        );
    }

    #[test]
    fn ut_pap_334_helper_status_backlog_omits_body_html() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: reconnecting helper-events replaces a later edit
        // with a historical helper snapshot.
        let orch = HelperOrchestrator::new();
        let older = "<p>OLD_HELPER_SNAPSHOT</p>";
        let newer = "<p>NEW_MAIN_EDIT</p>";
        let assigned = orch
            .assign_from_json(
                "doc",
                older,
                &json!([{"helper":"Writer","title":"Look","instruction":"gather notes"}]),
            )
            .expect("assign");
        let job_id = assigned["jobs"][0]["job_id"].as_str().unwrap().to_string();
        orch.submit_report_from_json("doc", older, &job_id, "synthetic findings")
            .expect("report");
        orch.with_state("doc", older, |state| state.finish_report(&job_id));
        let replay = orch.backlog_events("doc", newer);
        let completed = replay
            .iter()
            .find(|event| event["type"] == "completed" && event["job_id"] == job_id)
            .expect("completed status");
        assert!(
            completed.get("body_html").is_none(),
            "helper status must not carry document bytes: {completed}"
        );
        assert_eq!(completed["title"], "Look");
        assert_eq!(completed["report_available"], true);
        assert!(
            !serde_json::to_string(&replay)
                .unwrap()
                .contains("OLD_HELPER_SNAPSHOT"),
            "backlog must not serialize the cached helper body: {replay:?}"
        );
    }
}

#[path = "coordination.rs"]
mod coordination;
pub use coordination::{join_assigned, report_job_pending, report_job_submitted};
