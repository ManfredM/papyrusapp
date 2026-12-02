//! Stepwise delivery against a recorded plan (REQ-PAP-422 / DET-PAP-427,
//! issue #1702).
//!
//! A turn whose model calls `plan_steps` before any step runs records a plan;
//! the chat route then runs every step as its own short request (a fresh tool
//! loop whose only user message is [`step_brief`]) and saves each finished
//! step before the next one starts. This module holds the plan model, the
//! tool's validation and revision, the step brief, the one-line result, the
//! resume point for Continue, and the turn-scoped state the tool loop reaches
//! through a task-local, the same way helper coordination is scoped.

use crate::llm::ToolSpec;
use crate::store::ChatTurn;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

pub const TOOL: &str = "plan_steps";
pub const MIN_STEPS: usize = 2;
pub const MAX_STEPS: usize = 12;
pub const MAX_TITLE_CHARS: usize = 60;
pub const MAX_RESULT_CHARS: usize = 160;

pub use crate::store::{DeliveryPlan, PlanStep, StepState};

/// The tool every main-conversation turn is offered (DET-PAP-427 rule 1).
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Plan work that needs more than one change — for example building a game, or adding a section after every chapter — before doing any of it. Give 2 to 12 small steps in order. Each step is one feature, section or chapter that one or two edits finish — for a game, for example, the board, the moving pieces, the controls, the scoring and the look, never the whole game in one step — with a short title in the author's words and an instruction of one or two sentences naming exactly what it adds or changes and where. Prefer more small steps over a few large ones. Papyrus then asks you for one step at a time, saving each finished step in the document. Called while a step runs, it replaces the steps after the current one. Do not use it for a question or a single edit.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "minItems": MIN_STEPS,
                    "maxItems": MAX_STEPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "description": "at most 60 characters, in the author's words, e.g. \"keyboard controls\"" },
                            "instruction": { "type": "string", "description": "one or two sentences: exactly what this step adds or changes, and where in the document" }
                        },
                        "required": ["title", "instruction"]
                    }
                }
            },
            "required": ["steps"]
        }),
    }
}

/// `min` is 2 for a new plan; a revision may leave fewer steps (even none)
/// after the current one.
fn parse_steps(arguments: &Value, min: usize) -> Result<Vec<(String, String)>, String> {
    let Some(list) = arguments.get("steps").and_then(Value::as_array) else {
        return Err(
            "steps must be a list of 2 to 12 steps, each with a title and an instruction".into(),
        );
    };
    if list.len() < min {
        return Err(
            "a plan needs at least 2 steps; do work that is one change directly, without a plan"
                .into(),
        );
    }
    if list.len() > MAX_STEPS {
        return Err(format!(
            "a plan has at most {MAX_STEPS} steps; combine related steps"
        ));
    }
    let mut steps = Vec::with_capacity(list.len());
    for (index, step) in list.iter().enumerate() {
        let title = step
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let instruction = step
            .get("instruction")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if title.is_empty() {
            return Err(format!("step {} has no title", index + 1));
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(format!(
                "step {}'s title is longer than {MAX_TITLE_CHARS} characters; shorten it",
                index + 1
            ));
        }
        if instruction.is_empty() {
            return Err(format!("step {} has no instruction", index + 1));
        }
        steps.push((title.to_string(), instruction.to_string()));
    }
    Ok(steps)
}

fn pending(title: String, instruction: String, changed: bool) -> PlanStep {
    PlanStep {
        title,
        instruction,
        state: StepState::Pending,
        result: None,
        error: None,
        changed,
    }
}

impl DeliveryPlan {
    /// Record a plan from the tool's arguments, every step pending.
    pub fn from_arguments(arguments: &Value) -> Result<Self, String> {
        let steps = parse_steps(arguments, MIN_STEPS)?
            .into_iter()
            .map(|(title, instruction)| pending(title, instruction, false))
            .collect();
        Ok(DeliveryPlan {
            request: String::new(),
            revision: 0,
            steps,
        })
    }

    /// DET-PAP-427 rule 4: replace the steps after `current` (0-based). Steps
    /// up to and including `current` keep their state and result. Returns the
    /// new number of steps; an invalid revision changes nothing.
    pub fn revise(&mut self, current: usize, arguments: &Value) -> Result<usize, String> {
        let replacement = parse_steps(arguments, 0)?;
        let kept = (current + 1).min(self.steps.len());
        if kept + replacement.len() > MAX_STEPS {
            return Err(format!(
                "a plan has at most {MAX_STEPS} steps; {kept} are already done or under way"
            ));
        }
        let old: Vec<PlanStep> = self.steps.drain(kept..).collect();
        for step in &mut self.steps {
            step.changed = false;
        }
        for (offset, (title, instruction)) in replacement.into_iter().enumerate() {
            let same = old
                .get(offset)
                .is_some_and(|step| step.title == title && step.instruction == instruction);
            self.steps.push(pending(title, instruction, !same));
        }
        self.revision += 1;
        Ok(self.steps.len())
    }

    /// The live event: the whole plan without instructions.
    pub fn event(&self) -> Value {
        let mut shown = self.clone();
        shown.request.clear();
        for step in &mut shown.steps {
            step.instruction.clear();
        }
        json!({ "type": "plan", "plan": shown })
    }

    pub fn first_pending(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|step| step.state == StepState::Pending)
    }

    /// DET-PAP-427 rule 7: failed steps become pending again and the plan
    /// resumes at the first pending step; `None` when every step is done.
    pub fn resume_point(&mut self) -> Option<usize> {
        for step in &mut self.steps {
            if matches!(step.state, StepState::Failed | StepState::Working) {
                step.state = StepState::Pending;
                step.error = None;
            }
        }
        self.first_pending()
    }

    /// For a stored turn: a step still marked working was abandoned.
    pub fn settled(&self) -> Self {
        let mut plan = self.clone();
        for step in &mut plan.steps {
            if step.state == StepState::Working {
                step.state = StepState::Pending;
            }
        }
        plan
    }

    pub fn has_unfinished(&self) -> bool {
        self.steps.iter().any(|step| step.state != StepState::Done)
    }
}

fn state_word(state: StepState) -> &'static str {
    match state {
        StepState::Pending => "to do",
        StepState::Working => "now",
        StepState::Done => "done",
        StepState::Failed => "failed",
        StepState::Skipped => "skipped",
    }
}

/// DET-PAP-427 rule 3: the one user message of step `current` (0-based).
pub fn step_brief(request: &str, plan: &DeliveryPlan, current: usize) -> String {
    let total = plan.steps.len();
    let mut brief =
        format!("The author asked: {request}\n\nYou planned this work in {total} steps:\n");
    for (index, step) in plan.steps.iter().enumerate() {
        let state = if index == current {
            "now"
        } else {
            state_word(step.state)
        };
        brief.push_str(&format!("{}. {} ({state})", index + 1, step.title));
        if let Some(result) = &step.result {
            brief.push_str(&format!(" — {result}"));
        }
        brief.push('\n');
    }
    let step = &plan.steps[current];
    brief.push_str(&format!(
        "\nNow carry out step {} of {total}: {}. {}\n\nThe finished steps are already saved in the document; read it with the reading tools before you change it. Do only this step and keep it to one or two edits; if it turns out larger, finish a first part now and call plan_steps with the rest as the steps that follow this one. Add new parts with append_document or insert_after/insert_before (a script as its own block), and change existing parts with targeted edits such as replace_element or edit_script. Rewrite the whole document only when this step restructures it. When the step is done, answer with one sentence saying what this step delivered. If the remaining steps should change, call plan_steps with the steps that follow this one.",
        current + 1,
        step.title,
        step.instruction
    ));
    brief
}

/// DET-PAP-427 rule 5: the first sentence of a step's reply, at most 160
/// characters, `None` when the reply is empty.
pub fn step_result(reply: &str) -> Option<String> {
    let text = reply.trim();
    if text.is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut end = chars.len();
    for (index, ch) in chars.iter().enumerate() {
        if matches!(ch, '.' | '!' | '?')
            && chars.get(index + 1).is_none_or(|next| next.is_whitespace())
        {
            end = index + 1;
            break;
        }
    }
    let sentence: String = chars[..end].iter().collect::<String>().trim().to_string();
    if sentence.chars().count() <= MAX_RESULT_CHARS {
        return Some(sentence);
    }
    let cut: String = sentence.chars().take(MAX_RESULT_CHARS - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// DET-PAP-427 rule 7: the plan a Continue resumes — only the latest
/// assistant turn's, and only while a step is not done.
pub fn latest_unfinished_plan(history: &[ChatTurn]) -> Option<DeliveryPlan> {
    let latest = history.iter().rev().find(|turn| turn.role == "assistant")?;
    latest
        .plan
        .as_ref()
        .filter(|plan| plan.has_unfinished())
        .cloned()
}

/// Where the turn is: before any step, or running step `k` (0-based).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Opening,
    Step(usize),
}

/// The turn's delivery state, shared by the chat route and the tool loop.
#[derive(Debug)]
pub struct Delivery {
    pub phase: Phase,
    pub plan: Option<DeliveryPlan>,
    /// A step failed; the turn ends with notice `plan_paused`.
    pub paused: bool,
    /// At least one step was saved during the turn.
    pub saved: bool,
}

pub type Shared = Arc<Mutex<Delivery>>;

pub fn new_turn(resume: Option<(DeliveryPlan, usize)>) -> Shared {
    let (phase, plan) = match resume {
        Some((plan, step)) => (Phase::Step(step), Some(plan)),
        None => (Phase::Opening, None),
    };
    Arc::new(Mutex::new(Delivery {
        phase,
        plan,
        paused: false,
        saved: false,
    }))
}

tokio::task_local! {
    static DELIVERY: Shared;
}

/// Run `future` with the turn's delivery state reachable from the tool loop.
pub async fn scope<F: std::future::Future>(shared: Shared, future: F) -> F::Output {
    DELIVERY.scope(shared, future).await
}

fn current() -> Option<Shared> {
    DELIVERY.try_with(Arc::clone).ok()
}

/// Dispatch `plan_steps` for the loop. Outside a delivery scope (helpers,
/// compose, library summaries) it is refused.
pub fn dispatch(arguments: &Value, events: &UnboundedSender<Value>) -> String {
    let Some(shared) = current() else {
        return "error: plan_steps is not available for this request".into();
    };
    let mut delivery = shared.lock().expect("delivery state");
    match delivery.phase {
        Phase::Opening if delivery.plan.is_some() => {
            "error: the plan is already recorded; Papyrus is about to carry it out".into()
        }
        Phase::Opening => {
            match DeliveryPlan::from_arguments(arguments) {
                Ok(plan) => {
                    let total = plan.steps.len();
                    let _ = events.send(plan.event());
                    delivery.plan = Some(plan);
                    format!("Plan recorded with {total} steps. Papyrus now carries them out one at a time.")
                }
                Err(reason) => format!("error: {reason}"),
            }
        }
        Phase::Step(step) => {
            let Some(plan) = delivery.plan.as_mut() else {
                return "error: no plan is being carried out".into();
            };
            match plan.revise(step, arguments) {
                Ok(total) => {
                    let _ = events.send(plan.event());
                    format!("Plan revised: {total} steps.")
                }
                Err(reason) => format!("error: {reason}"),
            }
        }
    }
}

/// The opening request recorded a plan: its loop ends here (rule 2).
pub fn opening_recorded() -> bool {
    current().is_some_and(|shared| {
        let delivery = shared.lock().expect("delivery state");
        delivery.phase == Phase::Opening && delivery.plan.is_some()
    })
}

/// Tools a step does not get: research helpers stay in the opening (rule 3).
pub fn step_specs(specs: &[ToolSpec]) -> Vec<ToolSpec> {
    specs
        .iter()
        .filter(|spec| {
            !matches!(
                spec.name.as_str(),
                "plan_work" | "assign_helpers" | "read_report" | "list_helper_jobs"
            )
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(steps: &[(&str, &str)]) -> Value {
        json!({ "steps": steps.iter().map(|(t, i)| json!({"title": t, "instruction": i})).collect::<Vec<_>>() })
    }

    // CONFORMANCE: REQ-PAP-422 / UT-PAP-1050
    // COUNTEREXAMPLE: a one-step plan is recorded, a revision rewrites a
    // finished step, or the helper catalogue offers plan_steps.
    #[test]
    fn ut_pap_1050_plan_steps_records_refuses_and_revises() {
        // (a) recording
        let plan = DeliveryPlan::from_arguments(&args(&[("frame", "a"), ("board", "b")])).unwrap();
        assert_eq!(plan.revision, 0);
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].title, "frame");
        assert_eq!(plan.steps[1].instruction, "b");
        assert!(plan
            .steps
            .iter()
            .all(|s| s.state == StepState::Pending && !s.changed));
        let twelve: Vec<(String, String)> =
            (0..12).map(|i| (format!("s{i}"), "x".into())).collect();
        let twelve: Vec<(&str, &str)> = twelve
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert_eq!(
            DeliveryPlan::from_arguments(&args(&twelve))
                .unwrap()
                .steps
                .len(),
            12
        );

        // (b) refusals
        let thirteen: Vec<(String, String)> =
            (0..13).map(|i| (format!("s{i}"), "x".into())).collect();
        let thirteen: Vec<(&str, &str)> = thirteen
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let long = "x".repeat(61);
        for bad in [
            args(&[("only", "one")]),
            args(&thirteen),
            args(&[("", "a"), ("b", "b")]),
            args(&[(long.as_str(), "a"), ("b", "b")]),
            args(&[("a", ""), ("b", "b")]),
            json!({}),
        ] {
            assert!(DeliveryPlan::from_arguments(&bad).is_err(), "{bad}");
        }
        assert!(DeliveryPlan::from_arguments(&args(&[(&"x".repeat(60), "a"), ("b", "b")])).is_ok());

        // (c) revision during step 2 of 4
        let mut plan = DeliveryPlan::from_arguments(&args(&[
            ("one", "1"),
            ("two", "2"),
            ("three", "3"),
            ("four", "4"),
        ]))
        .unwrap();
        plan.steps[0].state = StepState::Done;
        plan.steps[0].result = Some("One done.".into());
        plan.steps[1].state = StepState::Working;
        let total = plan
            .revise(1, &args(&[("three", "3"), ("four b", "4"), ("five", "5")]))
            .unwrap();
        assert_eq!(total, 5);
        assert_eq!(plan.revision, 1);
        assert_eq!(plan.steps[0].state, StepState::Done);
        assert_eq!(plan.steps[0].result.as_deref(), Some("One done."));
        assert_eq!(plan.steps[1].state, StepState::Working);
        assert_eq!(
            plan.steps
                .iter()
                .map(|s| (s.title.as_str(), s.changed))
                .collect::<Vec<_>>(),
            vec![
                ("one", false),
                ("two", false),
                ("three", false),
                ("four b", true),
                ("five", true)
            ]
        );

        // (d) an invalid revision changes nothing
        let before = plan.clone();
        let fourteen: Vec<(String, String)> =
            (0..11).map(|i| (format!("r{i}"), "x".into())).collect();
        let fourteen: Vec<(&str, &str)> = fourteen
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert!(plan.revise(1, &args(&fourteen)).is_err());
        assert!(plan.revise(1, &args(&[("", "x"), ("y", "y")])).is_err());
        assert_eq!(plan, before);

        // (e) catalogues
        let main = crate::authoring::tool_specs();
        assert!(main.iter().any(|s| s.name == TOOL));
        assert!(!crate::authoring::compose_tool_specs(false)
            .iter()
            .any(|s| s.name == TOOL));
        assert!(!crate::authoring::helper_tool_specs()
            .iter()
            .any(|s| s.name == TOOL));
    }

    // CONFORMANCE: REQ-PAP-422 / UT-PAP-1051
    // COUNTEREXAMPLE: a later step's brief carries an earlier step's tool
    // chatter, or a result runs past 160 characters.
    #[test]
    fn ut_pap_1051_step_brief_and_result() {
        let mut plan = DeliveryPlan::from_arguments(&args(&[
            ("page frame", "add the page"),
            ("board", "draw the board"),
            ("keyboard controls", "arrow keys move pieces"),
            ("score", "count lines"),
        ]))
        .unwrap();
        plan.steps[0].state = StepState::Done;
        plan.steps[0].result = Some("Added the page frame.".into());
        plan.steps[1].state = StepState::Done;
        plan.steps[1].result = Some("Board drawn.".into());
        let brief = step_brief("Build Tetris", &plan, 2);
        assert!(brief.contains("The author asked: Build Tetris"));
        for title in ["page frame", "board", "keyboard controls", "score"] {
            assert!(brief.contains(title), "{title}");
        }
        assert!(brief.contains("1. page frame (done) — Added the page frame."));
        assert!(brief.contains("2. board (done) — Board drawn."));
        assert!(brief.contains("3. keyboard controls (now)"));
        assert!(brief.contains("4. score (to do)"));
        assert!(
            brief.contains("Now carry out step 3 of 4: keyboard controls. arrow keys move pieces")
        );
        for guidance in [
            "append_document",
            "insert_after",
            "replace_element",
            "edit_script",
        ] {
            assert!(brief.contains(guidance), "{guidance}");
        }
        assert!(!brief.contains("ToolResult") && !brief.contains("call_id"));

        assert_eq!(
            step_result("Board drawn. Pieces fall next.").as_deref(),
            Some("Board drawn.")
        );
        assert_eq!(step_result("  Done!  More").as_deref(), Some("Done!"));
        assert_eq!(
            step_result("Version 1.2 is set. Next").as_deref(),
            Some("Version 1.2 is set.")
        );
        let long = format!("{}.", "a".repeat(300));
        let result = step_result(&long).unwrap();
        assert_eq!(result.chars().count(), MAX_RESULT_CHARS);
        assert!(result.ends_with('…'));
        assert_eq!(step_result("   \n"), None);
        assert_eq!(
            step_result("no punctuation here").as_deref(),
            Some("no punctuation here")
        );

        // (c) the event omits instructions; the stored plan keeps them
        let event = plan.event();
        assert_eq!(event["type"], "plan");
        assert!(event["plan"]["steps"][0].get("instruction").is_none());
        assert_eq!(event["plan"]["steps"][0]["result"], "Added the page frame.");
        let stored = serde_json::to_value(&plan).unwrap();
        assert_eq!(stored["steps"][2]["instruction"], "arrow keys move pieces");
    }

    // CONFORMANCE: REQ-PAP-422 / UT-PAP-1052
    // COUNTEREXAMPLE: Continue restarts at step 1, skips the failed step, or
    // resumes a plan that a later turn superseded.
    #[test]
    fn ut_pap_1052_stored_plan_and_resume_point() {
        let mut plan =
            DeliveryPlan::from_arguments(&args(&[("a", "1"), ("b", "2"), ("c", "3")])).unwrap();
        plan.revision = 2;
        plan.steps[0].state = StepState::Done;
        plan.steps[0].result = Some("A.".into());
        plan.steps[1].state = StepState::Failed;
        plan.steps[1].error = Some("The model stopped.".into());
        plan.steps[2].changed = true;
        let mut turn = ChatTurn::now_with_notice("assistant", "paused", "plan_paused");
        turn.plan = Some(plan.clone());
        let text = serde_json::to_string(&turn).unwrap();
        let back: ChatTurn = serde_json::from_str(&text).unwrap();
        assert_eq!(back.plan.as_ref(), Some(&plan));
        let plain = serde_json::to_value(ChatTurn::now("assistant", "hi")).unwrap();
        assert!(plain.get("plan").is_none());
        let legacy: ChatTurn =
            serde_json::from_str(r#"{"role":"user","text":"x","timestamp":"t"}"#).unwrap();
        assert!(legacy.plan.is_none());

        // the failed step is the resume point and becomes pending
        let mut resumed = plan.clone();
        assert_eq!(resumed.resume_point(), Some(1));
        assert_eq!(resumed.steps[1].state, StepState::Pending);
        assert_eq!(resumed.steps[1].error, None);
        assert_eq!(resumed.steps[0].state, StepState::Done);
        // done, done, pending → step 3
        let mut next = plan.clone();
        next.steps[1].state = StepState::Done;
        next.steps[1].error = None;
        assert_eq!(next.resume_point(), Some(2));
        // all done → none, and no unfinished plan to resume
        let mut finished = next.clone();
        finished.steps[2].state = StepState::Done;
        assert_eq!(finished.resume_point(), None);

        let user = ChatTurn::now("user", "Build it");
        let mut planned = ChatTurn::now("assistant", "paused");
        planned.plan = Some(plan.clone());
        assert_eq!(
            latest_unfinished_plan(&[user.clone(), planned.clone()]),
            Some(plan.clone())
        );
        let later = ChatTurn::now("assistant", "an answer");
        assert_eq!(
            latest_unfinished_plan(&[
                user.clone(),
                planned.clone(),
                ChatTurn::now("user", "q"),
                later
            ]),
            None
        );
        let mut done_turn = ChatTurn::now("assistant", "all done");
        done_turn.plan = Some(finished);
        assert_eq!(latest_unfinished_plan(&[user, done_turn]), None);
    }
}
