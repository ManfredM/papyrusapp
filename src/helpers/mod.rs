//! Hub-and-spoke helper jobs (SYS-PAP-130/131/132, DD-153, issue #598).
//!
//! Parallel helpers gather and prepare information. They cannot mutate the
//! live document. Starting a job does not wait for the helper.

mod apply;
mod change;
mod hold;
mod job;
mod registry;
mod roster;

pub use apply::ApplyError;
pub use change::{parse_change_record, ChangeEdit, ChangeRecord, ChangeRecordError, Intent};
pub use hold::{
    classify_tool, expire_holds, heartbeat, passage_generation, take_holds, tree_overlap, Actor,
    Hold, HoldDenied, HoldGraph, PassageGeneration, PassageNode, ReadClass, HOLD_TTL,
};
pub use job::{
    assign_jobs, finish_ready, passage_lines, stop_job, submit_changes, submit_report, AssignError,
    HelperFact, HelperState, Job, JobHandle, JobSpec, JobStatus, ModelKind, Scope, StopError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDecision {
    Serial,
    Drafts,
    ReportsSettled,
    Passages,
}

/// CONFORMANCE: REQ-PAP-240 / UT-PAP-334
/// COUNTEREXAMPLE: helper activity withdraws main-conversation writes, or
/// helpers are treated as live-document writers.
pub fn several_helpers_gate(
    name: &str,
    _decision: Option<SplitDecision>,
) -> Result<(), &'static str> {
    // Issue #814: the main conversation owns writing. Parallel helpers gather
    // and prepare information and cannot mutate the live document, so helper
    // activity is not a reason to refuse a conductor write. This is not
    // parallel writing.
    let _ = name;
    Ok(())
}
pub use registry::{
    assign_from_json, current_split, dispatch_helper_tool, finish_document, join_assigned,
    list_jobs, report_job_pending, report_job_submitted, scope, scope_job, set_split,
    several_helpers_turn, split_scope, stop, submit_from_json, HelperEvent, HelperOrchestrator,
    HelperTurnCapabilities,
};
pub use roster::{HelperRoster, RosterError};

pub fn is_helper_fill_tool(name: &str) -> bool {
    matches!(name, "submit_report")
}

/// CONFORMANCE: REQ-PAP-241 / UT-PAP-331
/// COUNTEREXAMPLE: a retired helper-writing tool is treated as a document read.
pub fn is_generation_fact_tool(_name: &str) -> bool {
    false
}

pub fn is_conductor_helper_tool(name: &str) -> bool {
    matches!(
        name,
        "plan_work" | "assign_helpers" | "list_helper_jobs" | "read_report"
    )
}
