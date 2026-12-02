//! REQ-PAP-363 / DET-PAP-358 (issue #1114): background revision of the
//! ambient transcript by the model the author chose for it. Settled turns
//! (never the live last one) are sent in batches with the conversation
//! around them; a valid answer replaces their text and speaker once, keeping
//! the original. Nothing is ever shown as feedback.
use super::fragment::{clock, RATE};
use super::registry::Live;
use super::session::{Core, Event, Phase, Turn};
use super::settings::FeedbackModel;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::Arc;

/// A turn is settled this long (session time) after it ended.
pub(crate) const REVISE_AFTER_SAMPLES: u64 = 60 * RATE;
/// Settled text gathered before a batch is revised…
pub(crate) const REVISION_BATCH_CHARS: usize = 800;
/// …or how long the oldest settled turn may wait, in settle times (180 s).
pub(crate) const REVISION_MAX_WAIT_FACTOR: u64 = 3;
/// Revised turns shown before the batch as context.
const CONTEXT_BEFORE: usize = 3;

pub(crate) const REVISION_FRAME: &str = "You correct a live speech-to-text transcript of a conversation. \
Using the surrounding conversation and the document title, fix misheard words, names, numbers, punctuation \
and obvious grammar in the turns to revise. You may move a sentence to the neighbouring turn of the other \
speaker, or change a turn's speaker, where the context makes the attribution clearly wrong; use only the \
speaker labels given. Never add or drop content, never reword for style, and keep the language as spoken. \
Answer with a JSON array only: one object {\"seq\", \"speaker\", \"text\"} for every turn to revise, in \
the same order and with the same seq values.";

/// The settle time in use: debug builds may shorten it for tests with
/// `PAPYRUS_AMBIENT_REVISE_AFTER_SECONDS`.
pub(crate) fn revise_after_samples() -> u64 {
    if cfg!(debug_assertions) {
        if let Some(seconds) = std::env::var("PAPYRUS_AMBIENT_REVISE_AFTER_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return seconds * RATE;
        }
    }
    REVISE_AFTER_SAMPLES
}

/// The unrevised turns that have settled, oldest first; never the last turn.
fn settled(core: &Core, after: u64) -> Vec<&Turn> {
    let now = core.session_sample();
    let turns = &core.timeline.turns;
    turns[..turns.len().saturating_sub(1)]
        .iter()
        .filter(|t| t.seq > core.revised_through_seq)
        .take_while(|t| t.end_sample.saturating_add(after) <= now)
        .collect()
}

/// Issue #1128: while correcting before finishing, every unrevised turn in
/// order, the last one included and regardless of settle time, up to twice
/// the batch size (at least one turn).
fn remaining(core: &Core) -> Vec<&Turn> {
    let mut chars = 0;
    core.timeline
        .turns
        .iter()
        .filter(|t| t.seq > core.revised_through_seq)
        .take_while(|t| {
            let take = chars < 2 * REVISION_BATCH_CHARS;
            chars += t.text.trim().chars().count();
            take
        })
        .collect()
}

fn batch(core: &Core, after: u64) -> Vec<&Turn> {
    if core.correcting {
        remaining(core)
    } else {
        settled(core, after)
    }
}

pub(crate) fn revision_due(core: &Core, after: u64) -> bool {
    if core.revising || !matches!(core.phase, Phase::Listening | Phase::Paused) {
        return false;
    }
    if core.correcting {
        return core.phase == Phase::Paused
            && core.correction_failed.is_none()
            && !remaining(core).is_empty();
    }
    // Issue #1358: Correct as you go switched off; Correct the rest still runs.
    if !core.revision_on {
        return false;
    }
    let batch = settled(core, after);
    let Some(first) = batch.first() else {
        return false;
    };
    let chars: usize = batch.iter().map(|t| t.text.trim().chars().count()).sum();
    chars >= REVISION_BATCH_CHARS
        || first
            .end_sample
            .saturating_add(REVISION_MAX_WAIT_FACTOR * after)
            <= core.session_sample()
}

/// The labels the transcript uses, for the model to choose from.
fn labels(core: &Core) -> BTreeSet<String> {
    core.timeline
        .turns
        .iter()
        .map(|t| t.speaker_label.clone())
        .collect()
}

fn line(turn: &Turn) -> String {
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

/// One revision pass to run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RevisionRequest {
    pub(crate) seqs: Vec<u64>,
    pub(crate) system: String,
    pub(crate) user: String,
}

pub(crate) fn decide_revision(core: &mut Core, title: &str, after: u64) -> Option<RevisionRequest> {
    if !revision_due(core, after) {
        return None;
    }
    let batch = batch(core, after);
    let seqs: Vec<u64> = batch.iter().map(|t| t.seq).collect();
    let (first, last) = (*seqs.first()?, *seqs.last()?);
    let turns = &core.timeline.turns;
    let start = turns.iter().position(|t| t.seq == first)?;
    let mut user = format!("Document: {title}\n\n");
    let before = &turns[start.saturating_sub(CONTEXT_BEFORE)..start];
    if !before.is_empty() {
        user.push_str("Earlier conversation (context only, do not revise):\n");
        for turn in before {
            user.push_str(&line(turn));
        }
        user.push('\n');
    }
    user.push_str("Turns to revise:\n");
    for turn in &batch {
        user.push_str(
            &serde_json::json!({"seq": turn.seq, "speaker": turn.speaker_label, "text": turn.text.trim()})
                .to_string(),
        );
        user.push('\n');
    }
    let later: Vec<_> = turns.iter().filter(|t| t.seq > last).collect();
    if !later.is_empty() {
        user.push_str("\nLater conversation (context only, do not revise):\n");
        for turn in later {
            user.push_str(&line(turn));
        }
    }
    let names: Vec<String> = labels(core)
        .into_iter()
        .map(|l| {
            if l.is_empty() {
                "\"\" (no speaker labels)".into()
            } else {
                l
            }
        })
        .collect();
    core.revising = true;
    Some(RevisionRequest {
        seqs,
        system: format!(
            "{REVISION_FRAME}\n\nSpeaker labels in use: {}",
            names.join(", ")
        ),
        user,
    })
}

#[derive(Deserialize)]
struct Revised {
    seq: u64,
    speaker: String,
    text: String,
}

/// The JSON array of an answer, tolerating a Markdown code fence around it.
fn parse(answer: &str) -> Option<Vec<Revised>> {
    let from = answer.find('[')?;
    let to = answer.rfind(']')?;
    serde_json::from_str(answer.get(from..=to)?).ok()
}

/// Applies a valid answer while the conversation is open; anything else
/// changes nothing, so a later evaluation retries. Issue #1128: while
/// correcting before finishing, a failure stops the passes and is reported.
pub(crate) fn settle_revision(
    core: &mut Core,
    seqs: &[u64],
    answer: Result<String, String>,
) -> Vec<Event> {
    core.revising = false;
    if !matches!(core.phase, Phase::Listening | Phase::Paused) {
        return Vec::new();
    }
    let mut events = match apply_revision(core, seqs, answer) {
        Ok(events) => events,
        Err(failure) => {
            if core.correcting {
                core.correction_failed = Some(failure);
            }
            Vec::new()
        }
    };
    events.push(core.revision_event());
    events
}

fn apply_revision(
    core: &mut Core,
    seqs: &[u64],
    answer: Result<String, String>,
) -> Result<Vec<Event>, String> {
    let revised = parse(&answer?).ok_or_else(|| "The answer was not a list of turns".to_owned())?;
    let known = labels(core);
    let valid = revised.len() == seqs.len()
        && revised.iter().zip(seqs).all(|(r, seq)| {
            r.seq == *seq && known.contains(&r.speaker) && !r.text.trim().is_empty()
        });
    if core.revised_through_seq >= seqs[0] {
        return Ok(Vec::new());
    }
    if !valid {
        return Err("The answer did not match the turns".into());
    }
    let mut events = Vec::new();
    let auto_accept = core.auto_accept;
    for item in revised {
        let Some(turn) = core.timeline.turns.iter_mut().find(|t| t.seq == item.seq) else {
            continue;
        };
        // Issue #1135: what the author typed is final.
        if turn.edited {
            continue;
        }
        let text = item.text.trim().to_owned();
        if turn.text.trim() == text && turn.speaker_label == item.speaker {
            continue;
        }
        let old_len = turn.text.trim().chars().count().max(1) as u64;
        let new_len = text.chars().count() as u64;
        turn.original
            .get_or_insert_with(|| turn.text.trim().to_owned());
        if turn.speaker_label != item.speaker {
            turn.original_speaker
                .get_or_insert_with(|| turn.speaker_label.clone());
            turn.speaker_label = item.speaker;
        }
        turn.text = text;
        // Issue #1132: while auto-accept is on, the correction is accepted.
        if auto_accept {
            turn.original = None;
            turn.original_speaker = None;
        }
        events.push(Event::Turn { turn: turn.clone() });
        // Issue #1109: a covered point inside the turn keeps its relative place.
        for feedback in core
            .timeline
            .feedback
            .iter_mut()
            .filter(|f| f.covered_turn == Some(item.seq))
        {
            if let Some(chars) = feedback.covered_chars {
                feedback.covered_chars = Some((chars * new_len).div_ceil(old_len).min(new_len));
                events.push(Event::Feedback {
                    item: feedback.clone(),
                });
            }
        }
    }
    core.revised_through_seq = *seqs.last().unwrap_or(&core.revised_through_seq);
    Ok(events)
}

/// Runs a due revision pass in the background with the revision model.
pub(crate) fn evaluate_revision(
    live: &Arc<Live>,
    context: &Arc<super::feedback::Context>,
    model: &FeedbackModel,
) {
    let after = context.revise_after_samples;
    let Ok(Some(request)) = live.change_with_events(|core| {
        let request = decide_revision(core, &context.title, after);
        let events = if request.is_some() {
            vec![core.revision_event()]
        } else {
            Vec::new()
        };
        (events, request)
    }) else {
        return;
    };
    let live = live.clone();
    let context = context.clone();
    let model = model.clone();
    tokio::spawn(async move {
        let answer = match super::feedback::shielded_client(
            &context,
            crate::model_selection::Function::AmbientRevision,
            &model,
            &request.user,
        )
        .await
        {
            Ok(client) => super::feedback::ask(client, request.system, request.user).await,
            Err(message) => Err(message),
        };
        let _ = live.change_with_events(|core| (settle_revision(core, &request.seqs, answer), ()));
        // Issue #1128: while correcting, the next pass follows at once.
        if live.read(|core| core.correcting && core.correction_failed.is_none()) {
            evaluate_revision(&live, &context, &model);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ambient::session::{Action, FeedbackItem, FinishCorrections, Phase, ReviewRefused};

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
    fn ut_pap_715_background_revision_replaces_settled_turns_once() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-715
        // COUNTEREXAMPLE: the live last turn is revised, an invalid answer
        // changes the transcript, the original is lost, or two passes run.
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
        let seqs: Vec<u64> = core.timeline.turns.iter().map(|t| t.seq).collect();
        core.timeline.feedback.push(FeedbackItem {
            seq: 50,
            anchor_sample: 3 * RATE,
            covered_to_sample: 3 * RATE,
            text: "Ask when.".into(),
            covered_turn: Some(seqs[0]),
            covered_chars: Some(16),
        });
        assert!(!revision_due(&core, after), "not settled yet");
        core.accept_audio(61 * RATE);
        assert!(
            !revision_due(&core, after),
            "short and recent: waits for more"
        );
        core.accept_audio(120 * RATE);
        assert!(revision_due(&core, after), "the oldest waited 180 s");
        let request = decide_revision(&mut core, "Clinic", after).unwrap();
        assert_eq!(request.seqs, seqs[..2], "never the live last turn");
        assert!(request.system.starts_with(REVISION_FRAME));
        assert!(request.system.contains("Speaker 1, Speaker 2"));
        assert!(request
            .user
            .contains(&format!("{{\"seq\":{},\"speaker\":\"Speaker 1\"", seqs[0])));
        assert!(request.user.contains(
            "Later conversation (context only, do not revise):\nSpeaker 1 [0:00:02]: Live words."
        ));
        assert!(core.revising && decide_revision(&mut core, "Clinic", after).is_none());

        for bad in [
            Err("down".to_owned()),
            Ok("not json".to_owned()),
            Ok(format!("[{{\"seq\":{},\"speaker\":\"Speaker 1\",\"text\":\"x\"}}]", seqs[0])),
            Ok(format!(
                "[{{\"seq\":{},\"speaker\":\"Speaker 9\",\"text\":\"x\"}},{{\"seq\":{},\"speaker\":\"Speaker 2\",\"text\":\"y\"}}]",
                seqs[0], seqs[1]
            )),
        ] {
            assert!(settle_revision(&mut core, &request.seqs, bad)
                .iter()
                .all(|e| matches!(e, Event::Revision { .. })));
            assert!(!core.revising && core.revised_through_seq == 0);
            assert!(core.timeline.turns[0].original.is_none());
            decide_revision(&mut core, "Clinic", after).unwrap();
        }
        let answer = format!(
            "```json\n[{{\"seq\":{},\"speaker\":\"Speaker 1\",\"text\":\"We check the X-ray on Monday. And the hip?\"}},\
             {{\"seq\":{},\"speaker\":\"Speaker 2\",\"text\":\"Okay.\"}}]\n```",
            seqs[0], seqs[1]
        );
        let events = settle_revision(&mut core, &request.seqs, Ok(answer));
        let first = &core.timeline.turns[0];
        assert_eq!(first.text, "We check the X-ray on Monday. And the hip?");
        assert_eq!(
            first.original.as_deref(),
            Some("We check the ex ray on monday.")
        );
        assert_eq!(core.timeline.turns[1].text, "Okay.");
        assert_eq!(core.timeline.turns[2].text, "Live words.");
        assert_eq!(core.revised_through_seq, seqs[1]);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Turn { .. }))
                .count(),
            2
        );
        let scaled = core.timeline.feedback[0].covered_chars.unwrap();
        assert_eq!(scaled, (16 * 42u64).div_ceil(30));
        assert!(events.iter().any(|e| matches!(e, Event::Feedback { .. })));

        // Kept with the conversation; older files load without it.
        let saved = serde_json::to_value(core.saved()).unwrap();
        assert_eq!(
            saved["timeline"]["turns"][0]["original"],
            "We check the ex ray on monday."
        );
        let back = Core::recovered(serde_json::from_value(saved.clone()).unwrap());
        assert_eq!(back.revised_through_seq, seqs[1]);
        let mut old = saved;
        old.as_object_mut().unwrap().remove("revised_through_seq");
        old["timeline"]["turns"][0]
            .as_object_mut()
            .unwrap()
            .remove("original");
        let back = Core::recovered(serde_json::from_value(old).unwrap());
        assert_eq!(
            (
                back.revised_through_seq,
                back.timeline.turns[0].original.clone()
            ),
            (0, None)
        );
    }

    #[test]
    fn ut_pap_715_revision_may_move_speakers_and_waits_for_enough_text() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-715
        // COUNTEREXAMPLE: a wrong attribution can never be corrected, or a
        // revision runs before enough settled text has gathered.
        let after = 60 * RATE;
        let mut core = listening();
        let long = "word ".repeat(170);
        speak(
            &mut core,
            RATE,
            &format!("\n[~00:00.000 · Speaker 1]  {long}"),
        );
        speak(
            &mut core,
            RATE,
            "\n[~00:01.000 · Speaker 1]  Yes, I agree with you.",
        );
        speak(&mut core, RATE, "\n[~00:02.000 · Speaker 2]  Live.");
        core.accept_audio(61 * RATE);
        assert!(revision_due(&core, after), "800 settled characters");
        let request = decide_revision(&mut core, "Doc", after).unwrap();
        let seqs = request.seqs.clone();
        let answer = format!(
            "[{{\"seq\":{},\"speaker\":\"Speaker 1\",\"text\":\"{}\"}},{{\"seq\":{},\"speaker\":\"Speaker 2\",\"text\":\"Yes, I agree with you.\"}}]",
            seqs[0], long.trim(), seqs[1]
        );
        let events = settle_revision(&mut core, &seqs, Ok(answer));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Turn { .. }))
                .count(),
            1,
            "only the changed turn is published"
        );
        assert!(matches!(events.last(), Some(Event::Revision { .. })));
        let moved = &core.timeline.turns[1];
        assert_eq!(moved.speaker_label, "Speaker 2");
        assert_eq!(moved.original_speaker.as_deref(), Some("Speaker 1"));
        assert!(
            core.timeline.turns[0].original.is_none(),
            "an unchanged turn keeps no original"
        );
    }

    #[test]
    fn ut_pap_719_correcting_before_finishing_revises_the_rest() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-719
        // COUNTEREXAMPLE: the last turn stays uncorrected when the author
        // waits, a failing model is retried forever, or listening again keeps
        // correcting without waiting for turns to settle.
        let after = 60 * RATE;
        let mut core = listening();
        let long = "word ".repeat(320);
        speak(
            &mut core,
            RATE,
            &format!("\n[~00:00.000 · Speaker 1]  {long}"),
        );
        speak(&mut core, RATE, "\n[~00:01.000 · Speaker 2]  Settled soon.");
        speak(
            &mut core,
            RATE,
            "\n[~00:02.000 · Speaker 1]  The last words.",
        );
        let seqs: Vec<u64> = core.timeline.turns.iter().map(|t| t.seq).collect();
        assert!(!revision_due(&core, after), "nothing has settled");

        let events = core.correct().unwrap();
        assert_eq!(core.phase, Phase::Paused, "correcting ends listening");
        assert!(events.iter().any(|e| matches!(
            e,
            Event::Revision { revision } if revision.correcting && revision.failed.is_none()
        )));
        assert!(
            revision_due(&core, after),
            "no settle time while correcting"
        );
        let first = decide_revision(&mut core, "Clinic", after).unwrap();
        assert_eq!(
            first.seqs,
            seqs[..2],
            "at most twice the batch size per pass"
        );
        assert!(core.revision_state().revising);
        let answer = format!(
            "[{{\"seq\":{},\"speaker\":\"Speaker 1\",\"text\":\"{}\"}},{{\"seq\":{},\"speaker\":\"Speaker 2\",\"text\":\"Settled soon.\"}}]",
            seqs[0], long.trim(), seqs[1]
        );
        let events = settle_revision(&mut core, &first.seqs, Ok(answer));
        assert!(
            matches!(events.last(), Some(Event::Revision { revision }) if revision.through_seq == seqs[1] && !revision.revising)
        );

        // The last turn is next; a failure stops the passes and is reported.
        let last = decide_revision(&mut core, "Clinic", after).unwrap();
        assert_eq!(last.seqs, seqs[2..], "the last turn is corrected too");
        settle_revision(&mut core, &last.seqs, Err("down".into()));
        assert_eq!(core.revision_state().failed.as_deref(), Some("down"));
        assert!(!revision_due(&core, after), "no retry until asked again");
        core.correct().unwrap();
        assert!(core.revision_state().failed.is_none());
        let last = decide_revision(&mut core, "Clinic", after).unwrap();
        settle_revision(&mut core, &last.seqs, Ok("nothing usable".into()));
        assert!(
            core.revision_state().failed.is_some(),
            "an invalid answer is a failure too"
        );
        core.correct().unwrap();
        let last = decide_revision(&mut core, "Clinic", after).unwrap();
        let answer = format!(
            "[{{\"seq\":{},\"speaker\":\"Speaker 1\",\"text\":\"The last word.\"}}]",
            seqs[2]
        );
        settle_revision(&mut core, &last.seqs, Ok(answer));
        assert_eq!(core.timeline.turns[2].text, "The last word.");
        assert_eq!(
            core.timeline.turns[2].original.as_deref(),
            Some("The last words.")
        );
        assert!(!revision_due(&core, after), "nothing is left");

        // Listening again ends correcting; turns must settle once more.
        let events = core.act(Action::Resume).unwrap();
        assert!(events
            .iter()
            .any(|e| matches!(e, Event::Revision { revision } if !revision.correcting)));
        speak(&mut core, RATE, "\n[~00:03.000 · Speaker 2]  New words.");
        speak(&mut core, RATE, "\n[~00:04.000 · Speaker 1]  More.");
        assert!(!revision_due(&core, after));
        // Correcting is never kept with the conversation.
        assert!(core.correct().is_ok());
        let mut back = Core::recovered(
            serde_json::from_value(serde_json::to_value(core.saved()).unwrap()).unwrap(),
        );
        assert!(!back.correcting);
        // A recovered session cannot be corrected.
        assert!(back.correct().is_err());
    }

    /// Revises the settled turns with the given texts, by position.
    fn revise(core: &mut Core, texts: &[&str]) -> Vec<Event> {
        let after = 60 * RATE;
        core.accept_audio(200 * RATE);
        let request = decide_revision(core, "Clinic", after).expect("a pass is due");
        let answer: Vec<serde_json::Value> = request
            .seqs
            .iter()
            .zip(texts)
            .map(|(seq, text)| {
                let turn = core.timeline.turns.iter().find(|t| t.seq == *seq).unwrap();
                serde_json::json!({"seq": seq, "speaker": turn.speaker_label, "text": text})
            })
            .collect();
        settle_revision(
            core,
            &request.seqs,
            Ok(serde_json::Value::Array(answer).to_string()),
        )
    }

    #[test]
    fn ut_pap_722_auto_accept_settles_open_and_arriving_corrections() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-722
        // COUNTEREXAMPLE: Accept all misses a correction, auto-accept keeps
        // marking new ones, stopping it keeps accepting, or it survives a
        // relaunch (issue #1132).
        let mut core = listening();
        speak(
            &mut core,
            RATE,
            "\n[~00:00.000 · Speaker 1]  We check the ex ray.",
        );
        speak(&mut core, RATE, "\n[~00:01.000 · Speaker 2]  On monday.");
        speak(&mut core, RATE, "\n[~00:02.000 · Speaker 1]  Live.");
        revise(&mut core, &["We check the X-ray.", "On Monday."]);
        assert!(
            core.timeline.turns[0].original.is_some() && core.timeline.turns[1].original.is_some()
        );
        let events = core.set_auto_accept(true).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Turn { .. }))
                .count(),
            2,
            "one turn event per settled turn"
        );
        assert!(
            matches!(events.last(), Some(Event::Revision { revision }) if revision.auto_accept)
        );
        assert!(core
            .timeline
            .turns
            .iter()
            .all(|t| t.original.is_none() && t.original_speaker.is_none()));
        assert_eq!(core.timeline.turns[0].text, "We check the X-ray.");

        // A correction arriving now is accepted at once.
        speak(&mut core, RATE, "\n[~00:03.000 · Speaker 2]  Thanks alot.");
        speak(&mut core, RATE, "\n[~00:04.000 · Speaker 1]  Live again.");
        revise(&mut core, &["Live.", "Thanks a lot."]);
        let thanks = core
            .timeline
            .turns
            .iter()
            .find(|t| t.text == "Thanks a lot.")
            .unwrap();
        assert!(thanks.original.is_none(), "accepted as it arrived");

        // Stopped: the next correction is open for review again.
        core.set_auto_accept(false).unwrap();
        speak(&mut core, RATE, "\n[~00:05.000 · Speaker 2]  Bye bye.");
        speak(&mut core, RATE, "\n[~00:06.000 · Speaker 1]  Still live.");
        revise(&mut core, &["Live again.", "Goodbye."]);
        let bye = core
            .timeline
            .turns
            .iter()
            .find(|t| t.text == "Goodbye.")
            .unwrap();
        assert_eq!(bye.original.as_deref(), Some("Bye bye."));
        // Never kept with the conversation.
        core.set_auto_accept(true).unwrap();
        let back = Core::recovered(
            serde_json::from_value(serde_json::to_value(core.saved()).unwrap()).unwrap(),
        );
        assert!(!back.auto_accept);
    }

    #[test]
    fn ut_pap_723_editing_any_turn() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-723
        // COUNTEREXAMPLE: an edit leaves a correction open, the live turn is
        // edited under the speech engine, or a later revision overwrites what
        // the author typed (issue #1135).
        let mut core = listening();
        speak(
            &mut core,
            RATE,
            "\n[~00:00.000 · Speaker 1]  We check the ex ray.",
        );
        speak(&mut core, RATE, "\n[~00:01.000 · Speaker 2]  On monday.");
        speak(&mut core, RATE, "\n[~00:02.000 · Speaker 1]  Live.");
        let seqs: Vec<u64> = core.timeline.turns.iter().map(|t| t.seq).collect();
        core.timeline.feedback.push(FeedbackItem {
            seq: 50,
            anchor_sample: 3 * RATE,
            covered_to_sample: 3 * RATE,
            text: "Ask when.".into(),
            covered_turn: Some(seqs[1]),
            covered_chars: Some(10),
        });
        revise(&mut core, &["We check the X-ray.", "On Monday."]);
        let events = core
            .edit_turn(seqs[0], "  We check the knee X-ray. ")
            .unwrap();
        assert!(
            matches!(&events[0], Event::Turn { turn } if turn.edited && turn.original.is_none())
        );
        assert_eq!(core.timeline.turns[0].text, "We check the knee X-ray.");
        let events = core.edit_turn(seqs[1], "On Monday, early.").unwrap();
        assert_eq!(
            core.timeline.feedback[0].covered_chars,
            Some(17),
            "the covered point scales"
        );
        assert!(events.iter().any(|e| matches!(e, Event::Feedback { .. })));

        assert!(
            matches!(core.edit_turn(seqs[2], "x"), Err(ReviewRefused::Invalid(_))),
            "the turn being heard"
        );
        assert!(matches!(
            core.edit_turn(seqs[0], "   "),
            Err(ReviewRefused::Invalid(_))
        ));
        assert!(matches!(
            core.edit_turn(999, "x"),
            Err(ReviewRefused::Invalid(_))
        ));

        // An edited turn is never revised; its neighbours still are.
        let mut fresh = listening();
        speak(
            &mut fresh,
            RATE,
            "\n[~00:00.000 · Speaker 1]  Edited by hand.",
        );
        speak(&mut fresh, RATE, "\n[~00:01.000 · Speaker 2]  Teh plan.");
        speak(&mut fresh, RATE, "\n[~00:02.000 · Speaker 1]  Live.");
        let first = fresh.timeline.turns[0].seq;
        fresh.edit_turn(first, "Edited by the author.").unwrap();
        revise(&mut fresh, &["Edited by the model.", "The plan."]);
        assert_eq!(fresh.timeline.turns[0].text, "Edited by the author.");
        assert_eq!(fresh.timeline.turns[1].text, "The plan.");

        // Kept with the conversation; older files load without it.
        let saved = serde_json::to_value(fresh.saved()).unwrap();
        assert_eq!(saved["timeline"]["turns"][0]["edited"], true);
        assert!(saved["timeline"]["turns"][1].get("edited").is_none());
        let back = Core::recovered(serde_json::from_value(saved).unwrap());
        assert!(back.timeline.turns[0].edited);
        let mut done = back;
        done.act(Action::Keep).unwrap();
        assert!(matches!(
            done.edit_turn(first, "x"),
            Err(ReviewRefused::Phase(_))
        ));
    }

    #[test]
    fn ut_pap_728_finish_settles_open_corrections_as_decided() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-728
        // COUNTEREXAMPLE: Finish decides open corrections without the author,
        // Reject all leaves a correction or a first speaker in place, a
        // covered point stays at its old position, a revision lands between
        // the decision and Finish, or a refused Finish still settles (#1149).
        let open = || {
            let mut core = listening();
            speak(
                &mut core,
                RATE,
                "\n[~00:00.000 · Speaker 1]  We check the ex ray.",
            );
            speak(&mut core, RATE, "\n[~00:01.000 · Speaker 2]  On monday.");
            speak(&mut core, RATE, "\n[~00:02.000 · Speaker 1]  Live.");
            let second = core.timeline.turns[1].seq;
            core.timeline.feedback.push(FeedbackItem {
                seq: 50,
                anchor_sample: 3 * RATE,
                covered_to_sample: 3 * RATE,
                text: "Ask when.".into(),
                covered_turn: Some(second),
                covered_chars: Some(10),
            });
            revise(&mut core, &["We check the X-ray.", "On Monday morning."]);
            // A speaker correction on the second turn as well.
            core.timeline.turns[1].original_speaker = Some("Speaker 3".into());
            core
        };

        // Without a decision nothing changes: an open correction counts as accepted.
        let mut core = open();
        let before = core.timeline.turns.clone();
        let events = core.finish(Action::Finish, None).unwrap();
        assert_eq!(core.phase, Phase::Finishing);
        assert_eq!(core.timeline.turns, before);
        assert!(!events.iter().any(|e| matches!(e, Event::Turn { .. })));

        // Accept all keeps the corrected words and the corrected speaker.
        let mut core = open();
        let events = core
            .finish(Action::Finish, Some(FinishCorrections::Accept))
            .unwrap();
        assert_eq!(core.phase, Phase::Finishing, "in the same change as Finish");
        let texts: Vec<&str> = core
            .timeline
            .turns
            .iter()
            .map(|t| t.text.as_str())
            .collect();
        assert_eq!(
            texts,
            ["We check the X-ray.", "On Monday morning.", "Live."]
        );
        assert_eq!(core.timeline.turns[1].speaker_label, "Speaker 2");
        assert!(core
            .timeline
            .turns
            .iter()
            .all(|t| t.original.is_none() && t.original_speaker.is_none()));
        let turns = events
            .iter()
            .filter(|e| matches!(e, Event::Turn { .. }))
            .count();
        assert_eq!(turns, 2, "one turn event per revised turn");
        assert!(events.iter().any(|e| matches!(
            e,
            Event::State {
                phase: Phase::Finishing,
                ..
            }
        )));
        // The revision moved the point to the end of "On Monday morning." (18).
        assert_eq!(
            core.timeline.feedback[0].covered_chars,
            Some(18),
            "accepting keeps the text, so the point stays"
        );

        // Reject all puts back what was heard and the speaker first given.
        let mut core = open();
        let events = core
            .finish(Action::Finish, Some(FinishCorrections::Reject))
            .unwrap();
        let texts: Vec<&str> = core
            .timeline
            .turns
            .iter()
            .map(|t| t.text.as_str())
            .collect();
        assert_eq!(texts, ["We check the ex ray.", "On monday.", "Live."]);
        assert_eq!(core.timeline.turns[1].speaker_label, "Speaker 3");
        assert!(core
            .timeline
            .turns
            .iter()
            .all(|t| t.original.is_none() && t.original_speaker.is_none()));
        // "On Monday morning." (18) back to "On monday." (10): 18 → 10.
        assert_eq!(core.timeline.feedback[0].covered_chars, Some(10));
        assert!(events.iter().any(|e| matches!(e, Event::Feedback { .. })));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Turn { .. }))
                .count(),
            2
        );

        // A refused Finish settles nothing.
        let mut core = open();
        core.finish(Action::Finish, None).unwrap();
        core.phase = Phase::Finished;
        let before = core.timeline.turns.clone();
        assert!(core
            .finish(Action::Finish, Some(FinishCorrections::Reject))
            .is_err());
        assert_eq!(core.timeline.turns, before);
    }
}
