//! The production speech loader (DET-PAP-153, issue #317): the fork's
//! incremental Voxtral session behind the `SpeechModel`/`SpeechStream`
//! seams of the speech resident.
//!
//! Loading builds **from the served local snapshot directory, never from a
//! repository id** (DET-PAP-152): offline by construction, it can never
//! fetch what acquisition did not stage, and it never trips over the
//! published repository's second, HF-format copy of the weights. The
//! session interface is the fork's `Model::asr_stream()` —
//! `feed(pcm) -> committed delta`, `finish() -> tail` — whose
//! chunked-equals-whole equivalence evidence lives in the fork
//! (`mistralrs/examples/asr_streaming`, branch `voxtral-realtime-session`).

use std::sync::Arc;

use tokio::sync::Mutex;

/// Issue #1371: the decoder's nominal times run 240 ms behind the audio
/// (DET-PAP-344's calibrated shift).
const SPAN_SHIFT: usize = 16_000 * 240 / 1000;

use super::speech::{
    ListeningStyle, SpeechFuture, SpeechLoader, SpeechModel, SpeechProfile, SpeechStream,
};

/// The loader `SpeechEngine::native()` binds when native inference is
/// compiled in.
pub fn loader(profile: SpeechProfile) -> SpeechLoader {
    match std::env::current_exe() {
        Ok(executable) => super::speech_worker::loader_at(executable, profile),
        Err(_) => Arc::new(|_| {
            Box::pin(async { Err("cannot locate the speech worker executable".into()) })
        }),
    }
}

// REQ-PAP-164 / DET-PAP-153: used only inside the supervised worker.
fn local_loader(profile: SpeechProfile) -> SpeechLoader {
    Arc::new(move |serving| {
        Box::pin(async move {
            let path = serving.snapshot.display().to_string();
            let mut builder = mistralrs::MultimodalModelBuilder::new(&path);
            if profile == SpeechProfile::Efficient {
                builder = builder.with_auto_isq(mistralrs::IsqBits::Four);
            }
            let model = builder
                .build()
                .await
                .map_err(|error| format!("cannot load the dictation model from {path}: {error}"))?;
            Ok(Arc::new(NativeSpeech {
                revision: serving.revision,
                model: Arc::new(model),
            }) as Arc<dyn SpeechModel>)
        })
    })
}

pub(crate) async fn serve_worker(
    mut socket: tokio::net::TcpStream,
    init: super::speech_worker::Init,
) -> Result<(), String> {
    use super::speech_worker::{read_frame, write_frame, Reply, Request, SpeechBackend};
    let profile = if init.efficient {
        SpeechProfile::Efficient
    } else {
        SpeechProfile::Accurate
    };
    let serving = crate::speech::acquire::ServingModel {
        repo: String::new(),
        revision: init.revision,
        snapshot: init.snapshot,
    };
    let model = match init.backend {
        SpeechBackend::Voxtral => local_loader(profile)(serving).await?,
        SpeechBackend::Nemotron => {
            #[cfg(target_os = "macos")]
            {
                super::speech_nemotron::loader()(serving).await?
            }
            #[cfg(not(target_os = "macos"))]
            {
                return Err("NVIDIA Nemotron 3.5 ASR is supported on macOS only".into());
            }
        }
    };
    write_frame(&mut socket, &Reply::Ready {}).await?;
    let mut active: Option<(u64, Box<dyn SpeechStream>)> = None;
    loop {
        let request: Request = read_frame(&mut socket).await?;
        if !request.valid(active.as_ref().map(|(session, _)| *session)) {
            return Err("invalid speech operation".into());
        }
        let reply = match request {
            Request::Open {
                session,
                listening_model,
                listening_style,
            } if session != 0 && active.is_none() => {
                let stream = match (listening_model, listening_style) {
                    (Some(path), ListeningStyle::Attributed) => model.open_listening(path).await?,
                    (None, ListeningStyle::Unlabelled) => model.open_unlabelled().await?,
                    (None, ListeningStyle::Attributed) => model.open_stream().await?,
                    (Some(_), ListeningStyle::Unlabelled) => {
                        return Err("invalid speech operation".into())
                    }
                };
                active = Some((session, stream));
                Reply::Opened { session }
            }
            Request::Feed { session, pcm }
                if !pcm.is_empty()
                    && pcm.len() <= 16_000
                    && pcm.iter().all(|sample| sample.is_finite()) =>
            {
                let (current, stream) = active.as_mut().ok_or("no speech session")?;
                if *current != session {
                    return Err("wrong speech session".into());
                }
                let texts = stream.feed(pcm).await?;
                Reply::Text {
                    session,
                    texts,
                    waiting: stream.waiting(),
                    steps: stream.steps(),
                }
            }
            Request::Finish { session } => {
                let (current, mut stream) = active.take().ok_or("no speech session")?;
                if current != session {
                    return Err("wrong speech session".into());
                }
                Reply::Finished {
                    session,
                    text: stream.finish().await?,
                }
            }
            _ => return Err("invalid speech operation".into()),
        };
        write_frame(&mut socket, &reply).await?;
    }
}

struct NativeSpeech {
    revision: String,
    model: Arc<mistralrs::Model>,
}

impl SpeechModel for NativeSpeech {
    fn revision(&self) -> &str {
        &self.revision
    }

    fn open_listening(&self, path: std::path::PathBuf) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async move {
            #[cfg(target_os = "macos")]
            {
                let stream = self.model.asr_stream().await.map_err(|e| e.to_string())?;
                Ok(Box::new(super::speech_listening::ListeningStream::new(
                    stream, &path,
                )?) as Box<dyn SpeechStream>)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = path;
                Err("Speaker-aware listening requires macOS.".into())
            }
        })
    }

    fn open_unlabelled(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async move {
            #[cfg(target_os = "macos")]
            {
                let stream = self.model.asr_stream().await.map_err(|e| e.to_string())?;
                Ok(
                    Box::new(super::speech_listening::ListeningStream::unlabelled(stream))
                        as Box<dyn SpeechStream>,
                )
            }
            #[cfg(not(target_os = "macos"))]
            {
                Err("Listening requires macOS.".into())
            }
        })
    }

    fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async move {
            let stream = self
                .model
                .asr_stream()
                .await
                .map_err(|error| format!("cannot open a dictation session: {error}"))?;
            Ok(Box::new(NativeStream {
                inner: Arc::new(Mutex::new(Some(stream))),
                steps: Default::default(),
            }) as Box<dyn SpeechStream>)
        })
    }
}

/// `AsrStream::finish` consumes the stream, while the seam's `finish` takes
/// `&mut self`; the `Option` bridges the two, and a finished stream answers
/// further calls with the fact rather than a panic.
struct NativeStream {
    inner: Arc<Mutex<Option<mistralrs::AsrStream>>>,
    /// Issue #1371: what the decoder produced and where its text ends.
    steps: super::speech::StreamSteps,
}

impl SpeechStream for NativeStream {
    fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let mut guard = inner.lock().await;
            let Some(stream) = guard.as_mut() else {
                return Err("the dictation session is already finished".into());
            };
            // Issue #1371 / DET-PAP-154: timed pieces give the committed
            // position a restart resumes from, moved earlier by the timing
            // shift the decoder's nominal times run behind the audio.
            let pieces = stream
                .feed_timed(&pcm)
                .await
                .map_err(|error| format!("the dictation session failed: {error}"))?;
            let counts = stream.step_counts();
            let mut steps = super::speech::StreamSteps {
                text: counts.text,
                pad: counts.pad,
                boundary: counts.boundary,
                voiced: 0,
                committed: 0,
            };
            drop(guard);
            let mut delta = String::new();
            let mut committed = self.steps.committed;
            for piece in pieces {
                if let Some(span) = &piece.samples {
                    committed = committed.max(span.end.saturating_sub(SPAN_SHIFT) as u64);
                }
                delta.push_str(&piece.text);
            }
            steps.committed = committed;
            self.steps = steps;
            Ok(if delta.is_empty() {
                Vec::new()
            } else {
                vec![delta]
            })
        })
    }

    fn steps(&self) -> super::speech::StreamSteps {
        self.steps
    }

    fn finish(&mut self) -> SpeechFuture<'_, String> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let mut guard = inner.lock().await;
            let Some(stream) = guard.take() else {
                return Err("the dictation session is already finished".into());
            };
            Ok(stream
                .finish_timed()
                .await
                .map_err(|error| format!("the dictation session failed to finish: {error}"))?
                .into_iter()
                .map(|piece| piece.text)
                .collect())
        })
    }
}
