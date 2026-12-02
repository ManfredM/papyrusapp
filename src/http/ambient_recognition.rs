//! REQ-PAP-363 / DET-PAP-357, REQ-PAP-164 / DET-PAP-154 (issue #1371):
//! recognition of an ambient listening session or a composer dictation,
//! decoupled from capture. The speech socket stores every
//! accepted frame in the session's audio log and acknowledges it at once;
//! this recogniser works through the log from its cursor at its own pace.
//! It starts a fresh stream only when the stream fails or is stuck, and the
//! fresh stream resumes where the text was last committed, so a failure costs
//! a delay, never words. A stretch that still yields nothing becomes a gap
//! that can be recognised again. Only counts are ever logged.
use crate::ambient::registry::Live;
use crate::api::AppState;
use crate::llm::speech::{DictationSession, ListeningStyle, SpeechError, StreamSteps};
use crate::speech::voice::{Detector, VoiceBy};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const RATE: u64 = 16_000;
/// At most one second of audio per feed.
const FEED_SAMPLES: u64 = RATE;
/// A stream is stuck after this much fed audio with voice and no text.
const STUCK_SAMPLES: u64 = RATE * 20;
/// The stream health line, every minute of fed audio.
const HEALTH_SAMPLES: u64 = RATE * 60;
/// Recognition this far behind the microphone is reported to the page.
const BEHIND_SAMPLES: u64 = RATE * 3;
/// Opening a fresh stream is tried this often, the worker's retry apart.
const OPEN_ATTEMPTS: usize = 3;
const OPEN_RETRY: Duration = Duration::from_secs(5);
/// The loudness rule (DET-PAP-366 `VoiceBy::Loudness`): voice is a batch at
/// least this share of the loudest so far, and at least -65 dBFS. The speaker
/// model's own activity under-reports voice (about a tenth of a real
/// conversation, 30 October 2026), so it is only logged.
const VOICE_BELOW_LOUDEST: f32 = 0.1;
const VOICE_FLOOR_RMS: f32 = 0.000_562_341_3;

/// Whether a batch of this level is voice by the loudness rule.
pub(crate) fn loud(rms: f32, loudest: f32) -> bool {
    rms >= VOICE_FLOOR_RMS && rms >= loudest * VOICE_BELOW_LOUDEST
}

fn stuck_samples() -> u64 {
    if cfg!(debug_assertions) {
        if let Some(seconds) = std::env::var("PAPYRUS_AMBIENT_STUCK_SECONDS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|s| *s > 0)
        {
            return seconds * RATE;
        }
    }
    STUCK_SAMPLES
}

/// What the socket asks of the recogniser.
pub(crate) enum Order {
    /// More audio is in the log.
    Stored,
    /// Recognise the rest of the log, finish the stream and end.
    Stop,
}

/// What the recogniser tells the socket.
pub(crate) enum Heard {
    Text(String),
    /// Seconds behind the microphone; 0 once caught up.
    Behind(u64),
    /// The stream's final tail after Stop.
    Done(String),
    /// Recognition could not be resumed; the fact is for the log.
    Failed(String),
}

/// A request to recognise one gap again, answered with whether it yielded words.
pub(crate) type GapRequest = (u64, oneshot::Sender<Result<bool, String>>);

/// Which scripted stream a debug build opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    First,
    Restart(usize),
    Again,
}

/// ST-PAP-312 / ST-PAP-337..339: debug builds read scripted listening
/// streams from `PAPYRUS_AMBIENT_TEST_SPEECH`. Release builds never do.
#[cfg(debug_assertions)]
pub(crate) fn scripted_session(
    state: &AppState,
    style: ListeningStyle,
    opening: Opening,
) -> Option<Result<DictationSession, SpeechError>> {
    use crate::llm::speech::ScriptStep;
    // Issue #1098: one script for both styles, or one per style.
    // Issue #1131: optionally another for every continued stream.
    // Issue #1371: optionally one per restart, and one for Recognise again.
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Script {
        Both(Vec<ScriptStep>),
        Styles {
            attributed: Vec<ScriptStep>,
            unlabelled: Vec<ScriptStep>,
            #[serde(default)]
            continued: Option<Vec<ScriptStep>>,
            #[serde(default)]
            restarts: Vec<Vec<ScriptStep>>,
            #[serde(default)]
            again: Vec<ScriptStep>,
        },
    }
    let path = std::env::var_os("PAPYRUS_AMBIENT_TEST_SPEECH")?;
    let script = match serde_json::from_slice(&std::fs::read(path).ok()?).ok()? {
        Script::Both(steps) => steps,
        Script::Styles {
            attributed,
            unlabelled,
            continued,
            mut restarts,
            again,
        } => match opening {
            Opening::Again => again,
            Opening::Restart(n) if n < restarts.len() => restarts.swap_remove(n),
            Opening::Restart(_) if continued.is_some() => continued.unwrap(),
            _ if style == ListeningStyle::Attributed => attributed,
            _ => unlabelled,
        },
    };
    Some(state.speech_engine.scripted_listening(script))
}

#[cfg(not(debug_assertions))]
pub(crate) fn scripted_session(
    _state: &AppState,
    _style: ListeningStyle,
    _opening: Opening,
) -> Option<Result<DictationSession, SpeechError>> {
    None
}

type Opened<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<DictationSession, SpeechError>> + Send + 'a>,
>;
type Prepared<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;

/// What the recogniser needs of speech: opening a stream and preparing the
/// speaker model. The application's engine in production; scripted streams
/// in the unit tests.
pub(crate) trait Speech: Send + Sync {
    fn open(&self, style: Option<ListeningStyle>, opening: Opening) -> Opened<'_>;
    fn prepare(&self, style: Option<ListeningStyle>) -> Prepared<'_>;
}

impl Speech for AppState {
    fn open(&self, style: Option<ListeningStyle>, opening: Opening) -> Opened<'_> {
        Box::pin(async move {
            match style.and_then(|style| scripted_session(self, style, opening)) {
                Some(session) => session,
                None => {
                    let serving = crate::speech::acquire::snapshot_of(&self.speech).serving;
                    self.speech_engine.start_session_mode(serving, style).await
                }
            }
        })
    }

    fn prepare(&self, style: Option<ListeningStyle>) -> Prepared<'_> {
        Box::pin(async move {
            if style == Some(ListeningStyle::Attributed)
                && self.speech_engine.prepares_listening()
                && !crate::http::ambient::scripted_listening()
            {
                crate::speech::listening::prepare().await?;
            }
            Ok(())
        })
    }
}

fn is_lexical(raw: &str) -> bool {
    crate::ambient::fragment::lexical(&crate::ambient::fragment::parse(raw).text)
}

/// Issue #1371 / DET-PAP-357: watches one connection's recognition: the
/// sliding window that tells a stuck stream from music and silence, and the
/// counts of the once-a-minute health line. Counts only, never words.
/// Issue #1385 / DET-PAP-366: voice is counted by both the speech-detection
/// model and the loudness rule; the chosen one decides.
pub(crate) struct Watch {
    limit: u64,
    by: VoiceBy,
    detector: Option<Detector>,
    /// (samples, voiced samples by loudness, speech samples, any text step)
    /// per answered feed.
    window: VecDeque<(u64, u64, u64, bool)>,
    window_samples: u64,
    window_loud: u64,
    window_speech: u64,
    window_text: usize,
    /// The stream's counts at its last answer.
    last: StreamSteps,
    loudest: f32,
    energy: f64,
    audio: u64,
    sound: u64,
    speech: u64,
    voice: u64,
    characters: u64,
    text: u64,
    pad: u64,
    boundary: u64,
    slowest: Duration,
    /// Issue #1381: fed audio during which the stream looked stuck (logged
    /// only), by the speech-detection model and by loudness (issue #1385).
    stuck_by_speech: u64,
    stuck_by_loudness: u64,
    next_health: u64,
}

impl Watch {
    pub(crate) fn new(limit: u64) -> Self {
        Self::with(
            limit,
            crate::speech::voice::chosen(),
            crate::speech::voice::detector(),
        )
    }

    /// A watch deciding by `by`; `detector` counts speech whatever decides.
    pub(crate) fn with(limit: u64, by: VoiceBy, detector: Option<Detector>) -> Self {
        let by = if detector.is_none() {
            VoiceBy::Loudness
        } else {
            by
        };
        Self {
            limit,
            by,
            detector,
            window: VecDeque::new(),
            window_samples: 0,
            window_loud: 0,
            window_speech: 0,
            window_text: 0,
            last: StreamSteps::default(),
            loudest: 0.0,
            energy: 0.0,
            audio: 0,
            sound: 0,
            speech: 0,
            voice: 0,
            characters: 0,
            text: 0,
            pad: 0,
            boundary: 0,
            slowest: Duration::ZERO,
            stuck_by_speech: 0,
            stuck_by_loudness: 0,
            next_health: HEALTH_SAMPLES,
        }
    }

    /// A fresh stream: its counts start at zero and the window starts again;
    /// the audio it is fed may go back, so the detector starts afresh too.
    pub(crate) fn fresh_stream(&mut self) {
        self.window.clear();
        self.window_samples = 0;
        self.window_loud = 0;
        self.window_speech = 0;
        self.window_text = 0;
        self.last = StreamSteps::default();
        if let Some(detector) = self.detector.as_mut() {
            detector.reset();
        }
    }

    /// Which signal decides.
    pub(crate) fn by(&self) -> VoiceBy {
        self.by
    }

    /// A detector of the same model from a clean state, if the model loads.
    pub(crate) fn fresh_detector(&self) -> Option<Detector> {
        self.detector.as_ref().map(Detector::fresh)
    }

    /// One answered feed of `pcm`. The batch's level is the voice; with
    /// speaker labels the speaker model's voiced samples are counted for
    /// the log only.
    pub(crate) fn answered(
        &mut self,
        pcm: &[f32],
        texts: &[String],
        steps: StreamSteps,
        labelled: bool,
        took: Duration,
    ) {
        let samples = pcm.len() as u64;
        let energy = pcm.iter().map(|&s| f64::from(s * s)).sum::<f64>();
        self.energy += energy;
        let rms = (energy / samples.max(1) as f64).sqrt() as f32;
        self.loudest = self.loudest.max(rms);
        let loud = loud(rms, self.loudest);
        if loud {
            self.sound += samples;
        }
        let loud = if loud { samples } else { 0 };
        let speech = self.detector.as_mut().map_or(0, |d| d.push(pcm));
        self.speech += speech;
        if labelled {
            self.voice += steps.voiced.saturating_sub(self.last.voiced).min(samples);
        }
        let text = steps.text > self.last.text || texts.iter().any(|t| is_lexical(t));
        self.audio += samples;
        self.characters += texts.iter().map(|t| t.chars().count() as u64).sum::<u64>();
        self.text += steps.text.saturating_sub(self.last.text);
        self.pad += steps.pad.saturating_sub(self.last.pad);
        self.boundary += steps.boundary.saturating_sub(self.last.boundary);
        self.slowest = self.slowest.max(took);
        self.last = steps;
        self.window.push_back((samples, loud, speech, text));
        self.window_samples += samples;
        self.window_loud += loud;
        self.window_speech += speech;
        self.window_text += usize::from(text);
        while let Some(&(front, front_loud, front_speech, front_text)) = self.window.front() {
            if self.window_samples - front < self.limit {
                break;
            }
            self.window.pop_front();
            self.window_samples -= front;
            self.window_loud -= front_loud;
            self.window_speech -= front_speech;
            self.window_text -= usize::from(front_text);
        }
        if self.detector.is_some() && self.stuck_with(self.window_speech) {
            self.stuck_by_speech += samples;
        }
        if self.stuck_with(self.window_loud) {
            self.stuck_by_loudness += samples;
        }
    }

    /// The voiced samples of the current window by the deciding signal.
    fn window_voiced(&self) -> u64 {
        match self.by {
            VoiceBy::Model => self.window_speech,
            VoiceBy::Loudness => self.window_loud,
        }
    }

    fn stuck_with(&self, voiced: u64) -> bool {
        self.window_samples >= self.limit
            && self.window_text == 0
            && voiced * 2 >= self.window_samples
    }

    /// The last `limit` of fed audio produced no text while voice was heard,
    /// by the deciding signal, in at least half of it.
    pub(crate) fn stuck(&self) -> bool {
        self.stuck_with(self.window_voiced())
    }

    /// Seconds of voice in the current window (for the restart's log line).
    pub(crate) fn window_voice_seconds(&self) -> f64 {
        self.window_voiced() as f64 / RATE as f64
    }

    /// The health line when another minute of audio has been fed.
    pub(crate) fn health(&mut self, behind: u64) -> Option<String> {
        if self.audio < self.next_health {
            return None;
        }
        self.next_health = self.audio + HEALTH_SAMPLES;
        let dbfs = |rms: f64| 20.0 * rms.log10();
        let average = (self.energy / self.audio.max(1) as f64).sqrt();
        let seconds = |samples: u64| samples as f64 / RATE as f64;
        Some(format!(
            "stream health: {:.0} s audio, {:.0} s sound, {:.0} s speech, level {:.0} dBFS average, {:.0} dBFS peak, {} recognised characters, steps {} text, {} nothing yet, {} ends of speech, {:.0} s speaker voice, behind {:.0} s, looked stuck {:.0} s by speech, {:.0} s by loudness, voice by {}, slowest step {} ms",
            seconds(self.audio),
            seconds(self.sound),
            seconds(self.speech),
            dbfs(average),
            dbfs(f64::from(self.loudest)),
            self.characters,
            self.text,
            self.pad,
            self.boundary,
            seconds(self.voice),
            seconds(behind),
            seconds(self.stuck_by_speech),
            seconds(self.stuck_by_loudness),
            self.by.label(),
            self.slowest.as_millis()
        ))
    }
}

/// Issue #1371: what a recogniser works for. An ambient session keeps its
/// audio in its log and its words in its timeline; a composer dictation
/// keeps its audio in memory for the life of the connection (REQ-PAP-165)
/// and its words go only to the socket.
#[derive(Clone)]
pub(crate) enum Target {
    Ambient(Arc<Live>),
    Dictation(Arc<std::sync::Mutex<Vec<f32>>>),
}

impl Target {
    fn len(&self) -> u64 {
        match self {
            Self::Ambient(live) => live.audio_len(),
            Self::Dictation(audio) => audio.lock().expect("dictation audio").len() as u64,
        }
    }
    fn read(&self, range: std::ops::Range<u64>) -> Result<Vec<f32>, String> {
        match self {
            Self::Ambient(live) => live.audio(range),
            Self::Dictation(audio) => {
                let audio = audio.lock().expect("dictation audio");
                let end = (range.end as usize).min(audio.len());
                let start = (range.start as usize).min(end);
                Ok(audio[start..end].to_vec())
            }
        }
    }
    fn accept(&self, text: &str, at: u64) -> Result<(), String> {
        match self {
            Self::Ambient(live) => live.accept_fragment_at(text, at),
            Self::Dictation(_) => Ok(()),
        }
    }
    fn waiting(&self, text: String) -> Result<(), String> {
        match self {
            Self::Ambient(live) => live.set_waiting(text),
            Self::Dictation(_) => Ok(()),
        }
    }
    fn gap(&self, start: u64, end: u64) -> Result<(), String> {
        match self {
            Self::Ambient(live) => live.add_gap(start, end),
            // The composer has no place to mark a stretch: dictation stops
            // and says so rather than skip words.
            Self::Dictation(_) if start < end => {
                Err("some words could not be recognised".to_owned())
            }
            Self::Dictation(_) => Ok(()),
        }
    }
    fn continue_from(&self, from: u64) -> Result<u64, String> {
        match self {
            Self::Ambient(live) => live.continue_stream_from(from),
            Self::Dictation(_) => Ok(from.min(self.len())),
        }
    }
    /// The style the session now wants (ambient sessions only).
    fn wanted(&self) -> Option<ListeningStyle> {
        match self {
            Self::Ambient(live) => Some(if live.read(|core| core.diarization) {
                ListeningStyle::Attributed
            } else {
                ListeningStyle::Unlabelled
            }),
            Self::Dictation(_) => None,
        }
    }
    fn prefix(&self) -> String {
        match self {
            Self::Ambient(live) => format!("[ambient] session {}", live.id()),
            Self::Dictation(_) => "[dictation] session".to_owned(),
        }
    }
}

/// Debug and development builds: fail one feed once the cursor passes this
/// many seconds, for real-model evidence of a restart (ST-PAP-341).
fn forced_failure_at() -> Option<u64> {
    if !cfg!(any(debug_assertions, feature = "development-build")) {
        return None;
    }
    std::env::var("PAPYRUS_SPEECH_TEST_FAIL_AT_SECONDS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|seconds| seconds * RATE)
}

/// Why the recogniser starts a fresh stream.
enum Why {
    Failed(String),
    Stuck(f64),
}

/// Issue #1371 / DET-PAP-357: the recogniser of one speech connection.
pub(crate) struct Recogniser {
    speech: Arc<dyn Speech>,
    target: Target,
    session: Option<DictationSession>,
    style: Option<ListeningStyle>,
    /// The debug forced failure, until it has happened.
    forced: Option<u64>,
    /// The session sample up to which the log has been fed.
    cursor: u64,
    /// The session sample at which the current stream began.
    stream_start: u64,
    /// Never resume before the end of the last gap.
    gap_floor: u64,
    /// The floor of the last restart, until words follow it.
    failed_floor: Option<u64>,
    /// Failures in a row without a successful feed.
    failures: usize,
    restarts: usize,
    watch: Watch,
    behind_reported: u64,
    behind_at: Option<Instant>,
}

impl Recogniser {
    pub(crate) fn new(
        speech: Arc<dyn Speech>,
        target: Target,
        session: DictationSession,
        style: Option<ListeningStyle>,
    ) -> Self {
        let cursor = target.len();
        Self {
            speech,
            target,
            session: Some(session),
            style,
            forced: forced_failure_at(),
            cursor,
            stream_start: cursor,
            gap_floor: 0,
            failed_floor: None,
            failures: 0,
            restarts: 0,
            watch: Watch::new(stuck_samples()),
            behind_reported: 0,
            behind_at: None,
        }
    }

    fn log(&self, line: &str) {
        eprintln!("{}: {line}", self.target.prefix());
    }

    /// Issue #1385 / DET-PAP-366: a stretch becomes a gap only when it held
    /// speech; a stretch without speech lost no words. With the loudness
    /// rule deciding, every stretch is marked as before.
    fn mark_gap(&self, start: u64, end: u64) -> Result<(), String> {
        if start < end && self.watch.by() == VoiceBy::Model {
            if let Some(detector) = self.watch.fresh_detector() {
                if !detector.any_speech(&self.target.read(start..end)?) {
                    let seconds = (end - start) as f64 / RATE as f64;
                    self.log(&format!("{seconds:.0} s without speech left unmarked"));
                    return Ok(());
                }
            }
        }
        self.target.gap(start, end)
    }

    /// Work through the log until Stop (or the socket goes away) and the log
    /// is drained; then finish the stream.
    pub(crate) async fn run(
        mut self,
        mut orders: mpsc::UnboundedReceiver<Order>,
        mut gaps: mpsc::UnboundedReceiver<GapRequest>,
        heard: mpsc::UnboundedSender<Heard>,
    ) {
        let mut stopping = false;
        loop {
            loop {
                match orders.try_recv() {
                    Ok(Order::Stored) => {}
                    Ok(Order::Stop) | Err(mpsc::error::TryRecvError::Disconnected) => {
                        stopping = true;
                        break;
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                }
            }
            if let Ok((seq, answer)) = gaps.try_recv() {
                let outcome = self.recognise_gap_now(seq).await;
                if let Err(fact) = &outcome.1 {
                    let _ = answer.send(Err(fact.clone()));
                    let _ = heard.send(Heard::Failed(fact.clone()));
                    return;
                }
                let _ = answer.send(outcome.0);
                continue;
            }
            let end = self.target.len();
            if self.cursor < end {
                if let Err(fact) = self.step(end, &heard).await {
                    let _ = heard.send(Heard::Failed(fact));
                    return;
                }
                continue;
            }
            self.report_behind(0, &heard);
            if stopping {
                let finished = match self.session.as_mut() {
                    Some(session) => session.stream.finish().await,
                    None => Ok(String::new()),
                };
                // A failed finish is a failure like any other: the words its
                // stream still held are recognised again on a fresh one.
                let tail = match finished {
                    Ok(tail) => tail,
                    Err(fact) => {
                        if let Err(fact) = self.failed(fact).await {
                            let _ = heard.send(Heard::Failed(fact));
                            return;
                        }
                        continue;
                    }
                };
                if !tail.is_empty() {
                    let _ = self.target.accept(&tail, self.cursor);
                }
                self.session = None;
                let _ = heard.send(Heard::Done(tail));
                return;
            }
            tokio::select! {
                order = orders.recv() => match order {
                    Some(Order::Stored) => {}
                    Some(Order::Stop) | None => stopping = true,
                },
                request = gaps.recv() => if let Some((seq, answer)) = request {
                    let outcome = self.recognise_gap_now(seq).await;
                    if let Err(fact) = &outcome.1 {
                        let _ = answer.send(Err(fact.clone()));
                        let _ = heard.send(Heard::Failed(fact.clone()));
                        return;
                    }
                    let _ = answer.send(outcome.0);
                },
            }
        }
    }

    /// Feed the next piece of the log; restart on failure or a stuck stream.
    async fn step(&mut self, end: u64, heard: &mpsc::UnboundedSender<Heard>) -> Result<(), String> {
        self.follow_switch(heard).await?;
        let to = (self.cursor + FEED_SAMPLES).min(end);
        let pcm = self.target.read(self.cursor..to)?;
        let Some(session) = self.session.as_mut() else {
            return self.restart(Why::Failed("no speech stream".into())).await;
        };
        let started = Instant::now();
        let fed = match self.forced {
            Some(at) if to > at => {
                self.forced = None;
                Err("forced test failure".to_owned())
            }
            _ => session.stream.feed(pcm.clone()).await,
        };
        match fed {
            Ok(texts) => {
                self.failures = 0;
                self.cursor = to;
                let steps = session.stream.steps();
                let waiting = session.stream.waiting();
                self.watch.answered(
                    &pcm,
                    &texts,
                    steps,
                    self.style == Some(ListeningStyle::Attributed),
                    started.elapsed(),
                );
                for text in &texts {
                    self.target.accept(text, self.cursor)?;
                    let _ = heard.send(Heard::Text(text.clone()));
                }
                if texts.iter().any(|t| is_lexical(t)) {
                    self.failed_floor = None;
                }
                self.target.waiting(waiting)?;
                let behind = self.target.len().saturating_sub(self.cursor);
                if let Some(line) = self.watch.health(behind) {
                    self.log(&line);
                }
                self.report_behind(behind, heard);
                // Issue #1381: hearing nothing is not a failure. A listening
                // stream that looks stuck is only logged (a quiet microphone
                // made every fresh stream look stuck and the replays fell
                // behind without end); composer dictation keeps its restart
                // (REQ-PAP-164).
                if self.watch.stuck() && matches!(self.target, Target::Dictation(_)) {
                    let voice = self.watch.window_voice_seconds();
                    return self.restart(Why::Stuck(voice)).await;
                }
                Ok(())
            }
            Err(fact) => self.failed(fact).await,
        }
    }

    /// A feed or finish failed: restart, unless it keeps failing.
    async fn failed(&mut self, fact: String) -> Result<(), String> {
        self.failures += 1;
        if self.failures > OPEN_ATTEMPTS {
            let end = self.target.len();
            self.mark_gap(self.cursor.max(self.gap_floor), end)?;
            return Err(fact);
        }
        self.restart(Why::Failed(fact)).await
    }

    fn report_behind(&mut self, behind: u64, heard: &mpsc::UnboundedSender<Heard>) {
        if behind >= BEHIND_SAMPLES {
            if self
                .behind_at
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
            {
                self.behind_reported = behind / RATE;
                self.behind_at = Some(Instant::now());
                let _ = heard.send(Heard::Behind(self.behind_reported));
            }
        } else if self.behind_reported > 0 {
            self.behind_reported = 0;
            self.behind_at = None;
            let _ = heard.send(Heard::Behind(0));
        }
    }

    async fn open(&mut self, opening: Opening) -> Result<(), String> {
        let mut last = String::new();
        for attempt in 0..OPEN_ATTEMPTS {
            match self.speech.open(self.style, opening).await {
                Ok(session) => {
                    self.session = Some(session);
                    return Ok(());
                }
                Err(error) => {
                    last = error.to_string();
                    if attempt + 1 < OPEN_ATTEMPTS {
                        tokio::time::sleep(OPEN_RETRY).await;
                    }
                }
            }
        }
        Err(last)
    }

    /// Issue #1371 / DET-PAP-357: drop the stream, open a fresh one in the
    /// same style and resume where its text was last committed. The same
    /// floor failing again before any words makes that stretch a gap.
    async fn restart(&mut self, why: Why) -> Result<(), String> {
        let committed = self
            .session
            .as_ref()
            .map_or(0, |session| session.stream.steps().committed);
        let failing = self.cursor;
        let mut floor = (self.stream_start + committed)
            .max(self.gap_floor)
            .min(failing);
        // Dropping the stream releases the one speech session; its words
        // still waiting are recognised again from the floor.
        self.session = None;
        if self.failed_floor == Some(floor) && floor < failing {
            self.mark_gap(floor, failing)?;
            self.gap_floor = failing;
            floor = failing;
            self.failed_floor = None;
        } else {
            self.failed_floor = Some(floor);
        }
        self.restarts += 1;
        if let Err(fact) = self.open(Opening::Restart(self.restarts - 1)).await {
            let end = self.target.len();
            self.mark_gap(floor, end)?;
            return Err(fact);
        }
        self.stream_start = self.target.continue_from(floor)?;
        self.cursor = self.stream_start;
        self.watch.fresh_stream();
        let again = failing.saturating_sub(self.cursor) as f64 / RATE as f64;
        let reason = match why {
            Why::Failed(fact) => {
                format!("recognition failed: {fact}, {again:.0} s recognised again")
            }
            Why::Stuck(voice) => {
                format!(
                    "recognition stuck for {voice:.0} s of voice, {again:.0} s recognised again"
                )
            }
        };
        self.log(&format!("continuing on a fresh stream ({reason})"));
        Ok(())
    }

    /// Issue #1358: a change of the speaker-labels switch continues on a
    /// fresh stream in the newly chosen style, from the cursor.
    async fn follow_switch(&mut self, heard: &mpsc::UnboundedSender<Heard>) -> Result<(), String> {
        let Some(wanted) = self.target.wanted() else {
            return Ok(());
        };
        if Some(wanted) == self.style {
            return Ok(());
        }
        if let Some(mut session) = self.session.take() {
            if let Ok(tail) = session.stream.finish().await {
                if !tail.is_empty() {
                    self.target.accept(&tail, self.cursor)?;
                    let _ = heard.send(Heard::Text(tail));
                }
            }
        }
        self.style = Some(wanted);
        self.speech.prepare(self.style).await?;
        self.open(Opening::First).await?;
        self.stream_start = self.target.continue_from(self.cursor)?;
        self.watch.fresh_stream();
        self.failed_floor = None;
        self.log("continuing on a fresh stream (speaker labels switched)");
        Ok(())
    }

    /// A gap recognised while listening: finish the stream, recognise the
    /// gap on a fresh one, then continue from the cursor. The first result
    /// answers the request; the second is a failure to resume listening.
    async fn recognise_gap_now(&mut self, seq: u64) -> (Result<bool, String>, Result<(), String>) {
        if let Some(mut session) = self.session.take() {
            if let Ok(tail) = session.stream.finish().await {
                if !tail.is_empty() {
                    let _ = self.target.accept(&tail, self.cursor);
                }
            }
        }
        let answer = match (&self.target, self.style) {
            (Target::Ambient(live), Some(style)) => {
                recognise_gap(self.speech.as_ref(), live, style, seq).await
            }
            _ => Err("This stretch is no longer marked as not transcribed.".into()),
        };
        let resumed = async {
            self.restarts += 1;
            self.open(Opening::Restart(self.restarts - 1)).await?;
            self.stream_start = self.target.continue_from(self.cursor)?;
            self.watch.fresh_stream();
            Ok(())
        }
        .await;
        (answer, resumed)
    }
}

/// Issue #1371 / DET-PAP-357: recognise one gap's kept audio on a fresh
/// stream and put its words in place. Whether it yielded words.
pub(crate) async fn recognise_gap(
    speech: &dyn Speech,
    live: &Arc<Live>,
    style: ListeningStyle,
    seq: u64,
) -> Result<bool, String> {
    let gap = live
        .read(|core| core.timeline.gaps.iter().find(|g| g.seq == seq).cloned())
        .ok_or("This stretch is no longer marked as not transcribed.")?;
    if gap.end_sample > live.audio_len() {
        return Err("This stretch's audio was not kept.".into());
    }
    let audio = live.audio(gap.start_sample..gap.end_sample)?;
    let mut session =
        speech
            .open(Some(style), Opening::Again)
            .await
            .map_err(|error| match error {
                SpeechError::Busy => {
                    "Speech recognition is busy. Try again once listening has paused.".to_owned()
                }
                other => other.to_string(),
            })?;
    let mut fragments = Vec::new();
    let mut fed = 0u64;
    for piece in audio.chunks(FEED_SAMPLES as usize) {
        let texts = session.stream.feed(piece.to_vec()).await?;
        fed += piece.len() as u64;
        fragments.extend(texts.into_iter().map(|text| (text, fed)));
    }
    let tail = session.stream.finish().await?;
    if !tail.is_empty() {
        fragments.push((tail, fed));
    }
    drop(session);
    live.recognised_gap(seq, &fragments)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: usize = 16_000;

    /// A watch deciding by the loudness rule, as before issue #1385; the
    /// model still counts speech beside it.
    fn by_loudness(limit: u64) -> Watch {
        Watch::with(limit, VoiceBy::Loudness, crate::speech::voice::detector())
    }

    fn steps(text: u64, pad: u64, voiced: u64) -> StreamSteps {
        StreamSteps {
            text,
            pad,
            boundary: 0,
            voiced,
            committed: 0,
        }
    }

    #[test]
    fn ut_pap_835_stuck_detection() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-835
        // COUNTEREXAMPLE: a silent or quiet room restarts recognition, a
        // recogniser answering only "nothing yet" while people speak is never
        // restarted, or a quiet microphone is never voice.
        let loud = vec![0.1_f32; SECOND];
        let silent = vec![0.0_f32; SECOND];
        let nothing: Vec<String> = Vec::new();
        let tick = Duration::from_millis(5);

        // (a) Only "nothing yet" while voice is heard is stuck, with or
        // without speaker labels, whatever the speaker model reports.
        for labelled in [true, false] {
            let mut watch = by_loudness(3 * SECOND as u64);
            let mut total = steps(0, 0, 0);
            for second in 0..3 {
                assert!(!watch.stuck(), "only {second} s so far");
                total.pad += 12;
                watch.answered(&loud, &nothing, total, labelled, tick);
            }
            assert!(watch.stuck(), "labelled {labelled}");
            // A text step ends it.
            total.text += 1;
            watch.answered(&loud, &nothing, total, labelled, tick);
            assert!(!watch.stuck());
        }
        // Voice in less than half of the window is not stuck.
        let mut sparse = by_loudness(4 * SECOND as u64);
        for second in 0..8 {
            sparse.answered(
                if second % 4 == 0 { &loud } else { &silent },
                &nothing,
                steps(0, 12 * second, 0),
                true,
                tick,
            );
        }
        assert!(
            !sparse.stuck(),
            "a mostly silent room is not a stuck recogniser"
        );
        // A fresh stream starts its window again.
        let mut watch = by_loudness(2 * SECOND as u64);
        for _ in 0..2 {
            watch.answered(&loud, &nothing, steps(0, 0, 0), true, tick);
        }
        assert!(watch.stuck());
        watch.fresh_stream();
        assert!(!watch.stuck());
        watch.answered(&loud, &nothing, steps(0, 12, 0), true, tick);
        assert!(!watch.stuck(), "one second on the fresh stream");

        // (b) Voice is relative to the loudest so far: a quiet microphone at
        // -50 dBFS counts once it is the loudest, room noise a tenth below
        // the voices does not.
        let level = |db: f32| vec![10f32.powf(db / 20.0); SECOND];
        let mut quiet = by_loudness(2 * SECOND as u64);
        quiet.answered(&level(-50.0), &nothing, steps(0, 12, 0), false, tick);
        quiet.answered(&level(-50.0), &nothing, steps(0, 24, 0), false, tick);
        assert!(quiet.stuck(), "a quiet microphone is still voice");
        let mut room = by_loudness(2 * SECOND as u64);
        room.answered(
            &level(-20.0),
            &["\n[~00:00.000]  Hello".into()],
            steps(1, 11, 0),
            false,
            tick,
        );
        room.answered(&level(-45.0), &nothing, steps(1, 23, 0), false, tick);
        room.answered(&level(-45.0), &nothing, steps(1, 35, 0), false, tick);
        assert!(!room.stuck(), "noise far below the voices is not voice");
        let mut still = by_loudness(2 * SECOND as u64);
        for _ in 0..4 {
            still.answered(&silent, &nothing, steps(0, 12, 0), true, tick);
        }
        assert!(!still.stuck(), "silence is never stuck");
    }

    #[test]
    fn ut_pap_835_health_line() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-835
        // COUNTEREXAMPLE: the health line carries words, hides what the
        // recogniser answered, or is written more than once a minute.
        let mut watch = by_loudness(20 * SECOND as u64);
        let loud = vec![0.1_f32; SECOND];
        let mut total = steps(0, 0, 0);
        let mut lines = Vec::new();
        for second in 0..121u64 {
            total.text += 2;
            total.pad += 10;
            total.boundary += u64::from(second % 10 == 0);
            total.voiced += SECOND as u64 / 2;
            let quiet = [0.0; SECOND];
            watch.answered(
                if second % 2 == 0 { &loud } else { &quiet },
                &["secret words".into()],
                total,
                true,
                Duration::from_millis(second),
            );
            lines.extend(watch.health(5 * SECOND as u64));
        }
        assert_eq!(
            lines,
            vec![
                "stream health: 60 s audio, 30 s sound, 0 s speech, level -23 dBFS average, -20 dBFS peak, 720 recognised characters, steps 120 text, 600 nothing yet, 6 ends of speech, 30 s speaker voice, behind 5 s, looked stuck 0 s by speech, 0 s by loudness, voice by loudness, slowest step 59 ms".to_owned(),
                "stream health: 120 s audio, 60 s sound, 0 s speech, level -23 dBFS average, -20 dBFS peak, 1440 recognised characters, steps 240 text, 1200 nothing yet, 12 ends of speech, 60 s speaker voice, behind 5 s, looked stuck 0 s by speech, 0 s by loudness, voice by loudness, slowest step 119 ms".to_owned(),
            ]
        );
    }

    #[test]
    fn ut_pap_845_looked_stuck_is_logged() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-845
        // COUNTEREXAMPLE: the log cannot tell how long a stream heard voice
        // and answered nothing yet, once that no longer restarts it (issue #1381).
        let mut watch = by_loudness(20 * SECOND as u64);
        let loud = vec![0.1_f32; SECOND];
        let mut lines = Vec::new();
        for _ in 0..60 {
            watch.answered(&loud, &[], steps(0, 10, 0), false, Duration::from_millis(1));
            lines.extend(watch.health(0));
        }
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("steps 0 text, ")
                && lines[0].contains("looked stuck 0 s by speech, 41 s by loudness, "),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn ut_pap_832_health_states_the_level() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-832
        // COUNTEREXAMPLE: the health line hides how loud the microphone is,
        // so the microphone switches cannot be compared (issue #1369).
        let level = |db: f32| vec![10f32.powf(db / 20.0); SECOND];
        let nothing: Vec<String> = Vec::new();
        let mut watch = by_loudness(20 * SECOND as u64);
        for second in 0..60 {
            let db = if second < 30 { -50.0 } else { -56.0 };
            watch.answered(
                &level(db),
                &nothing,
                StreamSteps::default(),
                false,
                Duration::ZERO,
            );
        }
        let line = watch.health(0).unwrap();
        assert!(
            line.contains(" s speech, level -52 dBFS average, -50 dBFS peak, "),
            "{line}"
        );
        let mut silent = by_loudness(20 * SECOND as u64);
        for _ in 0..60 {
            silent.answered(
                &[0.0; SECOND],
                &nothing,
                StreamSteps::default(),
                false,
                Duration::ZERO,
            );
        }
        let line = silent.health(0).unwrap();
        assert!(
            line.contains("level -inf dBFS average, -inf dBFS peak"),
            "{line}"
        );
    }

    // The scripted engine exists only in debug builds (the Windows job tests a release build).
    #[cfg(debug_assertions)]
    mod restarts {
        use super::super::*;
        use crate::ambient::registry::AmbientSessions;
        use crate::ambient::session::{Action, SegmentReason};
        use crate::llm::speech::{ScriptStep, SpeechEngine};

        const SECOND: usize = 16_000;

        /// Scripted streams: `streams[0]` for the first, `streams[n + 1]` for
        /// the n-th restart (then silence); `again` for Recognise again.
        struct Scripted {
            engine: SpeechEngine,
            streams: Vec<Vec<ScriptStep>>,
            again: Vec<ScriptStep>,
            /// Openings after the first that fail.
            failing_opens: bool,
            opened: std::sync::Mutex<Vec<Opening>>,
        }

        impl Scripted {
            fn new(streams: Vec<Vec<ScriptStep>>) -> Self {
                Self {
                    engine: SpeechEngine::new(Arc::new(|_| {
                        Box::pin(async { Err("no model in unit tests".to_owned()) })
                    })),
                    streams,
                    again: Vec::new(),
                    failing_opens: false,
                    opened: Default::default(),
                }
            }
        }

        impl Speech for Scripted {
            fn open(&self, _style: Option<ListeningStyle>, opening: Opening) -> Opened<'_> {
                self.opened.lock().unwrap().push(opening);
                let script = match opening {
                    Opening::First => self.streams.first().cloned(),
                    Opening::Restart(n) => self.streams.get(n + 1).cloned(),
                    Opening::Again => Some(self.again.clone()),
                };
                let fail = self.failing_opens && opening != Opening::First;
                Box::pin(async move {
                    if fail {
                        return Err(SpeechError::Unavailable(
                            "the worker did not come back".into(),
                        ));
                    }
                    self.engine.scripted_listening(script.unwrap_or_default())
                })
            }
            fn prepare(&self, _style: Option<ListeningStyle>) -> Prepared<'_> {
                Box::pin(async { Ok(()) })
            }
        }

        fn text(words: &str) -> ScriptStep {
            ScriptStep::Texts(vec![words.to_owned()])
        }
        fn waiting(words: &str) -> ScriptStep {
            ScriptStep::Step {
                texts: Vec::new(),
                waiting: words.to_owned(),
                voiced: false,
                fail: false,
            }
        }
        fn fail() -> ScriptStep {
            ScriptStep::Step {
                texts: Vec::new(),
                waiting: String::new(),
                voiced: false,
                fail: true,
            }
        }
        fn quiet() -> ScriptStep {
            ScriptStep::Texts(Vec::new())
        }

        fn listening() -> (tempfile::TempDir, Arc<Live>) {
            let dir = tempfile::tempdir().unwrap();
            let live = AmbientSessions::default()
                .open("fp", dir.path(), "doc", 0, true, None)
                .unwrap();
            // The pause clock is not under test here (UT-PAP-852).
            live.set_voice(VoiceBy::Loudness);
            live.act(Action::Start).unwrap().unwrap();
            (dir, live)
        }

        /// Store `seconds` of silence, run the recogniser to Stop with the
        /// loudness rule deciding (every failed stretch is marked, as before
        /// issue #1385), and return the transcript's words and the scripted
        /// openings.
        async fn recognise(
            speech: Scripted,
            seconds: usize,
        ) -> (tempfile::TempDir, Arc<Live>, Vec<Opening>, Option<String>) {
            recognise_audio(speech, &vec![0.0; seconds * SECOND], VoiceBy::Loudness).await
        }

        /// Store `audio`, run the recogniser to Stop with `by` deciding.
        async fn recognise_audio(
            speech: Scripted,
            audio: &[f32],
            by: VoiceBy,
        ) -> (tempfile::TempDir, Arc<Live>, Vec<Opening>, Option<String>) {
            let (dir, live) = listening();
            let speech = Arc::new(speech);
            let session = speech
                .engine
                .scripted_listening(speech.streams[0].clone())
                .unwrap();
            let mut recogniser = Recogniser::new(
                speech.clone(),
                Target::Ambient(live.clone()),
                session,
                Some(ListeningStyle::Attributed),
            );
            let detector = crate::speech::voice::detector().filter(|_| by == VoiceBy::Model);
            recogniser.watch = Watch::with(stuck_samples(), by, detector);
            for second in audio.chunks(SECOND) {
                assert!(live.accept_audio(second).unwrap());
            }
            let (orders, order_rx) = mpsc::unbounded_channel();
            let (_gaps, gap_rx) = mpsc::unbounded_channel();
            let (heard_tx, mut heard) = mpsc::unbounded_channel();
            orders.send(Order::Stop).unwrap();
            recogniser.run(order_rx, gap_rx, heard_tx).await;
            let mut failed = None;
            while let Ok(said) = heard.try_recv() {
                if let Heard::Failed(fact) = said {
                    failed = Some(fact);
                }
            }
            let opened = speech.opened.lock().unwrap().clone();
            (dir, live, opened, failed)
        }

        fn words(live: &Live) -> String {
            live.read(|core| {
                core.timeline
                    .turns
                    .iter()
                    .map(|t| t.text.trim().to_owned())
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
        }

        #[tokio::test]
        async fn ut_pap_834_no_restart_on_a_schedule() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-834
            // COUNTEREXAMPLE: listening still starts afresh at 25 or 29
            // minutes (issue #1131's bound).
            let mut script = vec![text("\n[~00:00.000 · Speaker 1]  Hello")];
            script.extend((0..1900).map(|_| quiet()));
            script.push(text(" still here"));
            let (_dir, live, opened, failed) = recognise(Scripted::new(vec![script]), 1902).await;
            assert_eq!(failed, None);
            assert!(opened.is_empty(), "one stream for 31 minutes: {opened:?}");
            assert_eq!(words(&live), "Hello still here");
            assert_eq!(live.read(|c| c.timeline.segments.len()), 1);
        }

        #[tokio::test]
        async fn ut_pap_834_a_failure_resumes_from_the_last_words() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-834
            // COUNTEREXAMPLE: a crashed worker pauses listening, or the words
            // still waiting for attribution at the failure are lost or doubled.
            let first = vec![
                text("\n[~00:00.000 · Speaker 1]  First"),
                waiting(" second words"),
                fail(),
            ];
            let resumed = vec![
                text("\n[~00:00.200 · Speaker 1]  second words"),
                text(" and more"),
            ];
            let (_dir, live, opened, failed) =
                recognise(Scripted::new(vec![first, resumed]), 4).await;
            assert_eq!(failed, None);
            assert_eq!(opened, vec![Opening::Restart(0)]);
            assert_eq!(words(&live), "First | second words and more");
            let continued = live.read(|c| c.timeline.segments[1].clone());
            assert_eq!(continued.reason, SegmentReason::Continued);
            assert_eq!(
                continued.start_sample, SECOND as u64,
                "from the last committed words"
            );
            // Fragments are timed at the recogniser's cursor, not the clock.
            let turn = live.read(|c| c.timeline.turns[1].clone());
            assert_eq!(turn.end_sample, 3 * SECOND as u64);
            assert_eq!(live.phase(), crate::ambient::session::Phase::Listening);
        }

        #[tokio::test]
        async fn ut_pap_834_the_same_stretch_failing_twice_becomes_a_gap() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-834
            // COUNTEREXAMPLE: a stretch that keeps failing restarts forever.
            let first = vec![text("\n[~00:00.000 · Speaker 1]  Before"), quiet(), fail()];
            let again = vec![quiet(), fail()];
            let after = vec![text("\n[~00:00.000 · Speaker 1]  After")];
            let (_dir, live, opened, failed) =
                recognise(Scripted::new(vec![first, again, after]), 5).await;
            assert_eq!(failed, None);
            assert_eq!(opened, vec![Opening::Restart(0), Opening::Restart(1)]);
            let gaps = live.read(|c| c.timeline.gaps.clone());
            assert_eq!(gaps.len(), 1);
            assert_eq!(
                (gaps[0].start_sample, gaps[0].end_sample),
                (SECOND as u64, 2 * SECOND as u64)
            );
            assert_eq!(words(&live), "Before | After");
        }

        #[tokio::test(start_paused = true)]
        async fn ut_pap_834_no_new_stream_keeps_a_gap_and_fails() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-834
            // COUNTEREXAMPLE: the unrecognised rest vanishes, or listening
            // keeps showing Listening with nothing behind it.
            let mut speech =
                Scripted::new(vec![vec![text("\n[~00:00.000 · Speaker 1]  Kept"), fail()]]);
            speech.failing_opens = true;
            let (_dir, live, opened, failed) = recognise(speech, 4).await;
            assert_eq!(opened.len(), 3, "three attempts");
            assert_eq!(failed.as_deref(), Some("the worker did not come back"));
            let gaps = live.read(|c| c.timeline.gaps.clone());
            assert_eq!(
                (gaps[0].start_sample, gaps[0].end_sample),
                (SECOND as u64, 4 * SECOND as u64)
            );
            assert_eq!(words(&live), "Kept");
        }

        #[tokio::test]
        async fn ut_pap_845_silence_is_not_a_gap() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-845
            // COUNTEREXAMPLE: a listening stream that hears voice and answers
            // nothing yet is restarted, replays and falls behind, or its
            // stretch is marked as not transcribed (issue #1381).
            let (_dir, live) = listening();
            let mut script = vec![text("\n[~00:00.000 · Speaker 1]  Before")];
            script.extend((0..70).map(|_| quiet()));
            script.push(text(" after"));
            let speech = Arc::new(Scripted::new(vec![script]));
            let session = speech
                .engine
                .scripted_listening(speech.streams[0].clone())
                .unwrap();
            let mut recogniser = Recogniser::new(
                speech.clone(),
                Target::Ambient(live.clone()),
                session,
                Some(ListeningStyle::Attributed),
            );
            recogniser.watch = super::by_loudness(stuck_samples());
            // Loud throughout: every second counts as voice.
            for _ in 0..72 {
                assert!(live.accept_audio(&[0.1; SECOND]).unwrap());
            }
            let (orders, order_rx) = mpsc::unbounded_channel();
            let (_gaps, gap_rx) = mpsc::unbounded_channel();
            let (heard_tx, mut heard) = mpsc::unbounded_channel();
            orders.send(Order::Stop).unwrap();
            recogniser.run(order_rx, gap_rx, heard_tx).await;
            while let Ok(said) = heard.try_recv() {
                assert!(!matches!(said, Heard::Failed(_)), "listening went on");
            }
            assert!(
                speech.opened.lock().unwrap().is_empty(),
                "one stream throughout"
            );
            assert!(
                live.read(|c| c.timeline.gaps.is_empty()),
                "no stretch is marked"
            );
            assert_eq!(
                live.read(|c| c.timeline.segments.len()),
                1,
                "no fresh start"
            );
            assert_eq!(words(&live), "Before after");
        }

        #[tokio::test]
        async fn ut_pap_834_audio_stored_meanwhile_is_all_recognised() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-834
            // COUNTEREXAMPLE: audio that arrives while recognition restarts or
            // runs behind is never fed.
            let (_dir, live) = listening();
            let speech = Arc::new(Scripted::new(vec![
                vec![fail()],
                (0..10).map(|i| text(&format!(" w{i}"))).collect(),
            ]));
            let session = speech
                .engine
                .scripted_listening(speech.streams[0].clone())
                .unwrap();
            let recogniser = Recogniser::new(
                speech.clone(),
                Target::Ambient(live.clone()),
                session,
                Some(ListeningStyle::Attributed),
            );
            let (orders, order_rx) = mpsc::unbounded_channel();
            let (_gaps, gap_rx) = mpsc::unbounded_channel();
            let (heard_tx, _heard) = mpsc::unbounded_channel();
            let running = tokio::spawn(recogniser.run(order_rx, gap_rx, heard_tx));
            for _ in 0..10 {
                live.accept_audio(&[0.1; SECOND]).unwrap();
                orders.send(Order::Stored).unwrap();
                tokio::task::yield_now().await;
            }
            orders.send(Order::Stop).unwrap();
            running.await.unwrap();
            let text = words(&live);
            for i in 0..10 {
                assert!(text.contains(&format!("w{i}")), "w{i} in {text}");
            }
        }

        /// Composer dictation fed `audio` second by second while its stream
        /// answers only "nothing yet"; the openings after the first.
        async fn dictate(audio: &[f32], by: VoiceBy) -> Vec<Opening> {
            let speech = Arc::new(Scripted::new(vec![vec![quiet(); 200]]));
            let target = Arc::new(std::sync::Mutex::new(Vec::new()));
            let session = speech
                .engine
                .scripted_listening(speech.streams[0].clone())
                .unwrap();
            let mut recogniser = Recogniser::new(
                speech.clone(),
                Target::Dictation(target.clone()),
                session,
                None,
            );
            recogniser.watch =
                Watch::with(20 * SECOND as u64, by, crate::speech::voice::detector());
            let (orders, order_rx) = mpsc::unbounded_channel();
            let (_gaps, gap_rx) = mpsc::unbounded_channel();
            let (heard_tx, _heard) = mpsc::unbounded_channel();
            let running = tokio::spawn(recogniser.run(order_rx, gap_rx, heard_tx));
            // A dictation that gave up (words that kept failing) takes no more.
            for second in audio.chunks(SECOND) {
                target.lock().unwrap().extend_from_slice(second);
                if orders.send(Order::Stored).is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let _ = orders.send(Order::Stop);
            running.await.unwrap();
            let opened = speech.opened.lock().unwrap().clone();
            opened
        }

        #[tokio::test]
        async fn ut_pap_851_stuck_by_the_chosen_signal() {
            // CONFORMANCE: REQ-PAP-164 / UT-PAP-851
            // COUNTEREXAMPLE: a fan restarts dictation while the model
            // decides, the loudness rule can no longer be chosen, or the log
            // does not show both signals (issue #1385).
            use crate::speech::voice::tests::{noise, recording};
            let fan = noise(60 * SECOND, -45.0, true);
            assert!(
                dictate(&fan, VoiceBy::Model).await.is_empty(),
                "noise is no speech"
            );
            assert!(
                !dictate(&fan, VoiceBy::Loudness).await.is_empty(),
                "the loudness rule restarts on the same noise, as before"
            );
            let speech = recording("tests/fixtures/dictation-pause-fixture.wav");
            let talking: Vec<f32> = speech.iter().copied().cycle().take(60 * SECOND).collect();
            assert!(
                !dictate(&talking, VoiceBy::Model).await.is_empty(),
                "speech without words is stuck"
            );
            // Both signals in the health line.
            let mut watch = Watch::with(
                20 * SECOND as u64,
                VoiceBy::Model,
                crate::speech::voice::detector(),
            );
            let mut lines = Vec::new();
            for second in fan.chunks(SECOND) {
                watch.answered(second, &[], super::steps(0, 12, 0), false, Duration::ZERO);
                lines.extend(watch.health(0));
            }
            assert_eq!(lines.len(), 1);
            assert!(
                lines[0].contains(", 0 s speech, ")
                    && lines[0]
                        .contains("looked stuck 0 s by speech, 41 s by loudness, voice by model, "),
                "{}",
                lines[0]
            );
        }

        #[tokio::test]
        async fn ut_pap_853_gap_only_over_speech() {
            // CONFORMANCE: REQ-PAP-363 / UT-PAP-853
            // COUNTEREXAMPLE: a silent stretch is marked as not transcribed
            // while the model decides, or a stretch with speech is not
            // (issue #1385).
            let script = || {
                Scripted::new(vec![
                    vec![text("\n[~00:00.000 · Speaker 1]  Before"), quiet(), fail()],
                    vec![quiet(), fail()],
                    vec![text("\n[~00:00.000 · Speaker 1]  After")],
                ])
            };
            let gaps = |live: &Live| live.read(|c| c.timeline.gaps.len());
            let silence = vec![0.0; 5 * SECOND];
            let (_d, live, _, failed) = recognise_audio(script(), &silence, VoiceBy::Model).await;
            assert_eq!(failed, None);
            assert_eq!(gaps(&live), 0, "nothing was said in it");
            assert_eq!(words(&live), "Before | After");
            let (_d, live, _, _) = recognise_audio(script(), &silence, VoiceBy::Loudness).await;
            assert_eq!(gaps(&live), 1, "the loudness rule marks it, as before");
            let speech =
                crate::speech::voice::tests::recording("tests/fixtures/dictation-fixture.wav");
            let talking: Vec<f32> = speech.iter().copied().cycle().take(5 * SECOND).collect();
            for by in [VoiceBy::Model, VoiceBy::Loudness] {
                let (_d, live, _, _) = recognise_audio(script(), &talking, by).await;
                assert_eq!(gaps(&live), 1, "{by:?}: words were said in it");
            }
        }

        #[tokio::test]
        async fn ut_pap_837_dictation_resumes_from_the_last_words() {
            // CONFORMANCE: REQ-PAP-164 / UT-PAP-837
            // COUNTEREXAMPLE: a worker failure ends composer dictation with an
            // error, or the words said around it are lost or doubled.
            let speech = Arc::new(Scripted::new(vec![
                vec![text(" Hello"), waiting(" there"), fail()],
                vec![text(" there,"), text(" friend.")],
            ]));
            let audio = Arc::new(std::sync::Mutex::new(Vec::new()));
            let session = speech
                .engine
                .scripted_listening(speech.streams[0].clone())
                .unwrap();
            let recogniser = Recogniser::new(
                speech.clone(),
                Target::Dictation(audio.clone()),
                session,
                None,
            );
            let (orders, order_rx) = mpsc::unbounded_channel();
            let (_gaps, gap_rx) = mpsc::unbounded_channel();
            let (heard_tx, mut heard) = mpsc::unbounded_channel();
            let running = tokio::spawn(recogniser.run(order_rx, gap_rx, heard_tx));
            for _ in 0..4 {
                audio.lock().unwrap().extend_from_slice(&[0.1; SECOND]);
                orders.send(Order::Stored).unwrap();
                tokio::task::yield_now().await;
            }
            orders.send(Order::Stop).unwrap();
            running.await.unwrap();
            let mut said = String::new();
            let mut done = false;
            while let Ok(message) = heard.try_recv() {
                match message {
                    Heard::Text(text) => said.push_str(&text),
                    Heard::Done(tail) => {
                        said.push_str(&tail);
                        done = true;
                    }
                    Heard::Failed(fact) => panic!("dictation failed: {fact}"),
                    Heard::Behind(_) => {}
                }
            }
            assert!(done, "Stop drains, finishes and answers done");
            assert_eq!(said, " Hello there, friend.");
            assert_eq!(
                speech.opened.lock().unwrap().clone(),
                vec![Opening::Restart(0)]
            );
        }
    }
}
