//! The speech resident (DET-PAP-152, REQ-PAP-170, DD-119).
//!
//! DD-119's restructure of the engine layer: from "one resident model
//! behind one permit" to per-role residents. The chat resident
//! (`NativeEngine`, mistralrs.rs) keeps exactly its semantics — one chat
//! model, one permit, turns serialized. This module is the second
//! resident: its own slot, its own one-session admission, and **no
//! reference of any kind to the chat engine or its permit** — neither
//! admission can observe the other, which is REQ-PAP-170's no-cross-waiting
//! property made structural. UT-PAP-196 pins both the behaviour and, by
//! source scan, the absence of any such reference.
//!
//! The model loads lazily at the first dictation session and stays resident
//! (an author who never dictates pays no memory); exactly one session runs
//! at a time — a healthy concurrent attempt is refused `Busy`, while a
//! retained Start may wait for an obsolete permit during worker recovery —
//! because the model's audio state is engine-global (DD-114) and one author
//! has one microphone. The session speaks through the `SpeechStream` seam: the real
//! implementation is the fork's incremental session (DET-PAP-153); the
//! channel evidence (IT-PAP-098) substitutes a deterministic one behind the
//! same seam.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::speech::acquire::ServingModel;

/// Startup-selected precision for the one speech resident (DD-113).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpeechProfile {
    #[default]
    Accurate,
    Efficient,
}

/// The boxed-future shape every async seam in this module uses, because a
/// `dyn` trait cannot carry `async fn` directly.
pub type SpeechFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// One live transcription: feed PCM as it arrives, collect committed text,
/// finish the utterance. Committed means committed — nothing a stream
/// returns is ever revised (DD-117).
pub trait SpeechStream: Send {
    /// Append captured 16 kHz mono f32 samples; returns whatever text the
    /// model committed since the last call, in order.
    fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>>;
    /// The author stopped: transcribe the spoken tail and close.
    fn finish(&mut self) -> SpeechFuture<'_, String>;
    /// Issue #1098 / DET-PAP-344: recognised text not yet attributed to a
    /// speaker, shown but never stored. Empty for every other stream.
    fn waiting(&self) -> String {
        String::new()
    }
    /// Issue #1371 / DET-PAP-357: what the recogniser produced so far.
    fn steps(&self) -> StreamSteps {
        StreamSteps::default()
    }
}

/// Issue #1371 / DET-PAP-357: a stream's cumulative recognition counts. The
/// decoder's steps by kind (one per 80 ms audio token), the samples in which
/// the speaker model heard a voice (speaker labels only), and the stream
/// sample up to which its text is committed: audio after it has produced no
/// text yet, so a fresh stream resumes there. Never any words.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StreamSteps {
    pub text: u64,
    pub pad: u64,
    pub boundary: u64,
    pub voiced: u64,
    pub committed: u64,
}

impl StreamSteps {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A loaded speech checkpoint: knows which revision it is and can open the
/// one session at a time the engine admits. Opening is async because the
/// real implementation reaches into the fork's engine (DET-PAP-153).
pub trait SpeechModel: Send + Sync {
    fn revision(&self) -> &str;
    fn is_ready(&self) -> bool {
        true
    }
    fn failure(&self) -> Option<String> {
        None
    }
    fn open_listening(&self, _path: std::path::PathBuf) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async {
            Err("Speaker-aware listening is unavailable in this speech engine.".into())
        })
    }
    /// Issue #1098 / DET-PAP-344: timed listening without the speaker model.
    fn open_unlabelled(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async { Err("Listening is unavailable in this speech engine.".into()) })
    }
    fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>>;
}

/// Issue #1098 / DET-PAP-344: how a listening session labels its text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListeningStyle {
    /// REQ-PAP-351: speaker-attributed runs (composer listening, ambient on).
    #[default]
    Attributed,
    /// Diarization off: timed paragraphs without speaker labels.
    Unlabelled,
}
impl ListeningStyle {
    pub fn is_attributed(&self) -> bool {
        *self == Self::Attributed
    }
}

/// Issue #1092 / #1098 (debug fixture): one scripted feed reply — its
/// fragments, optionally with the text still waiting for attribution.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
pub enum ScriptStep {
    Texts(Vec<String>),
    Step {
        texts: Vec<String>,
        #[serde(default)]
        waiting: String,
        /// Issue #1371: the fed audio counts as voice heard by the speaker model.
        #[serde(default)]
        voiced: bool,
        /// Issue #1371: this feed fails, as a crashed or erroring recogniser.
        #[serde(default)]
        fail: bool,
    },
}

/// The load seam: given what the lifecycle says may serve (DET-PAP-150's
/// `serving`), produce a loaded model. The real loader reads the local
/// snapshot directory — never a repository id, so loading is offline by
/// construction and can never fetch what acquisition did not stage.
pub type SpeechLoader =
    Arc<dyn Fn(ServingModel) -> SpeechFuture<'static, Arc<dyn SpeechModel>> + Send + Sync>;

#[derive(Debug)]
pub enum SpeechError {
    /// Nothing is servable right now — the control should not have been
    /// visible; refuse before touching the load seam.
    NotReady,
    /// One healthy session already holds the permit. Refused immediately;
    /// only recovery behind an obsolete failed route may wait.
    Busy,
    /// Loading or opening failed, with the fact.
    Unavailable(String),
}

impl std::fmt::Display for SpeechError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpeechError::NotReady => write!(f, "dictation is not ready on this machine"),
            SpeechError::Busy => write!(f, "a dictation session is already running"),
            SpeechError::Unavailable(fact) => write!(f, "{fact}"),
        }
    }
}

/// One dictation in flight: the stream, and the permit that is the whole
/// one-session bound — dropped with the session, releasing the engine.
pub struct DictationSession {
    pub stream: Box<dyn SpeechStream>,
    _permit: OwnedSemaphorePermit,
}

pub struct SpeechEngine {
    loader: SpeechLoader,
    slot: Mutex<Option<Arc<dyn SpeechModel>>>,
    session: Arc<Semaphore>,
    /// Synchronous reference for readiness without waiting on the load lock.
    /// The resident model reports unavailable while its worker recovers.
    warm_key: std::sync::RwLock<Option<Arc<dyn SpeechModel>>>,
    /// Issue #1092: whether listening needs the pinned REQ-PAP-351 speaker
    /// model fetched first (the production engine; never a test seam).
    listening_preparation: bool,
    /// Monotonic generation bumped when switching between Voxtral and Nemotron.
    switch_gen: std::sync::atomic::AtomicU64,
}

impl SpeechEngine {
    pub fn new(loader: SpeechLoader) -> Self {
        Self {
            loader,
            slot: Mutex::new(None),
            session: Arc::new(Semaphore::new(1)),
            warm_key: std::sync::RwLock::new(None),
            listening_preparation: false,
            switch_gen: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.session.available_permits() == 0
    }

    pub fn begin_switch(&self) -> u64 {
        self.switch_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    pub fn is_current_switch(&self, generation: u64) -> bool {
        self.switch_gen.load(std::sync::atomic::Ordering::SeqCst) == generation
    }

    pub fn invalidate_warm(&self) {
        if let Ok(mut key) = self.warm_key.write() {
            *key = None;
        }
    }

    pub async fn unload(&self) {
        self.invalidate_warm();
        let mut slot = self.slot.lock().await;
        *slot = None;
        self.invalidate_warm();
    }

    pub fn prepares_listening(&self) -> bool {
        self.listening_preparation
    }

    /// Load the served checkpoint into memory ahead of any press
    /// (REQ-PAP-170's eager rule, owner decision 2026-07-29). Idempotent
    /// per revision; a swap re-warms the successor while the loaded
    /// predecessor keeps serving sessions.
    pub async fn warm(&self, serving: ServingModel) -> Result<(), String> {
        let mut slot = self.slot.lock().await;
        let already = slot
            .as_ref()
            .map(|loaded| loaded.revision() == serving.revision)
            .unwrap_or(false);
        if !already {
            let loaded = (self.loader)(serving.clone()).await?;
            *slot = Some(loaded);
        }
        if let Ok(mut key) = self.warm_key.write() {
            *key = slot.clone();
        }
        Ok(())
    }

    /// Whether ANY checkpoint is loaded — deliberately not revision-exact:
    /// during a swap the loaded predecessor still serves (REQ-PAP-167), so
    /// the microphone must not blink while the successor warms.
    pub fn is_warm(&self) -> bool {
        self.warm_key
            .read()
            .map(|key| key.as_ref().is_some_and(|model| model.is_ready()))
            .unwrap_or(false)
    }

    pub fn failure(&self) -> Option<String> {
        self.warm_key
            .read()
            .ok()
            .and_then(|model| model.as_ref().and_then(|model| model.failure()))
    }

    /// The production engine: the fork's incremental session interface
    /// (DET-PAP-153) behind the load seam, building from the served local
    /// snapshot. A build without native inference states the fact instead —
    /// dictation does not degrade to anything else (REQ-PAP-164).
    ///
    /// Under `PAPYRUS_SPEECH_TEST_PIN` — the loopback-fixture evidence of
    /// DET-PAP-149, whose staged bytes are not a loadable model — the
    /// loader is a stub that warms instantly and refuses to hear, so the
    /// lifecycle evidence drives appearance and updates while transcription
    /// evidence stays with the real checkpoint.
    pub fn native() -> Self {
        Self::native_with_profile(SpeechProfile::Accurate)
    }

    fn use_test_pin_stub(allow_test_overrides: bool, test_pin_present: bool) -> bool {
        allow_test_overrides && test_pin_present
    }

    pub fn native_with_profile(profile: SpeechProfile) -> Self {
        if Self::use_test_pin_stub(
            crate::secrets::test_overrides_permitted(),
            std::env::var_os("PAPYRUS_SPEECH_TEST_PIN").is_some(),
        ) {
            return Self::new(evidence_stub_loader());
        }
        Self::native_production(profile)
    }

    #[cfg(feature = "native-inference")]
    fn native_production(profile: SpeechProfile) -> Self {
        Self {
            listening_preparation: true,
            ..Self::new(super::speech_native::loader(profile))
        }
    }

    #[cfg(not(feature = "native-inference"))]
    fn native_production(_profile: SpeechProfile) -> Self {
        Self::new(Arc::new(
            |serving: ServingModel| -> SpeechFuture<'static, Arc<dyn SpeechModel>> {
                Box::pin(async move {
                    Err(format!(
                        "this build carries no local inference engine, so it cannot open {}",
                        serving.revision
                    ))
                })
            },
        ))
    }

    /// Admit at most one session, load lazily, reload only between sessions
    /// on a revision change (the swap of DET-PAP-150 step 5 lands here).
    pub async fn start_session(
        &self,
        serving: Option<ServingModel>,
    ) -> Result<DictationSession, SpeechError> {
        self.start_session_mode(serving, None).await
    }

    pub async fn start_session_mode(
        &self,
        serving: Option<ServingModel>,
        listening: Option<ListeningStyle>,
    ) -> Result<DictationSession, SpeechError> {
        let Some(serving) = serving else {
            return Err(SpeechError::NotReady);
        };
        let permit = match self.session.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) if !self.is_warm() => self
                .session
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| SpeechError::Busy)?,
            Err(_) => return Err(SpeechError::Busy),
        };
        let mut slot = self.slot.lock().await;
        let matches = slot
            .as_ref()
            .map(|loaded| loaded.revision() == serving.revision)
            .unwrap_or(false);
        if !matches {
            let loaded = (self.loader)(serving.clone())
                .await
                .map_err(SpeechError::Unavailable)?;
            *slot = Some(loaded);
            if let Ok(mut key) = self.warm_key.write() {
                *key = slot.clone();
            }
        }
        let model = slot.as_ref().expect("slot filled above").clone();
        drop(slot);
        let stream = match listening {
            Some(ListeningStyle::Attributed) => {
                model
                    .open_listening(crate::speech::listening::model_path())
                    .await
            }
            Some(ListeningStyle::Unlabelled) => model.open_unlabelled().await,
            None => model.open_stream().await,
        }
        .map_err(SpeechError::Unavailable)?;
        Ok(DictationSession {
            stream,
            _permit: permit,
        })
    }
}

/// Issue #1092 / ST-PAP-312 (debug builds only): a scripted listening stream
/// for the browser system suite, which has no speech checkpoint. It still
/// takes the engine's one-session permit; each fed batch returns the next
/// list of REQ-PAP-351 formatted fragments, then silence.
#[cfg(debug_assertions)]
impl SpeechEngine {
    pub fn scripted_listening(
        &self,
        script: Vec<ScriptStep>,
    ) -> Result<DictationSession, SpeechError> {
        struct Scripted {
            steps: std::collections::VecDeque<ScriptStep>,
            waiting: String,
            fed: u64,
            counts: StreamSteps,
        }
        impl SpeechStream for Scripted {
            fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
                let (texts, waiting, voiced, fail) = match self.steps.pop_front() {
                    Some(ScriptStep::Texts(texts)) => (texts, String::new(), false, false),
                    Some(ScriptStep::Step {
                        texts,
                        waiting,
                        voiced,
                        fail,
                    }) => (texts, waiting, voiced, fail),
                    None => (Vec::new(), String::new(), false, false),
                };
                // Issue #1371: one decoder step per 80 ms; a feed with text
                // counts one text step, the rest are "nothing yet".
                let samples = pcm.len() as u64;
                let steps = (samples / 1280).max(1);
                let text = u64::from(!texts.is_empty());
                self.fed += samples;
                self.counts.text += text;
                self.counts.pad += steps - text;
                if voiced {
                    self.counts.voiced += samples;
                }
                if !texts.is_empty() && waiting.is_empty() {
                    self.counts.committed = self.fed;
                }
                self.waiting = waiting;
                Box::pin(async move {
                    if fail {
                        return Err("scripted recognition failure".into());
                    }
                    Ok(texts)
                })
            }
            fn finish(&mut self) -> SpeechFuture<'_, String> {
                Box::pin(async { Ok(String::new()) })
            }
            fn waiting(&self) -> String {
                self.waiting.clone()
            }
            fn steps(&self) -> StreamSteps {
                self.counts
            }
        }
        let permit = self
            .session
            .clone()
            .try_acquire_owned()
            .map_err(|_| SpeechError::Busy)?;
        Ok(DictationSession {
            stream: Box::new(Scripted {
                steps: script.into(),
                waiting: String::new(),
                fed: 0,
                counts: StreamSteps::default(),
            }),
            _permit: permit,
        })
    }
}

/// The loader the loopback-fixture evidence substitutes: warm succeeds so
/// the lifecycle surfaces behave exactly as with a real checkpoint, and a
/// session states the fact — fixture bytes cannot hear.
fn evidence_stub_loader() -> SpeechLoader {
    struct StubModel {
        revision: String,
    }
    impl SpeechModel for StubModel {
        fn revision(&self) -> &str {
            &self.revision
        }
        fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
            Box::pin(async move {
                Err("the substituted evidence pin cannot hear; transcription evidence runs on the real checkpoint".to_string())
            })
        }
    }
    Arc::new(
        |serving: ServingModel| -> SpeechFuture<'static, Arc<dyn SpeechModel>> {
            Box::pin(async move {
                Ok(Arc::new(StubModel {
                    revision: serving.revision,
                }) as Arc<dyn SpeechModel>)
            })
        },
    )
}

/// The capture-rate adapter (DET-PAP-154). The page asks its AudioContext
/// for 16 kHz, but an implementation may decline the hint — Firefox feeds
/// the microphone at device rate — so the first frame declares the true
/// rate and this adapter makes the stream 16 kHz mono on the server,
/// statefully across chunks, through the same rubato resampler the
/// inference graph already carries. Passthrough when the rate is already
/// 16 kHz; a refusal with the fact when the declared rate is outside the
/// window a microphone plausibly produces.
pub struct RateAdapter {
    inner: Option<ResampleState>,
}

struct ResampleState {
    resampler: rubato::Async<f32>,
    pending: Vec<f32>,
    /// Output frames still to drop: rubato's start-up delay. Dropping it
    /// keeps the 16 kHz stream aligned with the capture, as before rubato 1.0.
    delay: usize,
}

/// Fixed input chunk the streaming resampler consumes per pass.
const RESAMPLE_CHUNK: usize = 1024;
/// The model's input rate (the pinned checkpoint's `sampling_rate`).
pub const TARGET_RATE: u32 = 16_000;

impl RateAdapter {
    pub fn new(declared_rate: u32) -> Result<Self, String> {
        use rubato::Resampler;
        if declared_rate == TARGET_RATE {
            return Ok(Self { inner: None });
        }
        if !(8_000..=384_000).contains(&declared_rate) {
            return Err(format!(
                "the page declared a capture rate of {declared_rate} Hz, which no microphone produces"
            ));
        }
        let params = rubato::SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: Some(0.95),
            interpolation: rubato::SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: rubato::WindowFunction::BlackmanHarris2,
        };
        let resampler = rubato::Async::<f32>::new_sinc(
            f64::from(TARGET_RATE) / f64::from(declared_rate),
            1.0,
            &params,
            RESAMPLE_CHUNK,
            1,
            rubato::FixedAsync::Input,
        )
        .map_err(|error| format!("cannot prepare the {declared_rate} Hz capture: {error}"))?;
        let delay = resampler.output_delay();
        Ok(Self {
            inner: Some(ResampleState {
                resampler,
                pending: Vec::new(),
                delay,
            }),
        })
    }

    /// Feed captured samples; returns 16 kHz samples ready for the model.
    /// Stateful across calls: the resampler keeps its own history, and a
    /// sub-chunk remainder waits for the next frame.
    pub fn push(&mut self, samples: &[f32]) -> Result<Vec<f32>, String> {
        let Some(state) = self.inner.as_mut() else {
            return Ok(samples.to_vec());
        };
        state.pending.extend_from_slice(samples);
        let mut out = Vec::new();
        while state.pending.len() >= RESAMPLE_CHUNK {
            let chunk: Vec<f32> = state.pending.drain(..RESAMPLE_CHUNK).collect();
            state
                .resample_chunk(&chunk, &mut out)
                .map_err(|error| format!("resampling the capture failed: {error}"))?;
        }
        Ok(out)
    }

    /// The author stopped: drain whatever remains below one chunk, padded
    /// with silence to a full chunk, which also flushes the filter history.
    pub fn flush(&mut self) -> Result<Vec<f32>, String> {
        let Some(state) = self.inner.as_mut() else {
            return Ok(Vec::new());
        };
        let mut tail: Vec<f32> = std::mem::take(&mut state.pending);
        tail.resize(RESAMPLE_CHUNK, 0.0);
        let mut out = Vec::new();
        state
            .resample_chunk(&tail, &mut out)
            .map_err(|error| format!("resampling the capture tail failed: {error}"))?;
        Ok(out)
    }
}

impl ResampleState {
    /// Resample one full chunk into `out`, dropping what remains of the
    /// start-up delay.
    fn resample_chunk(&mut self, chunk: &[f32], out: &mut Vec<f32>) -> Result<(), String> {
        use rubato::audioadapter_buffers::direct::InterleavedSlice;
        use rubato::Resampler;
        let input = InterleavedSlice::new(chunk, 1, chunk.len()).map_err(|e| e.to_string())?;
        let produced = self
            .resampler
            .process(&input, None)
            .map_err(|e| e.to_string())?
            .take_data();
        let skip = self.delay.min(produced.len());
        self.delay -= skip;
        out.extend_from_slice(&produced[skip..]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct FakeStream;
    impl SpeechStream for FakeStream {
        fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
            Box::pin(async move { Ok(vec![format!("heard {} samples", pcm.len())]) })
        }
        fn finish(&mut self) -> SpeechFuture<'_, String> {
            Box::pin(async move { Ok("tail".into()) })
        }
    }

    struct FakeModel {
        revision: String,
    }
    impl SpeechModel for FakeModel {
        fn revision(&self) -> &str {
            &self.revision
        }
        fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
            Box::pin(async move { Ok(Box::new(FakeStream) as Box<dyn SpeechStream>) })
        }
    }

    fn counting_loader(loads: Arc<AtomicUsize>) -> SpeechLoader {
        Arc::new(
            move |serving: ServingModel| -> SpeechFuture<'static, Arc<dyn SpeechModel>> {
                loads.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    Ok(Arc::new(FakeModel {
                        revision: serving.revision,
                    }) as Arc<dyn SpeechModel>)
                })
            },
        )
    }

    fn serving(revision: &str) -> ServingModel {
        ServingModel {
            repo: "acme/tiny-asr".into(),
            revision: revision.into(),
            snapshot: std::path::PathBuf::from("/tmp/snapshot"),
        }
    }

    /// UT-PAP-196: the speech resident admits independently of the chat
    /// gate — one session at a time, refused not queued, lazy load once,
    /// reload only between sessions on a revision change, and no reference
    /// to the chat engine anywhere in this module.
    #[tokio::test]
    async fn ut_pap_196_independent_admission_one_session_lazy_slot() {
        let loads = Arc::new(AtomicUsize::new(0));
        let engine = SpeechEngine::new(counting_loader(loads.clone()));

        // 4. Readiness gate: nothing servable -> refused before the load
        //    seam is touched.
        assert!(matches!(
            engine.start_session(None).await,
            Err(SpeechError::NotReady)
        ));
        assert_eq!(loads.load(Ordering::SeqCst), 0);

        // 1. Exactly one session holds; a second attempt is Busy
        //    immediately (never queued); release admits a retry.
        let first = engine.start_session(Some(serving("aaaa"))).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1, "lazy load, on first use");
        let second = engine.start_session(Some(serving("aaaa"))).await;
        assert!(matches!(second, Err(SpeechError::Busy)));
        drop(first);
        let mut third = engine.start_session(Some(serving("aaaa"))).await.unwrap();
        assert_eq!(
            loads.load(Ordering::SeqCst),
            1,
            "the resident slot is reused — no reload for the same revision"
        );
        let texts = third.stream.feed(vec![0.0; 1600]).await.unwrap();
        assert_eq!(texts, vec!["heard 1600 samples".to_string()]);
        drop(third);

        // 3. A revision change reloads under the held permit, between
        //    sessions — never during one.
        let fourth = engine.start_session(Some(serving("bbbb"))).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2, "swap reloads exactly once");
        drop(fourth);

        // 5. Eager warm-up (REQ-PAP-170 rev 2.129): warm loads ahead of any
        //    press, is idempotent per revision, flips the mirror the
        //    readiness resource reads, and a session on the warmed revision
        //    pays no load.
        let warm_loads = Arc::new(AtomicUsize::new(0));
        let warmed = SpeechEngine::new(counting_loader(warm_loads.clone()));
        assert!(!warmed.is_warm(), "nothing loaded, nothing claimed");
        warmed.warm(serving("aaaa")).await.unwrap();
        assert!(warmed.is_warm());
        assert_eq!(warm_loads.load(Ordering::SeqCst), 1);
        warmed.warm(serving("aaaa")).await.unwrap();
        assert_eq!(
            warm_loads.load(Ordering::SeqCst),
            1,
            "idempotent per revision"
        );
        let session = warmed.start_session(Some(serving("aaaa"))).await.unwrap();
        assert_eq!(warm_loads.load(Ordering::SeqCst), 1, "a press pays no load");
        drop(session);
        warmed.warm(serving("bbbb")).await.unwrap();
        assert_eq!(warm_loads.load(Ordering::SeqCst), 2, "a swap re-warms");
        assert!(warmed.is_warm());

        // A failing loader is a fact, and it releases the permit so the
        // next attempt is admitted rather than deadlocked.
        let failing = SpeechEngine::new(Arc::new(
            |_| -> SpeechFuture<'static, Arc<dyn SpeechModel>> {
                Box::pin(async move { Err("cannot load".into()) })
            },
        ));
        assert!(matches!(
            failing.start_session(Some(serving("aaaa"))).await,
            Err(SpeechError::Unavailable(_))
        ));
        assert!(matches!(
            failing.start_session(Some(serving("aaaa"))).await,
            Err(SpeechError::Unavailable(_)),
        ));

        // 2. Structural independence (REQ-PAP-170): this module never names
        //    the chat engine, its shared instance, or its gate. The chat
        //    permit cannot be observed from here by construction.
        let source = include_str!("mod.rs");
        let code: String = source
            .split("#[cfg(test)]")
            .next()
            .unwrap()
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for forbidden in ["NativeEngine", "shared_engine", "mistralrs::"] {
            assert!(
                !code.contains(forbidden),
                "speech resident code must not reference {forbidden}"
            );
        }
    }

    #[tokio::test]
    async fn ut_pap_495_recovery_waits_for_obsolete_permit_but_healthy_busy_refuses() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-495
        // COUNTEREXAMPLE: recovery returns Busy while an obsolete route
        // unwinds, healthy concurrency queues, cancellation opens later, or
        // two streams overlap.
        struct TrackedStream {
            active: Arc<AtomicUsize>,
        }
        impl Drop for TrackedStream {
            fn drop(&mut self) {
                self.active.fetch_sub(1, Ordering::SeqCst);
            }
        }
        impl SpeechStream for TrackedStream {
            fn feed(&mut self, _pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn finish(&mut self) -> SpeechFuture<'_, String> {
                Box::pin(async { Ok(String::new()) })
            }
        }
        struct RecoveryModel {
            ready: Arc<std::sync::atomic::AtomicBool>,
            opens: Arc<AtomicUsize>,
            active: Arc<AtomicUsize>,
            maximum: Arc<AtomicUsize>,
        }
        impl SpeechModel for RecoveryModel {
            fn revision(&self) -> &str {
                "recovery"
            }
            fn is_ready(&self) -> bool {
                self.ready.load(Ordering::SeqCst)
            }
            fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
                let opens = self.opens.clone();
                let active = self.active.clone();
                let maximum = self.maximum.clone();
                Box::pin(async move {
                    opens.fetch_add(1, Ordering::SeqCst);
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    maximum.fetch_max(now, Ordering::SeqCst);
                    Ok(Box::new(TrackedStream { active }) as Box<dyn SpeechStream>)
                })
            }
        }

        let ready = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let opens = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let maximum = Arc::new(AtomicUsize::new(0));
        let model = Arc::new(RecoveryModel {
            ready: ready.clone(),
            opens: opens.clone(),
            active: active.clone(),
            maximum: maximum.clone(),
        });
        let loader: SpeechLoader = Arc::new(move |_| {
            let model = model.clone();
            Box::pin(async move { Ok(model as Arc<dyn SpeechModel>) })
        });
        let engine = Arc::new(SpeechEngine::new(loader));
        engine.warm(serving("recovery")).await.unwrap();

        let first = engine
            .start_session(Some(serving("recovery")))
            .await
            .unwrap();
        let healthy_busy = tokio::time::timeout(
            Duration::from_millis(50),
            engine.start_session(Some(serving("recovery"))),
        )
        .await
        .expect("healthy Busy is immediate");
        assert!(matches!(healthy_busy, Err(SpeechError::Busy)));

        ready.store(false, Ordering::SeqCst);
        let waiting_engine = engine.clone();
        let waiting = tokio::spawn(async move {
            waiting_engine
                .start_session(Some(serving("recovery")))
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished(), "recovery must retain the Start");
        drop(first);
        let recovered = tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .expect("obsolete permit release admits recovery")
            .unwrap()
            .unwrap();
        assert_eq!(opens.load(Ordering::SeqCst), 2);

        let canceled_engine = engine.clone();
        let canceled = tokio::spawn(async move {
            canceled_engine
                .start_session(Some(serving("recovery")))
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!canceled.is_finished());
        canceled.abort();
        assert!(matches!(canceled.await, Err(error) if error.is_cancelled()));
        drop(recovered);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            opens.load(Ordering::SeqCst),
            2,
            "canceled Start stays canceled"
        );

        ready.store(true, Ordering::SeqCst);
        let fresh = engine
            .start_session(Some(serving("recovery")))
            .await
            .unwrap();
        assert_eq!(opens.load(Ordering::SeqCst), 3);
        assert_eq!(maximum.load(Ordering::SeqCst), 1, "sessions never overlap");
        drop(fresh);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    /// CONFORMANCE: REQ-PAP-232 / UT-PAP-303
    /// COUNTEREXAMPLE: the speech loader branches on the chat engine.
    #[test]
    fn ut_pap_303_speech_ignores_native_engine() {
        let paths = [
            "src/llm/speech/mod.rs",
            "src/llm/speech/native.rs",
            "src/speech/mod.rs",
            "src/speech/acquire.rs",
            "src/speech/pin.rs",
            "src/speech/ledger.rs",
        ];
        for path in paths {
            let source =
                crate::library_fs::read_to_string(path).unwrap_or_else(|_| panic!("{path}"));
            let production = source
                .split("#[cfg(test)]")
                .next()
                .unwrap()
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for forbidden in [
                "PAPYRUS_NATIVE_ENGINE",
                "--native-engine",
                "NativeEngineKind",
                "llamacpp",
            ] {
                assert!(
                    !production.contains(forbidden),
                    "{path} must not mention {forbidden}"
                );
            }
        }
    }

    /// UT-PAP-194 (adapter half, DET-PAP-154): a declared 16 kHz capture
    /// passes through byte-exact; a declared device rate resamples
    /// statefully to 16 kHz across chunk boundaries; an impossible rate is
    /// a refusal with the fact.
    #[test]
    fn ut_pap_194_rate_adapter_passthrough_resample_and_refusal() {
        // Passthrough: what the worklet measured is what the model hears.
        let mut adapter = RateAdapter::new(16_000).unwrap();
        let frame: Vec<f32> = (0..1600).map(|i| (i as f32 / 1600.0).sin()).collect();
        assert_eq!(adapter.push(&frame).unwrap(), frame);
        assert_eq!(adapter.flush().unwrap(), Vec::<f32>::new());

        // 48 kHz -> 16 kHz: one second of audio in 100 ms frames comes out
        // within a fraction of a percent of 16000 samples once flushed.
        let mut adapter = RateAdapter::new(48_000).unwrap();
        let mut produced = 0usize;
        for _ in 0..10 {
            let frame: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin()).collect();
            produced += adapter.push(&frame).unwrap().len();
        }
        produced += adapter.flush().unwrap().len();
        // The flush emits the sinc filter's group-delay tail as well, so
        // the count lands a few hundred samples over one exact second.
        let expected = 16_000f64;
        assert!(
            (produced as f64 - expected).abs() / expected < 0.05,
            "48k->16k of one second must yield ~16000 samples, got {produced}"
        );

        // 44.1 kHz — the non-integer ratio — also lands on target.
        let mut adapter = RateAdapter::new(44_100).unwrap();
        let mut produced = 0usize;
        for _ in 0..10 {
            let frame: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.01).sin()).collect();
            produced += adapter.push(&frame).unwrap().len();
        }
        produced += adapter.flush().unwrap().len();
        assert!(
            (produced as f64 - expected).abs() / expected < 0.05,
            "44.1k->16k of one second must yield ~16000 samples, got {produced}"
        );

        // CONFORMANCE: REQ-PAP-165 / UT-PAP-194
        // COUNTEREXAMPLE: the rubato 5 port keeps the resampler's start-up
        // delay (20 frames at 48 kHz, 127 at 8 kHz), so the 16 kHz stream
        // starts late against the capture, or its output drifts from the tone.
        // A 440 Hz tone at each device rate, fed in uneven frames, comes out
        // on time (within one output frame of the exact 16 kHz tone) and
        // within 5e-3 of it at that alignment; rubato 0.16 measured the same.
        let tone = |t: f64| (2.0 * std::f64::consts::PI * 440.0 * t).sin();
        for rate in [48_000u32, 44_100, 22_050, 8_000] {
            let capture: Vec<f32> = (0..rate)
                .map(|i| tone(f64::from(i) / f64::from(rate)) as f32)
                .collect();
            let mut adapter = RateAdapter::new(rate).unwrap();
            let mut out = Vec::new();
            for frame in capture.chunks(777) {
                out.extend(adapter.push(frame).unwrap());
            }
            out.extend(adapter.flush().unwrap());
            assert!(out.iter().all(|s| s.is_finite()), "rate={rate}");
            let worst_at = |shift: f64| {
                (1_000..15_000)
                    .map(|n| (f64::from(out[n]) - tone((n as f64 - shift) / 16_000.0)).abs())
                    .fold(0.0, f64::max)
            };
            let (shift, worst) = (-20..=20)
                .map(|step| f64::from(step) / 20.0)
                .map(|shift| (shift, worst_at(shift)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert!(
                worst < 5e-3,
                "rate={rate}: best alignment {shift} frames still deviates by {worst}"
            );
        }

        // An impossible rate is refused with the fact, before any audio.
        let refusal = match RateAdapter::new(1_000_000) {
            Err(fact) => fact,
            Ok(_) => panic!("an impossible rate must refuse"),
        };
        assert!(refusal.contains("1000000"), "{refusal}");
        assert!(RateAdapter::new(0).is_err());
    }

    #[test]
    fn ut_pap_886_speech_stub_loader_requires_test_overrides_permission() {
        // CONFORMANCE: REQ-PAP-064 / UT-PAP-886
        // COUNTEREXAMPLE: an unguarded release binary switches to the evidence
        // stub loader when ambient PAPYRUS_SPEECH_TEST_PIN is set.
        assert!(!SpeechEngine::use_test_pin_stub(false, true));
        assert!(SpeechEngine::use_test_pin_stub(true, true));
        assert!(!SpeechEngine::use_test_pin_stub(true, false));
    }
}
