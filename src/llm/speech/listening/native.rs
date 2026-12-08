use super::{Frames, Transcript};
use crate::llm::speech::{SpeechFuture, SpeechStream, StreamSteps};
use std::ffi::{c_char, c_void, CString};
use std::path::Path;

#[repr(C)]
struct Config {
    size: usize,
    path: *const c_char,
    gpu: i32,
    preset: *const c_char,
    chunk: i32,
    right: i32,
    left: i32,
    fifo: i32,
    cache: i32,
    update: i32,
}
type Handle = *mut c_void;
pub(crate) struct Diarizer {
    library: Handle,
    model: Handle,
    stream: Handle,
    destroy: unsafe extern "C" fn(Handle),
    close: unsafe extern "C" fn(Handle),
    push: unsafe extern "C" fn(Handle, *const f32, usize, i32) -> i32,
    finish: unsafe extern "C" fn(Handle) -> i32,
    count: unsafe extern "C" fn(Handle) -> i64,
    base: unsafe extern "C" fn(Handle) -> i64,
    probs: unsafe extern "C" fn(Handle, *mut f32, usize) -> i32,
}
// The owning speech worker serializes every call; native pointers never escape it.
unsafe impl Send for Diarizer {}
impl Drop for Diarizer {
    fn drop(&mut self) {
        unsafe {
            if !self.stream.is_null() {
                (self.close)(self.stream);
            }
            if !self.model.is_null() {
                (self.destroy)(self.model);
            }
            libc::dlclose(self.library);
        }
    }
}
impl Diarizer {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        crate::speech::listening::verify(path)?;
        let library_path = crate::speech::listening::library_path()?;
        let name =
            CString::new(library_path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        unsafe {
            let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if lib.is_null() {
                return Err("Cannot load the bundled speaker-listening runtime".into());
            }
            unsafe fn symbol<T: Copy>(lib: Handle, name: &str) -> Result<T, String> {
                let name = CString::new(format!("nemo_speech_diar_{name}")).unwrap();
                let pointer = libc::dlsym(lib, name.as_ptr());
                if pointer.is_null() {
                    return Err("Bundled speaker runtime has an incompatible API".into());
                }
                Ok(std::mem::transmute_copy(&pointer))
            }
            let loaded = (|| -> Result<Self, String> {
                Ok(Self {
                    library: lib,
                    model: std::ptr::null_mut(),
                    stream: std::ptr::null_mut(),
                    destroy: symbol(lib, "destroy")?,
                    close: symbol(lib, "stream_close")?,
                    push: symbol(lib, "stream_push_f32")?,
                    finish: symbol(lib, "stream_finish")?,
                    count: symbol(lib, "frame_count")?,
                    base: symbol(lib, "frame_probs_start")?,
                    probs: symbol(lib, "frame_probs")?,
                })
            })();
            let mut this = match loaded {
                Ok(v) => v,
                Err(e) => {
                    libc::dlclose(lib);
                    return Err(e);
                }
            };
            let create: unsafe extern "C" fn(*const Config, *mut Handle) -> i32 =
                symbol(lib, "create")?;
            let open: unsafe extern "C" fn(Handle, *mut Handle) -> i32 =
                symbol(lib, "stream_open")?;
            let capacity: unsafe extern "C" fn(Handle) -> i32 = symbol(lib, "num_speakers")?;
            let cadence: unsafe extern "C" fn(Handle) -> f64 = symbol(lib, "seconds_per_frame")?;
            let path =
                CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
            let preset = c"v3-streaming";
            let cfg = Config {
                size: std::mem::size_of::<Config>(),
                path: path.as_ptr(),
                gpu: 0,
                preset: preset.as_ptr(),
                chunk: 0,
                right: 0,
                left: -1,
                fifo: 0,
                cache: 0,
                update: 0,
            };
            check(create(&cfg, &mut this.model))?;
            if this.model.is_null()
                || capacity(this.model) != 8
                || !cadence(this.model).is_finite()
                || (cadence(this.model) - 0.01).abs() > 1e-8
            {
                return Err("Unexpected speaker model geometry".into());
            }
            check(open(this.model, &mut this.stream))?;
            if this.stream.is_null() {
                return Err("Speaker runtime returned no session".into());
            }
            Ok(this)
        }
    }
    pub(crate) fn frames(&self, accepted: usize) -> Result<Frames, String> {
        unsafe {
            let end = (self.count)(self.stream);
            let base = (self.base)(self.stream);
            if base < 0 || end < base || end as usize > accepted.div_ceil(160) + 9 {
                return Err("Invalid native speaker frame range".into());
            }
            let mut frames = Frames {
                base: base as usize,
                end: end as usize,
                probabilities: vec![0.; (end - base) as usize * 8],
            };
            if !frames.probabilities.is_empty() {
                check((self.probs)(
                    self.stream,
                    frames.probabilities.as_mut_ptr(),
                    frames.probabilities.len(),
                ))?;
            }
            frames.validate(accepted)?;
            Ok(frames)
        }
    }
    pub(crate) fn push_audio(&mut self, pcm: &[f32]) -> Result<(), String> {
        unsafe { check((self.push)(self.stream, pcm.as_ptr(), pcm.len(), 16_000)) }
    }
    pub(crate) fn finish_audio(&mut self) -> Result<(), String> {
        unsafe { check((self.finish)(self.stream)) }
    }
}
fn check(code: i32) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "Local speaker inference failed ({code}); please restart listening."
        ))
    }
}

pub(crate) struct ListeningStream {
    asr: Option<mistralrs::AsrStream>,
    /// Issue #1098: `None` when diarization is off (unlabelled paragraphs).
    diarizer: Option<Diarizer>,
    transcript: Transcript,
    /// Issue #1371: voiced samples so far, and the next frame to count.
    voiced: u64,
    voiced_frame: usize,
    /// The decoder's step counts, kept once the ASR stream is finished.
    asr_steps: mistralrs::AsrStepCounts,
}
impl ListeningStream {
    pub fn new(asr: mistralrs::AsrStream, path: &Path) -> Result<Self, String> {
        Ok(Self {
            asr: Some(asr),
            diarizer: Some(Diarizer::open(path)?),
            transcript: Transcript {
                shift: super::span_shift(),
                ..Transcript::default()
            },
            voiced: 0,
            voiced_frame: 0,
            asr_steps: Default::default(),
        })
    }
    /// Issue #1098 / DET-PAP-344: timed ASR without the speaker model.
    pub fn unlabelled(asr: mistralrs::AsrStream) -> Self {
        Self {
            asr: Some(asr),
            diarizer: None,
            transcript: Transcript {
                shift: super::span_shift(),
                ..Transcript::default()
            },
            voiced: 0,
            voiced_frame: 0,
            asr_steps: Default::default(),
        }
    }
    fn drain(&mut self, finished: bool) -> Result<Vec<String>, String> {
        match &self.diarizer {
            Some(diarizer) => {
                let frames = diarizer.frames(self.transcript.accepted)?;
                self.voiced += frames.voiced_from(self.voiced_frame) as u64 * 160;
                self.voiced_frame = self.voiced_frame.max(frames.end);
                self.transcript.drain(&frames, finished)
            }
            None => Ok(self.transcript.drain_unlabelled()),
        }
    }
}
impl SpeechStream for ListeningStream {
    fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
        Box::pin(async move {
            self.transcript.accept_audio(pcm.len())?;
            if let Some(diarizer) = &self.diarizer {
                unsafe {
                    check((diarizer.push)(
                        diarizer.stream,
                        pcm.as_ptr(),
                        pcm.len(),
                        16_000,
                    ))?;
                }
            }
            let pieces = self
                .asr
                .as_mut()
                .ok_or("Listening session already finished")?
                .feed_timed(&pcm)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(asr) = &self.asr {
                self.asr_steps = asr.step_counts();
            }
            for piece in pieces {
                self.transcript.push(piece.text, piece.samples)?;
            }
            self.drain(false)
        })
    }
    fn finish(&mut self) -> SpeechFuture<'_, String> {
        Box::pin(async move {
            let asr = self
                .asr
                .take()
                .ok_or("Listening session already finished")?;
            if let Some(diarizer) = &self.diarizer {
                unsafe {
                    check((diarizer.finish)(diarizer.stream))?;
                }
            }
            for piece in asr.finish_timed().await.map_err(|e| e.to_string())? {
                self.transcript.push(piece.text, piece.samples)?;
            }
            Ok(self.drain(true)?.concat())
        })
    }
    fn waiting(&self) -> String {
        self.transcript.waiting()
    }
    fn steps(&self) -> StreamSteps {
        StreamSteps {
            text: self.asr_steps.text,
            pad: self.asr_steps.pad,
            boundary: self.asr_steps.boundary,
            voiced: self.voiced,
            committed: self.transcript.committed_through() as u64,
        }
    }
}
