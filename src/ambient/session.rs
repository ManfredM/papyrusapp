//! REQ-PAP-363 / DET-PAP-357 (issue #1092): one ambient listening session —
//! its states, its timeline on the accepted-audio clock and its persistence.
//! The browser only renders what this owns.
use super::fragment::{self, Fragment};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Ready,
    Listening,
    Paused,
    Finishing,
    Finished,
    Discarded,
    Recovered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Start,
    Pause,
    Resume,
    Finish,
    Discard,
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Turn {
    pub(crate) seq: u64,
    pub(crate) segment: u32,
    pub(crate) speaker_label: String,
    pub(crate) start_sample: u64,
    pub(crate) end_sample: u64,
    pub(crate) text: String,
    /// Issue #1114: the text and speaker as first heard, once revised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) original: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) original_speaker: Option<String>,
    /// Issue #1135: the author edited the words; revision never changes them.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) edited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SegmentReason {
    Start,
    StreamEnded,
    Failure,
    /// Issue #1131: a fresh speech stream while listening went on.
    Continued,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Segment {
    pub(crate) index: u32,
    pub(crate) start_sample: u64,
    pub(crate) reason: SegmentReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FeedbackItem {
    pub(crate) seq: u64,
    pub(crate) anchor_sample: u64,
    pub(crate) covered_to_sample: u64,
    pub(crate) text: String,
    /// Issue #1109: the point it responds to — the last turn when the request
    /// started and how many characters of its trimmed text existed then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) covered_turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) covered_chars: Option<u64>,
}

/// Issue #1109: a turn and a character count within its trimmed text.
pub(crate) type CoveredPoint = Option<(u64, u64)>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FeedbackFailure {
    pub(crate) seq: u64,
    pub(crate) anchor_sample: u64,
    pub(crate) message: String,
}

/// Issue #1371 / DET-PAP-357: a stretch of kept audio that yielded no text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Gap {
    pub(crate) seq: u64,
    pub(crate) segment: u32,
    pub(crate) start_sample: u64,
    pub(crate) end_sample: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Timeline {
    pub(crate) turns: Vec<Turn>,
    pub(crate) segments: Vec<Segment>,
    pub(crate) feedback: Vec<FeedbackItem>,
    pub(crate) failures: Vec<FeedbackFailure>,
    /// Issue #1371: absent in older files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gaps: Vec<Gap>,
}

impl Timeline {
    pub(crate) fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.feedback.is_empty() && self.gaps.is_empty()
    }
}

/// What the browser and the feedback scheduler hear about.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Event {
    Turn {
        turn: Turn,
    },
    Segment {
        segment: Segment,
    },
    Feedback {
        item: FeedbackItem,
    },
    FeedbackFailed {
        failure: FeedbackFailure,
    },
    State {
        phase: Phase,
        reason: Option<String>,
        feedback: Option<&'static str>,
    },
    /// Issue #1098: recognised words not yet attributed; shown, never stored.
    Waiting {
        text: String,
    },
    /// Issue #1098: the session's speaker-labels switch.
    Diarization {
        diarization: bool,
    },
    /// Issue #1358: this conversation's Feedback and Correct-as-you-go switches.
    Switches {
        feedback_on: bool,
        revision_on: bool,
    },
    /// Issue #1100: a feedback request started (`true`) or ended (`false`).
    FeedbackRequesting {
        requesting: bool,
    },
    /// Issue #1106: the session's feedback instructions, as now in effect.
    Instructions {
        instructions: String,
    },
    /// Issue #1128: the background revision's progress.
    Revision {
        revision: RevisionState,
    },
    /// Issue #1371: a stretch that yielded no text, and its removal once
    /// recognised again.
    Gap {
        gap: Gap,
    },
    GapRemoved {
        seq: u64,
    },
}

/// Issue #1128 / DET-PAP-358: how far the background revision has come.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct RevisionState {
    pub(crate) through_seq: u64,
    pub(crate) revising: bool,
    pub(crate) correcting: bool,
    pub(crate) failed: Option<String>,
    /// Issue #1132: corrections are accepted as they arrive.
    pub(crate) auto_accept: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn labels_on() -> bool {
    true
}

/// Issue #1113 / DET-PAP-358: the running summary of every turn and feedback
/// item up to `through_seq`; later ones are sent verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Summary {
    pub(crate) text: String,
    pub(crate) through_seq: u64,
    pub(crate) through_sample: u64,
}

/// The persisted part of a session: text only, never audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub(crate) id: String,
    pub(crate) document_id: String,
    pub(crate) started_at: u64,
    pub(crate) phase: Phase,
    pub(crate) timeline: Timeline,
    /// Issue #1098: sessions saved before the switch had speaker labels.
    #[serde(default = "labels_on")]
    pub(crate) diarization: bool,
    /// Issue #1106: absent (older files and the default) means Papyrus's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) instructions: Option<String>,
    /// Issue #1113: absent in older files and before the first update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) summary: Option<Summary>,
    /// Issue #1114: turns up to this seq have been revised (0: none).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) revised_through_seq: u64,
}

#[derive(Debug)]
pub(crate) struct Core {
    pub(crate) id: String,
    pub(crate) document_id: String,
    pub(crate) started_at: u64,
    pub(crate) phase: Phase,
    pub(crate) timeline: Timeline,
    /// Session sample at which the current listening stream began.
    base: u64,
    /// Accepted samples of the current stream (paused audio is never accepted).
    stream_samples: u64,
    /// The pause clock (DET-PAP-358 / DET-PAP-366): accepted samples since
    /// the author last spoke, by the signal in `voice`.
    pub(crate) silence_samples: u64,
    /// Issue #1385: which signal tells speech for the pause clock; never
    /// persisted (`Loudness` until `Live` sets the process's choice).
    pub(crate) voice: crate::speech::voice::VoiceBy,
    /// Whether the next Start/Resume opens a new segment, and why.
    new_segment: bool,
    pending_reason: Option<SegmentReason>,
    next_seq: u64,
    pub(crate) scheduler: super::feedback::Scheduler,
    /// Issue #1098: speaker labels on (REQ-PAP-351) or timed paragraphs.
    pub(crate) diarization: bool,
    /// Issue #1098: the stream's not-yet-attributed text; never persisted.
    pub(crate) waiting: String,
    /// Issue #1106: what feedback to offer; `None` is the default guidance.
    pub(crate) instructions: Option<String>,
    /// Issue #1113: the running summary, and whether an update is running.
    pub(crate) summary: Option<Summary>,
    pub(crate) summarizing: bool,
    /// Issue #1114: turns up to this seq have been revised; one pass at a time.
    pub(crate) revised_through_seq: u64,
    pub(crate) revising: bool,
    /// Issue #1131: why listening paused by itself (`speech`, `connection`);
    /// `None` for a pause the author chose. Never persisted.
    pub(crate) pause_reason: Option<&'static str>,
    /// Issue #1128: the author chose to correct the rest before finishing;
    /// never persisted. A failed pass stops the passes until asked again.
    pub(crate) correcting: bool,
    pub(crate) correction_failed: Option<String>,
    /// Issue #1132: accept every correction as it arrives; never persisted.
    pub(crate) auto_accept: bool,
    /// Issue #1358: feedback and background correction for this conversation;
    /// never persisted.
    pub(crate) feedback_on: bool,
    pub(crate) revision_on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) phase: Phase,
}

/// Issue #1120: the author's decision on a speaker correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SpeakerDecision {
    Accept,
    Reject,
}

/// Issue #1149: the author's decision, at Finish, on every open correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FinishCorrections {
    Accept,
    Reject,
}

/// Issue #1120: why a review decision was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReviewRefused {
    Phase(Refused),
    Invalid(String),
}

impl Core {
    pub(crate) fn new(id: String, document_id: String, started_at: u64) -> Self {
        Self {
            id,
            document_id,
            started_at,
            phase: Phase::Ready,
            timeline: Timeline::default(),
            base: 0,
            stream_samples: 0,
            silence_samples: 0,
            voice: Default::default(),
            new_segment: true,
            pending_reason: None,
            next_seq: 1,
            scheduler: Default::default(),
            diarization: true,
            waiting: String::new(),
            instructions: None,
            summary: None,
            summarizing: false,
            revised_through_seq: 0,
            revising: false,
            pause_reason: None,
            correcting: false,
            correction_failed: None,
            auto_accept: false,
            feedback_on: true,
            revision_on: true,
        }
    }

    /// A saved session that was not finished comes back only to be kept or
    /// discarded; it never listens again.
    pub(crate) fn recovered(saved: Saved) -> Self {
        let next_seq = saved
            .timeline
            .turns
            .iter()
            .map(|t| t.seq)
            .chain(saved.timeline.feedback.iter().map(|f| f.seq))
            .chain(saved.timeline.failures.iter().map(|f| f.seq))
            .max()
            .unwrap_or(0)
            + 1;
        let end = saved
            .timeline
            .turns
            .iter()
            .map(|t| t.end_sample)
            .chain(saved.timeline.feedback.iter().map(|f| f.anchor_sample))
            .max()
            .unwrap_or(0);
        Self {
            id: saved.id,
            document_id: saved.document_id,
            started_at: saved.started_at,
            phase: Phase::Recovered,
            timeline: saved.timeline,
            base: end,
            stream_samples: 0,
            silence_samples: 0,
            voice: Default::default(),
            new_segment: true,
            pending_reason: None,
            next_seq,
            scheduler: Default::default(),
            diarization: saved.diarization,
            waiting: String::new(),
            instructions: saved.instructions,
            summary: saved.summary,
            summarizing: false,
            revised_through_seq: saved.revised_through_seq,
            revising: false,
            pause_reason: None,
            correcting: false,
            correction_failed: None,
            auto_accept: false,
            feedback_on: true,
            revision_on: true,
        }
    }

    pub(crate) fn saved(&self) -> Saved {
        Saved {
            id: self.id.clone(),
            document_id: self.document_id.clone(),
            started_at: self.started_at,
            phase: self.phase,
            timeline: self.timeline.clone(),
            diarization: self.diarization,
            instructions: self.instructions.clone(),
            summary: self.summary.clone(),
            revised_through_seq: self.revised_through_seq,
        }
    }

    /// Issue #1106 / DET-PAP-358: the instructions change before Start, while
    /// listening and while paused; a request already running keeps its text.
    pub(crate) fn set_instructions(
        &mut self,
        instructions: Option<String>,
    ) -> Result<Vec<Event>, Refused> {
        if !matches!(self.phase, Phase::Ready | Phase::Listening | Phase::Paused) {
            return Err(Refused { phase: self.phase });
        }
        if self.instructions == instructions {
            return Ok(Vec::new());
        }
        self.instructions = instructions;
        Ok(vec![Event::Instructions {
            instructions: self.instructions().to_owned(),
        }])
    }

    /// Issue #1120 / DET-PAP-358: an author's decision on a revised turn —
    /// a new text (a correction rejected), a new original (one accepted) or
    /// the speaker correction accepted or rejected. Refused outside review
    /// phases; `Err(Some(message))` for an invalid change.
    pub(crate) fn review_revision(
        &mut self,
        seq: u64,
        text: Option<String>,
        original: Option<String>,
        speaker: Option<SpeakerDecision>,
    ) -> Result<Vec<Event>, ReviewRefused> {
        if !matches!(
            self.phase,
            Phase::Ready | Phase::Listening | Phase::Paused | Phase::Recovered
        ) {
            return Err(ReviewRefused::Phase(Refused { phase: self.phase }));
        }
        let Some(turn) = self.timeline.turns.iter_mut().find(|t| t.seq == seq) else {
            return Err(ReviewRefused::Invalid("No such turn".into()));
        };
        if turn.original.is_none() && turn.original_speaker.is_none() {
            return Err(ReviewRefused::Invalid(
                "This turn has no revision to review".into(),
            ));
        }
        let text = text.map(|t| t.trim().to_owned());
        let original = original.map(|t| t.trim().to_owned());
        if text.as_deref() == Some("") || original.as_deref() == Some("") {
            return Err(ReviewRefused::Invalid(
                "A turn's text cannot be empty".into(),
            ));
        }
        let old_len = turn.text.trim().chars().count().max(1) as u64;
        if let Some(text) = text {
            turn.text = text;
        }
        if let Some(original) = original {
            if turn.original.is_some() {
                turn.original = Some(original);
            }
        }
        if turn.original.as_deref() == Some(turn.text.trim()) {
            turn.original = None;
        }
        match speaker {
            Some(SpeakerDecision::Accept) => turn.original_speaker = None,
            Some(SpeakerDecision::Reject) => {
                if let Some(first) = turn.original_speaker.take() {
                    turn.speaker_label = first;
                }
            }
            None => {}
        }
        let new_len = turn.text.trim().chars().count() as u64;
        let mut events = vec![Event::Turn { turn: turn.clone() }];
        events.extend(self.scale_covered(seq, old_len, new_len));
        Ok(events)
    }

    /// Issue #1109: a covered point inside a turn whose text changed keeps
    /// its relative place.
    fn scale_covered(&mut self, seq: u64, old_len: u64, new_len: u64) -> Vec<Event> {
        let mut events = Vec::new();
        for item in self
            .timeline
            .feedback
            .iter_mut()
            .filter(|f| f.covered_turn == Some(seq))
        {
            if let Some(chars) = item.covered_chars {
                let scaled = (chars * new_len).div_ceil(old_len).min(new_len);
                if scaled != chars {
                    item.covered_chars = Some(scaled);
                    events.push(Event::Feedback { item: item.clone() });
                }
            }
        }
        events
    }

    /// Issue #1149 / DET-PAP-358: Finish or Keep, then the author's decision
    /// on open corrections, in one change; a refused action settles nothing.
    pub(crate) fn finish(
        &mut self,
        action: Action,
        corrections: Option<FinishCorrections>,
    ) -> Result<Vec<Event>, Refused> {
        let mut events = self.act(action)?;
        if let Some(decision) = corrections {
            events.extend(self.settle_open(decision));
        }
        Ok(events)
    }

    /// Issue #1149 / DET-PAP-358: settle every open correction as the author
    /// decided at Finish. Accepting keeps the corrected words; rejecting puts
    /// back what was heard and the speaker first given.
    pub(crate) fn settle_open(&mut self, decision: FinishCorrections) -> Vec<Event> {
        let mut events = Vec::new();
        let mut changed = Vec::new();
        for turn in self
            .timeline
            .turns
            .iter_mut()
            .filter(|t| t.original.is_some() || t.original_speaker.is_some())
        {
            let old_len = turn.text.trim().chars().count().max(1) as u64;
            let original = turn.original.take();
            let speaker = turn.original_speaker.take();
            if decision == FinishCorrections::Reject {
                if let Some(original) = original {
                    turn.text = original;
                }
                if let Some(speaker) = speaker {
                    turn.speaker_label = speaker;
                }
            }
            changed.push((turn.seq, old_len, turn.text.trim().chars().count() as u64));
            events.push(Event::Turn { turn: turn.clone() });
        }
        for (seq, old_len, new_len) in changed {
            events.extend(self.scale_covered(seq, old_len, new_len));
        }
        events
    }

    /// The text feedback requests follow.
    pub(crate) fn instructions(&self) -> &str {
        super::settings::effective(self.instructions.as_deref())
    }

    /// Issue #1098 / DET-PAP-357: the switch changes before Start; issue
    /// #1358: also while listening or paused, from the next stream on.
    pub(crate) fn set_diarization(&mut self, on: bool) -> Result<Vec<Event>, Refused> {
        if !matches!(self.phase, Phase::Ready | Phase::Listening | Phase::Paused) {
            return Err(Refused { phase: self.phase });
        }
        if self.diarization == on {
            return Ok(Vec::new());
        }
        self.diarization = on;
        Ok(vec![Event::Diarization { diarization: on }])
    }

    /// Issue #1358 / DET-PAP-357: Feedback and Correct as you go, each
    /// unchanged when `None`; before Start, while listening or paused.
    pub(crate) fn set_switches(
        &mut self,
        feedback: Option<bool>,
        revision: Option<bool>,
    ) -> Result<Vec<Event>, Refused> {
        if !matches!(self.phase, Phase::Ready | Phase::Listening | Phase::Paused) {
            return Err(Refused { phase: self.phase });
        }
        let (feedback, revision) = (
            feedback.unwrap_or(self.feedback_on),
            revision.unwrap_or(self.revision_on),
        );
        if (feedback, revision) == (self.feedback_on, self.revision_on) {
            return Ok(Vec::new());
        }
        (self.feedback_on, self.revision_on) = (feedback, revision);
        Ok(vec![Event::Switches {
            feedback_on: feedback,
            revision_on: revision,
        }])
    }

    /// Issue #1098: replace the waiting text; an event only when it changed.
    pub(crate) fn set_waiting(&mut self, text: String) -> Vec<Event> {
        if self.waiting == text || (self.phase != Phase::Listening && !text.is_empty()) {
            return Vec::new();
        }
        self.waiting = text.clone();
        vec![Event::Waiting { text }]
    }

    fn clear_waiting(&mut self, events: &mut Vec<Event>) {
        events.extend(self.set_waiting(String::new()));
    }

    pub(crate) fn session_sample(&self) -> u64 {
        self.base + self.stream_samples
    }

    fn seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// DET-PAP-357 state machine; anything else is refused with the current phase.
    pub(crate) fn act(&mut self, action: Action) -> Result<Vec<Event>, Refused> {
        use Action::*;
        use Phase::*;
        let next = match (self.phase, action) {
            (Ready, Start) | (Paused, Resume) => Listening,
            (Listening, Pause) => Paused,
            (Ready | Listening | Paused, Finish) | (Recovered, Keep) => Finishing,
            (Ready | Listening | Paused | Recovered, Discard) => Discarded,
            (phase, _) => return Err(Refused { phase }),
        };
        let mut events = Vec::new();
        if next == Listening && self.new_segment {
            self.base = self.session_sample();
            self.stream_samples = 0;
            self.new_segment = false;
            let reason = match self.timeline.segments.last() {
                None => SegmentReason::Start,
                Some(_) => self
                    .pending_reason
                    .take()
                    .unwrap_or(SegmentReason::StreamEnded),
            };
            let segment = Segment {
                index: self.timeline.segments.len() as u32,
                start_sample: self.base,
                reason,
            };
            self.timeline.segments.push(segment.clone());
            events.push(Event::Segment { segment });
        }
        if matches!(action, Pause | Finish | Discard) {
            self.clear_waiting(&mut events);
            self.scheduler.pending = false;
        }
        // Issue #1382: Pause keeps a request on its way, so its answer lands
        // while paused; Finish and Discard cancel it and drop the answer.
        if matches!(action, Finish | Discard) {
            if self.scheduler.in_flight {
                events.push(Event::FeedbackRequesting { requesting: false });
            }
            self.scheduler.generation += 1;
            self.scheduler.in_flight = false;
        }
        // Issue #1128: listening again ends correcting before finishing.
        if action == Resume && self.correcting {
            self.correcting = false;
            self.correction_failed = None;
            events.push(self.revision_event());
        }
        self.phase = next;
        self.pause_reason = None;
        events.push(Event::State {
            phase: next,
            reason: None,
            feedback: None,
        });
        Ok(events)
    }

    /// Issue #1131 / DET-PAP-357: a fresh speech stream while listening goes
    /// on; its fragments are timed from its start, in a new segment.
    /// Issue #1371 / DET-PAP-357: the new stream starts at `from` (the end of
    /// the audio of the last words written down), never before the previous
    /// segment's start nor after the clock. Returns where it starts; the
    /// clock does not move.
    pub(crate) fn continue_stream_from(&mut self, from: u64) -> (Vec<Event>, u64) {
        if !matches!(self.phase, Phase::Listening | Phase::Paused) {
            return (Vec::new(), self.session_sample());
        }
        let mut events = Vec::new();
        self.clear_waiting(&mut events);
        let now = self.session_sample();
        let start = from
            .max(self.timeline.segments.last().map_or(0, |s| s.start_sample))
            .min(now);
        self.base = start;
        self.stream_samples = now - start;
        let segment = Segment {
            index: self.timeline.segments.len() as u32,
            start_sample: self.base,
            reason: SegmentReason::Continued,
        };
        self.timeline.segments.push(segment.clone());
        events.push(Event::Segment { segment });
        (events, start)
    }

    /// Issue #1371 / DET-PAP-357: the stretch `start..end` of kept audio
    /// yielded no text.
    pub(crate) fn add_gap(&mut self, start: u64, end: u64) -> Vec<Event> {
        let end = end.min(self.session_sample());
        if start >= end {
            return Vec::new();
        }
        let segment = self
            .timeline
            .segments
            .iter()
            .rev()
            .find(|s| s.start_sample <= start)
            .map_or(0, |s| s.index);
        let gap = Gap {
            seq: self.seq(),
            segment,
            start_sample: start,
            end_sample: end,
        };
        self.timeline.gaps.push(gap.clone());
        vec![Event::Gap { gap }]
    }

    /// Issue #1371 / DET-PAP-357: a gap recognised again. Each fragment
    /// carries the gap-relative sample its text was recognised by; the turns
    /// are timed from the gap's start and placed in time order. Text removes
    /// the gap; none leaves it. Returns whether any words were recognised.
    pub(crate) fn recognised_gap(
        &mut self,
        seq: u64,
        fragments: &[(String, u64)],
    ) -> (Vec<Event>, bool) {
        let Some(index) = self.timeline.gaps.iter().position(|g| g.seq == seq) else {
            return (Vec::new(), false);
        };
        let gap = self.timeline.gaps[index].clone();
        let lexical = fragments
            .iter()
            .any(|(raw, _)| fragment::lexical(&fragment::parse(raw).text));
        if !lexical {
            // Issue #1381: a stretch recognised again without an error and
            // without words was a stretch without words; silence is not an
            // error, so its mark goes.
            self.timeline.gaps.remove(index);
            return (vec![Event::GapRemoved { seq }], false);
        }
        let mut turns: Vec<Turn> = Vec::new();
        for (raw, at) in fragments {
            let Fragment { run, text } = fragment::parse(raw);
            if text.is_empty() {
                continue;
            }
            let now = (gap.start_sample + at).min(gap.end_sample);
            match (run, turns.last_mut()) {
                (None, Some(turn)) => {
                    turn.text.push_str(&text);
                    turn.end_sample = turn.end_sample.max(now);
                }
                (run, _) => {
                    let (label, start) = match run {
                        Some(run) => (
                            run.label,
                            run.start_sample
                                .map(|s| gap.start_sample + s)
                                .unwrap_or(now)
                                .min(now),
                        ),
                        None => ("Speaker uncertain".to_owned(), now),
                    };
                    turns.push(Turn {
                        seq: self.seq(),
                        segment: gap.segment,
                        speaker_label: label,
                        start_sample: start,
                        end_sample: now.max(start),
                        text: text.trim_start().to_owned(),
                        original: None,
                        original_speaker: None,
                        edited: false,
                    });
                }
            }
        }
        self.timeline.gaps.remove(index);
        let mut events = vec![Event::GapRemoved { seq }];
        for turn in turns {
            let at = self
                .timeline
                .turns
                .iter()
                .position(|t| t.start_sample > turn.start_sample)
                .unwrap_or(self.timeline.turns.len());
            self.timeline.turns.insert(at, turn.clone());
            events.push(Event::Turn { turn });
        }
        (events, true)
    }

    /// Issue #1128 / DET-PAP-358: the background revision's progress.
    pub(crate) fn revision_state(&self) -> RevisionState {
        RevisionState {
            through_seq: self.revised_through_seq,
            revising: self.revising,
            correcting: self.correcting,
            failed: self.correction_failed.clone(),
            auto_accept: self.auto_accept,
        }
    }

    pub(crate) fn revision_event(&self) -> Event {
        Event::Revision {
            revision: self.revision_state(),
        }
    }

    /// Issue #1132 / DET-PAP-358: auto-accept on settles every open
    /// correction at once; while on, revisions are accepted as they arrive.
    pub(crate) fn set_auto_accept(&mut self, on: bool) -> Result<Vec<Event>, Refused> {
        if !matches!(
            self.phase,
            Phase::Ready | Phase::Listening | Phase::Paused | Phase::Recovered
        ) {
            return Err(Refused { phase: self.phase });
        }
        let mut events = Vec::new();
        if on {
            for turn in self
                .timeline
                .turns
                .iter_mut()
                .filter(|t| t.original.is_some() || t.original_speaker.is_some())
            {
                turn.original = None;
                turn.original_speaker = None;
                events.push(Event::Turn { turn: turn.clone() });
            }
        }
        self.auto_accept = on;
        events.push(self.revision_event());
        Ok(events)
    }

    /// Issue #1135 / DET-PAP-358: the author's own words for a turn; final,
    /// so open word corrections are settled and revision leaves it alone.
    pub(crate) fn edit_turn(&mut self, seq: u64, text: &str) -> Result<Vec<Event>, ReviewRefused> {
        if !matches!(
            self.phase,
            Phase::Ready | Phase::Listening | Phase::Paused | Phase::Recovered
        ) {
            return Err(ReviewRefused::Phase(Refused { phase: self.phase }));
        }
        let text = text.trim();
        if text.is_empty() {
            return Err(ReviewRefused::Invalid(
                "A turn's text cannot be empty".into(),
            ));
        }
        let last = self.timeline.turns.last().map(|t| t.seq);
        if self.phase == Phase::Listening && last == Some(seq) {
            return Err(ReviewRefused::Invalid(
                "The turn being heard cannot be edited yet".into(),
            ));
        }
        let Some(turn) = self.timeline.turns.iter_mut().find(|t| t.seq == seq) else {
            return Err(ReviewRefused::Invalid("No such turn".into()));
        };
        let old_len = turn.text.trim().chars().count().max(1) as u64;
        turn.text = text.to_owned();
        turn.original = None;
        turn.edited = true;
        let new_len = text.chars().count() as u64;
        let mut events = vec![Event::Turn { turn: turn.clone() }];
        events.extend(self.scale_covered(seq, old_len, new_len));
        Ok(events)
    }

    /// Issue #1128 / DET-PAP-358: correct the rest before finishing. A
    /// listening session pauses; a previous failure is cleared.
    pub(crate) fn correct(&mut self) -> Result<Vec<Event>, Refused> {
        let mut events = match self.phase {
            Phase::Listening => self.act(Action::Pause)?,
            Phase::Paused => Vec::new(),
            phase => return Err(Refused { phase }),
        };
        self.correcting = true;
        self.correction_failed = None;
        events.push(self.revision_event());
        Ok(events)
    }

    /// Accepted audio advances the clock only while listening.
    #[cfg(test)]
    pub(crate) fn accept_audio(&mut self, samples: u64) -> bool {
        self.accept_heard(samples, false)
    }

    /// Issue #1385 / DET-PAP-366: accepted audio, and whether the
    /// speech-detection model heard speech in it. With the model deciding,
    /// speech restarts the pause clock; with the loudness rule only new
    /// text does (DET-PAP-358).
    pub(crate) fn accept_heard(&mut self, samples: u64, speech: bool) -> bool {
        if self.phase != Phase::Listening {
            return false;
        }
        self.stream_samples += samples;
        if speech && self.voice == crate::speech::voice::VoiceBy::Model {
            self.silence_samples = 0;
        } else {
            self.silence_samples += samples;
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn accept_fragment(&mut self, raw: &str) -> Vec<Event> {
        if self.phase != Phase::Listening {
            return Vec::new();
        }
        self.fragment_at(raw, self.session_sample())
    }

    /// Issue #1371 / DET-PAP-357: a fragment recognised from the audio up to
    /// session sample `at`: recognition may run behind the clock and finish
    /// what was heard before a pause.
    pub(crate) fn accept_fragment_at(&mut self, raw: &str, at: u64) -> Vec<Event> {
        if !matches!(self.phase, Phase::Listening | Phase::Paused) {
            return Vec::new();
        }
        self.fragment_at(raw, at.min(self.session_sample()))
    }

    fn fragment_at(&mut self, raw: &str, now: u64) -> Vec<Event> {
        if raw.is_empty() {
            return Vec::new();
        }
        let Fragment { run, text } = fragment::parse(raw);
        let segment = self.timeline.segments.len().saturating_sub(1) as u32;
        if fragment::lexical(&text) {
            // Issue #1385: with the model deciding, words recognised up to
            // `now` mean the author spoke until then at the latest, however
            // late recognition delivers them.
            self.silence_samples = match self.voice {
                crate::speech::voice::VoiceBy::Model => self
                    .silence_samples
                    .min(self.session_sample().saturating_sub(now)),
                crate::speech::voice::VoiceBy::Loudness => 0,
            };
            self.scheduler.new_text = true;
        }
        let extend = run.is_none()
            && self
                .timeline
                .turns
                .last()
                .is_some_and(|turn| turn.segment == segment);
        if extend {
            let turn = self.timeline.turns.last_mut().unwrap();
            turn.text.push_str(&text);
            turn.end_sample = turn.end_sample.max(now);
            return vec![Event::Turn { turn: turn.clone() }];
        }
        let (label, start) = match run {
            Some(run) => (
                run.label,
                run.start_sample
                    .map(|s| self.base + s)
                    .unwrap_or(now)
                    .min(now),
            ),
            None => ("Speaker uncertain".to_owned(), now),
        };
        let turn = Turn {
            seq: self.seq(),
            segment,
            speaker_label: label,
            start_sample: start,
            end_sample: now.max(start),
            text: text.trim_start().to_owned(),
            original: None,
            original_speaker: None,
            edited: false,
        };
        self.timeline.turns.push(turn.clone());
        vec![Event::Turn { turn }]
    }

    /// The listening stream ended (failure or its own bound): keep everything,
    /// pause, and let the next Resume open a new segment.
    /// Issue #1131: the pause names its cause — `speech` after a failure,
    /// `connection` for a stream closed without Stop; the fact is only logged.
    pub(crate) fn stream_ended(
        &mut self,
        reason: SegmentReason,
        message: Option<String>,
        stopped: bool,
    ) -> Vec<Event> {
        self.new_segment = true;
        self.pending_reason = Some(reason);
        let mut events = Vec::new();
        self.clear_waiting(&mut events);
        if self.phase != Phase::Listening {
            return events;
        }
        self.phase = Phase::Paused;
        self.pause_reason = match (message, stopped) {
            (Some(_), _) => Some("speech"),
            (None, false) => Some("connection"),
            (None, true) => None,
        };
        events.push(Event::State {
            phase: Phase::Paused,
            reason: self.pause_reason.map(str::to_owned),
            feedback: None,
        });
        events
    }

    /// Finishing ends in `Finished`; a failed insertion keeps the session to
    /// be kept again (`Recovered`) or resumed (`Paused`).
    pub(crate) fn settle_finish(&mut self, inserted: bool, back: Phase) -> Vec<Event> {
        if self.phase != Phase::Finishing {
            return Vec::new();
        }
        self.phase = if inserted { Phase::Finished } else { back };
        if !inserted && back == Phase::Paused {
            self.new_segment = true;
        }
        vec![Event::State {
            phase: self.phase,
            reason: None,
            feedback: None,
        }]
    }

    pub(crate) fn add_feedback(
        &mut self,
        covered_to_sample: u64,
        point: CoveredPoint,
        text: String,
    ) -> Event {
        let item = FeedbackItem {
            seq: self.seq(),
            anchor_sample: self.session_sample(),
            covered_to_sample,
            text,
            covered_turn: point.map(|(turn, _)| turn),
            covered_chars: point.map(|(_, chars)| chars),
        };
        self.timeline.feedback.push(item.clone());
        Event::Feedback { item }
    }

    pub(crate) fn add_failure(&mut self, message: String) -> Event {
        let failure = FeedbackFailure {
            seq: self.seq(),
            anchor_sample: self.session_sample(),
            message,
        };
        self.timeline.failures.push(failure.clone());
        Event::FeedbackFailed { failure }
    }
}

/// `ambient-sessions/<document id>.json` in the identity's own folder, never
/// inside a document's folder, which is copied when a document is shared.
pub(crate) fn path(profile_dir: &Path, document_id: &str) -> Result<PathBuf, String> {
    if document_id.is_empty()
        || document_id.len() > 128
        || !document_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid document id".into());
    }
    Ok(profile_dir
        .join("ambient-sessions")
        .join(format!("{document_id}.json")))
}

pub(crate) fn persist(path: &Path, saved: &Saved) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        crate::library_fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec(saved).map_err(|e| e.to_string())?;
    crate::identities::atomic_write_owner_only(path, &bytes).map_err(|e| e.to_string())
}

/// Issue #1407: the session file is protected library state, so removing it
/// goes through the journal like every save before it.
pub(crate) fn remove(path: &Path) -> Result<(), String> {
    match crate::library_fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// An unfinished session with content comes back as `Recovered`; one without
/// content is deleted.
pub(crate) fn load(path: &Path) -> Result<Option<Core>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let saved: Saved = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Unfinished conversation is unreadable: {e}"))?;
    if saved.timeline.is_empty() || matches!(saved.phase, Phase::Finished | Phase::Discarded) {
        remove(path)?;
        // Issue #1371: the audio goes with the session.
        remove(&super::audio::path_for(path))?;
        return Ok(None);
    }
    Ok(Some(Core::recovered(saved)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;

    fn core() -> Core {
        Core::new("s1".into(), "doc-1".into(), 1_700_000_000)
    }

    #[test]
    fn ut_pap_709_every_state_answers_every_action() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: Pause from Ready silently succeeds, a finished session
        // can listen again, or a recovered one resumes capture.
        let actions = [Start, Pause, Resume, Finish, Discard, Keep];
        let expected: [(Phase, [Option<Phase>; 6]); 7] = [
            (
                Phase::Ready,
                [
                    Some(Phase::Listening),
                    None,
                    None,
                    Some(Phase::Finishing),
                    Some(Phase::Discarded),
                    None,
                ],
            ),
            (
                Phase::Listening,
                [
                    None,
                    Some(Phase::Paused),
                    None,
                    Some(Phase::Finishing),
                    Some(Phase::Discarded),
                    None,
                ],
            ),
            (
                Phase::Paused,
                [
                    None,
                    None,
                    Some(Phase::Listening),
                    Some(Phase::Finishing),
                    Some(Phase::Discarded),
                    None,
                ],
            ),
            (Phase::Finishing, [None; 6]),
            (Phase::Finished, [None; 6]),
            (Phase::Discarded, [None; 6]),
            (
                Phase::Recovered,
                [
                    None,
                    None,
                    None,
                    None,
                    Some(Phase::Discarded),
                    Some(Phase::Finishing),
                ],
            ),
        ];
        for (from, outcomes) in expected {
            for (action, outcome) in actions.iter().zip(outcomes) {
                let mut session = core();
                session.phase = from;
                match (session.act(*action), outcome) {
                    (Ok(events), Some(to)) => {
                        assert_eq!(session.phase, to, "{from:?} {action:?}");
                        assert!(events.contains(&Event::State {
                            phase: to,
                            reason: None,
                            feedback: None
                        }));
                    }
                    (Err(refused), None) => {
                        assert_eq!(refused, Refused { phase: from }, "{from:?} {action:?}");
                        assert_eq!(session.phase, from);
                    }
                    (result, outcome) => {
                        panic!("{from:?} {action:?}: {result:?} expected {outcome:?}")
                    }
                }
            }
        }
    }

    #[test]
    fn ut_pap_852_pause_counts_from_speech() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-852
        // COUNTEREXAMPLE: feedback asks while the author is still speaking,
        // or late text postpones it as if the author had just spoken
        // (issue #1385).
        use crate::speech::voice::VoiceBy;
        const SECOND: u64 = 16_000;
        let mut s = core();
        s.voice = VoiceBy::Model;
        s.act(Start).unwrap();
        s.accept_fragment("\n[~00:00.000 · Speaker 1]  Hello");
        // Speaking without new text: the pause clock stays at zero.
        for _ in 0..10 {
            assert!(s.accept_heard(SECOND, true));
            assert_eq!(s.silence_samples, 0);
        }
        // The author stops: the clock runs.
        for _ in 0..3 {
            s.accept_heard(SECOND, false);
        }
        assert_eq!(s.silence_samples, 3 * SECOND);
        // Words recognised late, up to two seconds ago, count from there.
        let at = s.session_sample() - 2 * SECOND;
        s.accept_fragment_at(" again", at);
        assert_eq!(s.silence_samples, 2 * SECOND);
        // Words up to a point before the last speech change nothing.
        s.accept_fragment_at(" and", at - 5 * SECOND);
        assert_eq!(s.silence_samples, 2 * SECOND);
        // With the loudness rule only new text restarts the clock, as before.
        let mut old = core();
        old.voice = VoiceBy::Loudness;
        old.act(Start).unwrap();
        for _ in 0..4 {
            old.accept_heard(SECOND, true);
        }
        assert_eq!(old.silence_samples, 4 * SECOND);
        let at = old.session_sample() - 2 * SECOND;
        old.accept_fragment_at("\n[~00:00.000 · Speaker 1]  Hello", at);
        assert_eq!(old.silence_samples, 0);
        // Paused audio is not accepted and does not move the clock.
        s.act(Pause).unwrap();
        assert!(!s.accept_heard(SECOND, false));
        assert_eq!(s.silence_samples, 2 * SECOND);
    }

    #[test]
    fn ut_pap_709_timeline_turns_segments_and_clock() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: speech during a pause appears in the transcript, the
        // paused interval adds time, or a new segment continues the old turn.
        let mut s = core();
        assert!(!s.accept_audio(16_000), "Ready accepts no audio");
        let events = s.act(Start).unwrap();
        assert_eq!(
            events[0],
            Event::Segment {
                segment: Segment {
                    index: 0,
                    start_sample: 0,
                    reason: SegmentReason::Start
                }
            }
        );
        assert!(s.accept_audio(32_000));
        s.accept_fragment("\n[~00:01.000 · Speaker 1]  Hello");
        s.accept_fragment(" there");
        assert_eq!(s.silence_samples, 0);
        assert!(s.accept_audio(16_000));
        assert_eq!(s.silence_samples, 16_000);
        s.accept_fragment(".");
        assert_eq!(s.silence_samples, 16_000, "punctuation is not speech");
        s.accept_fragment("\n[~00:02.500 · Speaker 2]  Yes");
        let turns = &s.timeline.turns;
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0],
            Turn {
                seq: 1,
                segment: 0,
                speaker_label: "Speaker 1".into(),
                start_sample: 16_000,
                end_sample: 48_000,
                text: "Hello there.".into(),
                original: None,
                original_speaker: None,
                edited: false,
            }
        );
        assert_eq!(turns[1].speaker_label, "Speaker 2");
        assert_eq!(turns[1].start_sample, 40_000);
        assert_eq!(turns[1].text, "Yes");

        s.act(Pause).unwrap();
        assert!(!s.accept_audio(160_000), "paused audio is never accepted");
        assert!(s
            .accept_fragment("\n[~00:03.000 · Speaker 1] secret")
            .is_empty());
        assert_eq!(s.session_sample(), 48_000, "paused time adds no samples");
        s.act(Resume).unwrap();
        assert_eq!(
            s.timeline.segments.len(),
            1,
            "a pause keeps the stream and its speakers"
        );
        s.accept_audio(8_000);
        s.accept_fragment(" again");
        assert_eq!(s.timeline.turns[1].text, "Yes again");

        let paused = s.stream_ended(SegmentReason::Failure, Some("speech stopped".into()), false);
        assert_eq!(
            paused,
            vec![Event::State {
                phase: Phase::Paused,
                reason: Some("speech".into()),
                feedback: None
            }]
        );
        let events = s.act(Resume).unwrap();
        assert_eq!(
            events[0],
            Event::Segment {
                segment: Segment {
                    index: 1,
                    start_sample: 56_000,
                    reason: SegmentReason::Failure
                }
            }
        );
        s.accept_audio(16_000);
        s.accept_fragment(" continuation");
        let last = s.timeline.turns.last().unwrap();
        assert_eq!(
            (last.segment, last.speaker_label.as_str(), last.start_sample),
            (1, "Speaker uncertain", 72_000),
            "a new segment never extends the old turn"
        );
        s.accept_fragment("\n[~00:00.500 · Speaker 1] fresh");
        assert_eq!(
            s.timeline.turns.last().unwrap().start_sample,
            56_000 + 8_000,
            "stream time is relative to the segment"
        );
        s.accept_fragment("\n[time uncertain · Speaker uncertain] late");
        assert_eq!(
            s.timeline.turns.last().unwrap().start_sample,
            s.session_sample()
        );
    }

    #[test]
    fn ut_pap_709_persistence_is_text_only_and_recovers_without_capture() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: audio reaches disk, an empty session reappears, or a
        // recovered session can start listening.
        let dir = tempfile::tempdir().unwrap();
        assert!(path(dir.path(), "../x").is_err());
        assert!(path(dir.path(), "").is_err());
        let file = path(dir.path(), "doc-1").unwrap();
        assert_eq!(file, dir.path().join("ambient-sessions").join("doc-1.json"));

        let mut empty = core();
        empty.act(Start).unwrap();
        persist(&file, &empty.saved()).unwrap();
        assert!(load(&file).unwrap().is_none());
        assert!(!file.exists(), "an empty session is deleted");

        let mut s = core();
        s.act(Start).unwrap();
        s.accept_audio(32_000);
        s.accept_fragment("\n[~00:01.000 · Speaker 1]  Hello");
        let feedback = s.add_feedback(32_000, None, "Ask about budgets?".into());
        assert!(matches!(feedback, Event::Feedback { .. }));
        persist(&file, &s.saved()).unwrap();
        let raw = std::fs::read_to_string(&file).unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        // Sorted: serde_json's key order depends on feature unification.
        let mut keys = value
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        keys.sort();
        assert_eq!(
            keys,
            [
                "diarization",
                "document_id",
                "id",
                "phase",
                "started_at",
                "timeline"
            ]
        );
        let mut back = load(&file).unwrap().unwrap();
        assert_eq!(back.phase, Phase::Recovered);
        assert_eq!(back.timeline, s.timeline);
        assert!(back.act(Start).is_err() && back.act(Resume).is_err());
        assert_eq!(
            back.add_failure("x".into()),
            Event::FeedbackFailed {
                failure: FeedbackFailure {
                    seq: 3,
                    anchor_sample: 32_000,
                    message: "x".into()
                }
            }
        );
        back.act(Keep).unwrap();
        assert_eq!(
            back.settle_finish(false, Phase::Recovered),
            vec![Event::State {
                phase: Phase::Recovered,
                reason: None,
                feedback: None
            }]
        );
        back.act(Keep).unwrap();
        back.settle_finish(true, Phase::Recovered);
        assert_eq!(back.phase, Phase::Finished);
        remove(&file).unwrap();
        remove(&file).unwrap();
    }

    #[test]
    fn ut_pap_709_speaker_labels_switch_and_waiting_text() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: an old saved session loses its labels, a paragraph gets a speaker, or
        // waiting words are saved or outlive Pause.
        let mut s = core();
        assert_eq!(
            s.set_diarization(false),
            Ok(vec![Event::Diarization { diarization: false }])
        );
        assert_eq!(s.set_diarization(false), Ok(vec![]));
        s.act(Action::Start).unwrap();
        assert!(!s.diarization);

        s.accept_audio(32_000);
        s.accept_fragment("\n[~00:00.500]  Hello there");
        s.accept_fragment(" still one.");
        s.accept_fragment("\n[~00:01.200]  New paragraph");
        let turns = &s.timeline.turns;
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns
                .iter()
                .map(|t| (t.speaker_label.as_str(), t.start_sample, t.text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("", 8_000, "Hello there still one."),
                ("", 19_200, "New paragraph")
            ]
        );

        assert_eq!(
            s.set_waiting(" so we".into()),
            vec![Event::Waiting {
                text: " so we".into()
            }]
        );
        assert_eq!(
            s.set_waiting(" so we".into()),
            vec![],
            "unchanged: no event"
        );
        let saved = serde_json::to_value(s.saved()).unwrap();
        assert!(
            !saved.to_string().contains("so we"),
            "waiting text is never saved"
        );
        assert_eq!(saved["diarization"], false);
        let events = s.act(Action::Pause).unwrap();
        assert!(events.contains(&Event::Waiting {
            text: String::new()
        }));
        assert_eq!(
            s.set_waiting(" late".into()),
            vec![],
            "nothing waits while paused"
        );

        let mut old = serde_json::to_value(s.saved()).unwrap();
        old.as_object_mut().unwrap().remove("diarization");
        let saved: Saved = serde_json::from_value(old).unwrap();
        assert!(
            saved.diarization,
            "sessions saved before the switch keep labels"
        );
        assert!(Core::recovered(saved).diarization);
    }

    #[test]
    fn ut_pap_829_speaker_labels_change_while_listening() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-829
        // COUNTEREXAMPLE: the switch is refused once listening starts, so
        // speaker labels cannot be switched off on a busy Mac.
        let mut s = core();
        let off = Ok(vec![Event::Diarization { diarization: false }]);
        let on = Ok(vec![Event::Diarization { diarization: true }]);
        assert_eq!(s.set_diarization(false), off.clone(), "ready");
        s.act(Action::Start).unwrap();
        assert_eq!(s.set_diarization(true), on.clone(), "listening");
        assert_eq!(s.set_diarization(true), Ok(vec![]), "unchanged: no event");
        s.act(Action::Pause).unwrap();
        assert_eq!(s.set_diarization(false), off, "paused");
        s.act(Action::Finish).unwrap();
        let finishing = Err(Refused {
            phase: Phase::Finishing,
        });
        assert_eq!(s.set_diarization(true), finishing);
        s.settle_finish(true, Phase::Paused);
        assert_eq!(
            s.set_diarization(true),
            Err(Refused {
                phase: Phase::Finished
            })
        );
        let mut gone = core();
        gone.act(Action::Discard).unwrap();
        assert_eq!(
            gone.set_diarization(false),
            Err(Refused {
                phase: Phase::Discarded
            })
        );
        assert!(
            !s.diarization && gone.diarization,
            "a refusal changes nothing"
        );
    }

    #[test]
    fn ut_pap_710_session_instructions_change_persist_and_recover() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-710
        // COUNTEREXAMPLE: the instructions change after Finish or in a recovered
        // conversation, are lost on recovery, or an old file fails to load.
        let custom = Some("Ask about costs.".to_owned());
        let mut s = core();
        assert_eq!(
            s.instructions(),
            crate::ambient::settings::DEFAULT_INSTRUCTIONS
        );
        assert_eq!(
            s.set_instructions(custom.clone()),
            Ok(vec![Event::Instructions {
                instructions: "Ask about costs.".into()
            }])
        );
        assert_eq!(s.set_instructions(custom.clone()), Ok(vec![]));
        for action in [Action::Start, Action::Pause] {
            s.act(action).unwrap();
            assert!(s.set_instructions(None).is_ok(), "{:?}", s.phase);
            assert!(s.set_instructions(custom.clone()).is_ok());
        }
        let saved = s.saved();
        assert_eq!(saved.instructions, custom);
        let text = serde_json::to_value(&saved).unwrap();
        assert_eq!(text["instructions"], "Ask about costs.");
        let mut back = Core::recovered(serde_json::from_value(text.clone()).unwrap());
        assert_eq!(back.instructions(), "Ask about costs.");
        assert_eq!(
            back.set_instructions(None),
            Err(Refused {
                phase: Phase::Recovered
            })
        );
        let mut old = text;
        old.as_object_mut().unwrap().remove("instructions");
        let back = Core::recovered(serde_json::from_value(old).unwrap());
        assert_eq!(
            back.instructions(),
            crate::ambient::settings::DEFAULT_INSTRUCTIONS
        );
        let mut finishing = core();
        finishing.act(Action::Start).unwrap();
        finishing.act(Action::Finish).unwrap();
        assert!(finishing.set_instructions(custom).is_err());
    }

    #[test]
    fn ut_pap_830_continue_stream_from_replay() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-830
        // COUNTEREXAMPLE: the resumed stretch is timed after the segment
        // start, so its turns appear late, words still waiting at a failure
        // are skipped because the segment may not start before the last
        // turn's end, or the session clock moves (issues #1362, #1371).
        const SECOND: u64 = 16_000;
        let mut s = core();
        assert_eq!(s.continue_stream_from(5 * SECOND).0, Vec::new());
        s.act(Start).unwrap();
        s.accept_audio(2 * SECOND);
        s.accept_fragment("\n[~00:01.000 · Speaker 1]  Before the failure");
        s.accept_audio(30 * SECOND);
        let (events, start) = s.continue_stream_from(12 * SECOND);
        assert_eq!(start, 12 * SECOND);
        assert_eq!(s.session_sample(), 32 * SECOND, "the clock does not move");
        assert!(events.contains(&Event::Segment {
            segment: Segment {
                index: 1,
                start_sample: 12 * SECOND,
                reason: SegmentReason::Continued
            }
        }));
        // The new stream's clock starts with the resumed audio.
        s.accept_audio(SECOND);
        s.accept_fragment("\n[~00:03.000 · Speaker 1]  said before it");
        let turn = s.timeline.turns.last().unwrap();
        assert_eq!(
            (turn.segment, turn.start_sample, turn.end_sample),
            (1, 15 * SECOND, 33 * SECOND)
        );

        // Issue #1371: a resume may start before the last turn's end (its
        // words were written when they arrived, after their audio), never
        // before the previous segment's start nor after the clock.
        s.accept_audio(4 * SECOND);
        let (_, start) = s.continue_stream_from(14 * SECOND);
        assert_eq!(start, 14 * SECOND, "before the last turn's end");
        let (_, start) = s.continue_stream_from(SECOND);
        assert_eq!(start, 14 * SECOND, "not before the previous segment");
        let (_, start) = s.continue_stream_from(u64::MAX);
        assert_eq!(start, 37 * SECOND, "a plain continuation at the clock");
        assert_eq!(s.session_sample(), 37 * SECOND);
    }

    #[test]
    fn ut_pap_721_a_continued_stream_and_named_pauses() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-721
        // COUNTEREXAMPLE: a fresh speech stream pauses the session, places its
        // words at the start of the conversation, extends the turn before it,
        // or an automatic pause reads like one the author chose (issue #1131).
        let mut s = core();
        assert!(
            s.continue_stream_from(u64::MAX).0.is_empty(),
            "nothing to continue before Start"
        );
        s.act(Start).unwrap();
        s.accept_audio(32_000);
        s.accept_fragment("\n[~00:01.000 · Speaker 1]  Before the bound");
        let events = s.continue_stream_from(u64::MAX).0;
        assert_eq!(s.phase, Phase::Listening, "listening goes on");
        assert!(events.contains(&Event::Segment {
            segment: Segment {
                index: 1,
                start_sample: 32_000,
                reason: SegmentReason::Continued
            }
        }));
        assert!(!events.iter().any(|e| matches!(e, Event::State { .. })));
        s.accept_audio(16_000);
        s.accept_fragment("\n[~00:00.500 · Speaker 1]  after it");
        let turns = &s.timeline.turns;
        assert_eq!(
            turns.len(),
            2,
            "never extends the turn before the new stream"
        );
        assert_eq!((turns[1].segment, turns[1].start_sample), (1, 40_000));
        assert_eq!(turns[0].text, "Before the bound");

        // A stream closed without Stop names the connection; Resume clears it.
        let paused = s.stream_ended(SegmentReason::StreamEnded, None, false);
        assert!(paused.contains(&Event::State {
            phase: Phase::Paused,
            reason: Some("connection".into()),
            feedback: None
        }));
        assert_eq!(s.pause_reason, Some("connection"));
        s.act(Resume).unwrap();
        assert_eq!(s.pause_reason, None);
        // A stream the page stopped pauses without a cause; outside listening
        // nothing pauses.
        let stopped = s.stream_ended(SegmentReason::StreamEnded, None, true);
        assert!(stopped.contains(&Event::State {
            phase: Phase::Paused,
            reason: None,
            feedback: None
        }));
        assert!(!s
            .stream_ended(SegmentReason::Failure, Some("x".into()), false)
            .iter()
            .any(|e| matches!(e, Event::State { .. })));
        assert_eq!(s.pause_reason, None);
        s.act(Resume).unwrap();
        s.stream_ended(SegmentReason::Failure, Some("worker gone".into()), false);
        assert_eq!(
            s.pause_reason,
            Some("speech"),
            "the fact itself is never shown"
        );
        s.act(Resume).unwrap();
        s.act(Pause).unwrap();
        assert_eq!(s.pause_reason, None, "a pause the author chose");
    }

    #[test]
    fn ut_pap_836_gaps() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-836
        // COUNTEREXAMPLE: a failed stretch silently disappears, recognised
        // words land at the end instead of their time, a gap is lost on
        // recovery, or recognition behind the clock is refused after Pause.
        const SECOND: u64 = 16_000;
        let mut s = core();
        s.act(Start).unwrap();
        s.accept_audio(10 * SECOND);
        s.accept_fragment_at("\n[~00:00.500 · Speaker 1]  Before", 2 * SECOND);
        assert_eq!(
            s.add_gap(3 * SECOND, 3 * SECOND),
            Vec::new(),
            "an empty stretch"
        );
        let events = s.add_gap(3 * SECOND, 6 * SECOND);
        let gap = s.timeline.gaps[0].clone();
        assert_eq!(events, vec![Event::Gap { gap: gap.clone() }]);
        assert_eq!(
            (gap.start_sample, gap.end_sample, gap.segment),
            (3 * SECOND, 6 * SECOND, 0)
        );
        s.accept_fragment_at("\n[~00:07.000 · Speaker 2]  After", 8 * SECOND);
        // Recognition behind the clock goes on after Pause, never past the clock.
        s.act(Pause).unwrap();
        s.accept_fragment_at(" and more", 99 * SECOND);
        let last = s.timeline.turns.last().unwrap();
        assert_eq!(
            (last.text.as_str(), last.end_sample),
            ("After and more", 10 * SECOND)
        );

        // Persisted and recovered.
        let recovered = Core::recovered(
            serde_json::from_value(serde_json::to_value(s.saved()).unwrap()).unwrap(),
        );
        assert_eq!(recovered.timeline.gaps, s.timeline.gaps);
        let mut old = serde_json::to_value(s.saved()).unwrap();
        old["timeline"].as_object_mut().unwrap().remove("gaps");
        assert!(serde_json::from_value::<Saved>(old)
            .unwrap()
            .timeline
            .gaps
            .is_empty());

        // Issue #1381: nothing recognised is UT-PAP-845's case.
        // Words: turns timed from the gap's start, in time order; the gap goes.
        let (events, recognised) = s.recognised_gap(
            gap.seq,
            &[
                ("\n[~00:00.200 · Speaker 2]  in the".into(), SECOND),
                (" middle".into(), 2 * SECOND),
            ],
        );
        assert!(recognised);
        assert_eq!(events[0], Event::GapRemoved { seq: gap.seq });
        assert!(s.timeline.gaps.is_empty());
        let texts: Vec<_> = s.timeline.turns.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["Before", "in the middle", "After and more"]);
        let middle = &s.timeline.turns[1];
        assert_eq!(
            (
                middle.speaker_label.as_str(),
                middle.start_sample,
                middle.end_sample
            ),
            ("Speaker 2", 3 * SECOND + 3_200, 5 * SECOND)
        );
        assert_eq!(
            s.recognised_gap(gap.seq, &[(" x".into(), 0)]),
            (Vec::new(), false),
            "already gone"
        );
    }

    #[test]
    fn ut_pap_845_recognised_without_words() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-845
        // COUNTEREXAMPLE: a stretch recognised again without an error and
        // without words keeps its "Not transcribed" mark (issue #1381).
        const SECOND: u64 = 16_000;
        let marked = || {
            let mut s = core();
            s.act(Start).unwrap();
            s.accept_audio(10 * SECOND);
            s.accept_fragment_at("\n[~00:00.500 · Speaker 1]  Before", 2 * SECOND);
            s.add_gap(3 * SECOND, 6 * SECOND);
            s
        };
        for nothing in [
            vec![],
            vec![(" .".to_owned(), SECOND)],
            vec![(String::new(), SECOND)],
        ] {
            let mut s = marked();
            let seq = s.timeline.gaps[0].seq;
            let turns = s.timeline.turns.clone();
            assert_eq!(
                s.recognised_gap(seq, &nothing),
                (vec![Event::GapRemoved { seq }], false),
                "{nothing:?}"
            );
            assert!(s.timeline.gaps.is_empty());
            assert_eq!(s.timeline.turns, turns, "no turn for silence");
        }
    }
}
