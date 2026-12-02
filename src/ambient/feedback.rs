//! REQ-PAP-364 / DET-PAP-358 (issue #1092): when to ask the chosen model for
//! feedback, what to send it, and where its answer lands on the timeline.
//! No Papyrus token, length or call ceilings (product principles).
use super::fragment::{clock, RATE};
use super::registry::Live;
use super::session::{Core, Phase};
use super::settings::{FeedbackModel, FeedbackTiming, TimingMode};
use crate::llm::ChatRequest;
use crate::model_registry::ModelRegistry;
use futures::StreamExt;
use std::sync::Arc;

/// Session time that must pass between request starts in silence mode.
pub(crate) const SILENCE_SPACING_SAMPLES: u64 = 15 * RATE;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Scheduler {
    /// Lexical text committed since the previous request started.
    pub(crate) new_text: bool,
    /// Session sample at which the previous request started (0 = session start).
    pub(crate) last_start: u64,
    pub(crate) in_flight: bool,
    /// A trigger arrived while a request was in flight.
    pub(crate) pending: bool,
    /// Bumped by Pause, Finish and Discard; an older answer is discarded.
    pub(crate) generation: u64,
}

/// DET-PAP-358 trigger. `ignore_spacing` is used once for a coalesced
/// follow-up, which waits only for the request it followed.
pub(crate) fn due(core: &Core, timing: FeedbackTiming, ignore_spacing: bool) -> bool {
    let s = &core.scheduler;
    if core.phase != Phase::Listening || !s.new_text {
        return false;
    }
    let since = core.session_sample().saturating_sub(s.last_start);
    match timing.mode {
        TimingMode::Silence => {
            core.silence_samples >= u64::from(timing.silence_seconds) * RATE
                && (ignore_spacing || since >= SILENCE_SPACING_SAMPLES)
        }
        TimingMode::Interval => {
            ignore_spacing || since >= u64::from(timing.interval_seconds) * RATE
        }
    }
}

/// Issue #1106 / DET-PAP-358: Papyrus's fixed frame; the person's instructions
/// follow it and say only what feedback to offer.
pub(crate) const FRAME: &str =
    "You listen along to a live conversation and help the person recording it. \
Follow the person's instructions below for what feedback to offer. Never repeat earlier feedback. \
Format the answer in Markdown, as a chat reply. If nothing would help right now, answer with nothing at all.";

/// The system prompt for a session with these instructions.
pub(crate) fn system(instructions: &str) -> String {
    format!("{FRAME}\n\nThe person's instructions:\n{instructions}")
}

/// Issue #1113 / DET-PAP-358: the most recent conversation, sent verbatim.
pub(crate) const RECENT_SAMPLES: u64 = 5 * 60 * RATE;
/// Aged text gathered before the summary is updated.
pub(crate) const SUMMARY_BATCH_CHARS: usize = 2_000;

/// The recent window in use: debug builds may shorten it for tests with
/// `PAPYRUS_AMBIENT_RECENT_SECONDS`.
pub(crate) fn recent_samples() -> u64 {
    if cfg!(debug_assertions) {
        if let Some(seconds) = std::env::var("PAPYRUS_AMBIENT_RECENT_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return seconds * RATE;
        }
    }
    RECENT_SAMPLES
}

pub(crate) const SUMMARY_FRAME: &str = "You keep a running summary of a live conversation for an assistant \
that gives feedback on it. Merge the earlier summary with the new part of the conversation: keep the topics, \
facts, names, numbers, decisions and open questions, who said what where it matters, and the feedback \
already given, as far as the person's instructions below need them. Write compactly in the language of the \
conversation. Answer with the updated summary only.";

fn turn_line(turn: &super::session::Turn) -> String {
    // Issue #1098: paragraphs without speaker labels name no speaker.
    let speaker = if turn.speaker_label.is_empty() {
        String::new()
    } else {
        format!("{} ", turn.speaker_label)
    };
    format!(
        "{speaker}[{}]: {}\n",
        clock(turn.start_sample),
        turn.text.trim()
    )
}

fn feedback_line(item: &super::session::FeedbackItem) -> String {
    format!("[{}] {}\n", clock(item.anchor_sample), item.text)
}

/// The document title, then the running summary (issue #1113) and everything
/// after it verbatim — without a summary, the whole conversation — and the
/// feedback already given since.
pub(crate) fn request_text(core: &Core, title: &str) -> String {
    let through = core.summary.as_ref().map_or(0, |s| s.through_seq);
    let mut text = format!("Document: {title}\n\n");
    match &core.summary {
        Some(summary) => text.push_str(&format!(
            "Summary of the conversation so far (up to {}):\n{}\n\nRecent conversation:\n",
            clock(summary.through_sample),
            summary.text.trim()
        )),
        None => text.push_str("Conversation so far:\n"),
    }
    for turn in core.timeline.turns.iter().filter(|t| t.seq > through) {
        text.push_str(&turn_line(turn));
    }
    let given: Vec<_> = core
        .timeline
        .feedback
        .iter()
        .filter(|f| f.seq > through)
        .collect();
    if !given.is_empty() {
        text.push_str("\nFeedback already given:\n");
        for item in given {
            text.push_str(&feedback_line(item));
        }
    }
    text
}

/// Issue #1113: a summary update to run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SummaryRequest {
    pub(crate) through_seq: u64,
    pub(crate) through_sample: u64,
    pub(crate) system: String,
    pub(crate) user: String,
}

/// The turns after the summary that have left the recent window; never the
/// last turn, which may still grow.
fn aged(core: &Core, recent: u64) -> Vec<&super::session::Turn> {
    let through = core.summary.as_ref().map_or(0, |s| s.through_seq);
    let now = core.session_sample();
    let turns = &core.timeline.turns;
    let settled = turns.len().saturating_sub(1);
    turns[..settled]
        .iter()
        .filter(|t| t.seq > through)
        .take_while(|t| t.end_sample.saturating_add(recent) <= now)
        .collect()
}

pub(crate) fn summary_due(core: &Core, recent: u64) -> bool {
    !core.summarizing
        && aged(core, recent)
            .iter()
            .map(|t| t.text.trim().chars().count())
            .sum::<usize>()
            >= SUMMARY_BATCH_CHARS
}

/// Starts a summary update when one is due.
pub(crate) fn decide_summary(core: &mut Core, recent: u64) -> Option<SummaryRequest> {
    // Issue #1358: the summary serves feedback; it rests while feedback is off.
    if !core.feedback_on || !summary_due(core, recent) {
        return None;
    }
    let turns = aged(core, recent);
    let last = turns.last()?;
    let (through_seq, through_sample) = (last.seq, last.end_sample);
    let from = core.summary.as_ref().map_or(0, |s| s.through_seq);
    let mut user = match &core.summary {
        Some(summary) => format!("Earlier summary:\n{}\n\n", summary.text.trim()),
        None => String::new(),
    };
    user.push_str("New part of the conversation:\n");
    for turn in &turns {
        user.push_str(&turn_line(turn));
    }
    let given: Vec<_> = core
        .timeline
        .feedback
        .iter()
        .filter(|f| f.seq > from && f.seq <= through_seq)
        .collect();
    if !given.is_empty() {
        user.push_str("\nFeedback given in this part:\n");
        for item in given {
            user.push_str(&feedback_line(item));
        }
    }
    core.summarizing = true;
    Some(SummaryRequest {
        through_seq,
        through_sample,
        system: format!(
            "{SUMMARY_FRAME}\n\nThe person's instructions:\n{}",
            core.instructions()
        ),
        user,
    })
}

/// A summary answer replaces the summary while the conversation is open; an
/// empty answer or an error leaves it, so a later evaluation retries.
pub(crate) fn settle_summary(
    core: &mut Core,
    through_seq: u64,
    through_sample: u64,
    answer: Result<String, String>,
) {
    core.summarizing = false;
    let open = matches!(core.phase, Phase::Listening | Phase::Paused);
    let newer = core
        .summary
        .as_ref()
        .is_none_or(|s| s.through_seq < through_seq);
    if let Ok(text) = answer {
        if open && newer && !text.trim().is_empty() {
            core.summary = Some(super::session::Summary {
                text: text.trim().to_owned(),
                through_seq,
                through_sample,
            });
        }
    }
}

/// What one evaluation decided.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Nothing,
    /// Remembered for after the request in flight.
    Coalesced,
    Request {
        generation: u64,
        covered_to: u64,
        /// Issue #1109: the transcript point the answer responds to.
        point: super::session::CoveredPoint,
        system: String,
        user: String,
    },
}

pub(crate) fn decide(
    core: &mut Core,
    timing: FeedbackTiming,
    ignore_spacing: bool,
    title: &str,
) -> Decision {
    // Issue #1358: switched off, nothing is asked; the next request after
    // switching on covers everything since the last item.
    if !core.feedback_on || !due(core, timing, ignore_spacing) {
        return Decision::Nothing;
    }
    if core.scheduler.in_flight {
        core.scheduler.pending = true;
        return Decision::Coalesced;
    }
    let now = core.session_sample();
    core.scheduler.in_flight = true;
    core.scheduler.new_text = false;
    core.scheduler.last_start = now;
    let covered_to = core.timeline.turns.last().map_or(now, |t| t.end_sample);
    let point = core
        .timeline
        .turns
        .last()
        .map(|t| (t.seq, t.text.trim().chars().count() as u64));
    Decision::Request {
        generation: core.scheduler.generation,
        covered_to,
        point,
        system: system(core.instructions()),
        user: request_text(core, title),
    }
}

/// An answer lands where it completed; a stale one (after Finish or Discard)
/// is dropped with its partial text. Issue #1149: a stream that ended pauses
/// without cancelling, and since issue #1382 so does the author's Pause, so
/// the answer still lands while paused.
/// Returns whether a coalesced follow-up is now due.
pub(crate) fn settle(
    core: &mut Core,
    generation: u64,
    covered_to: u64,
    point: super::session::CoveredPoint,
    answer: Result<String, String>,
) -> (Vec<super::session::Event>, bool) {
    if core.scheduler.generation != generation
        || !matches!(core.phase, Phase::Listening | Phase::Paused)
    {
        return (Vec::new(), false);
    }
    core.scheduler.in_flight = false;
    // Issue #1100: the indicator ends with the request.
    let mut events = vec![super::session::Event::FeedbackRequesting { requesting: false }];
    match answer {
        Ok(text) if text.trim().is_empty() => {}
        Ok(text) => events.push(core.add_feedback(covered_to, point, text.trim().to_owned())),
        Err(message) => events.push(core.add_failure(message)),
    }
    let follow = std::mem::take(&mut core.scheduler.pending);
    (events, follow)
}

/// Resolve the chosen concrete model with its thinking level, never a hosted
/// automatic router (REQ-PAP-428 / DET-PAP-436).
pub(crate) async fn client(
    models: &ModelRegistry,
    function: crate::model_selection::Function,
    model: &FeedbackModel,
    instruction: &str,
) -> Result<Arc<dyn crate::llm::LlmClient>, String> {
    crate::model_selection::resolve(models, function, model, instruction, &[])
        .await
        .map(|resolved| resolved.client)
        .map_err(|refusal| refusal.reason)
}

/// Gather the whole streamed answer; no output cap.
pub(crate) async fn ask(
    client: Arc<dyn crate::llm::LlmClient>,
    system: String,
    user: String,
) -> Result<String, String> {
    let mut stream = client
        .chat_stream(ChatRequest { system, user })
        .await
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    while let Some(chunk) = stream.next().await {
        text.push_str(&chunk.map_err(|e| e.to_string())?);
    }
    Ok(text)
}

/// Everything an evaluation needs besides the session itself.
pub(crate) struct Context {
    pub(crate) models: Arc<ModelRegistry>,
    pub(crate) settings:
        Arc<dyn Fn() -> Result<super::settings::AmbientSettings, String> + Send + Sync>,
    pub(crate) title: String,
    /// Issue #1113: the recent window sent verbatim.
    pub(crate) recent_samples: u64,
    /// Issue #1114: how long a turn must have ended before it is revised.
    pub(crate) revise_after_samples: u64,
    /// REQ-PAP-378: the identity profile and the document whose choice the
    /// session follows and whose placeholder table its requests share (none
    /// when this build has no privacy shield).
    pub(crate) shield: Option<ShieldScope>,
}

pub(crate) struct ShieldScope {
    pub(crate) profile_dir: std::path::PathBuf,
    pub(crate) document_id: String,
}

/// REQ-PAP-378: the chosen model, wrapped by the privacy shield when this
/// document's choice is not *Send as written* and the model is hosted. Never falls back to sending
/// unshielded: a shield that is not ready fails the request.
pub(crate) async fn shielded_client(
    context: &Context,
    function: crate::model_selection::Function,
    model: &FeedbackModel,
    instruction: &str,
) -> Result<Arc<dyn crate::llm::LlmClient>, String> {
    let client = client(&context.models, function, model, instruction).await?;
    let Some(scope) = &context.shield else {
        return Ok(client);
    };
    match crate::shield::for_turn(
        &scope.profile_dir,
        &scope.document_id,
        &model.model.provider,
    )
    .await?
    {
        crate::shield::TurnShield::On(session) => {
            Ok(crate::shield::ShieldClient::wrap(client, session))
        }
        crate::shield::TurnShield::Off => Ok(client),
    }
}

/// Issue #1113: run a due summary update in the background. It is never shown;
/// its answer only shortens later feedback requests.
fn evaluate_summary(live: &Arc<Live>, context: &Arc<Context>, model: &FeedbackModel) {
    let Ok(Some(request)) =
        live.change_with_events(|core| (Vec::new(), decide_summary(core, context.recent_samples)))
    else {
        return;
    };
    let live = live.clone();
    let context = context.clone();
    let model = model.clone();
    tokio::spawn(async move {
        let answer = match shielded_client(
            &context,
            crate::model_selection::Function::AmbientFeedback,
            &model,
            &request.user,
        )
        .await
        {
            Ok(client) => ask(client, request.system, request.user).await,
            Err(message) => Err(message),
        };
        let _ = live.change_with_events(|core| {
            settle_summary(core, request.through_seq, request.through_sample, answer);
            (Vec::new(), ())
        });
    });
}

/// Evaluate the trigger and, when due, run one request in the background.
pub(crate) fn evaluate(live: &Arc<Live>, context: &Arc<Context>, ignore_spacing: bool) {
    let Ok(settings) = (context.settings)() else {
        return;
    };
    // Issue #1114: revision has its own switch and model.
    if let (true, Some(model)) = (settings.revision_enabled, &settings.revision_model) {
        super::revision::evaluate_revision(live, context, model);
    }
    let Some(model) = settings.model else { return };
    evaluate_summary(live, context, &model);
    // Issue #1100: a started request is announced, so the workspace can show it.
    let decision = live.change_with_events(|core| {
        let decision = decide(core, settings.timing, ignore_spacing, &context.title);
        let events = if matches!(decision, Decision::Request { .. }) {
            vec![super::session::Event::FeedbackRequesting { requesting: true }]
        } else {
            Vec::new()
        };
        (events, decision)
    });
    let Ok(Decision::Request {
        generation,
        covered_to,
        point,
        system,
        user,
    }) = decision
    else {
        return;
    };
    let owner = live.clone();
    let live = live.clone();
    let context = context.clone();
    let task = tokio::spawn(async move {
        let answer = match shielded_client(
            &context,
            crate::model_selection::Function::AmbientFeedback,
            &model,
            &user,
        )
        .await
        {
            Ok(client) => ask(client, system, user).await,
            Err(message) => Err(message),
        };
        let follow = live
            .change_with_events(|core| settle(core, generation, covered_to, point, answer))
            .unwrap_or(false);
        if follow {
            evaluate(&live, &context, true);
        }
    });
    owner.set_request(task.abort_handle());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ambient::session::{Action, Event};

    fn silence(seconds: u32) -> FeedbackTiming {
        FeedbackTiming {
            mode: TimingMode::Silence,
            silence_seconds: seconds,
            interval_seconds: 120,
        }
    }
    fn interval(seconds: u32) -> FeedbackTiming {
        FeedbackTiming {
            mode: TimingMode::Interval,
            silence_seconds: 3,
            interval_seconds: seconds,
        }
    }
    fn listening() -> Core {
        let mut core = Core::new("s".into(), "d".into(), 0);
        core.act(Action::Start).unwrap();
        core
    }
    fn speak(core: &mut Core, samples: u64, text: &str) {
        core.accept_audio(samples);
        core.accept_fragment(text);
    }

    #[test]
    fn ut_pap_828_switches_gate_feedback_and_revision() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-828
        // COUNTEREXAMPLE: switching Feedback off still sends the next request
        // to the local model, or Correct the rest stops with the switch off.
        use crate::ambient::revision::revision_due;
        let after = 60 * RATE;
        let mut core = listening();
        speak(
            &mut core,
            RATE,
            "\n[~00:00.000 · Speaker 1]  We check the ex ray on monday.",
        );
        speak(
            &mut core,
            RATE,
            "\n[~00:01.000 · Speaker 2]  Okay. And the hip",
        );
        speak(&mut core, RATE, "\n[~00:02.000 · Speaker 1]  Live words.");
        core.accept_audio(181 * RATE);
        assert_eq!(
            core.set_switches(Some(false), Some(false)),
            Ok(vec![Event::Switches {
                feedback_on: false,
                revision_on: false
            }])
        );
        assert_eq!(
            core.set_switches(Some(false), None),
            Ok(vec![]),
            "unchanged: no event"
        );
        assert!(matches!(
            decide(&mut core, silence(3), false, "Clinic"),
            Decision::Nothing
        ));
        assert!(decide_summary(&mut core, 0).is_none());
        assert!(!revision_due(&core, after));

        core.set_switches(Some(true), Some(true)).unwrap();
        assert!(
            revision_due(&core, after),
            "switched on: the waiting turns are due"
        );
        assert!(matches!(
            decide(&mut core, silence(3), false, "Clinic"),
            Decision::Request { .. }
        ));

        core.set_switches(None, Some(false)).unwrap();
        assert!(!revision_due(&core, after));
        core.correct().unwrap();
        assert!(
            revision_due(&core, after),
            "Correct the rest runs with the switch off"
        );
        assert!(core.set_switches(Some(false), None).is_ok(), "paused");
        core.act(Action::Finish).unwrap();
        assert_eq!(
            core.set_switches(Some(true), None),
            Err(crate::ambient::session::Refused {
                phase: crate::ambient::session::Phase::Finishing
            })
        );
        assert!(!core.feedback_on, "a refusal changes nothing");
    }

    #[test]
    fn ut_pap_710_silence_trigger_each_clause_both_ways() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: every committed fragment starts a request, silence one
        // sample short triggers, or a pause counts as silence.
        let mut core = listening();
        speak(
            &mut core,
            15 * RATE,
            "\n[~00:01.000 · Speaker 1]  Budget first",
        );
        core.accept_audio(48_000 - 1);
        assert!(!due(&core, silence(3), false), "47 999 silent samples");
        core.accept_audio(1);
        assert!(due(&core, silence(3), false), "48 000 silent samples");
        assert!(!due(&core, silence(30), false));
        core.accept_audio(27 * RATE);
        assert!(due(&core, silence(30), false));

        let mut early = listening();
        speak(&mut early, 2 * RATE, "\n[~00:00.500 · Speaker 1]  Hi");
        early.accept_audio(3 * RATE);
        assert!(
            !due(&early, silence(3), false),
            "15 s spacing since session start"
        );
        assert!(
            due(&early, silence(3), true),
            "a coalesced follow-up ignores spacing once"
        );
        early.scheduler.last_start = 0;
        early.accept_audio(SILENCE_SPACING_SAMPLES - early.session_sample() - 1);
        assert!(
            !due(&early, silence(3), false),
            "239 999 samples since the last start"
        );
        early.accept_audio(1);
        assert!(due(&early, silence(3), false), "240 000 samples");

        let mut quiet = listening();
        quiet.accept_audio(60 * RATE);
        quiet.accept_fragment(" …");
        assert!(!due(&quiet, silence(3), false), "no new lexical text");
        speak(&mut quiet, 1, " words");
        quiet.accept_audio(3 * RATE);
        assert!(due(&quiet, silence(3), false));
        quiet.act(Action::Pause).unwrap();
        assert!(!due(&quiet, silence(3), false), "paused");
    }

    #[test]
    fn ut_pap_710_interval_trigger_counts_session_time_only() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: interval mode fires during a pause, with no new text,
        // or one sample early.
        for seconds in [60u32, 300] {
            let mut core = listening();
            speak(
                &mut core,
                u64::from(seconds) * RATE - 1,
                "\n[~00:00.000 · Speaker 1]  Talking",
            );
            assert!(!due(&core, interval(seconds), false));
            core.accept_audio(1);
            assert!(
                due(&core, interval(seconds), false),
                "first request measured from session start"
            );
            core.act(Action::Pause).unwrap();
            core.accept_audio(10 * u64::from(seconds) * RATE);
            assert_eq!(
                core.session_sample(),
                u64::from(seconds) * RATE,
                "paused time excluded"
            );
            assert!(!due(&core, interval(seconds), false));
        }
        let mut idle = listening();
        speak(&mut idle, RATE, "\n[~00:00.000 · Speaker 1]  Hello");
        let Decision::Request { .. } = decide(&mut idle, interval(60), true, "Doc") else {
            panic!()
        };
        settle(&mut idle, 0, 0, None, Ok(String::new()));
        idle.accept_audio(120 * RATE);
        assert!(
            !due(&idle, interval(60), false),
            "a tick without new text does not request"
        );
        let start = idle.scheduler.last_start;
        assert_eq!(
            decide(&mut idle, interval(60), false, "Doc"),
            Decision::Nothing
        );
        assert_eq!(
            idle.scheduler.last_start, start,
            "and does not move the last start"
        );
        idle.accept_fragment(" more");
        assert!(
            due(&idle, interval(60), false),
            "the next new text triggers at once"
        );
    }

    #[test]
    fn ut_pap_710_one_request_in_flight_coalesces_and_anchors_at_completion() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: two requests run at once, a second trigger is lost or
        // doubled, the item is anchored at request start, or an empty answer
        // adds an item.
        let mut core = listening();
        speak(
            &mut core,
            16 * RATE,
            "\n[~00:01.000 · Speaker 1]  We need a budget",
        );
        core.accept_audio(3 * RATE);
        let first = decide(&mut core, silence(3), false, "Clinic plan");
        let Decision::Request {
            generation,
            covered_to,
            user,
            ..
        } = first
        else {
            panic!("{first:?}")
        };
        assert_eq!(covered_to, 16 * RATE, "the end of the last turn included");
        assert_eq!(user, "Document: Clinic plan\n\nConversation so far:\nSpeaker 1 [0:00:01]: We need a budget\n");
        assert!(core.scheduler.in_flight);
        speak(&mut core, RATE, "\n[~00:20.000 · Speaker 2]  How much?");
        core.accept_audio(20 * RATE);
        assert_eq!(
            decide(&mut core, silence(3), false, "Clinic plan"),
            Decision::Coalesced
        );
        assert_eq!(
            decide(&mut core, silence(3), false, "Clinic plan"),
            Decision::Coalesced,
            "still one follow-up"
        );
        let (events, follow) = settle(
            &mut core,
            generation,
            covered_to,
            None,
            Ok("  Who approves the budget?  ".into()),
        );
        assert!(follow, "exactly one follow-up");
        // Issue #1100: the request's end is announced before its answer.
        assert_eq!(events[0], Event::FeedbackRequesting { requesting: false });
        let Event::Feedback { item } = &events[1] else {
            panic!()
        };
        assert_eq!(
            (
                item.anchor_sample,
                item.covered_to_sample,
                item.text.as_str()
            ),
            (40 * RATE, 16 * RATE, "Who approves the budget?")
        );
        assert!(!core.scheduler.in_flight && !core.scheduler.pending);
        let Decision::Request {
            generation,
            covered_to,
            user,
            ..
        } = decide(&mut core, silence(3), true, "Clinic plan")
        else {
            panic!()
        };
        assert!(user.contains("Speaker 2 [0:00:20]: How much?\n"));
        assert!(user.ends_with("\nFeedback already given:\n[0:00:40] Who approves the budget?\n"));
        let (events, follow) = settle(&mut core, generation, covered_to, None, Ok(" \n ".into()));
        assert_eq!(
            (events, follow),
            (vec![Event::FeedbackRequesting { requesting: false }], false),
            "an empty answer adds nothing but ends the request"
        );
        assert_eq!(core.timeline.feedback.len(), 1);
    }

    #[test]
    fn ut_pap_710_failures_show_and_pause_keeps_the_answer() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: a failed request stops listening, or an answer that
        // arrives after Pause is dropped (issue #1382).
        let mut core = listening();
        speak(&mut core, 16 * RATE, "\n[~00:01.000 · Speaker 1]  Hello");
        core.accept_audio(3 * RATE);
        let Decision::Request {
            generation,
            covered_to,
            ..
        } = decide(&mut core, silence(3), false, "D")
        else {
            panic!()
        };
        let (events, _) = settle(
            &mut core,
            generation,
            covered_to,
            None,
            Err("provider timed out".into()),
        );
        assert_eq!(
            events,
            vec![
                Event::FeedbackRequesting { requesting: false },
                Event::FeedbackFailed {
                    failure: core.timeline.failures[0].clone()
                }
            ]
        );
        assert_eq!(core.timeline.failures[0].message, "provider timed out");
        assert_eq!(core.phase, Phase::Listening, "the session keeps listening");
        speak(&mut core, RATE, " again");
        core.accept_audio(20 * RATE);
        let Decision::Request {
            generation,
            covered_to,
            ..
        } = decide(&mut core, silence(3), false, "D")
        else {
            panic!()
        };
        // Issue #1382: Pause keeps the request on its way (UT-PAP-847); its
        // answer lands while paused.
        let paused = core.act(Action::Pause).unwrap();
        assert!(!paused.contains(&Event::FeedbackRequesting { requesting: false }));
        assert!(core.scheduler.in_flight);
        let (events, follow) = settle(
            &mut core,
            generation,
            covered_to,
            None,
            Ok("late answer".into()),
        );
        assert_eq!(events[0], Event::FeedbackRequesting { requesting: false });
        assert!(!follow);
        assert_eq!(core.timeline.feedback.len(), 1, "the answer lands");
        // A stale generation (after Finish or Discard) is UT-PAP-847's case.
    }

    #[test]
    fn ut_pap_728_an_answer_lands_after_the_stream_ended_and_after_pause() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-728
        // COUNTEREXAMPLE: feedback the author waits for at Finish is dropped
        // because listening ended (issue #1149), or after the author's Pause
        // (issue #1382).
        let mut core = listening();
        speak(&mut core, 16 * RATE, "\n[~00:01.000 · Speaker 1]  Hello");
        core.accept_audio(3 * RATE);
        let Decision::Request {
            generation,
            covered_to,
            point,
            ..
        } = decide(&mut core, silence(3), false, "D")
        else {
            panic!()
        };
        // The page stopped the stream (Wait for feedback): paused, not cancelled.
        core.stream_ended(
            crate::ambient::session::SegmentReason::StreamEnded,
            None,
            true,
        );
        assert_eq!(core.phase, Phase::Paused);
        assert!(core.scheduler.in_flight, "the request is still on its way");
        let (events, _) = settle(
            &mut core,
            generation,
            covered_to,
            point,
            Ok("Ask who pays.".into()),
        );
        assert_eq!(events[0], Event::FeedbackRequesting { requesting: false });
        assert!(matches!(&events[1], Event::Feedback { item } if item.text == "Ask who pays."));
        assert_eq!(core.timeline.feedback.len(), 1);
        assert!(!core.scheduler.in_flight);

        // Issue #1382: after the author's Pause the answer lands too.
        let mut core = listening();
        speak(&mut core, 16 * RATE, "\n[~00:01.000 · Speaker 1]  Hello");
        core.accept_audio(3 * RATE);
        let Decision::Request {
            generation,
            covered_to,
            point,
            ..
        } = decide(&mut core, silence(3), false, "D")
        else {
            panic!()
        };
        core.act(Action::Pause).unwrap();
        let (events, _) = settle(&mut core, generation, covered_to, point, Ok("late".into()));
        assert!(matches!(&events[1], Event::Feedback { item } if item.text == "late"));
        assert_eq!(core.timeline.feedback.len(), 1);
    }

    #[test]
    fn ut_pap_847_pause_keeps_feedback_on_its_way() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-847
        // COUNTEREXAMPLE: pressing Pause while feedback is being prepared
        // throws the answer away (issue #1382).
        let requested = || {
            let mut core = listening();
            speak(&mut core, 16 * RATE, "\n[~00:01.000 · Speaker 1]  Hello");
            core.accept_audio(3 * RATE);
            let Decision::Request {
                generation,
                covered_to,
                point,
                ..
            } = decide(&mut core, silence(3), false, "D")
            else {
                panic!()
            };
            (core, generation, covered_to, point)
        };
        // An answer: the indicator stays through Pause and ends with it.
        let (mut core, generation, covered_to, point) = requested();
        let paused = core.act(Action::Pause).unwrap();
        assert!(
            !paused.contains(&Event::FeedbackRequesting { requesting: false }),
            "Preparing feedback… stays"
        );
        assert!(core.scheduler.in_flight);
        assert_eq!(core.phase, Phase::Paused);
        assert!(!due(&core, silence(3), true), "no new request while paused");
        let (events, follow) = settle(
            &mut core,
            generation,
            covered_to,
            point,
            Ok("Ask who pays.".into()),
        );
        assert_eq!(events[0], Event::FeedbackRequesting { requesting: false });
        assert!(matches!(&events[1], Event::Feedback { item } if item.text == "Ask who pays."));
        assert!(!follow);
        assert_eq!(core.phase, Phase::Paused);
        // A failure lands as a failure item.
        let (mut core, generation, covered_to, point) = requested();
        core.act(Action::Pause).unwrap();
        let (events, _) = settle(
            &mut core,
            generation,
            covered_to,
            point,
            Err("provider timed out".into()),
        );
        assert!(matches!(&events[1], Event::FeedbackFailed { .. }));
        // Finish and Discard still drop it.
        for action in [Action::Finish, Action::Discard] {
            let (mut core, generation, covered_to, point) = requested();
            let ended = core.act(action).unwrap();
            assert!(
                ended.contains(&Event::FeedbackRequesting { requesting: false }),
                "{action:?}"
            );
            let (events, _) = settle(&mut core, generation, covered_to, point, Ok("late".into()));
            assert!(events.is_empty(), "{action:?}");
            assert!(core.timeline.feedback.is_empty(), "{action:?}");
        }
    }

    #[tokio::test]
    async fn ut_pap_981_feedback_binds_routed_models_with_their_level() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: an OpenAI choice reaches feedback as its unbound
        // client (which fails with "must be resolved before execution"), or a
        // chosen level never reaches the client.
        let f = crate::function_model::tests::fixture().await;
        let sol = client(
            &f.models,
            crate::model_selection::Function::AmbientFeedback,
            &FeedbackModel {
                model: crate::model_selection::ModelRef::parse("openai/gpt-5.6-sol").unwrap(),
                route: None,
                thinking: Some("high".into()),
            },
            "",
        )
        .await
        .unwrap();
        assert_eq!(sol.name(), r#"openai-bound:Some("high")"#);
        let deepseek = client(
            &f.models,
            crate::model_selection::Function::AmbientFeedback,
            &FeedbackModel {
                model: crate::model_selection::ModelRef::parse("deepseek/d").unwrap(),
                route: None,
                thinking: Some("low".into()),
            },
            "",
        )
        .await
        .unwrap();
        assert_eq!(deepseek.name(), r#"deepseek:Some("low")"#);
    }

    #[tokio::test]
    async fn ut_pap_710_model_resolution_refuses_unknown_and_routers() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: a retired or unknown model silently routes to another.
        let registry = ModelRegistry::configured(vec![], vec![]);
        let error = client(
            &registry,
            crate::model_selection::Function::AmbientFeedback,
            &FeedbackModel {
                model: crate::model_selection::ModelRef::parse("xai/gone").unwrap(),
                route: None,
                thinking: None,
            },
            "",
        )
        .await
        .err()
        .unwrap();
        assert!(error.contains("no longer available"), "{error}");
    }

    #[test]
    fn ut_pap_711_feedback_context_names_no_speaker_for_paragraphs() {
        // CONFORMANCE: REQ-PAP-365 / UT-PAP-711
        // COUNTEREXAMPLE: the feedback model reads an empty speaker name or a
        // leading space for a conversation without speaker labels.
        let mut core = Core::new("s".into(), "d".into(), 0);
        core.diarization = false;
        core.act(crate::ambient::session::Action::Start).unwrap();
        core.accept_audio(32_000);
        core.accept_fragment("\n[~00:00.500]  Hello there");
        core.accept_fragment("\n[~00:01.200 · Speaker 2]  Labelled");
        let text = request_text(&core, "Plan");
        assert!(
            text.contains("\n[0:00:00]: Hello there\nSpeaker 2 [0:00:01]: Labelled\n"),
            "{text}"
        );
    }

    #[test]
    fn ut_pap_710_system_prompt_is_frame_then_instructions() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: the person's text replaces the fixed frame, or a
        // request ignores the session's instructions.
        let mut core = listening();
        speak(
            &mut core,
            64_000,
            "\n[~00:00.500 · Speaker 1]  We need a budget.",
        );
        core.silence_samples = 3 * RATE;
        let Decision::Request {
            system: default, ..
        } = decide(&mut core, silence(3), true, "Doc")
        else {
            panic!("due");
        };
        assert!(default.starts_with(FRAME));
        // Issue #1107: the answer is formatted like a chat reply.
        assert!(FRAME.contains("Format the answer in Markdown, as a chat reply."));
        assert!(default.ends_with(crate::ambient::settings::DEFAULT_INSTRUCTIONS));
        core.scheduler.in_flight = false;
        core.set_instructions(Some("Only ask about money.".into()))
            .unwrap();
        speak(&mut core, 16_000, " And staff.");
        core.silence_samples = 3 * RATE;
        let Decision::Request { system, .. } = decide(&mut core, silence(3), true, "Doc") else {
            panic!("due");
        };
        assert_eq!(
            system,
            format!("{FRAME}\n\nThe person's instructions:\nOnly ask about money.")
        );
    }

    #[test]
    fn ut_pap_710_feedback_records_the_transcript_point_it_answers() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: the point counts bytes, follows text spoken after the
        // request started, or an older item fails to load.
        let mut core = listening();
        speak(
            &mut core,
            64_000,
            "\n[~00:00.500 · Speaker 1]  Die Hüfte schmerzt.",
        );
        core.silence_samples = 3 * RATE;
        let Decision::Request {
            generation,
            covered_to,
            point,
            ..
        } = decide(&mut core, silence(3), true, "Doc")
        else {
            panic!("due");
        };
        let turn = core.timeline.turns.last().unwrap().seq;
        assert_eq!(
            point,
            Some((turn, "Die Hüfte schmerzt.".chars().count() as u64))
        );
        speak(&mut core, 16_000, " Seit gestern.");
        let (events, _) = settle(
            &mut core,
            generation,
            covered_to,
            point,
            Ok("Wo genau?".into()),
        );
        let item = core.timeline.feedback.last().unwrap().clone();
        assert_eq!(
            (item.covered_turn, item.covered_chars),
            (Some(turn), Some(19))
        );
        assert!(events.contains(&Event::Feedback { item: item.clone() }));
        let mut old = serde_json::to_value(&item).unwrap();
        assert_eq!(old["covered_chars"], 19);
        old.as_object_mut().unwrap().remove("covered_turn");
        old.as_object_mut().unwrap().remove("covered_chars");
        let back: crate::ambient::session::FeedbackItem = serde_json::from_value(old).unwrap();
        assert_eq!((back.covered_turn, back.covered_chars), (None, None));
    }

    #[test]
    fn ut_pap_714_running_summary_keeps_requests_small() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-714
        // COUNTEREXAMPLE: requests keep the whole conversation, a summary covers
        // turns still in the recent window or the growing last turn, a failed
        // update loses text, or two updates run at once.
        let recent = 60 * RATE;
        let mut core = listening();
        let long = "word ".repeat(220); // 1,100 characters per turn
        speak(
            &mut core,
            RATE,
            &format!("\n[~00:00.000 · Speaker 1]  {long}"),
        );
        speak(
            &mut core,
            RATE,
            &format!("\n[~00:01.000 · Speaker 2]  {long}"),
        );
        speak(&mut core, RATE, "\n[~00:02.000 · Speaker 1]  Still recent.");
        core.timeline
            .feedback
            .push(crate::ambient::session::FeedbackItem {
                seq: 99,
                anchor_sample: 2 * RATE,
                covered_to_sample: 2 * RATE,
                text: "Ask about the budget.".into(),
                covered_turn: None,
                covered_chars: None,
            });
        // Not aged yet: nothing is due.
        assert!(!summary_due(&core, recent));
        core.accept_audio(70 * RATE);
        let seqs: Vec<u64> = core.timeline.turns.iter().map(|t| t.seq).collect();
        assert!(summary_due(&core, recent));
        let request = decide_summary(&mut core, recent).unwrap();
        assert_eq!(request.through_seq, seqs[1], "the last turn may still grow");
        assert!(request.system.starts_with(SUMMARY_FRAME));
        assert!(request
            .system
            .ends_with(crate::ambient::settings::DEFAULT_INSTRUCTIONS));
        assert!(request.user.contains("New part of the conversation:"));
        assert!(!request.user.contains("Still recent."));
        assert!(
            core.summarizing && decide_summary(&mut core, recent).is_none(),
            "one update at a time"
        );

        // A failure keeps everything verbatim and allows a retry.
        settle_summary(
            &mut core,
            request.through_seq,
            request.through_sample,
            Err("down".into()),
        );
        assert!(core.summary.is_none() && !core.summarizing);
        assert!(request_text(&core, "Doc").contains("Conversation so far:"));
        let request = decide_summary(&mut core, recent).unwrap();
        settle_summary(
            &mut core,
            request.through_seq,
            request.through_sample,
            Ok("  ".into()),
        );
        assert!(core.summary.is_none(), "an empty answer is no summary");
        let request = decide_summary(&mut core, recent).unwrap();
        settle_summary(
            &mut core,
            request.through_seq,
            request.through_sample,
            Ok("They discussed words.".into()),
        );
        let summary = core.summary.clone().unwrap();
        assert_eq!(
            (summary.text.as_str(), summary.through_seq),
            ("They discussed words.", seqs[1])
        );

        let text = request_text(&core, "Doc");
        assert!(
            text.contains(
                "Summary of the conversation so far (up to 0:00:02):\nThey discussed words."
            ),
            "{text}"
        );
        assert!(text.contains("Still recent."));
        assert!(
            !text.contains("word word"),
            "summarized turns are not resent: {text}"
        );
        assert!(
            text.contains("Ask about the budget."),
            "later feedback stays verbatim"
        );

        // Kept with the conversation; older files load without one.
        let saved = serde_json::to_value(core.saved()).unwrap();
        assert_eq!(saved["summary"]["through_seq"], seqs[1]);
        let back = Core::recovered(serde_json::from_value(saved.clone()).unwrap());
        assert_eq!(back.summary, Some(summary));
        let mut old = saved;
        old.as_object_mut().unwrap().remove("summary");
        assert_eq!(
            Core::recovered(serde_json::from_value(old).unwrap()).summary,
            None
        );
    }
}
