//! Fire-and-continue helper jobs (DET-PAP-224).

use std::collections::HashMap;
use std::time::Instant;

use super::apply::ApplyError;
use super::change::ChangeRecord;
use super::hold::{
    expire_holds, heartbeat, observe_generations, passage_generation, Actor, HoldDenied, HoldGraph,
    ObservedGeneration, PassageGeneration,
};
use super::roster::HelperRoster;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    Local,
    Hosted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Passages,
    WholeDocument,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Started,
    Queued,
    Running,
    Completed,
    Proposed,
    Stopped,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSpec {
    pub helper_name: String,
    pub anchors: Vec<String>,
    pub instruction: String,
    pub depends_on: Vec<String>,
    pub scope: Scope,
    pub model_kind: ModelKind,
    pub insert_html: Option<String>,
    /// Mode A suggested title; empty for live-passage jobs.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobHandle {
    pub job_id: String,
    pub helper_name: String,
    pub anchors: Vec<String>,
    pub status: JobStatus,
    pub model_kind: ModelKind,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub helper_name: String,
    pub anchors: Vec<String>,
    pub instruction: String,
    pub depends_on: Vec<String>,
    pub scope: Scope,
    pub model_kind: ModelKind,
    pub status: JobStatus,
    pub snapshot: String,
    pub snapshot_generations: HashMap<String, u64>,
    pub records: Vec<ChangeRecord>,
    pub title: String,
    /// Mode A spawn-report text. Never applied to the live body.
    pub report: Option<String>,
    pub error: Option<String>,
    pub usage: crate::llm::TurnUsage,
    /// When this job started, RFC 3339. Chat history reload places the row by this time.
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperFact {
    Started {
        job_id: String,
    },
    Running {
        job_id: String,
    },
    Completed {
        job_id: String,
    },
    Proposed {
        job_id: String,
        anchors: Vec<String>,
    },
    Stopped {
        job_id: String,
    },
    Expired {
        job_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignError {
    UnknownHelper(String),
    OverlappingTargets,
    Hold(HoldDenied),
    HostedOnly,
    MissingPassage,
    MixedModes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopError {
    UnknownJob,
}

#[derive(Debug, Clone)]
pub struct HelperState {
    pub roster: HelperRoster,
    holds: HoldGraph,
    jobs: HashMap<String, Job>,
    generations: HashMap<String, ObservedGeneration>,
    facts: Vec<HelperFact>,
    local_running: Option<String>,
    body: String,
    compose_needed: bool,
    compose_running: bool,
}

impl HelperState {
    pub fn new(body: &str) -> Self {
        let mut generations = HashMap::new();
        observe_generations(&mut generations, body, Actor::Author);
        Self {
            roster: HelperRoster::default(),
            holds: HoldGraph::default(),
            jobs: HashMap::new(),
            generations,
            facts: Vec::new(),
            local_running: None,
            body: body.to_string(),
            compose_needed: false,
            compose_running: false,
        }
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn facts(&self) -> &[HelperFact] {
        &self.facts
    }

    pub fn job(&self, id: &str) -> Option<&Job> {
        self.jobs.get(id)
    }

    pub fn jobs(&self) -> impl Iterator<Item = &Job> {
        self.jobs.values()
    }

    pub fn record_usage(&mut self, job_id: &str, usage: crate::llm::TurnUsage) {
        if let Some(job) = self.jobs.get_mut(job_id) {
            job.usage = usage;
        }
    }

    pub fn fail_job(&mut self, job_id: &str, error: String) {
        if let Some(job) = self.jobs.get_mut(job_id) {
            if matches!(job.status, JobStatus::Stopped | JobStatus::Completed) {
                return;
            }
            job.status = JobStatus::Expired;
            job.error = Some(error);
            self.holds.release_job(job_id);
            self.facts.push(HelperFact::Expired {
                job_id: job_id.into(),
            });
        }
    }

    pub fn finish_report(&mut self, job_id: &str) {
        if let Some(job) = self.jobs.get_mut(job_id) {
            if job.report.is_some() && matches!(job.status, JobStatus::Started | JobStatus::Running)
            {
                job.status = JobStatus::Completed;
                self.facts.push(HelperFact::Completed {
                    job_id: job_id.into(),
                });
            }
        }
    }

    pub fn mark_running(&mut self, job_id: &str) {
        if let Some(job) = self.jobs.get_mut(job_id) {
            if matches!(job.status, JobStatus::Started | JobStatus::Queued) {
                job.status = JobStatus::Running;
                self.facts.push(HelperFact::Running {
                    job_id: job_id.to_string(),
                });
            }
        }
    }

    pub fn jobs_active(&self) -> bool {
        self.jobs.values().any(|job| {
            matches!(
                job.status,
                JobStatus::Started | JobStatus::Queued | JobStatus::Running
            )
        })
    }

    pub fn is_active(&self) -> bool {
        self.jobs_active() || self.composing()
    }

    pub fn composing(&self) -> bool {
        self.compose_needed || self.compose_running
    }

    pub fn compose_needed(&self) -> bool {
        self.compose_needed
    }

    pub fn set_body(&mut self, body: &str) {
        self.body = body.to_string();
    }

    pub fn begin_compose_if_ready(&mut self) -> bool {
        if !self.compose_needed || self.compose_running || self.jobs_active() {
            return false;
        }
        if self.settled_reports().is_empty() {
            self.finish_compose();
            return false;
        }
        self.compose_running = true;
        true
    }

    pub fn finish_compose(&mut self) {
        self.compose_needed = false;
        self.compose_running = false;
    }

    pub fn settled_reports(&self) -> Vec<&Job> {
        self.jobs
            .values()
            .filter(|job| {
                job.report.as_ref().is_some_and(|report| !report.is_empty())
                    && matches!(
                        job.status,
                        JobStatus::Completed
                            | JobStatus::Proposed
                            | JobStatus::Stopped
                            | JobStatus::Expired
                    )
            })
            .collect()
    }

    pub fn write_overlaps_holds(&self, previous: &str, next: &str) -> bool {
        // Issue #814: helpers gather and prepare information. They do not
        // write the live page, so they do not block later parent edits.
        let _ = (previous, next);
        false
    }

    pub fn generation(&self, anchor: &str) -> Result<PassageGeneration, HoldDenied> {
        passage_generation(&self.generations, anchor)
    }

    pub fn heartbeat(&mut self, job_id: &str, now: Instant) {
        heartbeat(&mut self.holds, job_id, now);
    }

    pub fn expire(&mut self, now: Instant) {
        for job_id in expire_holds(&mut self.holds, now) {
            if let Some(job) = self.jobs.get_mut(&job_id) {
                job.status = JobStatus::Expired;
            }
            self.facts.push(HelperFact::Expired {
                job_id: job_id.clone(),
            });
            if self.local_running.as_deref() == Some(job_id.as_str()) {
                self.local_running = None;
                self.promote_local_queue();
            }
        }
    }

    fn promote_local_queue(&mut self) {
        if self.local_running.is_some() {
            return;
        }
        if let Some(id) = self
            .jobs
            .values()
            .find(|j| j.model_kind == ModelKind::Local && j.status == JobStatus::Queued)
            .map(|j| j.id.clone())
        {
            if let Some(job) = self.jobs.get_mut(&id) {
                job.status = JobStatus::Started;
            }
            self.local_running = Some(id.clone());
            self.facts.push(HelperFact::Started { job_id: id });
        }
    }
}

/// REQ-PAP-240 (issue #1650): one line per anchored passage for a helper's
/// opening request — the `data-pid` the helper loop's own annotation gives the
/// passage (`annotate` numbers elements in document order, so annotating the
/// same snapshot yields the same ids), its tag and its outline preview. The
/// helper then reads the passage with `read_element`; the body never rides in
/// the request itself.
pub fn passage_lines(snapshot: &str, anchors: &[String]) -> Vec<String> {
    use lol_html::{element, rewrite_str, RewriteStrSettings};
    let annotated = crate::tools::annotate(snapshot);
    let found = std::cell::RefCell::new(HashMap::<String, String>::new());
    let _ = rewrite_str(
        &annotated,
        RewriteStrSettings::new().append_element_content_handler(element!(
            "[data-papyrus-anchor][data-pid]",
            |el| {
                if let (Some(anchor), Some(pid)) = (
                    el.get_attribute(crate::tools::ANCHOR_ATTR),
                    el.get_attribute("data-pid"),
                ) {
                    found.borrow_mut().entry(anchor).or_insert(pid);
                }
                Ok(())
            }
        )),
    );
    let found = found.into_inner();
    let outline = crate::tools::outline(&annotated);
    anchors
        .iter()
        .map(|anchor| match found.get(anchor) {
            Some(pid) => {
                let item = outline.iter().find(|item| &item.id == pid);
                let tag = item.map(|item| item.tag.as_str()).unwrap_or("element");
                let preview = item.map(|item| item.preview.as_str()).unwrap_or("");
                format!("- id {pid} ({tag}): {preview}")
            }
            None => format!("- passage {anchor} is no longer in the document"),
        })
        .collect()
}

fn mint_job_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// DET-PAP-224: record jobs and take holds; do not wait for a helper model call.
pub fn assign_jobs(
    state: &mut HelperState,
    specs: Vec<JobSpec>,
    now: Instant,
) -> Result<Vec<JobHandle>, AssignError> {
    if specs.iter().any(|s| s.model_kind == ModelKind::Local) {
        return Err(AssignError::HostedOnly);
    }
    let mut specs = specs;
    let draft_count = specs
        .iter()
        .filter(|spec| spec.anchors.is_empty() && spec.insert_html.is_none())
        .count();
    if draft_count > 0 && draft_count != specs.len() {
        return Err(AssignError::MixedModes);
    }
    if draft_count == specs.len() {
        if specs.iter().any(|spec| spec.title.trim().is_empty()) {
            return Err(AssignError::MissingPassage);
        }
        state.compose_needed = true;
    }
    for spec in specs.iter_mut() {
        if spec.anchors.is_empty() {
            if spec.insert_html.is_none() {
                continue;
            }
            let html = spec.insert_html.take().ok_or(AssignError::MissingPassage)?;
            let before: std::collections::HashSet<String> =
                crate::tools::anchors(&state.body).into_iter().collect();
            state.body.push_str(&html);
            state.body = crate::tools::anchor(&state.body);
            spec.anchors = crate::tools::anchors(&state.body)
                .into_iter()
                .filter(|anchor| !before.contains(anchor))
                .collect();
            if spec.anchors.is_empty() {
                return Err(AssignError::MissingPassage);
            }
        }
    }
    let all_drafts = draft_count == specs.len();
    if !all_drafts
        && specs
            .iter()
            .any(|s| !s.helper_name.is_empty() && !state.roster.contains(&s.helper_name))
    {
        let name = specs
            .iter()
            .find(|s| !s.helper_name.is_empty() && !state.roster.contains(&s.helper_name))
            .map(|s| s.helper_name.clone())
            .unwrap_or_default();
        return Err(AssignError::UnknownHelper(name));
    }
    let mut handles = Vec::new();
    let mut pending: Vec<(String, JobSpec)> = Vec::new();
    for spec in specs {
        pending.push((mint_job_id(), spec));
    }
    // Issue #814: parallel helpers gather and prepare information. They do
    // not take live-document write holds, so later parent edits survive.
    let _ = now;

    for (id, spec) in pending {
        let mut status = JobStatus::Started;
        if spec.model_kind == ModelKind::Local {
            if state.local_running.is_some() {
                status = JobStatus::Queued;
            } else {
                state.local_running = Some(id.clone());
            }
        }
        let mut snapshot_generations = HashMap::new();
        for a in spec.anchors.iter().chain(spec.depends_on.iter()) {
            if let Some(g) = state.generations.get(a) {
                snapshot_generations.insert(a.clone(), g.generation);
            }
        }
        let job = Job {
            id: id.clone(),
            helper_name: spec.helper_name.clone(),
            anchors: spec.anchors.clone(),
            instruction: spec.instruction,
            depends_on: spec.depends_on,
            scope: spec.scope,
            model_kind: spec.model_kind,
            status,
            snapshot: state.body.clone(),
            snapshot_generations,
            records: Vec::new(),
            title: spec.title.clone(),
            report: None,
            error: None,
            usage: crate::llm::TurnUsage::default(),
            started_at: crate::store::now_rfc3339(),
        };
        if status == JobStatus::Started {
            state.facts.push(HelperFact::Started { job_id: id.clone() });
        }
        handles.push(JobHandle {
            job_id: id.clone(),
            helper_name: spec.helper_name,
            anchors: spec.anchors,
            status,
            model_kind: spec.model_kind,
        });
        state.jobs.insert(id, job);
    }
    Ok(handles)
}

pub fn stop_job(state: &mut HelperState, job_id: &str) -> Result<(), StopError> {
    let job = state.jobs.get_mut(job_id).ok_or(StopError::UnknownJob)?;
    job.status = JobStatus::Stopped;
    job.records.clear();
    // REQ-PAP-240: accepted findings remain recoverable after cancellation.
    state.holds.release_job(job_id);
    state.facts.push(HelperFact::Stopped {
        job_id: job_id.to_string(),
    });
    if state.local_running.as_deref() == Some(job_id) {
        state.local_running = None;
        state.promote_local_queue();
    }
    Ok(())
}

pub fn submit_report(
    state: &mut HelperState,
    job_id: &str,
    report: String,
) -> Result<(), ApplyError> {
    let job = state
        .jobs
        .get_mut(job_id)
        .ok_or_else(|| ApplyError::UnknownTarget(job_id.to_string()))?;
    if !matches!(job.status, JobStatus::Started | JobStatus::Running) {
        return Err(ApplyError::Tool("this helper has already settled".into()));
    }
    let report = report.trim().to_string();
    if report.is_empty() {
        return Err(ApplyError::Tool("report is empty".into()));
    }
    job.report = Some(report);
    Ok(())
}

pub fn submit_changes(
    _state: &mut HelperState,
    _job_id: &str,
    _records: Vec<ChangeRecord>,
) -> Result<(), ApplyError> {
    Err(ApplyError::Tool(
        "parallel helpers gather and prepare information; they do not write the live document. Call submit_report with findings or proposed edits".into(),
    ))
}

pub fn finish_ready(state: &mut HelperState) -> Result<(), ApplyError> {
    let draft_ids: Vec<String> = state
        .jobs
        .values()
        .filter(|j| {
            j.anchors.is_empty()
                && j.report.as_ref().is_some_and(|report| !report.is_empty())
                && matches!(j.status, JobStatus::Started | JobStatus::Running)
        })
        .map(|j| j.id.clone())
        .collect();
    for id in &draft_ids {
        if let Some(job) = state.jobs.get_mut(id) {
            job.status = JobStatus::Completed;
            state
                .facts
                .push(HelperFact::Completed { job_id: id.clone() });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::change::{ChangeEdit, Intent};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    const A: &str = "aaaaaaaaaaaaaaaa";
    const D: &str = "dddddddddddddddd";

    fn sibling_body() -> String {
        format!("<h1 data-papyrus-anchor=\"{A}\">Title</h1><p data-papyrus-anchor=\"{D}\">sib</p>")
    }

    fn spec(name: &str, anchor: &str, kind: ModelKind) -> JobSpec {
        JobSpec {
            helper_name: name.into(),
            anchors: vec![anchor.into()],
            instruction: "fill".into(),
            depends_on: vec![],
            scope: Scope::Passages,
            model_kind: kind,
            insert_html: None,
            title: String::new(),
        }
    }

    fn rec(target: &str, html: &str) -> ChangeRecord {
        ChangeRecord {
            target: target.into(),
            edit: ChangeEdit::Replace { html: html.into() },
            expected_generation: 0,
            intent: Intent::Reword,
            because: "fill this passage".into(),
            depends_on: vec![],
        }
    }

    #[test]
    fn ut_pap_328_disjoint_apply_is_document_order() {
        // CONFORMANCE: REQ-PAP-242 / UT-PAP-328
        // COUNTEREXAMPLE: leftover helper records still land in document order.
        let mut state = HelperState::new(&sibling_body());
        let handles = assign_jobs(
            &mut state,
            vec![
                spec("Tables", D, ModelKind::Hosted),
                spec("Writer", A, ModelKind::Hosted),
            ],
            Instant::now(),
        )
        .expect("assign");
        let original = state.body().to_string();
        let d = handles.iter().find(|h| h.anchors[0] == D).unwrap();
        let a = handles.iter().find(|h| h.anchors[0] == A).unwrap();
        state.jobs.get_mut(&d.job_id).unwrap().records = vec![rec(
            D,
            "<p data-papyrus-anchor=\"dddddddddddddddd\">D-later</p>",
        )];
        state.jobs.get_mut(&a.job_id).unwrap().records = vec![rec(
            A,
            "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">A-first</h1>",
        )];
        finish_ready(&mut state).expect("finish");
        assert_eq!(state.body(), original);
        assert!(!state.body().contains("A-first"));
        assert!(!state.body().contains("D-later"));
        let err = submit_changes(
            &mut state,
            &d.job_id,
            vec![rec(
                D,
                "<p data-papyrus-anchor=\"dddddddddddddddd\">D-later</p>",
            )],
        )
        .unwrap_err();
        assert!(
            matches!(err, ApplyError::Tool(message) if message.contains("do not write the live document"))
        );

        let nested = "<section data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">\
             <p data-papyrus-anchor=\"cccccccccccccccc\">cell</p></section>";
        let mut overlap = HelperState::new(nested);
        let nested_handles = assign_jobs(
            &mut overlap,
            vec![spec("Writer", A, ModelKind::Hosted)],
            Instant::now(),
        )
        .expect("nested assign");
        overlap
            .jobs
            .get_mut(&nested_handles[0].job_id)
            .unwrap()
            .records = vec![rec(
            A,
            "<section data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">ch</section>",
        )];
        finish_ready(&mut overlap).unwrap();
        assert_eq!(overlap.body(), nested);
        assert!(overlap.body().contains("cell"));
        assert!(!overlap.body().contains(">ch</section>"));
    }

    #[test]
    fn ut_pap_330_assign_returns_before_fill() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-330
        // COUNTEREXAMPLE: assign_jobs waits for a helper model call before
        // returning, or invents a helper name missing from the roster.
        assert_eq!(
            HelperRoster::default().names(),
            &[
                "Writer".to_string(),
                "Tables".to_string(),
                "Pictures".to_string()
            ]
        );
        let mut state = HelperState::new(&sibling_body());
        let latch = Arc::new((Mutex::new(false), Condvar::new()));
        let started = Instant::now();
        let handles = assign_jobs(
            &mut state,
            vec![
                spec("Writer", A, ModelKind::Hosted),
                spec("Tables", D, ModelKind::Hosted),
            ],
            Instant::now(),
        )
        .expect("assign");
        assert!(started.elapsed() < Duration::from_millis(50));
        assert!(handles.iter().all(|h| h.status == JobStatus::Started));
        assert!(!state.body().contains("filled-A"));
        assert_eq!(
            assign_jobs(
                &mut state,
                vec![spec("Invented", A, ModelKind::Hosted)],
                Instant::now()
            )
            .unwrap_err(),
            AssignError::UnknownHelper("Invented".into())
        );

        let mut overlap_state = HelperState::new(
            "<section data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">\
             <p data-papyrus-anchor=\"cccccccccccccccc\">x</p></section>",
        );
        let overlap = assign_jobs(
            &mut overlap_state,
            vec![
                spec("Writer", A, ModelKind::Hosted),
                spec("Tables", "cccccccccccccccc", ModelKind::Hosted),
            ],
            Instant::now(),
        )
        .expect("nested assign still starts");
        assert_eq!(overlap.len(), 2);
        assert!(overlap.iter().all(|h| h.status == JobStatus::Started));

        assert_eq!(
            assign_jobs(
                &mut HelperState::new(&sibling_body()),
                vec![JobSpec {
                    helper_name: "Writer".into(),
                    anchors: vec![],
                    instruction: "fill".into(),
                    depends_on: vec![],
                    scope: Scope::Passages,
                    model_kind: ModelKind::Hosted,
                    insert_html: None,
                    title: String::new(),
                }],
                Instant::now()
            )
            .unwrap_err(),
            AssignError::MissingPassage
        );
        let mut structured = HelperState::new(&sibling_body());
        let minted = assign_jobs(
            &mut structured,
            vec![JobSpec {
                helper_name: "Writer".into(),
                anchors: vec![],
                instruction: "fill".into(),
                depends_on: vec![],
                scope: Scope::Passages,
                model_kind: ModelKind::Hosted,
                insert_html: Some("<p>new passage</p>".into()),
                title: String::new(),
            }],
            Instant::now(),
        )
        .unwrap();
        assert_eq!(minted.len(), 1);
        assert!(!minted[0].anchors.is_empty());

        let latch2 = latch.clone();
        let _helpers = std::thread::spawn(move || {
            let (lock, cv) = &*latch2;
            let ready = lock.lock().unwrap();
            let _g = cv.wait_while(ready, |r| !*r).unwrap();
        });
        let original = state.body().to_string();
        let err = submit_changes(
            &mut state,
            &handles[0].job_id,
            vec![rec(
                A,
                "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">filled-A</h1>",
            )],
        )
        .unwrap_err();
        assert!(
            matches!(err, ApplyError::Tool(message) if message.contains("do not write the live document"))
        );
        submit_changes(
            &mut state,
            &handles[1].job_id,
            vec![rec(
                D,
                "<p data-papyrus-anchor=\"dddddddddddddddd\">filled-D</p>",
            )],
        )
        .unwrap_err();
        finish_ready(&mut state).unwrap();
        {
            let (lock, cv) = &*latch;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        assert_eq!(state.body(), original);
        assert!(!state.body().contains("filled-A"));
        assert!(!state.body().contains("filled-D"));
        assert!(
            !state
                .facts()
                .iter()
                .any(|f| matches!(f, HelperFact::Completed { .. })),
            "leftover submit_changes must not complete a helper by writing the live document"
        );
    }

    #[test]
    fn ut_pap_332_stop_one_job_releases_only_its_holds() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-332
        // COUNTEREXAMPLE: stopping one helper clears every hold, or a local
        // model starts a helper job.
        let mut state = HelperState::new(&sibling_body());
        let handles = assign_jobs(
            &mut state,
            vec![
                spec("Writer", A, ModelKind::Hosted),
                spec("Tables", D, ModelKind::Hosted),
            ],
            Instant::now(),
        )
        .unwrap();
        assert!(handles.iter().all(|h| h.status == JobStatus::Started));

        let a = handles.iter().find(|h| h.anchors[0] == A).unwrap();
        let d = handles.iter().find(|h| h.anchors[0] == D).unwrap();
        stop_job(&mut state, &a.job_id).unwrap();
        assert_eq!(state.job(&a.job_id).unwrap().status, JobStatus::Stopped);
        assert_ne!(state.job(&d.job_id).unwrap().status, JobStatus::Stopped);
        stop_job(&mut state, "conductor-token").unwrap_err();
        assert_ne!(state.job(&d.job_id).unwrap().status, JobStatus::Stopped);
        stop_job(&mut state, &d.job_id).unwrap();
        assert_eq!(state.job(&d.job_id).unwrap().status, JobStatus::Stopped);

        let mut local = HelperState::new(&sibling_body());
        let err = assign_jobs(
            &mut local,
            vec![spec("Writer", A, ModelKind::Local)],
            Instant::now(),
        )
        .unwrap_err();
        assert_eq!(err, AssignError::HostedOnly);
    }

    #[test]
    fn ut_pap_333_snapshot_ignores_disjoint_later_applies() {
        // CONFORMANCE: REQ-PAP-242 / UT-PAP-333
        // COUNTEREXAMPLE: a disjoint later apply of D silently invalidates W's
        // replace of A, or a moved named dependency is ignored.
        let mut state = HelperState::new(&sibling_body());
        let w = assign_jobs(
            &mut state,
            vec![spec("Writer", A, ModelKind::Hosted)],
            Instant::now(),
        )
        .unwrap();
        let t = assign_jobs(
            &mut state,
            vec![spec("Tables", D, ModelKind::Hosted)],
            Instant::now(),
        )
        .unwrap();
        let original = state.body().to_string();
        let err = submit_changes(
            &mut state,
            &t[0].job_id,
            vec![rec(
                D,
                "<p data-papyrus-anchor=\"dddddddddddddddd\">D-new</p>",
            )],
        )
        .unwrap_err();
        assert!(
            matches!(err, ApplyError::Tool(message) if message.contains("do not write the live document"))
        );
        finish_ready(&mut state).unwrap();
        assert_eq!(state.body(), original);
        submit_changes(
            &mut state,
            &w[0].job_id,
            vec![rec(
                A,
                "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">A-new</h1>",
            )],
        )
        .unwrap_err();
        finish_ready(&mut state).unwrap();
        assert_eq!(state.body(), original);
        assert!(!state.body().contains("A-new"));
        assert!(!state.body().contains("D-new"));

        let mut dep_state = HelperState::new(&sibling_body());
        let mut w_spec = spec("Writer", A, ModelKind::Hosted);
        w_spec.depends_on = vec![D.to_string()];
        let w = assign_jobs(&mut dep_state, vec![w_spec], Instant::now()).unwrap();
        let t = assign_jobs(
            &mut dep_state,
            vec![spec("Tables", D, ModelKind::Hosted)],
            Instant::now(),
        )
        .unwrap();
        submit_changes(
            &mut dep_state,
            &t[0].job_id,
            vec![rec(
                D,
                "<p data-papyrus-anchor=\"dddddddddddddddd\">D-moved</p>",
            )],
        )
        .unwrap_err();
        finish_ready(&mut dep_state).unwrap();
        let mut depending = rec(A, "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">A-dep</h1>");
        depending.depends_on = vec![D.to_string()];
        let err = submit_changes(&mut dep_state, &w[0].job_id, vec![depending]).unwrap_err();
        assert!(
            matches!(err, ApplyError::Tool(message) if message.contains("do not write the live document"))
        );
        assert!(!dep_state.body().contains("A-dep"));
        assert!(!dep_state.body().contains("D-moved"));
    }

    #[test]
    fn ut_pap_334_plan_work_gate_and_draft_jobs() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: a Mode A plan inserts empty headings, helper HTML
        // lands on the body, Mode A submit_changes stores unpublished HTML,
        // or split:true with one task starts a job.
        let original = sibling_body();
        let mut state = HelperState::new(&original);
        let one = assign_jobs(
            &mut state,
            vec![JobSpec {
                helper_name: "Writer".into(),
                anchors: vec![],
                instruction: "germany".into(),
                depends_on: vec![],
                scope: Scope::Passages,
                model_kind: ModelKind::Hosted,
                insert_html: None,
                title: "Germany".into(),
            }],
            Instant::now(),
        );
        assert!(
            one.is_ok(),
            "single draft assign is allowed; plan_work refuses <2"
        );
        let kinds = assign_jobs(
            &mut HelperState::new(&original),
            vec![
                JobSpec {
                    helper_name: String::new(),
                    anchors: vec![],
                    instruction: "critical".into(),
                    depends_on: vec![],
                    scope: Scope::Passages,
                    model_kind: ModelKind::Hosted,
                    insert_html: None,
                    title: "Critical view".into(),
                },
                JobSpec {
                    helper_name: "Invented".into(),
                    anchors: vec![],
                    instruction: "optimistic".into(),
                    depends_on: vec![],
                    scope: Scope::Passages,
                    model_kind: ModelKind::Hosted,
                    insert_html: None,
                    title: "Optimistic view".into(),
                },
            ],
            Instant::now(),
        );
        assert!(
            kinds.is_ok(),
            "Mode A drafts are tasks, not helper kinds: {kinds:?}"
        );
        let mut state = HelperState::new(&original);
        let handles = assign_jobs(
            &mut state,
            vec![
                JobSpec {
                    helper_name: "Writer".into(),
                    anchors: vec![],
                    instruction: "write germany because-de".into(),
                    depends_on: vec![],
                    scope: Scope::Passages,
                    model_kind: ModelKind::Hosted,
                    insert_html: None,
                    title: "Germany".into(),
                },
                JobSpec {
                    helper_name: "Writer".into(),
                    anchors: vec![],
                    instruction: "write switzerland because-ch".into(),
                    depends_on: vec![],
                    scope: Scope::Passages,
                    model_kind: ModelKind::Hosted,
                    insert_html: None,
                    title: "Switzerland".into(),
                },
            ],
            Instant::now(),
        )
        .expect("drafts");
        assert_eq!(handles.len(), 2);
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: jobs have no started_at, so history reload appends
        // finished rows after a later message.
        for job in state.jobs() {
            assert!(
                job.started_at.contains('T') && job.started_at.ends_with('Z'),
                "started_at must be RFC 3339: {}",
                job.started_at
            );
        }
        assert_eq!(state.body(), original);
        assert!(!state.body().contains("<h2"));
        let html = submit_changes(
            &mut state,
            &handles[0].job_id,
            vec![ChangeRecord {
                target: String::new(),
                edit: ChangeEdit::Replace {
                    html: "<p>DE-draft</p>".into(),
                },
                expected_generation: 0,
                intent: Intent::FillEmpty,
                because: "because-de".into(),
                depends_on: vec![],
            }],
        );
        assert!(
            html.is_err(),
            "Mode A submit_changes must not store unpublished HTML: {html:?}"
        );
        submit_report(&mut state, &handles[0].job_id, "because-de facts".into()).unwrap();
        submit_report(&mut state, &handles[1].job_id, "because-ch facts".into()).unwrap();
        finish_ready(&mut state).unwrap();
        assert_eq!(state.body(), original);
        assert!(!state.body().contains("DE-draft"));
        assert!(!state.body().contains("CH-draft"));
        assert_eq!(state.settled_reports().len(), 2);
        assert_eq!(
            state.job(&handles[0].job_id).unwrap().report.as_deref(),
            Some("because-de facts")
        );
        assert!(
            state.composing(),
            "Mode A reports keep composing until write"
        );
        assert!(state.begin_compose_if_ready());
        assert!(!state.begin_compose_if_ready());
        state.finish_compose();
        assert!(!state.composing());
        assert!(!state.is_active());
    }
}

#[cfg(test)]
mod coordinated_regressions {
    use super::*;

    fn report_job(state: &mut HelperState) -> String {
        assign_jobs(
            state,
            vec![JobSpec {
                helper_name: String::new(),
                anchors: vec![],
                instruction: "research".into(),
                depends_on: vec![],
                scope: Scope::Passages,
                model_kind: ModelKind::Hosted,
                insert_html: None,
                title: "Research sentinel".into(),
            }],
            Instant::now(),
        )
        .unwrap()[0]
            .job_id
            .clone()
    }

    #[test]
    fn ut_pap_647_guard_removal_accepts_complete_large_report() {
        // CONFORMANCE: REQ-PAP-352 / UT-PAP-647
        // COUNTEREXAMPLE: complete helper findings are rejected after 80,000 characters.
        let mut state = HelperState::new("");
        let id = report_job(&mut state);
        let report = format!("FIRST{}LAST", "界".repeat(100_000));
        submit_report(&mut state, &id, format!("  {report}  ")).unwrap();
        assert_eq!(
            state.job(&id).unwrap().report.as_deref(),
            Some(report.as_str())
        );
        assert!(submit_report(&mut state, "unknown", report.clone()).is_err());
        assert!(submit_report(&mut state, &id, "  ".into()).is_err());
        stop_job(&mut state, &id).unwrap();
        assert!(submit_report(&mut state, &id, "late".into()).is_err());
        assert_eq!(
            state.job(&id).unwrap().report.as_deref(),
            Some(report.as_str())
        );
    }
    #[test]
    fn ut_pap_334_coordinated_reports_survive_stop_and_reject_late_submission() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: stopping a settled or failed worker erases accepted findings,
        // or an in-flight response resurrects a cancelled job with late findings.
        let mut state = HelperState::new("");
        let id = report_job(&mut state);
        submit_report(&mut state, &id, "Accepted sentinel".into()).unwrap();
        stop_job(&mut state, &id).unwrap();
        assert_eq!(
            state.job(&id).unwrap().report.as_deref(),
            Some("Accepted sentinel")
        );
        assert!(submit_report(&mut state, &id, "Late replacement".into()).is_err());
        assert_eq!(
            state.job(&id).unwrap().report.as_deref(),
            Some("Accepted sentinel")
        );
    }

    #[test]
    fn ut_pap_334_report_validation_and_failure_keep_only_accepted_evidence() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: empty prose is counted as evidence, or failure destroys an already accepted report.
        let mut state = HelperState::new("");
        let id = report_job(&mut state);
        assert!(submit_report(&mut state, &id, "  ".into()).is_err());
        assert!(state.job(&id).unwrap().report.is_none());
        submit_report(&mut state, &id, "Valid report".into()).unwrap();
        state.fail_job(&id, "provider failed".into());
        assert_eq!(
            state.job(&id).unwrap().report.as_deref(),
            Some("Valid report")
        );
        assert_eq!(state.job(&id).unwrap().status, JobStatus::Expired);
        assert_eq!(
            state.job(&id).unwrap().error.as_deref(),
            Some("provider failed")
        );
        assert_eq!(state.settled_reports().len(), 1);
    }

    #[test]
    fn ut_pap_334_anchored_reports_are_settled_and_do_not_replace_the_parent_body() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: settled_reports excludes anchored jobs, or join
        // returns a helper snapshot that overwrites later main-conversation edits.
        let body = "<h1 data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\">Title</h1>";
        let mut state = HelperState::new(body);
        let handles = assign_jobs(
            &mut state,
            vec![JobSpec {
                helper_name: "Writer".into(),
                title: "Study the heading".into(),
                instruction: "Propose a better heading".into(),
                anchors: vec!["aaaaaaaaaaaaaaaa".into()],
                depends_on: vec![],
                scope: Scope::Passages,
                insert_html: None,
                model_kind: ModelKind::Hosted,
            }],
            std::time::Instant::now(),
        )
        .expect("assign anchored job");
        submit_report(
            &mut state,
            &handles[0].job_id,
            "Keep the title; add a subtitle.".into(),
        )
        .unwrap();
        state.finish_report(&handles[0].job_id);
        assert_eq!(state.settled_reports().len(), 1);
        assert_eq!(
            state.settled_reports()[0].report.as_deref(),
            Some("Keep the title; add a subtitle.")
        );
    }

    #[test]
    fn ut_pap_334_all_failed_reports_do_not_start_empty_detached_compose() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: zero usable reports admits a detached writer with empty input.
        let mut state = HelperState::new("");
        let id = report_job(&mut state);
        assert!(!state.begin_compose_if_ready());
        stop_job(&mut state, &id).unwrap();
        assert!(!state.begin_compose_if_ready());
        assert!(!state.composing());
    }
}
