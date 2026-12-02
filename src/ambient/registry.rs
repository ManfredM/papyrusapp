//! REQ-PAP-363 / SYS-PAP-214 (issue #1092): the live ambient sessions of this
//! process. One session per document; at most one may hold the single speech
//! session at a time.
use super::session::{self, Action, Core, Event, Phase, Refused, SegmentReason};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

const EVENT_CAPACITY: usize = 1024;

/// Called after every change to a session (the feedback scheduler).
pub(crate) type ChangeHook = Arc<dyn Fn(&Arc<Live>) + Send + Sync>;

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random number generator unavailable");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) struct Live {
    pub(crate) fingerprint: String,
    core: Mutex<Core>,
    path: PathBuf,
    events: broadcast::Sender<Event>,
    /// Fires the feedback scheduler after every change (set by the HTTP layer).
    pub(crate) on_change: Mutex<Option<ChangeHook>>,
    /// The feedback request in flight, aborted by Pause, Finish and Discard.
    request: Mutex<Option<tokio::task::AbortHandle>>,
    /// At most one listening stream feeds a session.
    streaming: Mutex<bool>,
    /// Issue #1371: the session's audio, sample n = session sample n.
    audio: Mutex<super::audio::AudioLog>,
    /// Issue #1371: the running recogniser takes gap requests while listening.
    gap_requests: Mutex<Option<GapSender>>,
    /// Issue #1371: one gap is recognised at a time.
    pub(crate) recognising: Mutex<bool>,
    /// Issue #1385 / DET-PAP-366: hears speech in accepted audio for the
    /// pause clock, when the speech-detection model decides.
    voice: Mutex<Option<crate::speech::voice::Detector>>,
}

/// Issue #1371: a gap to recognise again, answered with whether it yielded words.
pub(crate) type GapSender =
    tokio::sync::mpsc::UnboundedSender<(u64, tokio::sync::oneshot::Sender<Result<bool, String>>)>;

/// Held by the speech socket while it feeds a session; dropping it (stop,
/// failure or a closed socket) ends the stream on the timeline.
pub(crate) struct Stream {
    live: Arc<Live>,
    /// Issue #1097: the failure that ended the stream, if any.
    failure: Mutex<Option<String>>,
    /// Issue #1131: the page asked the stream to stop (Finish, Correct).
    stopped: std::sync::atomic::AtomicBool,
    started_at: u64,
}

impl Stream {
    pub(crate) fn live(&self) -> &Arc<Live> {
        &self.live
    }

    pub(crate) fn failed(&self, fact: &str) {
        *self.failure.lock().expect("ambient stream failure") = Some(fact.to_owned());
    }

    pub(crate) fn stopped(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        *self.live.streaming.lock().expect("ambient stream") = false;
        let failure = self.failure.lock().expect("ambient stream failure").take();
        let (id, now) = self
            .live
            .read(|core| (core.id.clone(), core.session_sample()));
        // Issue #1097: every end is logged with its reason; never transcript text.
        eprintln!(
            "[ambient] session {id}: listening stream ended ({}) after {:.1} s of accepted audio",
            failure.as_deref().unwrap_or("closed"),
            now.saturating_sub(self.started_at) as f64 / super::fragment::RATE as f64
        );
        let reason = if failure.is_some() {
            SegmentReason::Failure
        } else {
            SegmentReason::StreamEnded
        };
        let stopped = self.stopped.load(std::sync::atomic::Ordering::SeqCst);
        let _ = self.live.stream_ended(reason, failure, stopped);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// Another document's session holds speech.
    Busy {
        document_id: String,
    },
    Invalid(String),
}

impl Live {
    pub(crate) fn id(&self) -> String {
        self.core.lock().expect("ambient core").id.clone()
    }

    pub(crate) fn document_id(&self) -> String {
        self.core.lock().expect("ambient core").document_id.clone()
    }

    pub(crate) fn phase(&self) -> Phase {
        self.core.lock().expect("ambient core").phase
    }

    /// Bind one listening stream, at most one at a time. Issue #1102: the
    /// workspace binds it when it opens, before Start; audio is still only
    /// transcribed while listening.
    pub(crate) fn begin_stream(self: &Arc<Self>) -> Result<Stream, &'static str> {
        let mut streaming = self.streaming.lock().expect("ambient stream");
        if !matches!(
            self.phase(),
            Phase::Ready | Phase::Listening | Phase::Paused
        ) {
            return Err("This conversation can no longer listen");
        }
        if *streaming {
            return Err("This conversation is already listening");
        }
        *streaming = true;
        let started_at = self.read(|core| core.session_sample());
        Ok(Stream {
            live: self.clone(),
            failure: Mutex::new(None),
            stopped: Default::default(),
            started_at,
        })
    }

    pub(crate) fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    pub(crate) fn snapshot(&self) -> Value {
        let core = self.core.lock().expect("ambient core");
        json!({
            "id": core.id,
            "document_id": core.document_id,
            "started_at": core.started_at,
            "phase": core.phase,
            "session_sample": core.session_sample(),
            "timeline": core.timeline,
            "diarization": core.diarization,
            "instructions": core.instructions(),
            "feedback_requesting": core.scheduler.in_flight,
            "pause_reason": core.pause_reason,
            "revision": core.revision_state(),
            "feedback_on": core.feedback_on,
            "revision_on": core.revision_on,
        })
    }

    /// Run `change` on the core, persist the text if the timeline changed and
    /// publish its events, then notify the change hook. Persistence failure is
    /// reported, never hidden.
    pub(crate) fn update<T>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Core) -> T,
        events_of: impl FnOnce(&T) -> Vec<Event>,
    ) -> Result<T, String> {
        let result = self.apply(change, events_of)?;
        let hook = self.on_change.lock().expect("ambient hook").clone();
        if let Some(hook) = hook {
            hook(self);
        }
        Ok(result)
    }

    /// A scheduler change with its events: persisted and published, but never
    /// re-notifies the hook that made it.
    pub(crate) fn change_with_events<T>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Core) -> (Vec<Event>, T),
    ) -> Result<T, String> {
        self.apply(change, |(events, _)| events.clone())
            .map(|(_, value)| value)
    }

    pub(crate) fn set_request(&self, handle: tokio::task::AbortHandle) {
        *self.request.lock().expect("ambient request") = Some(handle);
    }

    fn cancel_request(&self) {
        if let Some(handle) = self.request.lock().expect("ambient request").take() {
            handle.abort();
        }
    }

    fn apply<T>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Core) -> T,
        events_of: impl FnOnce(&T) -> Vec<Event>,
    ) -> Result<T, String> {
        let (result, events) = {
            let mut core = self.core.lock().expect("ambient core");
            let before = core.timeline.clone();
            let phase = core.phase;
            let instructions = core.instructions.clone();
            let summary = core.summary.clone();
            let result = change(&mut core);
            let events = events_of(&result);
            if core.timeline != before
                || core.phase != phase
                || core.instructions != instructions
                || core.summary != summary
            {
                match core.phase {
                    Phase::Finished | Phase::Discarded => {
                        session::remove(&self.path)?;
                        // Issue #1371: the audio goes with the session.
                        self.audio.lock().expect("ambient audio").remove()?;
                    }
                    _ if core.timeline.is_empty() => session::remove(&self.path)?,
                    _ => session::persist(&self.path, &core.saved())?,
                }
            }
            (result, events)
        };
        for event in events {
            let _ = self.events.send(event);
        }
        Ok(result)
    }

    pub(crate) fn act(
        self: &Arc<Self>,
        action: Action,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        let result = self.update(|core| core.act(action), |r| r.clone().unwrap_or_default())?;
        // Issue #1382: Pause leaves feedback on its way running.
        if result.is_ok() && matches!(action, Action::Finish | Action::Discard) {
            self.cancel_request();
        }
        Ok(result)
    }

    /// Issue #1149 / DET-PAP-358: Finish or Keep with the author's decision
    /// on open corrections, applied in the same change, so no revision lands
    /// in between and a refused action settles nothing.
    pub(crate) fn finish(
        self: &Arc<Self>,
        action: Action,
        corrections: Option<super::session::FinishCorrections>,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        let result = self.update(
            |core| core.finish(action, corrections),
            |r| r.clone().unwrap_or_default(),
        )?;
        if result.is_ok() && action == Action::Finish {
            self.cancel_request();
        }
        Ok(result)
    }

    /// Issue #1128: correct the rest before finishing; the change hook then
    /// starts the first pass.
    pub(crate) fn correct(self: &Arc<Self>) -> Result<Result<Vec<Event>, Refused>, String> {
        let result = self.update(|core| core.correct(), |r| r.clone().unwrap_or_default())?;
        if result.is_ok() {
            self.cancel_request();
        }
        Ok(result)
    }

    /// Returns whether the audio is to be transcribed (only while listening).
    /// Issue #1371: audio accepted while listening is appended to the
    /// session's audio log in the same step, so the log's length is the clock.
    pub(crate) fn accept_audio(self: &Arc<Self>, pcm: &[f32]) -> Result<bool, String> {
        self.update(
            |core| {
                let mut voice = self.voice.lock().expect("ambient voice");
                if core.phase != Phase::Listening {
                    // Audio after a pause does not follow what was heard.
                    if let Some(detector) = voice.as_mut() {
                        detector.reset();
                    }
                    return Ok(false);
                }
                // Stored first: a failed write leaves the clock unmoved.
                self.audio.lock().expect("ambient audio").append(pcm)?;
                let speech = voice.as_mut().is_some_and(|d| d.push(pcm) > 0);
                Ok(core.accept_heard(pcm.len() as u64, speech))
            },
            |_: &Result<bool, String>| Vec::new(),
        )?
    }

    /// Issue #1385: decide speech for the pause clock by `by` (tests).
    #[cfg(test)]
    pub(crate) fn set_voice(&self, by: crate::speech::voice::VoiceBy) {
        let mut core = self.core.lock().expect("ambient core");
        core.voice = by;
        *self.voice.lock().expect("ambient voice") = match by {
            crate::speech::voice::VoiceBy::Model => crate::speech::voice::detector(),
            crate::speech::voice::VoiceBy::Loudness => None,
        };
    }

    /// Issue #1371: the stored audio of `range` (what the log holds of it).
    pub(crate) fn audio(&self, range: std::ops::Range<u64>) -> Result<Vec<f32>, String> {
        self.audio.lock().expect("ambient audio").read(range)
    }

    /// Issue #1371: the running recogniser's gap requests (`None` when it ends).
    pub(crate) fn set_gap_requests(&self, sender: Option<GapSender>) {
        *self.gap_requests.lock().expect("ambient gap requests") = sender;
    }

    /// Issue #1371: hand a gap to the running recogniser, if one runs.
    pub(crate) fn request_gap(
        &self,
        seq: u64,
    ) -> Option<tokio::sync::oneshot::Receiver<Result<bool, String>>> {
        let guard = self.gap_requests.lock().expect("ambient gap requests");
        let sender = guard.as_ref()?;
        let (answer, receiver) = tokio::sync::oneshot::channel();
        sender.send((seq, answer)).ok()?;
        Some(receiver)
    }

    /// Issue #1371: samples stored so far.
    pub(crate) fn audio_len(&self) -> u64 {
        self.audio.lock().expect("ambient audio").len()
    }

    /// Issue #1371: a fragment recognised from the audio up to `at`.
    pub(crate) fn accept_fragment_at(self: &Arc<Self>, raw: &str, at: u64) -> Result<(), String> {
        self.update(|core| core.accept_fragment_at(raw, at), Clone::clone)
            .map(|_| ())
    }

    /// Issue #1098: the stream's not-yet-attributed text. Shown only: it
    /// never persists and never wakes the feedback scheduler.
    pub(crate) fn set_waiting(self: &Arc<Self>, text: String) -> Result<(), String> {
        self.apply(|core| core.set_waiting(text), Clone::clone)
            .map(|_| ())
    }

    pub(crate) fn set_diarization(
        self: &Arc<Self>,
        on: bool,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        self.apply(
            |core| core.set_diarization(on),
            |r| r.clone().unwrap_or_default(),
        )
    }

    /// Issue #1358: Feedback and Correct as you go; the change hook then
    /// starts whatever switching on made due.
    pub(crate) fn set_switches(
        self: &Arc<Self>,
        feedback: Option<bool>,
        revision: Option<bool>,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        self.update(
            |core| core.set_switches(feedback, revision),
            |r| r.clone().unwrap_or_default(),
        )
    }

    /// Issue #1120: an author's decision on a revised turn.
    /// Issue #1132: auto-accept on or off.
    pub(crate) fn set_auto_accept(
        self: &Arc<Self>,
        on: bool,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        self.apply(
            |core| core.set_auto_accept(on),
            |r| r.clone().unwrap_or_default(),
        )
    }

    /// Issue #1135: the author's own words for a turn.
    pub(crate) fn edit_turn(
        self: &Arc<Self>,
        seq: u64,
        text: String,
    ) -> Result<Result<Vec<Event>, super::session::ReviewRefused>, String> {
        self.apply(
            |core| core.edit_turn(seq, &text),
            |r| r.clone().unwrap_or_default(),
        )
    }

    pub(crate) fn review_revision(
        self: &Arc<Self>,
        seq: u64,
        text: Option<String>,
        original: Option<String>,
        speaker: Option<super::session::SpeakerDecision>,
    ) -> Result<Result<Vec<Event>, super::session::ReviewRefused>, String> {
        self.apply(
            |core| core.review_revision(seq, text, original, speaker),
            |r| r.clone().unwrap_or_default(),
        )
    }

    pub(crate) fn set_instructions(
        self: &Arc<Self>,
        instructions: Option<String>,
    ) -> Result<Result<Vec<Event>, Refused>, String> {
        self.apply(
            |core| core.set_instructions(instructions),
            |r| r.clone().unwrap_or_default(),
        )
    }

    pub(crate) fn stream_ended(
        self: &Arc<Self>,
        reason: SegmentReason,
        message: Option<String>,
        stopped: bool,
    ) -> Result<(), String> {
        self.update(
            |core| core.stream_ended(reason, message, stopped),
            Clone::clone,
        )
        .map(|_| ())
    }

    /// Issue #1131: a fresh speech stream while listening goes on.
    /// Issue #1371: it starts at `from`; returns where it starts.
    pub(crate) fn continue_stream_from(self: &Arc<Self>, from: u64) -> Result<u64, String> {
        self.update(
            |core| core.continue_stream_from(from),
            |(events, _)| events.clone(),
        )
        .map(|(_, start)| start)
    }

    /// Issue #1371: a stretch of kept audio that yielded no text.
    pub(crate) fn add_gap(self: &Arc<Self>, start: u64, end: u64) -> Result<(), String> {
        self.update(|core| core.add_gap(start, end), Clone::clone)
            .map(|_| ())
    }

    /// Issue #1371: a gap recognised again; whether it yielded words.
    pub(crate) fn recognised_gap(
        self: &Arc<Self>,
        seq: u64,
        fragments: &[(String, u64)],
    ) -> Result<bool, String> {
        self.update(
            |core| core.recognised_gap(seq, fragments),
            |(events, _)| events.clone(),
        )
        .map(|(_, recognised)| recognised)
    }

    /// Read without changing; the closure must not block.
    pub(crate) fn read<T>(&self, read: impl FnOnce(&Core) -> T) -> T {
        read(&self.core.lock().expect("ambient core"))
    }
}

#[derive(Default)]
pub(crate) struct AmbientSessions {
    /// (identity fingerprint, document id) → live session.
    live: Mutex<HashMap<(String, String), Arc<Live>>>,
}

fn holds_speech(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Ready | Phase::Listening | Phase::Paused | Phase::Finishing
    )
}

impl AmbientSessions {
    /// The document's session: the live one, the recovered one from disk, or a
    /// new one in `Ready`. Opening never starts capture.
    pub(crate) fn open(
        &self,
        fingerprint: &str,
        profile_dir: &std::path::Path,
        document_id: &str,
        now: u64,
        diarization: bool,
        instructions: Option<String>,
    ) -> Result<Arc<Live>, OpenError> {
        let mut live = self.live.lock().expect("ambient sessions");
        let key = (fingerprint.to_owned(), document_id.to_owned());
        if let Some(existing) = live.get(&key) {
            if !matches!(existing.phase(), Phase::Finished | Phase::Discarded) {
                return Ok(existing.clone());
            }
        }
        let path = session::path(profile_dir, document_id).map_err(OpenError::Invalid)?;
        let core = match session::load(&path).map_err(OpenError::Invalid)? {
            Some(recovered) => recovered,
            None => {
                if let Some((_, other)) = live
                    .iter()
                    .find(|(k, l)| **k != key && holds_speech(l.phase()))
                {
                    return Err(OpenError::Busy {
                        document_id: other.document_id(),
                    });
                }
                // Issue #1371: a new session starts with no audio.
                session::remove(&super::audio::path_for(&path)).map_err(OpenError::Invalid)?;
                let mut core = Core::new(random_id(), document_id.to_owned(), now);
                core.diarization = diarization;
                core.instructions = instructions;
                core
            }
        };
        Ok(Self::insert(&mut live, key, core, path))
    }

    fn insert(
        live: &mut HashMap<(String, String), Arc<Live>>,
        key: (String, String),
        mut core: Core,
        path: PathBuf,
    ) -> Arc<Live> {
        // Issue #1385: the process's choice of signal for the pause clock.
        core.voice = crate::speech::voice::chosen();
        let voice = match core.voice {
            crate::speech::voice::VoiceBy::Model => crate::speech::voice::detector(),
            crate::speech::voice::VoiceBy::Loudness => None,
        };
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let audio = super::audio::AudioLog::open(super::audio::path_for(&path));
        let session = Arc::new(Live {
            fingerprint: key.0.clone(),
            core: Mutex::new(core),
            path,
            events,
            on_change: Mutex::new(None),
            request: Mutex::new(None),
            streaming: Mutex::new(false),
            audio: Mutex::new(audio),
            gap_requests: Mutex::new(None),
            recognising: Mutex::new(false),
            voice: Mutex::new(voice),
        });
        live.insert(key, session.clone());
        session
    }

    /// The document's live or saved session, without creating one.
    pub(crate) fn current(
        &self,
        fingerprint: &str,
        profile_dir: &std::path::Path,
        document_id: &str,
    ) -> Result<Option<Arc<Live>>, String> {
        let mut live = self.live.lock().expect("ambient sessions");
        let key = (fingerprint.to_owned(), document_id.to_owned());
        if let Some(existing) = live.get(&key) {
            if !matches!(existing.phase(), Phase::Finished | Phase::Discarded) {
                return Ok(Some(existing.clone()));
            }
        }
        let path = session::path(profile_dir, document_id)?;
        Ok(session::load(&path)?.map(|core| Self::insert(&mut live, key, core, path)))
    }

    pub(crate) fn by_id(&self, id: &str) -> Option<Arc<Live>> {
        self.live
            .lock()
            .expect("ambient sessions")
            .values()
            .find(|l| l.id() == id)
            .cloned()
    }

    /// May a session be started for this document now? Speech is single.
    pub(crate) fn may_listen(&self, session: &Arc<Live>) -> Result<(), OpenError> {
        let live = self.live.lock().expect("ambient sessions");
        match live.values().find(|l| {
            !Arc::ptr_eq(l, session) && holds_speech(l.phase()) && l.phase() != Phase::Ready
        }) {
            Some(other) => Err(OpenError::Busy {
                document_id: other.document_id(),
            }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_709_one_session_per_document_and_one_speech_owner() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: opening twice creates two timelines, a second
        // document starts while the first is listening, or a refused change is
        // still published.
        let dir = tempfile::tempdir().unwrap();
        let sessions = AmbientSessions::default();
        let a = sessions
            .open("fp", dir.path(), "doc-a", 10, true, None)
            .unwrap();
        assert!(Arc::ptr_eq(
            &a,
            &sessions
                .open("fp", dir.path(), "doc-a", 11, true, None)
                .unwrap()
        ));
        assert_eq!(a.phase(), Phase::Ready);
        assert_eq!(
            sessions
                .open("fp", dir.path(), "doc-b", 12, true, None)
                .map(|_| ()),
            Err(OpenError::Busy {
                document_id: "doc-a".into()
            })
        );
        let mut events = a.subscribe();
        assert!(a.act(Action::Pause).unwrap().is_err());
        assert!(
            events.try_recv().is_err(),
            "a refused change publishes nothing"
        );
        a.act(Action::Start).unwrap().unwrap();
        assert!(matches!(events.try_recv().unwrap(), Event::Segment { .. }));
        assert!(a.accept_audio(&[0.0; 16_000]).unwrap());
        a.accept_fragment_at("\n[~00:00.500 · Speaker 1]  Hi", u64::MAX)
            .unwrap();
        assert!(matches!(events.try_recv().unwrap(), Event::State { .. }));
        assert!(matches!(events.try_recv().unwrap(), Event::Turn { .. }));
        assert!(
            dir.path().join("ambient-sessions/doc-a.json").exists(),
            "text persisted on change"
        );
        assert!(Arc::ptr_eq(&sessions.by_id(&a.id()).unwrap(), &a));
        assert!(sessions.by_id("missing").is_none());

        // A relaunch finds the saved conversation, recovered and not listening.
        let relaunched = AmbientSessions::default();
        let back = relaunched
            .current("fp", dir.path(), "doc-a")
            .unwrap()
            .unwrap();
        assert_eq!(back.phase(), Phase::Recovered);
        assert!(back.act(Action::Start).unwrap().is_err());
        back.act(Action::Discard).unwrap().unwrap();
        assert!(!dir.path().join("ambient-sessions/doc-a.json").exists());
        assert!(relaunched
            .current("fp", dir.path(), "doc-a")
            .unwrap()
            .is_none());
        assert!(
            relaunched
                .open("fp", dir.path(), "doc-b", 13, true, None)
                .is_ok(),
            "a discarded session holds no speech"
        );
    }

    #[tokio::test]
    async fn ut_pap_847_pause_leaves_the_request_running() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-847
        // COUNTEREXAMPLE: the author's Pause aborts the feedback request that
        // is being prepared, so its answer never lands (issue #1382).
        let dir = tempfile::tempdir().unwrap();
        let live = AmbientSessions::default()
            .open("fp", dir.path(), "doc", 0, true, None)
            .unwrap();
        live.act(Action::Start).unwrap().unwrap();
        let (_hold, held) = tokio::sync::oneshot::channel::<()>();
        let request = tokio::spawn(async move {
            let _ = held.await;
        });
        live.set_request(request.abort_handle());
        live.act(Action::Pause).unwrap().unwrap();
        tokio::task::yield_now().await;
        assert!(!request.is_finished(), "Pause leaves the request running");
        live.act(Action::Finish).unwrap().unwrap();
        let ended = request.await;
        assert!(ended.is_err_and(|e| e.is_cancelled()), "Finish cancels it");
    }
}
