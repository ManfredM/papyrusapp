//! NVIDIA Nemotron 3.5 ASR streaming backend (`libnemo_speech_asr_c.dylib`) behind
//! the `SpeechModel` / `SpeechStream` seams (REQ-PAP-164, REQ-PAP-351).

#[cfg(any(test, all(feature = "native-inference", target_os = "macos")))]
pub(crate) fn extract_dictation_delta(
    emitted_utterance: &mut String,
    had_any_output: &mut bool,
    hypothesis: &str,
    is_final: bool,
) -> String {
    let trimmed = hypothesis.trim_start();
    if !is_final {
        let Some(ws_idx) = trimmed.rfind(char::is_whitespace) else {
            return String::new();
        };
        let committed_prefix = &trimmed[..ws_idx];
        if committed_prefix.is_empty() || !committed_prefix.starts_with(emitted_utterance.as_str())
        {
            return String::new();
        }
        let suffix = &committed_prefix[emitted_utterance.len()..];
        if suffix.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        if *had_any_output && emitted_utterance.is_empty() {
            out.push(' ');
        }
        out.push_str(suffix);
        emitted_utterance.push_str(suffix);
        *had_any_output = true;
        return out;
    }

    let suffix: String = if trimmed.starts_with(emitted_utterance.as_str()) {
        trimmed[emitted_utterance.len()..].to_string()
    } else if emitted_utterance.is_empty() {
        trimmed.to_string()
    } else {
        let emitted_words = emitted_utterance.split_whitespace().count();
        let remaining: Vec<&str> = trimmed.split_whitespace().skip(emitted_words).collect();
        if remaining.is_empty() {
            String::new()
        } else {
            format!(" {}", remaining.join(" "))
        }
    };

    let mut out = String::new();
    if *had_any_output
        && emitted_utterance.is_empty()
        && !suffix.is_empty()
        && !suffix.starts_with(char::is_whitespace)
    {
        out.push(' ');
    }
    out.push_str(&suffix);
    emitted_utterance.clear();
    if !out.is_empty() {
        *had_any_output = true;
    }
    out
}

#[cfg(any(test, all(feature = "native-inference", target_os = "macos")))]
pub(crate) fn format_listening_word(word: &str) -> Option<String> {
    let trimmed = word.trim();
    if trimmed.is_empty() {
        return None;
    }
    if super::speech_listening::is_punctuation(trimmed) || word.starts_with(char::is_whitespace) {
        Some(word.to_string())
    } else {
        Some(format!(" {trimmed}"))
    }
}

#[cfg(any(test, all(feature = "native-inference", target_os = "macos")))]
pub(crate) fn clamp_word_span(
    start_ms: i32,
    end_ms: i32,
    accepted: usize,
) -> Option<std::ops::Range<usize>> {
    if accepted == 0 {
        return None;
    }
    let start = (start_ms.max(0) as usize)
        .saturating_mul(16)
        .min(accepted.saturating_sub(1));
    let end = (end_ms.max(0) as usize)
        .saturating_mul(16)
        .max(start + 1)
        .min(accepted);
    if start < end {
        Some(start..end)
    } else {
        None
    }
}

#[cfg(all(feature = "native-inference", target_os = "macos"))]
mod native {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_void};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use super::{clamp_word_span, extract_dictation_delta, format_listening_word};
    use crate::llm::speech::{SpeechFuture, SpeechLoader, SpeechModel, SpeechStream, StreamSteps};
    use crate::llm::speech_listening::{Diarizer, Frames, Transcript, RATE};

    type Handle = *mut c_void;

    /// Trigger forced endpointing when continuous speech exceeds 3 seconds so listening
    /// speaker attribution commits well within `MAX_PENDING_SAMPLES` (10s).
    const FORCE_ENDPOINT_INTERVAL_SAMPLES: usize = RATE * 3;

    #[repr(C)]
    struct BackendConfig {
        size: usize,
        gpu: i32,
    }

    #[repr(C)]
    struct ModelConfig {
        size: usize,
        path: *const c_char,
        name: *const c_char,
    }

    #[repr(C)]
    struct EndpointingConfig {
        size: usize,
        enable: bool,
        vad_based: bool,
        stop_history_eou_ms: i32,
    }

    #[repr(C)]
    struct RecognizerConfig {
        size: usize,
        backend: *const BackendConfig,
        model: *const ModelConfig,
        streaming: *const c_void,
        decoder: *const c_void,
        vad: *const c_void,
        endpointing: *const EndpointingConfig,
        postproc: *const c_void,
        diar: *const c_void,
        batching: *const c_void,
    }

    #[repr(C)]
    struct RecognitionOptions {
        size: usize,
        request_id: *const c_char,
        language_code: *const c_char,
        interim_results: bool,
        enable_word_time_offsets: bool,
        enable_automatic_punctuation: bool,
        verbatim_transcripts: bool,
        profanity_filter: bool,
        stop_history_eou_ms: i32,
        speech_contexts: *const c_void,
        speech_context_count: usize,
        max_alternatives: i32,
        enable_speaker_diarization: bool,
        max_speaker_count: i32,
    }

    #[derive(Clone, Copy)]
    struct AsrApi {
        options_default: unsafe extern "C" fn() -> RecognitionOptions,
        create: unsafe extern "C" fn(*const RecognizerConfig, *mut Handle) -> i32,
        destroy: unsafe extern "C" fn(Handle),
        streaming_recognize:
            unsafe extern "C" fn(Handle, *const RecognitionOptions, *mut Handle) -> i32,
        stream_push_f32: unsafe extern "C" fn(Handle, *const f32, usize, i32) -> i32,
        stream_force_endpoint: unsafe extern "C" fn(Handle) -> i32,
        stream_finish: unsafe extern "C" fn(Handle) -> i32,
        stream_next: unsafe extern "C" fn(Handle, *mut Handle) -> i32,
        stream_close: unsafe extern "C" fn(Handle),
        result_is_final: unsafe extern "C" fn(Handle) -> bool,
        result_audio_processed: unsafe extern "C" fn(Handle) -> f32,
        result_alternative_count: unsafe extern "C" fn(Handle) -> usize,
        result_transcript: unsafe extern "C" fn(Handle, usize) -> *const c_char,
        result_word_count: unsafe extern "C" fn(Handle, usize) -> usize,
        result_word_text: unsafe extern "C" fn(Handle, usize, usize) -> *const c_char,
        result_word_start_time: unsafe extern "C" fn(Handle, usize, usize) -> i32,
        result_word_end_time: unsafe extern "C" fn(Handle, usize, usize) -> i32,
        result_destroy: unsafe extern "C" fn(Handle),
        last_error: unsafe extern "C" fn() -> *const c_char,
    }

    impl AsrApi {
        unsafe fn load(lib: Handle) -> Result<Self, String> {
            unsafe fn sym<T: Copy>(lib: Handle, suffix: &str) -> Result<T, String> {
                let name =
                    CString::new(format!("nemo_speech_asr_{suffix}")).map_err(|e| e.to_string())?;
                let ptr = libc::dlsym(lib, name.as_ptr());
                if ptr.is_null() {
                    return Err(format!(
                        "Bundled Nemotron runtime is missing symbol nemo_speech_asr_{suffix}"
                    ));
                }
                Ok(std::mem::transmute_copy(&ptr))
            }
            Ok(Self {
                options_default: sym(lib, "recognition_options_default")?,
                create: sym(lib, "create")?,
                destroy: sym(lib, "destroy")?,
                streaming_recognize: sym(lib, "streaming_recognize")?,
                stream_push_f32: sym(lib, "stream_push_f32")?,
                stream_force_endpoint: sym(lib, "stream_force_endpoint")?,
                stream_finish: sym(lib, "stream_finish")?,
                stream_next: sym(lib, "stream_next")?,
                stream_close: sym(lib, "stream_close")?,
                result_is_final: sym(lib, "result_is_final")?,
                result_audio_processed: sym(lib, "result_audio_processed")?,
                result_alternative_count: sym(lib, "result_alternative_count")?,
                result_transcript: sym(lib, "result_transcript")?,
                result_word_count: sym(lib, "result_word_count")?,
                result_word_text: sym(lib, "result_word_text")?,
                result_word_start_time: sym(lib, "result_word_start_time")?,
                result_word_end_time: sym(lib, "result_word_end_time")?,
                result_destroy: sym(lib, "result_destroy")?,
                last_error: sym(lib, "last_error")?,
            })
        }

        fn check(&self, code: i32, op: &str) -> Result<(), String> {
            if code == 0 {
                return Ok(());
            }
            let detail = unsafe {
                let ptr = (self.last_error)();
                if ptr.is_null() {
                    None
                } else {
                    let s = CStr::from_ptr(ptr).to_string_lossy().trim().to_string();
                    if s.is_empty() {
                        None
                    } else {
                        Some(s)
                    }
                }
            };
            Err(match detail {
                Some(d) => format!("Nemotron ASR {op} failed ({code}): {d}"),
                None => format!("Nemotron ASR {op} failed ({code})"),
            })
        }
    }

    struct RecognizerGuard {
        library: Handle,
        recognizer: Handle,
        api: AsrApi,
    }

    // All calls into the underlying recognizer and streams are serialized inside Mutex.
    unsafe impl Send for RecognizerGuard {}
    unsafe impl Sync for RecognizerGuard {}

    impl Drop for RecognizerGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.recognizer.is_null() {
                    (self.api.destroy)(self.recognizer);
                }
                if !self.library.is_null() {
                    libc::dlclose(self.library);
                }
            }
        }
    }

    struct StreamGuard {
        _owner: Arc<RecognizerGuard>,
        stream: Handle,
    }

    unsafe impl Send for StreamGuard {}

    impl Drop for StreamGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.stream.is_null() {
                    (self._owner.api.stream_close)(self.stream);
                }
            }
        }
    }

    struct ResultGuard<'a> {
        api: &'a AsrApi,
        result: Handle,
    }

    impl Drop for ResultGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                if !self.result.is_null() {
                    (self.api.result_destroy)(self.result);
                }
            }
        }
    }

    fn read_cstr(ptr: *const c_char) -> String {
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    fn load_recognizer(snapshot: &Path) -> Result<Arc<RecognizerGuard>, String> {
        let pin = crate::speech::pin::SpeechPin::shipped_nemotron()?;
        pin.verify_snapshot(snapshot)?;
        let model_file = pin
            .files
            .first()
            .ok_or_else(|| "Nemotron pin lists no checkpoint files".to_string())?;
        let model_path = snapshot.join(&model_file.name);
        let model_path_c =
            CString::new(model_path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;

        let library_path = crate::speech::listening::library_path()?;
        let library_name =
            CString::new(library_path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;

        unsafe {
            let lib = libc::dlopen(library_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if lib.is_null() {
                return Err("Cannot load the bundled Nemotron speech runtime".into());
            }
            let api = match AsrApi::load(lib) {
                Ok(api) => api,
                Err(err) => {
                    libc::dlclose(lib);
                    return Err(err);
                }
            };
            let mut guard = Arc::new(RecognizerGuard {
                library: lib,
                recognizer: std::ptr::null_mut(),
                api,
            });

            let backend = BackendConfig {
                size: std::mem::size_of::<BackendConfig>(),
                gpu: 0,
            };
            let model = ModelConfig {
                size: std::mem::size_of::<ModelConfig>(),
                path: model_path_c.as_ptr(),
                name: std::ptr::null(),
            };
            let endpointing = EndpointingConfig {
                size: std::mem::size_of::<EndpointingConfig>(),
                enable: true,
                vad_based: false,
                stop_history_eou_ms: 800,
            };
            let cfg = RecognizerConfig {
                size: std::mem::size_of::<RecognizerConfig>(),
                backend: &backend,
                model: &model,
                streaming: std::ptr::null(),
                decoder: std::ptr::null(),
                vad: std::ptr::null(),
                endpointing: &endpointing,
                postproc: std::ptr::null(),
                diar: std::ptr::null(),
                batching: std::ptr::null(),
            };

            let guard_mut =
                Arc::get_mut(&mut guard).ok_or("Nemotron recognizer initialization conflict")?;
            api.check((api.create)(&cfg, &mut guard_mut.recognizer), "create")?;
            if guard.recognizer.is_null() {
                return Err("Nemotron ASR returned a null recognizer handle".into());
            }
            Ok(guard)
        }
    }

    pub(crate) fn loader() -> SpeechLoader {
        Arc::new(|serving| {
            Box::pin(async move {
                let snapshot = serving.snapshot.clone();
                let recognizer = tokio::task::spawn_blocking(move || load_recognizer(&snapshot))
                    .await
                    .map_err(|e| format!("Nemotron loader panicked: {e}"))??;
                Ok(Arc::new(NemotronSpeech {
                    revision: serving.revision,
                    recognizer,
                }) as Arc<dyn SpeechModel>)
            })
        })
    }

    struct NemotronSpeech {
        revision: String,
        recognizer: Arc<RecognizerGuard>,
    }

    impl NemotronSpeech {
        fn open_raw_stream(&self, word_offsets: bool) -> Result<StreamGuard, String> {
            let api = &self.recognizer.api;
            unsafe {
                let mut opts = (api.options_default)();
                opts.language_code = c"auto".as_ptr();
                opts.interim_results = true;
                opts.enable_word_time_offsets = word_offsets;
                opts.enable_automatic_punctuation = true;
                opts.enable_speaker_diarization = false;
                let mut handle: Handle = std::ptr::null_mut();
                api.check(
                    (api.streaming_recognize)(self.recognizer.recognizer, &opts, &mut handle),
                    "streaming_recognize",
                )?;
                if handle.is_null() {
                    return Err("Nemotron ASR returned a null stream handle".into());
                }
                Ok(StreamGuard {
                    _owner: self.recognizer.clone(),
                    stream: handle,
                })
            }
        }
    }

    impl SpeechModel for NemotronSpeech {
        fn revision(&self) -> &str {
            &self.revision
        }

        fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
            Box::pin(async move {
                let stream = self.open_raw_stream(false)?;
                Ok(Box::new(NemotronDictationStream {
                    stream: Arc::new(Mutex::new(Some(stream))),
                    emitted_utterance: String::new(),
                    had_any_output: false,
                    steps: StreamSteps::default(),
                }) as Box<dyn SpeechStream>)
            })
        }

        fn open_listening(
            &self,
            path: std::path::PathBuf,
        ) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
            Box::pin(async move {
                let diarizer = Diarizer::open(&path)?;
                let stream = self.open_raw_stream(true)?;
                Ok(Box::new(NemotronListeningStream {
                    stream: Some(stream),
                    diarizer: Some(diarizer),
                    transcript: Transcript::default(),
                    live_interim: String::new(),
                    last_final_sample: 0,
                    voiced: 0,
                    voiced_frame: 0,
                    steps: StreamSteps::default(),
                }) as Box<dyn SpeechStream>)
            })
        }

        fn open_unlabelled(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
            Box::pin(async move {
                let stream = self.open_raw_stream(true)?;
                Ok(Box::new(NemotronListeningStream {
                    stream: Some(stream),
                    diarizer: None,
                    transcript: Transcript::default(),
                    live_interim: String::new(),
                    last_final_sample: 0,
                    voiced: 0,
                    voiced_frame: 0,
                    steps: StreamSteps::default(),
                }) as Box<dyn SpeechStream>)
            })
        }
    }

    struct NemotronDictationStream {
        stream: Arc<Mutex<Option<StreamGuard>>>,
        emitted_utterance: String,
        had_any_output: bool,
        steps: StreamSteps,
    }

    impl NemotronDictationStream {
        fn drain_results(
            stream: &StreamGuard,
            emitted_utterance: &mut String,
            had_any_output: &mut bool,
            steps: &mut StreamSteps,
        ) -> Result<String, String> {
            let api = &stream._owner.api;
            let mut out = String::new();
            loop {
                let mut res_handle: Handle = std::ptr::null_mut();
                api.check(
                    unsafe { (api.stream_next)(stream.stream, &mut res_handle) },
                    "stream_next",
                )?;
                if res_handle.is_null() {
                    break;
                }
                let _res_guard = ResultGuard {
                    api,
                    result: res_handle,
                };
                let is_final = unsafe { (api.result_is_final)(res_handle) };
                let processed_sec = unsafe { (api.result_audio_processed)(res_handle) };
                if processed_sec.is_finite() && processed_sec >= 0.0 {
                    let samples = (processed_sec as f64 * RATE as f64).round() as u64;
                    steps.committed = steps.committed.max(samples);
                }
                let alt_count = unsafe { (api.result_alternative_count)(res_handle) };
                if alt_count > 0 {
                    let transcript = read_cstr(unsafe { (api.result_transcript)(res_handle, 0) });
                    let delta = extract_dictation_delta(
                        emitted_utterance,
                        had_any_output,
                        &transcript,
                        is_final,
                    );
                    if !delta.is_empty() {
                        steps.text = steps.text.saturating_add(1);
                        out.push_str(&delta);
                    }
                }
                if is_final {
                    steps.boundary = steps.boundary.saturating_add(1);
                }
            }
            Ok(out)
        }
    }

    impl SpeechStream for NemotronDictationStream {
        fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
            Box::pin(async move {
                let stream_arc = self.stream.clone();
                let guard = stream_arc
                    .lock()
                    .map_err(|_| "dictation stream lock poisoned".to_string())?;
                let stream = guard
                    .as_ref()
                    .ok_or_else(|| "the dictation session is already finished".to_string())?;
                let api = &stream._owner.api;
                if !pcm.is_empty() {
                    api.check(
                        unsafe {
                            (api.stream_push_f32)(
                                stream.stream,
                                pcm.as_ptr(),
                                pcm.len(),
                                RATE as i32,
                            )
                        },
                        "stream_push_f32",
                    )?;
                }
                let delta = Self::drain_results(
                    stream,
                    &mut self.emitted_utterance,
                    &mut self.had_any_output,
                    &mut self.steps,
                )?;
                Ok(if delta.is_empty() {
                    Vec::new()
                } else {
                    vec![delta]
                })
            })
        }

        fn steps(&self) -> StreamSteps {
            self.steps
        }

        fn finish(&mut self) -> SpeechFuture<'_, String> {
            Box::pin(async move {
                let stream_arc = self.stream.clone();
                let mut guard = stream_arc
                    .lock()
                    .map_err(|_| "dictation stream lock poisoned".to_string())?;
                let stream = guard
                    .take()
                    .ok_or_else(|| "the dictation session is already finished".to_string())?;
                let api = &stream._owner.api;
                api.check(
                    unsafe { (api.stream_finish)(stream.stream) },
                    "stream_finish",
                )?;
                Self::drain_results(
                    &stream,
                    &mut self.emitted_utterance,
                    &mut self.had_any_output,
                    &mut self.steps,
                )
            })
        }
    }

    struct NemotronListeningStream {
        stream: Option<StreamGuard>,
        diarizer: Option<Diarizer>,
        transcript: Transcript,
        live_interim: String,
        last_final_sample: usize,
        voiced: u64,
        voiced_frame: usize,
        steps: StreamSteps,
    }

    impl NemotronListeningStream {
        fn push_result_into_transcript(
            &mut self,
            res_handle: Handle,
            api: &AsrApi,
        ) -> Result<(), String> {
            let is_final = unsafe { (api.result_is_final)(res_handle) };
            let alt_count = unsafe { (api.result_alternative_count)(res_handle) };
            if alt_count == 0 {
                if is_final {
                    self.live_interim.clear();
                    self.last_final_sample = self.transcript.accepted;
                    self.steps.boundary = self.steps.boundary.saturating_add(1);
                }
                return Ok(());
            }

            if !is_final {
                let transcript = read_cstr(unsafe { (api.result_transcript)(res_handle, 0) });
                self.live_interim = transcript.trim().to_string();
                return Ok(());
            }

            self.live_interim.clear();
            self.last_final_sample = self.transcript.accepted;
            self.steps.boundary = self.steps.boundary.saturating_add(1);

            let word_count = unsafe { (api.result_word_count)(res_handle, 0) };
            if word_count == 0 {
                let transcript = read_cstr(unsafe { (api.result_transcript)(res_handle, 0) });
                if let Some(piece) = format_listening_word(&transcript) {
                    let span = clamp_word_span(
                        0,
                        (self.transcript.accepted / 16) as i32,
                        self.transcript.accepted,
                    );
                    self.transcript.push(piece, span)?;
                    self.steps.text = self.steps.text.saturating_add(1);
                }
                return Ok(());
            }

            for i in 0..word_count {
                let raw_word = read_cstr(unsafe { (api.result_word_text)(res_handle, 0, i) });
                let Some(piece) = format_listening_word(&raw_word) else {
                    continue;
                };
                let start_ms = unsafe { (api.result_word_start_time)(res_handle, 0, i) };
                let end_ms = unsafe { (api.result_word_end_time)(res_handle, 0, i) };
                let span = clamp_word_span(start_ms, end_ms, self.transcript.accepted);
                self.transcript.push(piece, span)?;
                self.steps.text = self.steps.text.saturating_add(1);
            }
            Ok(())
        }

        fn drain_asr(&mut self, stream_handle: Handle, api: &AsrApi) -> Result<(), String> {
            loop {
                let mut res_handle: Handle = std::ptr::null_mut();
                api.check(
                    unsafe { (api.stream_next)(stream_handle, &mut res_handle) },
                    "stream_next",
                )?;
                if res_handle.is_null() {
                    break;
                }
                let _guard = ResultGuard {
                    api,
                    result: res_handle,
                };
                self.push_result_into_transcript(res_handle, api)?;
            }
            Ok(())
        }

        fn drain_transcript(&mut self, finished: bool) -> Result<Vec<String>, String> {
            match &self.diarizer {
                Some(diarizer) => {
                    let frames: Frames = diarizer.frames(self.transcript.accepted)?;
                    self.voiced += frames.voiced_from(self.voiced_frame) as u64 * 160;
                    self.voiced_frame = self.voiced_frame.max(frames.end);
                    self.transcript.drain(&frames, finished)
                }
                None => Ok(self.transcript.drain_unlabelled()),
            }
        }
    }

    impl SpeechStream for NemotronListeningStream {
        fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
            Box::pin(async move {
                self.transcript.accept_audio(pcm.len())?;
                if let Some(diarizer) = &mut self.diarizer {
                    diarizer.push_audio(&pcm)?;
                }
                let stream = self
                    .stream
                    .as_ref()
                    .ok_or_else(|| "Listening session already finished".to_string())?;
                let api = stream._owner.api;
                let handle = stream.stream;
                if !pcm.is_empty() {
                    api.check(
                        unsafe {
                            (api.stream_push_f32)(handle, pcm.as_ptr(), pcm.len(), RATE as i32)
                        },
                        "stream_push_f32",
                    )?;
                }
                if self
                    .transcript
                    .accepted
                    .saturating_sub(self.last_final_sample)
                    >= FORCE_ENDPOINT_INTERVAL_SAMPLES
                {
                    api.check(
                        unsafe { (api.stream_force_endpoint)(handle) },
                        "stream_force_endpoint",
                    )?;
                }
                self.drain_asr(handle, &api)?;
                self.drain_transcript(false)
            })
        }

        fn finish(&mut self) -> SpeechFuture<'_, String> {
            Box::pin(async move {
                let stream = self
                    .stream
                    .take()
                    .ok_or_else(|| "Listening session already finished".to_string())?;
                if let Some(diarizer) = &mut self.diarizer {
                    diarizer.finish_audio()?;
                }
                let api = stream._owner.api;
                api.check(
                    unsafe { (api.stream_finish)(stream.stream) },
                    "stream_finish",
                )?;
                self.drain_asr(stream.stream, &api)?;
                Ok(self.drain_transcript(true)?.concat())
            })
        }

        fn waiting(&self) -> String {
            let committed_waiting = self.transcript.waiting();
            if self.live_interim.is_empty() {
                return committed_waiting;
            }
            if committed_waiting.is_empty() {
                self.live_interim.clone()
            } else {
                format!("{committed_waiting} {}", self.live_interim)
            }
        }

        fn steps(&self) -> StreamSteps {
            StreamSteps {
                text: self.steps.text,
                pad: self.steps.pad,
                boundary: self.steps.boundary,
                voiced: self.voiced,
                committed: self.transcript.committed_through() as u64,
            }
        }
    }
}

#[cfg(all(feature = "native-inference", target_os = "macos"))]
pub(crate) use native::loader;

#[cfg(test)]
mod tests {
    use super::{clamp_word_span, extract_dictation_delta, format_listening_word};

    #[test]
    fn ut_pap_196_nemotron_dictation_delta_and_span_clamping() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-196
        // COUNTEREXAMPLE: a full-utterance hypothesis emitted un-diffed duplicates prior words or drops spaces across utterances, and raw ms offsets exceeding accepted audio fail Transcript::push.
        let mut emitted = String::new();
        let mut had_any = false;
        assert_eq!(
            extract_dictation_delta(&mut emitted, &mut had_any, "Hello", false),
            ""
        );
        assert_eq!(
            extract_dictation_delta(&mut emitted, &mut had_any, "Hello world", false),
            "Hello"
        );
        assert_eq!(
            extract_dictation_delta(&mut emitted, &mut had_any, "Hello world, friend.", true),
            " world, friend."
        );
        assert_eq!(emitted, "");
        assert_eq!(
            extract_dictation_delta(&mut emitted, &mut had_any, "Next sentence.", true),
            " Next sentence."
        );

        assert_eq!(format_listening_word("Hello"), Some(" Hello".into()));
        assert_eq!(format_listening_word("."), Some(".".into()));
        assert_eq!(format_listening_word("   "), None);

        assert_eq!(clamp_word_span(0, 100, 16_000), Some(0..1600));
        assert_eq!(clamp_word_span(-50, 5000, 16_000), Some(0..16_000));
        assert_eq!(clamp_word_span(2000, 2000, 16_000), Some(15_999..16_000));
        assert_eq!(clamp_word_span(0, 100, 0), None);
    }
}
