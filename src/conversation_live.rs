//! REQ-PAP-448 / DET-PAP-472 (issue #1740): server-owned live conversation tracker
//! and authoring bridge contract for companion document conversations.

use crate::authoring::{DOC_CLOSE, DOC_OPEN};
use crate::document_events::{DocumentEvent, DocumentEventBus, DocumentEventKind};
use papyrus_companion::{
    ConversationApprovalWait, ConversationDeliveryPlan, ConversationLiveTurn, ConversationPlanStep,
    ConversationSendOrigin, ConversationSendRequest, ConversationStopRequest, ConversationToolStep,
    Error, Response,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_RECENT_ADMISSIONS: usize = 32;
const DELTA_PUBLISH_INTERVAL: Duration = Duration::from_millis(120);

#[async_trait::async_trait]
pub trait CompanionAuthoringHost: Send + Sync + 'static {
    async fn send(&self, request: ConversationSendRequest) -> Result<Response, Error>;
    async fn stop(&self, request: ConversationStopRequest) -> Result<Response, Error>;
    async fn model_status(
        &self,
        identity: &str,
        document_id: &str,
    ) -> (bool, Option<String>, Option<String>);
    async fn active_thinking(&self, _identity: &str, _document_id: &str) -> Option<String> {
        None
    }
    async fn models_list(
        &self,
        _identity: &str,
        _source: papyrus_companion::Source,
        _document_id: &str,
    ) -> Result<Response, Error> {
        Err(Error("Unsupported companion operation"))
    }
    async fn set_document_model(
        &self,
        _request: papyrus_companion::SetDocumentModelRequest,
    ) -> Result<Response, Error> {
        Err(Error("Unsupported companion operation"))
    }
}

#[derive(Default)]
struct LiveDocumentState {
    raw_stream_text: String,
    snapshot: Option<ConversationLiveTurn>,
    recent_admissions: VecDeque<(String, String)>,
    token_counter: u64,
    last_delta_publish: Option<Instant>,
}

pub struct LiveConversationTracker {
    nonce: String,
    documents: Mutex<HashMap<(String, String), LiveDocumentState>>,
    events: Option<Arc<DocumentEventBus>>,
}

impl Default for LiveConversationTracker {
    fn default() -> Self {
        Self::new("live")
    }
}

impl LiveConversationTracker {
    pub fn new(nonce: impl Into<String>) -> Self {
        Self {
            nonce: nonce.into(),
            documents: Mutex::new(HashMap::new()),
            events: None,
        }
    }

    pub fn with_events(nonce: impl Into<String>, events: Arc<DocumentEventBus>) -> Self {
        Self {
            nonce: nonce.into(),
            documents: Mutex::new(HashMap::new()),
            events: Some(events),
        }
    }

    fn format_token(&self, identity: &str, document_id: &str, count: u64) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.nonce.as_bytes());
        hasher.update(b"/conv/");
        hasher.update(identity.as_bytes());
        hasher.update(b"/");
        hasher.update(document_id.as_bytes());
        hasher.update(format!("/{count}").as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn publish_conversation_event(&self, identity: &str, document_id: &str, token: String) {
        if let Some(bus) = &self.events {
            bus.publish(DocumentEvent {
                identity: identity.to_string(),
                source: "local".to_string(),
                document_id: document_id.to_string(),
                kind: DocumentEventKind::ConversationUpdated,
                sha256: None,
                modified: None,
                entry_token: None,
                conversation_token: Some(token),
            });
        }
    }

    pub fn lookup_recent_admission(
        &self,
        identity: &str,
        document_id: &str,
        client_message_id: &str,
    ) -> Option<String> {
        let docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        let entry = docs.get(&(identity.to_string(), document_id.to_string()))?;
        entry
            .recent_admissions
            .iter()
            .rev()
            .find(|(cid, _)| cid == client_message_id)
            .map(|(_, tid)| tid.clone())
    }

    pub fn begin_turn(
        &self,
        identity: &str,
        document_id: &str,
        turn_id: &str,
        origin: ConversationSendOrigin,
        user_message: &str,
        client_message_id: Option<&str>,
    ) {
        let mut docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        let entry = docs
            .entry((identity.to_string(), document_id.to_string()))
            .or_default();
        if let Some(cid) = client_message_id {
            if let Some(pos) = entry.recent_admissions.iter().position(|(id, _)| id == cid) {
                entry.recent_admissions.remove(pos);
            }
            if entry.recent_admissions.len() >= MAX_RECENT_ADMISSIONS {
                entry.recent_admissions.pop_front();
            }
            entry
                .recent_admissions
                .push_back((cid.to_string(), turn_id.to_string()));
        }
        entry.raw_stream_text.clear();
        let next_seq = entry
            .snapshot
            .as_ref()
            .map_or(1, |prev| prev.seq.saturating_add(1));
        entry.snapshot = Some(ConversationLiveTurn {
            turn_id: turn_id.to_string(),
            origin,
            user_message: user_message.to_string(),
            seq: next_seq,
            active: true,
            phase: "preparing".to_string(),
            step_label: "Preparing request…".to_string(),
            step_index: None,
            step_total: None,
            streaming_text: String::new(),
            reasoning_summary: String::new(),
            plan: None,
            tool_steps: Vec::new(),
            waiting_approval: None,
            document_changed: false,
            terminal_error: None,
            terminal_notice: None,
        });
        entry.token_counter = entry.token_counter.saturating_add(1);
        entry.last_delta_publish = None;
        let token = self.format_token(identity, document_id, entry.token_counter);
        drop(docs);
        self.publish_conversation_event(identity, document_id, token);
    }

    pub fn apply_event(
        &self,
        identity: &str,
        document_id: &str,
        turn_id: &str,
        event: &serde_json::Value,
    ) {
        let Some(kind) = event.get("type").and_then(|v| v.as_str()) else {
            return;
        };
        let mut docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        let Some(entry) = docs.get_mut(&(identity.to_string(), document_id.to_string())) else {
            return;
        };
        let Some(live) = entry.snapshot.as_mut() else {
            return;
        };
        if live.turn_id != turn_id {
            return;
        }
        live.seq = live.seq.saturating_add(1);
        match kind {
            "phase" => {
                let phase = event
                    .get("phase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("generating");
                live.phase = phase.to_string();
                live.waiting_approval = None;
                live.step_label = match phase {
                    "loading" => "Loading model…".to_string(),
                    "routing" => "Preparing model…".to_string(),
                    _ => "Writing answer…".to_string(),
                };
            }
            "model_activity" => {
                if let Some(activity) = event.get("activity").and_then(|v| v.as_str()) {
                    live.step_label = match activity {
                        "thinking" => "Thinking…".to_string(),
                        "writing" => "Writing…".to_string(),
                        "reconnecting" => "Reconnecting to the model…".to_string(),
                        "searching" | "web_search" => event
                            .get("query")
                            .and_then(|v| v.as_str())
                            .map(|q| format!("Searching web: {q}"))
                            .unwrap_or_else(|| "Searching the web…".to_string()),
                        other => format!("Working: {other}"),
                    };
                }
            }
            "reasoning_summary_delta" => {
                if let Some(text) = event.get("text").and_then(|v| v.as_str()) {
                    live.reasoning_summary.push_str(text);
                    if is_upload_step_label(&live.step_label) {
                        live.step_label = "Thinking…".to_string();
                    }
                }
            }
            "delta" => {
                if let Some(text) = event.get("text").and_then(|v| v.as_str()) {
                    entry.raw_stream_text.push_str(text);
                    live.waiting_approval = None;
                    if live.phase == "preparing"
                        || live.phase == "loading"
                        || live.phase == "routing"
                        || is_upload_step_label(&live.step_label)
                    {
                        live.phase = "generating".to_string();
                        live.step_label = "Writing answer…".to_string();
                    }
                    live.streaming_text = strip_document_markup(&entry.raw_stream_text);
                }
            }
            "skill" => {
                if let Some(name) = event.get("name").and_then(|v| v.as_str()) {
                    live.step_label = format!("Using skill {name}");
                }
            }
            "tool" => {
                let name = event.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                // REQ-PAP-247: prose streamed before an application tool call is provisional draft.
                entry.raw_stream_text.clear();
                live.streaming_text.clear();
                live.waiting_approval = None;
                live.phase = "tool".to_string();
                let step_num = (live.tool_steps.len() as u32).saturating_add(1);
                let label = human_tool_label(name);
                live.step_label = format!("Step {step_num}: {label}");
                if live.plan.is_none() {
                    live.step_index = Some(step_num);
                }
                live.tool_steps.push(ConversationToolStep {
                    id: format!("{turn_id}-tool-{step_num}"),
                    name: name.to_string(),
                    label,
                    status: "completed".to_string(),
                    detail: event
                        .get("detail")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    timestamp: crate::store::now_rfc3339(),
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "plan" => {
                if let Some(plan) = event.get("plan").and_then(parse_live_plan) {
                    let total = plan.steps.len() as u32;
                    let active_idx = plan
                        .steps
                        .iter()
                        .position(|s| s.state == "working")
                        .or_else(|| plan.steps.iter().position(|s| s.state == "pending"));
                    if let Some(idx) = active_idx {
                        live.step_index = Some((idx as u32) + 1);
                        live.step_total = Some(total);
                        live.step_label =
                            format!("Step {} of {}: {}", idx + 1, total, plan.steps[idx].title);
                    } else {
                        let done_count = plan.steps.iter().filter(|s| s.state == "done").count();
                        live.step_index = Some(done_count as u32);
                        live.step_total = Some(total);
                        live.step_label = format!("{done_count} of {total} steps done");
                    }
                    live.plan = Some(plan);
                }
            }
            "source_consent_required" => {
                live.phase = "waiting_approval".to_string();
                live.step_label = "Waiting for folder link permission on your computer".to_string();
                live.waiting_approval = Some(ConversationApprovalWait {
                    request_id: event
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    kind: kind.to_string(),
                    title: "Linked source permission".to_string(),
                    detail: format!(
                        "Approve or deny access to {} on your computer.",
                        event
                            .get("target_path")
                            .and_then(|v| v.as_str())
                            .unwrap_or("the requested source")
                    ),
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "file_upload_consent_required" => {
                let name = event
                    .get("name")
                    .and_then(|v| v.as_str())
                    .or_else(|| event.get("path").and_then(|v| v.as_str()))
                    .unwrap_or("this file");
                live.phase = "waiting_approval".to_string();
                live.step_label = "Waiting for file permission on your computer".to_string();
                live.waiting_approval = Some(ConversationApprovalWait {
                    request_id: event
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    kind: kind.to_string(),
                    title: "File handoff permission".to_string(),
                    detail: format!("Approve or deny sending {name} on your computer."),
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "website_consent_required" => {
                live.phase = "waiting_approval".to_string();
                live.step_label =
                    "Waiting for website browsing permission on your computer".to_string();
                live.waiting_approval = Some(ConversationApprovalWait {
                    request_id: event
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    kind: kind.to_string(),
                    title: "Website permission".to_string(),
                    detail: "Approve or deny website browsing on your computer.".to_string(),
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "illustration_cloud_consent_required" => {
                live.phase = "waiting_approval".to_string();
                live.step_label =
                    "Waiting for illustration permission on your computer".to_string();
                live.waiting_approval = Some(ConversationApprovalWait {
                    request_id: event
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    kind: kind.to_string(),
                    title: "Illustration permission".to_string(),
                    detail: "Approve or deny generating this illustration on your computer."
                        .to_string(),
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "loop_limit_reached" => {
                let setting = event
                    .get("setting")
                    .and_then(|v| v.as_str())
                    .unwrap_or("steps");
                let proposed = event
                    .get("proposed_limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                live.phase = "waiting_approval".to_string();
                live.step_label = "Waiting for continuation choice on your computer".to_string();
                live.waiting_approval = Some(ConversationApprovalWait {
                    request_id: event
                        .get("request_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    kind: kind.to_string(),
                    title: "Continue longer work?".to_string(),
                    detail: if proposed.is_empty() {
                        format!("Confirm on your computer whether to continue past {setting}.")
                    } else {
                        format!(
                            "Confirm on your computer whether to raise {setting} to {proposed}."
                        )
                    },
                });
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "loop_limit_increased" => {
                live.waiting_approval = None;
                live.phase = "generating".to_string();
                live.step_label = "Continuing work…".to_string();
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "user_question_required" => {
                live.phase = "waiting_question".to_string();
                live.step_label = "Waiting for your answer…".to_string();
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "user_question_resolved" => {
                live.phase = "generating".to_string();
                live.step_label = "Continuing with your answer…".to_string();
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "illustration_progress" => {
                live.waiting_approval = None;
                let stage = event
                    .get("stage")
                    .and_then(|v| v.as_str())
                    .unwrap_or("generating");
                live.step_label = match stage {
                    "downloading" => "Downloading illustration…".to_string(),
                    "embedding" => "Adding illustration to document…".to_string(),
                    _ => "Creating illustration…".to_string(),
                };
            }
            "model_file_upload" => {
                live.waiting_approval = None;
                let upload = event.get("upload");
                let status = upload
                    .and_then(|u| u.get("status"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if status == "sending" {
                    let local = upload
                        .and_then(|u| u.get("local"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    live.step_label = if local {
                        "Sharing file locally…".to_string()
                    } else {
                        "Uploading approved file…".to_string()
                    };
                } else if status == "success" && is_upload_step_label(&live.step_label) {
                    live.step_label = "Writing answer…".to_string();
                }
            }
            "website_browser_request" => {
                live.step_label = "Opening website on computer…".to_string();
            }
            "done" => {
                live.active = false;
                live.phase = "done".to_string();
                live.waiting_approval = None;
                live.step_label = "Finished".to_string();
                live.document_changed = event
                    .get("changed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(reply) = event.get("reply").and_then(|v| v.as_str()) {
                    if !reply.is_empty() {
                        live.streaming_text = reply.to_string();
                    }
                }
                live.terminal_notice = event
                    .get("notice")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            "error" => {
                live.active = false;
                live.phase = "error".to_string();
                live.waiting_approval = None;
                live.step_label = "Stopped".to_string();
                live.terminal_error = Some(
                    event
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("The turn could not finish.")
                        .to_string(),
                );
                entry.token_counter = entry.token_counter.saturating_add(1);
            }
            _ => return,
        }
        let mut should_publish = !matches!(kind, "delta" | "reasoning_summary_delta");
        if matches!(kind, "delta" | "reasoning_summary_delta") {
            let now = Instant::now();
            if entry
                .last_delta_publish
                .is_none_or(|prev| now.duration_since(prev) >= DELTA_PUBLISH_INTERVAL)
            {
                entry.last_delta_publish = Some(now);
                should_publish = true;
            }
        }
        let token =
            should_publish.then(|| self.format_token(identity, document_id, entry.token_counter));
        drop(docs);
        if let Some(token) = token {
            self.publish_conversation_event(identity, document_id, token);
        }
    }

    pub fn finish_if_active(
        &self,
        identity: &str,
        document_id: &str,
        turn_id: &str,
        stopped: bool,
    ) {
        let mut docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        let Some(entry) = docs.get_mut(&(identity.to_string(), document_id.to_string())) else {
            return;
        };
        let Some(live) = entry.snapshot.as_mut() else {
            return;
        };
        if live.turn_id != turn_id || !live.active {
            return;
        }
        live.active = false;
        live.seq = live.seq.saturating_add(1);
        live.waiting_approval = None;
        if stopped {
            live.phase = "stopped".to_string();
            live.step_label = "Stopped".to_string();
            live.terminal_notice = Some("stopped".to_string());
        } else {
            live.phase = "done".to_string();
            live.step_label = "Finished".to_string();
        }
        entry.token_counter = entry.token_counter.saturating_add(1);
        entry.last_delta_publish = None;
        let token = self.format_token(identity, document_id, entry.token_counter);
        drop(docs);
        self.publish_conversation_event(identity, document_id, token);
    }

    pub fn snapshot(&self, identity: &str, document_id: &str) -> Option<ConversationLiveTurn> {
        let docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        docs.get(&(identity.to_string(), document_id.to_string()))
            .and_then(|entry| entry.snapshot.clone())
    }

    pub fn is_active(&self, identity: &str, document_id: &str) -> bool {
        let docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        docs.get(&(identity.to_string(), document_id.to_string()))
            .and_then(|entry| entry.snapshot.as_ref())
            .is_some_and(|s| s.active)
    }

    pub fn bump_token(&self, identity: &str, document_id: &str) {
        let mut docs = self
            .documents
            .lock()
            .expect("live conversation lock poisoned");
        let entry = docs
            .entry((identity.to_string(), document_id.to_string()))
            .or_default();
        entry.token_counter = entry.token_counter.saturating_add(1);
        entry.last_delta_publish = None;
        let token = self.format_token(identity, document_id, entry.token_counter);
        drop(docs);
        self.publish_conversation_event(identity, document_id, token);
    }

    pub fn token(&self, identity: &str, document_id: &str) -> String {
        let count = self
            .documents
            .lock()
            .expect("live conversation lock poisoned")
            .get(&(identity.to_string(), document_id.to_string()))
            .map_or(0, |entry| entry.token_counter);
        self.format_token(identity, document_id, count)
    }
}

pub fn human_tool_label(name: &str) -> String {
    if name.starts_with("mcp__") {
        return "Running connected tool".to_string();
    }
    match name {
        "get_outline" => "Reading document outline".to_string(),
        "read_element" => "Reading part of the document".to_string(),
        "edit_element" | "replace_element" | "update_element" => {
            "Editing part of the document".to_string()
        }
        "insert_element" => "Adding content to the document".to_string(),
        "remove_element" => "Removing part of the document".to_string(),
        "set_document_state" => "Updating document state".to_string(),
        "rename_document" => "Updating document title".to_string(),
        "create_document" => "Creating new document".to_string(),
        "find_library_documents" => "Looking up library documents".to_string(),
        "attach_library_source" => "Attaching library sources".to_string(),
        "open_document" => "Opening another document".to_string(),
        "plan_work" => "Planning the steps".to_string(),
        "assign_helpers" | "list_helper_jobs" => "Coordinating helpers".to_string(),
        "file_read" | "line_count" | "search_files" | "list_directory" => {
            "Reading attached source".to_string()
        }
        "read_chat_history" => "Checking earlier messages".to_string(),
        "list_versions" => "Listing document versions".to_string(),
        "compare_versions" => "Comparing document versions".to_string(),
        "create_version" | "create_library_document_version" => {
            "Creating document version".to_string()
        }
        "upload_file" | "view_image" => "Examining file".to_string(),
        "use_skill" => "Applying skill".to_string(),
        "web_search" | "fetch_web" => "Searching web".to_string(),
        "generate_illustration" => "Creating illustration".to_string(),
        other => other.replace('_', " "),
    }
}

fn strip_document_markup(raw: &str) -> String {
    match (raw.find(DOC_OPEN), raw.rfind(DOC_CLOSE)) {
        (Some(start), Some(end)) if end >= start + DOC_OPEN.len() => {
            let before = raw[..start].trim();
            let after = raw[end + DOC_CLOSE.len()..].trim();
            match (before.is_empty(), after.is_empty()) {
                (true, true) => "Updating document…".to_string(),
                (false, true) => before.to_string(),
                (true, false) => after.to_string(),
                (false, false) => format!("{before}\n\n{after}"),
            }
        }
        (Some(start), None) => {
            let before = raw[..start].trim();
            if before.is_empty() {
                "Updating document…".to_string()
            } else {
                format!("{before}\n\nUpdating document…")
            }
        }
        _ => raw.to_string(),
    }
}

fn parse_live_plan(value: &serde_json::Value) -> Option<ConversationDeliveryPlan> {
    let steps = value
        .get("steps")
        .and_then(|v| v.as_array())?
        .iter()
        .filter_map(|step| {
            let title = step.get("title")?.as_str()?.to_string();
            let state = step
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("pending")
                .to_string();
            let detail = match state.as_str() {
                "done" => step
                    .get("result")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                "failed" => step
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                _ => None,
            };
            let changed = step
                .get("changed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Some(ConversationPlanStep {
                title,
                state,
                detail,
                changed,
            })
        })
        .collect();
    Some(ConversationDeliveryPlan {
        request: value
            .get("request")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        revision: value.get("revision").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        steps,
    })
}

fn is_upload_step_label(label: &str) -> bool {
    matches!(label, "Uploading approved file…" | "Sharing file locally…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_1157_live_tracker_events_approvals_idempotency_and_tokens() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1157
        // COUNTEREXAMPLE: tool calls keep provisional delta drafts, approval waits disappear or stick after resume, or duplicate client_message_ids start a second turn.
        let tracker = LiveConversationTracker::new("test-nonce");
        let initial_token = tracker.token("id-a", "doc-1");
        let other_token = tracker.token("id-a", "doc-other");

        tracker.begin_turn(
            "id-a",
            "doc-1",
            "turn-1",
            ConversationSendOrigin::Composer,
            "Polish intro",
            Some("cid-1"),
        );
        assert_eq!(
            tracker
                .lookup_recent_admission("id-a", "doc-1", "cid-1")
                .as_deref(),
            Some("turn-1")
        );
        assert!(tracker.is_active("id-a", "doc-1"));
        assert!(!tracker.is_active("id-a", "doc-other"));
        assert_ne!(tracker.token("id-a", "doc-1"), initial_token);
        assert_eq!(tracker.token("id-a", "doc-other"), other_token);

        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "phase", "phase": "generating"}),
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "delta", "text": "Provisional"}),
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "reasoning_summary_delta", "text": "Thinking…"}),
        );
        assert_eq!(
            tracker.snapshot("id-a", "doc-1").unwrap().streaming_text,
            "Provisional"
        );

        // Tool call clears provisional delta per REQ-PAP-247 and records tool step.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "tool", "name": "edit_element"}),
        );
        let snap = tracker.snapshot("id-a", "doc-1").unwrap();
        assert_eq!(snap.streaming_text, "");
        assert_eq!(snap.tool_steps.len(), 1);
        assert_eq!(snap.tool_steps[0].name, "edit_element");

        // Every approval wait event populates waiting_approval and clears upon resumption.
        for (ev, expected_kind) in [
            (
                serde_json::json!({"type": "source_consent_required", "request_id": "r1", "target_path": "/tmp/a"}),
                "source_consent_required",
            ),
            (
                serde_json::json!({"type": "file_upload_consent_required", "request_id": "r2", "name": "notes.pdf"}),
                "file_upload_consent_required",
            ),
            (
                serde_json::json!({"type": "website_consent_required", "request_id": "r3"}),
                "website_consent_required",
            ),
            (
                serde_json::json!({"type": "illustration_cloud_consent_required", "request_id": "r4"}),
                "illustration_cloud_consent_required",
            ),
            (
                serde_json::json!({"type": "loop_limit_reached", "request_id": "r5", "setting": "max_steps", "proposed_limit": 20}),
                "loop_limit_reached",
            ),
        ] {
            tracker.apply_event("id-a", "doc-1", "turn-1", &ev);
            let wait = tracker
                .snapshot("id-a", "doc-1")
                .unwrap()
                .waiting_approval
                .expect("approval wait set");
            assert_eq!(wait.kind, expected_kind);
        }
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "loop_limit_increased"}),
        );
        assert!(tracker
            .snapshot("id-a", "doc-1")
            .unwrap()
            .waiting_approval
            .is_none());

        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "plan", "plan": {"revision": 1, "steps": [{"title": "Draft", "state": "working"}, {"title": "Review", "state": "pending"}]}}),
        );
        let snap = tracker.snapshot("id-a", "doc-1").unwrap();
        assert_eq!(snap.step_index, Some(1));
        assert_eq!(snap.step_total, Some(2));
        assert!(snap.step_label.contains("Step 1 of 2"));

        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "done", "changed": true, "reply": "Done!"}),
        );
        let done = tracker.snapshot("id-a", "doc-1").unwrap();
        assert!(!done.active);
        assert!(done.document_changed);
        assert_eq!(done.streaming_text, "Done!");
        assert!(!tracker.is_active("id-a", "doc-1"));
    }

    /// CONFORMANCE: REQ-PAP-047 / UT-PAP-020
    /// COUNTEREXAMPLE: model_file_upload status=success overwrites step_label
    /// back to "Uploading approved file…", or reasoning_summary_delta / delta /
    /// model_activity leave step_label stuck on "Uploading approved file…".
    #[test]
    fn ut_pap_020_live_conversation_clears_uploading_label_on_success_and_stream_progress() {
        let tracker = LiveConversationTracker::new("test-nonce");
        tracker.begin_turn(
            "id-a",
            "doc-1",
            "turn-1",
            ConversationSendOrigin::Composer,
            "go",
            None,
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "tool", "name": "screenshot_document"}),
        );

        // Local sending sets local handoff wording.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "sending", "local": true}}),
        );
        assert_eq!(
            tracker.snapshot("id-a", "doc-1").unwrap().step_label,
            "Sharing file locally…"
        );

        // Non-local sending sets upload wording.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "sending", "local": false}}),
        );
        assert_eq!(
            tracker.snapshot("id-a", "doc-1").unwrap().step_label,
            "Uploading approved file…"
        );

        // Success clears the upload-pending label instead of overwriting back to uploading.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "success", "local": false}}),
        );
        assert_ne!(
            tracker.snapshot("id-a", "doc-1").unwrap().step_label,
            "Uploading approved file…"
        );

        // Model activity maps thinking, writing, reconnecting, searching cleanly.
        for (ev, expected) in [
            (
                serde_json::json!({"type": "model_activity", "activity": "thinking"}),
                "Thinking…",
            ),
            (
                serde_json::json!({"type": "model_activity", "activity": "writing"}),
                "Writing…",
            ),
            (
                serde_json::json!({"type": "model_activity", "activity": "reconnecting"}),
                "Reconnecting to the model…",
            ),
            (
                serde_json::json!({"type": "model_activity", "activity": "searching"}),
                "Searching the web…",
            ),
            (
                serde_json::json!({"type": "model_activity", "activity": "searching", "query": "fluid"}),
                "Searching web: fluid",
            ),
        ] {
            tracker.apply_event("id-a", "doc-1", "turn-1", &ev);
            assert_eq!(
                tracker.snapshot("id-a", "doc-1").unwrap().step_label,
                expected
            );
        }

        // Non-sending upload event does not overwrite an active model_activity label.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "success", "local": false}}),
        );
        assert_eq!(
            tracker.snapshot("id-a", "doc-1").unwrap().step_label,
            "Searching web: fluid"
        );

        // reasoning_summary_delta clears an upload-pending label.
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "sending", "local": false}}),
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "reasoning_summary_delta", "text": "Checking layout"}),
        );
        assert_eq!(
            tracker.snapshot("id-a", "doc-1").unwrap().step_label,
            "Thinking…"
        );

        // delta clears an upload-pending label even while phase == "tool".
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "tool", "name": "screenshot_document"}),
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "model_file_upload", "upload": {"status": "sending", "local": false}}),
        );
        tracker.apply_event(
            "id-a",
            "doc-1",
            "turn-1",
            &serde_json::json!({"type": "delta", "text": "Done"}),
        );
        let snap = tracker.snapshot("id-a", "doc-1").unwrap();
        assert_eq!(snap.phase, "generating");
        assert_eq!(snap.step_label, "Writing answer…");
    }
}
