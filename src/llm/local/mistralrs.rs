//! In-process mistral.rs provider (REQ-PAP-057, DET-PAP-032).
//!
//! Papyrus retains ownership of its tool loop. This adapter only translates
//! messages/tool schemas, runs the model, and translates the response back.

use std::future::Future;
use std::sync::{Arc, OnceLock, RwLock};

use mistralrs::{
    CalledFunction, Function, IsqBits, Model, ModelBuilder, RequestBuilder, Response,
    TextMessageRole, Tool, ToolCallResponse, ToolCallType, ToolChoice, ToolType,
    UqffMultimodalModelBuilder,
};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::config::{NativeLlmConfig, NativeQuantization};

use super::{
    ChatRequest, LlmClient, LlmError, TokenStream, TokenUsage, ToolCall, ToolChatResponse,
    ToolChatStep, ToolMessage, ToolSpec,
};

struct LoadedModel {
    key: String,
    model: Arc<Model>,
}

/// The CHAT-role resident (DD-119): one process-wide resident chat model,
/// with a bounded gate serializing requests and model switches so configured
/// alternatives cannot all consume RAM/VRAM. Since issue #317 the engine
/// layer holds per-role residents — the speech resident lives in
/// `llm::speech` with its own slot and admission, and neither gate can
/// observe the other (REQ-PAP-170).
struct NativeEngine {
    gate: Arc<Semaphore>,
    loaded: Mutex<Option<LoadedModel>>,
    /// Synchronous readiness mirror for status reporting. Model ownership stays
    /// in `loaded`; this contains only the key of the currently resident model.
    loaded_key: RwLock<Option<String>>,
}

impl NativeEngine {
    fn new() -> Self {
        Self {
            gate: Arc::new(Semaphore::new(1)),
            loaded: Mutex::new(None),
            loaded_key: RwLock::new(None),
        }
    }

    fn is_loaded(&self, key: &str) -> bool {
        self.loaded_key
            .read()
            .map(|loaded| loaded.as_deref() == Some(key))
            .unwrap_or(false)
    }

    async fn acquire(
        &self,
        model_id: &str,
        config: &NativeLlmConfig,
    ) -> Result<(OwnedSemaphorePermit, Arc<Model>), LlmError> {
        let permit = self
            .gate
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| LlmError::Unavailable("native inference engine stopped".into()))?;
        let key = model_key(model_id, config);
        let mut loaded = self.loaded.lock().await;
        if let Some(current) = loaded.as_ref() {
            if current.key == key {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] reusing resident native model: {model_id}");
                }
                return Ok((permit, current.model.clone()));
            }
        }

        if let Ok(mut loaded_key) = self.loaded_key.write() {
            *loaded_key = None;
        }
        if crate::debug_enabled() {
            eprintln!("[papyrus-debug] loading native model: {model_id}");
        }

        // Deliberately do not enable mistral.rs logging, MCP, search, shell,
        // code execution, or its agent loop. Those responsibilities stay in Papyrus.
        let built = if let Some(uqff) = &config.uqff {
            let mut builder =
                UqffMultimodalModelBuilder::new(model_id, vec![uqff.into()]).into_inner();
            if config.force_cpu {
                builder = builder.with_force_cpu();
            }
            if let Some(revision) = &config.revision {
                builder = builder.with_hf_revision(revision);
            }
            builder.build().await
        } else {
            let mut builder = ModelBuilder::new(model_id);
            if config.quantization == NativeQuantization::Auto4Bit {
                builder = builder.with_auto_isq(IsqBits::Four);
            }
            if config.force_cpu {
                builder = builder.with_force_cpu();
            }
            if let Some(revision) = &config.revision {
                builder = builder.with_hf_revision(revision);
            }
            builder.build().await
        };
        let model = Arc::new(built.map_err(|e| {
            LlmError::Unavailable(format!("cannot load native model '{model_id}': {e}"))
        })?);
        *loaded = Some(LoadedModel {
            key: key.clone(),
            model: model.clone(),
        });
        if let Ok(mut loaded_key) = self.loaded_key.write() {
            *loaded_key = Some(key);
        }
        Ok((permit, model))
    }
}

fn model_key(model_id: &str, config: &NativeLlmConfig) -> String {
    format!(
        "{model_id}|{:?}|{:?}|{:?}|{}|{}",
        config.revision, config.uqff, config.quantization, config.force_cpu, config.max_tokens
    )
}

fn shared_engine() -> Arc<NativeEngine> {
    static ENGINE: OnceLock<Arc<NativeEngine>> = OnceLock::new();
    ENGINE.get_or_init(|| Arc::new(NativeEngine::new())).clone()
}

/// Return the HTTP-facing token stream before a potentially minutes-long lazy
/// model load begins. Keeping the producer in a spawned task lets Axum send the
/// response headers and initial phase event immediately instead of leaving the
/// browser's fetch waiting until all weights are resident.
fn deferred_token_stream<F, Fut>(producer: F) -> TokenStream
where
    F: FnOnce(tokio::sync::mpsc::UnboundedSender<Result<String, LlmError>>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task_errors = tx.clone();
    tokio::spawn(async move {
        if let Err(error) = tokio::spawn(producer(tx)).await {
            let detail = if error.is_panic() {
                "native inference task panicked"
            } else {
                "native inference task was cancelled"
            };
            let _ = task_errors.send(Err(LlmError::Inference(detail.into())));
        }
    });
    Box::pin(async_stream::stream! {
        while let Some(item) = rx.recv().await {
            yield item;
        }
    })
}

pub struct MistralRsClient {
    model_id: String,
    config: NativeLlmConfig,
    context_window: Option<u64>,
    engine: Arc<NativeEngine>,
}

impl MistralRsClient {
    pub fn new(model_id: String, config: NativeLlmConfig) -> Self {
        Self {
            model_id,
            config,
            context_window: None,
            engine: shared_engine(),
        }
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }
}

fn native_tools(specs: &[ToolSpec]) -> Result<Vec<Tool>, LlmError> {
    specs
        .iter()
        .map(|spec| {
            let parameters = spec.parameters.as_object().ok_or_else(|| {
                LlmError::Protocol(format!(
                    "tool '{}' parameters must be a JSON object schema",
                    spec.name
                ))
            })?;
            Ok(Tool {
                tp: ToolType::Function,
                function: Function {
                    description: Some(spec.description.clone()),
                    name: spec.name.clone(),
                    strict: None,
                    parameters: Some(
                        parameters
                            .iter()
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    ),
                },
            })
        })
        .collect()
}

/// DET-PAP-099: an approved image is decoded with the format its **declared**
/// media type names, never one sniffed from the bytes, so a declared/content
/// mismatch is a refusal rather than a silent re-interpretation. The table is
/// asserted against `NATIVE_DELIVERABLE_MIME_TYPES` by UT-PAP-116 so the
/// declarable set and the decodable set cannot drift apart.
fn image_format(mime_type: &str) -> Option<image::ImageFormat> {
    Some(match mime_type {
        "image/bmp" => image::ImageFormat::Bmp,
        "image/gif" => image::ImageFormat::Gif,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/png" => image::ImageFormat::Png,
        "image/tiff" => image::ImageFormat::Tiff,
        "image/webp" => image::ImageFormat::WebP,
        _ => return None,
    })
}

/// DET-PAP-099: an explicit decoded-size ceiling. An approved file is trusted
/// to be the user's, not to be small: a header claiming enormous dimensions
/// costs a diagnostic here rather than the process's memory.
const MAX_DECODED_PIXELS: u64 = 64 * 1024 * 1024;

/// Decode one approved image into the engine's input form (DET-PAP-099).
fn decode_image(file: &super::FileInput) -> Result<image::DynamicImage, LlmError> {
    let refuse = |reason: String| {
        LlmError::Protocol(format!(
            "cannot deliver file '{}' ({}) to the local model: {reason}",
            file.name, file.mime_type
        ))
    };
    let format = image_format(&file.mime_type)
        .ok_or_else(|| refuse("no bundled decoder handles this media type".into()))?;

    let mut reader = image::ImageReader::new(std::io::Cursor::new(file.bytes.as_slice()));
    reader.set_format(format);
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(MAX_DECODED_PIXELS * 4);
    reader.limits(limits);

    let (width, height) = reader
        .into_dimensions()
        .map_err(|error| refuse(format!("the bytes are not a readable {format:?}: {error}")))?;
    if u64::from(width) * u64::from(height) > MAX_DECODED_PIXELS {
        return Err(refuse(format!(
            "{width}×{height} exceeds the {MAX_DECODED_PIXELS}-pixel limit for a local model input"
        )));
    }

    let mut reader = image::ImageReader::new(std::io::Cursor::new(file.bytes.as_slice()));
    reader.set_format(format);
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(MAX_DECODED_PIXELS * 4);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|error| refuse(format!("the bytes are not a readable {format:?}: {error}")))
}

/// DET-PAP-099: how many frames of an animation are carried. Gemma 4 spends a
/// per-frame soft-token budget on video, so an animation with hundreds of
/// frames would crowd out the document itself. Frames are sampled evenly across
/// the whole animation rather than truncated, so the model sees the shape of
/// the motion rather than only its beginning.
const MAX_VIDEO_FRAMES: usize = 24;

/// DET-PAP-099: bounds on an approved audio file. The bytes cap keeps the
/// decoder's working set bounded before it allocates; the duration cap keeps a
/// long recording from silently consuming the whole context window.
const MAX_AUDIO_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUDIO_SECONDS: f64 = 900.0;

/// The formats whose frames Papyrus can decode without a container demuxer.
/// A still one of these is an image; an animated one is video (DET-PAP-099).
fn animation_format(mime_type: &str) -> Option<image::ImageFormat> {
    match mime_type {
        "image/gif" => Some(image::ImageFormat::Gif),
        "image/webp" => Some(image::ImageFormat::WebP),
        _ => None,
    }
}

/// Evenly spaced frame indices — the same even-sampling rule the engine's own
/// helper applies, reimplemented because the facade does not re-export it.
fn sampled_indices(total: usize, wanted: usize) -> Vec<usize> {
    if total <= wanted {
        return (0..total).collect();
    }
    (0..wanted)
        .map(|i| i * (total - 1) / (wanted - 1).max(1))
        .collect()
}

/// Decode an animated GIF/WebP into sampled frames plus the original frame
/// rate. Returns `None` when the file holds a single frame, which is a still
/// picture and belongs on the image path.
fn decode_animation(file: &super::FileInput) -> Result<Option<mistralrs::VideoInput>, LlmError> {
    use image::AnimationDecoder;

    let refuse = |reason: String| {
        LlmError::Protocol(format!(
            "cannot deliver file '{}' ({}) to the local model: {reason}",
            file.name, file.mime_type
        ))
    };
    let Some(format) = animation_format(&file.mime_type) else {
        return Ok(None);
    };
    let cursor = std::io::Cursor::new(file.bytes.as_slice());
    let frames = match format {
        image::ImageFormat::Gif => image::codecs::gif::GifDecoder::new(cursor)
            .map_err(|error| refuse(format!("the bytes are not a readable GIF: {error}")))?
            .into_frames()
            .collect_frames(),
        _ => image::codecs::webp::WebPDecoder::new(cursor)
            .map_err(|error| refuse(format!("the bytes are not a readable WebP: {error}")))?
            .into_frames()
            .collect_frames(),
    }
    .map_err(|error| refuse(format!("the animation could not be read: {error}")))?;

    if frames.len() <= 1 {
        // A single-frame GIF/WebP is a picture, not a film.
        return Ok(None);
    }

    // Guard the decoded pixel budget across the whole animation, not per frame.
    let (width, height) = frames[0].buffer().dimensions();
    let total_pixels = u64::from(width) * u64::from(height) * frames.len() as u64;
    if total_pixels > MAX_DECODED_PIXELS {
        return Err(refuse(format!(
            "{} frames of {width}×{height} exceed the {MAX_DECODED_PIXELS}-pixel limit \
             for a local model input",
            frames.len()
        )));
    }

    // The original frame rate, averaged over the declared inter-frame delays.
    // A zero/absent delay means the file did not say; 10 fps is the browsers'
    // long-standing default for such GIFs and keeps timestamps plausible.
    let total_ms: f64 = frames
        .iter()
        .map(|frame| {
            let (numer, denom) = frame.delay().numer_denom_ms();
            f64::from(numer) / f64::from(denom.max(1))
        })
        .sum();
    let fps = if total_ms > 0.0 {
        frames.len() as f64 / (total_ms / 1000.0)
    } else {
        10.0
    };

    let indices = sampled_indices(frames.len(), MAX_VIDEO_FRAMES);
    let sampled: Vec<image::DynamicImage> = indices
        .iter()
        .map(|&i| image::DynamicImage::ImageRgba8(frames[i].buffer().clone()))
        .collect();
    Ok(Some(mistralrs::VideoInput::from_frames(
        sampled,
        fps,
        Some(indices),
    )))
}

/// Decode one approved audio file. The engine's own decoder is used, so the
/// deliverable formats are exactly the ones it was built with (DET-PAP-100).
fn decode_audio(file: &super::FileInput) -> Result<mistralrs::AudioInput, LlmError> {
    let refuse = |reason: String| {
        LlmError::Protocol(format!(
            "cannot deliver file '{}' ({}) to the local model: {reason}",
            file.name, file.mime_type
        ))
    };
    if file.bytes.len() > MAX_AUDIO_BYTES {
        return Err(refuse(format!(
            "{} bytes exceeds the {MAX_AUDIO_BYTES}-byte limit for a local model input",
            file.bytes.len()
        )));
    }
    let audio = mistralrs::AudioInput::from_bytes(file.bytes.as_slice())
        .map_err(|error| refuse(format!("the recording could not be read: {error}")))?;
    let seconds = if audio.sample_rate == 0 || audio.channels == 0 {
        0.0
    } else {
        audio.samples.len() as f64 / f64::from(audio.sample_rate) / f64::from(audio.channels)
    };
    if seconds > MAX_AUDIO_SECONDS {
        return Err(refuse(format!(
            "{seconds:.0} seconds exceeds the {MAX_AUDIO_SECONDS:.0}-second limit \
             for a local model input"
        )));
    }
    Ok(audio)
}

fn native_request(
    messages: &[ToolMessage],
    tools: &[ToolSpec],
    max_tokens: usize,
) -> Result<RequestBuilder, LlmError> {
    let mut request = RequestBuilder::new();
    for message in messages {
        request = match message {
            ToolMessage::System(text) => request.add_message(TextMessageRole::System, text),
            ToolMessage::User(text) => request.add_message(TextMessageRole::User, text),
            ToolMessage::Assistant(text) => request.add_message(TextMessageRole::Assistant, text),
            ToolMessage::AssistantToolCalls(calls) => {
                let native_calls = calls
                    .iter()
                    .enumerate()
                    .map(|(index, call)| ToolCallResponse {
                        index,
                        id: call.id.clone(),
                        tp: ToolCallType::Function,
                        function: CalledFunction {
                            name: call.name.clone(),
                            arguments: call.arguments.to_string(),
                        },
                    })
                    .collect();
                request.add_message_with_tool_call(TextMessageRole::Assistant, "", native_calls)
            }
            ToolMessage::ToolResult {
                call_id, content, ..
            } => request.add_tool_message(content, call_id),
            // DET-PAP-099: two messages, not one. The tool result answers the
            // outstanding call so the protocol stays well-formed; the media
            // then arrives as a user-role multimodal message. This mirrors the
            // Gemini mapping (DET-PAP-022), where the media is likewise a
            // separate typed part following the function result. The previous
            // shape dropped `file` entirely and sent only the text.
            ToolMessage::FileResult {
                call_id,
                content,
                file,
                ..
            } => {
                let with_result = request.add_tool_message(content, call_id);
                if file.mime_type == "application/pdf" {
                    let pages = crate::pdf_renderer::expand_for_local(file)?;
                    let caption = format!(
                        "Rendered PDF '{}' as {} ordered page image(s): {}.",
                        file.name,
                        pages.len(),
                        pages
                            .iter()
                            .map(|page| page.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    let images = pages
                        .iter()
                        .map(decode_image)
                        .collect::<Result<Vec<_>, _>>()?;
                    with_result.add_image_message(TextMessageRole::User, caption, images)
                } else {
                    let caption = format!("Attached file '{}' ({}).", file.name, file.mime_type);
                    match super::modality_of(&file.mime_type) {
                        // An animated GIF/WebP is film, not a picture: delivering
                        // only its first frame would drop what the user attached it
                        // for. A single-frame one falls through to the image path.
                        Some(super::Modality::Image) => match decode_animation(file)? {
                            Some(video) => with_result.add_video_message(
                                TextMessageRole::User,
                                caption,
                                vec![video],
                            ),
                            None => with_result.add_image_message(
                                TextMessageRole::User,
                                caption,
                                vec![decode_image(file)?],
                            ),
                        },
                        Some(super::Modality::Audio) => with_result.add_audio_message(
                            TextMessageRole::User,
                            caption,
                            vec![decode_audio(file)?],
                        ),
                        // Container video has no demuxer in this build, and an
                        // unclassifiable type is rejected at startup (DET-PAP-100).
                        // Refusing here rather than silently sending text keeps that
                        // guarantee true if the two ever drift.
                        Some(super::Modality::Video) | None => {
                            return Err(LlmError::Protocol(format!(
                                "cannot deliver file '{}' ({}) to the local model: \
                             container video has no decoder in this build",
                                file.name, file.mime_type
                            )))
                        }
                    }
                }
            }
        };
    }
    Ok(request
        .set_tools(native_tools(tools)?)
        .set_tool_choice(ToolChoice::Auto)
        .set_sampler_max_len(max_tokens)
        .with_truncate_sequence(false))
}

/// mistral.rs reports an OpenAI-shaped usage struct on every response
/// (DET-PAP-094). The counts are typed, so there is nothing to parse — only to
/// map into the neutral shape.
fn native_usage(usage: &mistralrs::Usage) -> TokenUsage {
    TokenUsage {
        input: Some(usage.prompt_tokens as u64),
        output: Some(usage.completion_tokens as u64),
        total: Some(usage.total_tokens as u64),
        total_required: false,
        // No cache pricing exists in-process (DET-PAP-094 3a): nothing is
        // billed, so there is no discounted read to state.
        cached: None,
        cache_creation: None,
        details: None,
    }
}

fn parse_response(
    response: mistralrs::ChatCompletionResponse,
) -> Result<ToolChatResponse, LlmError> {
    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| LlmError::Protocol("native model returned no choices".into()))?;
    if let Some(calls) = choice.message.tool_calls {
        if !calls.is_empty() {
            let calls = calls
                .into_iter()
                .map(|call| {
                    let arguments =
                        serde_json::from_str(&call.function.arguments).map_err(|e| {
                            LlmError::Protocol(format!(
                                "native tool '{}' returned invalid JSON arguments: {e}",
                                call.function.name
                            ))
                        })?;
                    Ok(ToolCall {
                        id: call.id,
                        name: call.function.name,
                        arguments,
                        meta: None,
                    })
                })
                .collect::<Result<Vec<_>, LlmError>>()?;
            return Ok(ToolChatResponse::Calls(calls));
        }
    }
    let parsed = parse_message_content(choice.message.content)?;
    if matches!(
        choice.finish_reason.as_str(),
        "tool_calls" | "function_call"
    ) {
        let mut fields = Vec::new();
        if choice
            .message
            .reasoning_content
            .as_deref()
            .is_some_and(|text| !text.is_empty())
        {
            fields.push("reasoning");
        }
        if matches!(&parsed, ToolChatResponse::Message(text) if !text.is_empty()) {
            fields.push("content");
        }
        let received = if fields.is_empty() {
            "none".to_string()
        } else {
            fields.join(", ")
        };
        return Err(LlmError::Protocol(format!(
            "native model stopped for {} without any tool calls (received: {received})",
            choice.finish_reason
        )));
    }
    Ok(parsed)
}

fn parse_message_content(content: Option<String>) -> Result<ToolChatResponse, LlmError> {
    let content = content.unwrap_or_default();
    if content.contains("<|tool_call>") || content.contains("<tool_call|>") {
        return Err(LlmError::Protocol(
            "native model returned an incomplete or unparsed tool call".into(),
        ));
    }
    if content.contains("<|channel>") || content.contains("<channel|>") {
        return Err(LlmError::Protocol(
            "native model returned incomplete or unparsed internal channel syntax".into(),
        ));
    }
    Ok(ToolChatResponse::Message(content))
}

#[async_trait::async_trait]
impl LlmClient for MistralRsClient {
    fn name(&self) -> String {
        format!("mistralrs/{}", self.model_id)
    }

    fn supports_tools(&self) -> bool {
        true
    }

    fn requires_model_load(&self) -> bool {
        !self
            .engine
            .is_loaded(&model_key(&self.model_id, &self.config))
    }

    fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        let engine = self.engine.clone();
        let model_id = self.model_id.clone();
        let config = self.config.clone();
        let request = RequestBuilder::new()
            .add_message(TextMessageRole::System, request.system)
            .add_message(TextMessageRole::User, request.user)
            .set_sampler_max_len(self.config.max_tokens)
            .with_truncate_sequence(false);
        Ok(deferred_token_stream(move |tx| async move {
            let (permit, model) = match engine.acquire(&model_id, &config).await {
                Ok(loaded) => loaded,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let _permit = permit;
            let mut stream = match model.stream_chat_request(request).await {
                Ok(stream) => stream,
                Err(e) => {
                    let _ = tx.send(Err(LlmError::Unavailable(format!(
                        "native inference request failed: {e}"
                    ))));
                    return;
                }
            };
            while let Some(response) = stream.next().await {
                let (item, terminal) = match response {
                    Response::Chunk(chunk) => {
                        let text = chunk
                            .choices
                            .first()
                            .and_then(|c| c.delta.content.clone())
                            .unwrap_or_default();
                        if text.is_empty() {
                            continue;
                        }
                        (Ok(text), false)
                    }
                    Response::Done(_) => break,
                    Response::InternalError(e) | Response::ValidationError(e) => {
                        (Err(LlmError::Inference(e.to_string())), true)
                    }
                    Response::ModelError(message, _) => (Err(LlmError::Inference(message)), true),
                    _ => continue,
                };
                if tx.send(item).is_err() {
                    // The HTTP response was dropped (Stop). Dropping the SDK
                    // stream prevents any result from reaching Papyrus; the SDK
                    // currently exposes no stronger per-request cancellation API.
                    break;
                }
                if terminal {
                    break;
                }
            }
        }))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        let (permit, model) = self.engine.acquire(&self.model_id, &self.config).await?;
        let request = native_request(&messages, tools, self.config.max_tokens)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            // Keep the only inference permit even when the HTTP request is
            // aborted. mistral.rs 0.8 has no public per-request cancellation
            // handle, so the abandoned device request must finish before a
            // model switch or another native turn can start.
            let _permit = permit;
            let result = model
                .send_chat_request(request)
                .await
                .map_err(|e| LlmError::Inference(format!("native inference failed: {e}")))
                .and_then(|response| {
                    let usage = native_usage(&response.usage);
                    parse_response(response).map(|parsed| ToolChatStep::new(parsed, Some(usage)))
                });
            let _ = tx.send(result);
        });
        rx.await
            .map_err(|_| LlmError::Unavailable("native inference task stopped".into()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mistralrs::RequestLike;
    use serde_json::json;

    #[tokio::test]
    async fn native_stream_is_returned_before_its_producer_is_ready() {
        use futures::StreamExt;
        use tokio::sync::Notify;
        use tokio::time::{timeout, Duration};

        let ready = Arc::new(Notify::new());
        let producer_ready = ready.clone();
        let mut stream = deferred_token_stream(move |tx| async move {
            producer_ready.notified().await;
            let _ = tx.send(Ok("ready".into()));
        });

        assert!(
            timeout(Duration::from_millis(20), stream.next())
                .await
                .is_err(),
            "consumer must exist while the simulated loader is still pending"
        );
        ready.notify_one();
        assert_eq!(stream.next().await.unwrap().unwrap(), "ready");
    }

    #[tokio::test]
    async fn native_stream_surfaces_producer_panics() {
        use futures::StreamExt;

        let mut stream = deferred_token_stream(|_tx| async move {
            panic!("sentinel native producer panic");
        });
        let item = stream.next().await.expect("panic becomes a stream item");
        assert!(
            matches!(item, Err(LlmError::Inference(message)) if message.contains("panicked")),
            "producer panic must not look like an empty successful response"
        );
    }

    #[test]
    fn native_readiness_tracks_the_resident_model_key() {
        let engine = NativeEngine::new();
        assert!(!engine.is_loaded("model-a"));
        *engine.loaded_key.write().unwrap() = Some("model-a".into());
        assert!(engine.is_loaded("model-a"));
        assert!(!engine.is_loaded("model-b"));
    }

    #[test]
    fn native_uqff_models_advertise_tools() {
        let client = MistralRsClient::new(
            "mistralrs-community/gemma-4-31B-it-UQFF".into(),
            NativeLlmConfig {
                revision: None,
                uqff: Some("afq4-0.uqff".into()),
                quantization: NativeQuantization::None,
                force_cpu: false,
                max_tokens: 256,
            },
        );
        assert!(client.supports_tools());
    }

    #[test]
    fn native_tool_schema_preserves_root_fields() {
        let tools = native_tools(&[ToolSpec {
            name: "replace_element".into(),
            description: "Replace one element".into(),
            parameters: json!({
                "type": "object",
                "properties": {"id": {"type": "string"}, "html": {"type": "string"}},
                "required": ["id", "html"],
                "additionalProperties": false
            }),
        }])
        .unwrap();
        let params = tools[0].function.parameters.as_ref().unwrap();
        assert_eq!(params.get("type"), Some(&json!("object")), "type preserved");
        assert!(params.contains_key("properties"), "properties preserved");
        assert_eq!(
            params.get("required"),
            Some(&json!(["id", "html"])),
            "required preserved"
        );
        assert_eq!(
            params.get("additionalProperties"),
            Some(&json!(false)),
            "strictness preserved"
        );
    }

    #[test]
    fn native_request_preserves_tool_call_ids_and_results() {
        let messages = vec![
            ToolMessage::AssistantToolCalls(vec![ToolCall {
                id: "call-sentinel-42".into(),
                name: "get_outline".into(),
                arguments: json!({}),
                meta: None,
            }]),
            ToolMessage::ToolResult {
                call_id: "call-sentinel-42".into(),
                name: "get_outline".into(),
                content: "outline-result".into(),
            },
        ];
        let request = native_request(&messages, &[], 128).unwrap();
        let encoded = serde_json::to_value(request.messages_ref()).unwrap();
        let text = encoded.to_string();
        assert!(
            text.contains("call-sentinel-42"),
            "call id preserved: {text}"
        );
        assert!(
            text.contains("outline-result"),
            "tool result preserved: {text}"
        );
    }

    /// Encode a tiny image of `w`×`h` in `format`, so the fixtures below are
    /// real bytes rather than a mock of the decoder under test.
    fn encoded_image(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
        let image = image::DynamicImage::new_rgb8(w, h);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, format).expect("encode fixture");
        bytes.into_inner()
    }

    fn file_result(name: &str, mime_type: &str, bytes: Vec<u8>) -> ToolMessage {
        ToolMessage::FileResult {
            call_id: "call-file-7".into(),
            name: "upload_file".into(),
            content: "approved file attached".into(),
            file: crate::llm::FileInput {
                name: name.into(),
                mime_type: mime_type.into(),
                bytes: Arc::new(bytes),
                page_range: None,
            },
        }
    }

    /// UT-PAP-113: the defining regression. Before DET-PAP-099 a `FileResult`
    /// became `add_tool_message` alone and the bytes were dropped on the floor.
    #[test]
    fn ut_pap_113_native_file_result_carries_its_image() {
        let bytes = encoded_image(7, 5, image::ImageFormat::Png);
        let messages = vec![file_result("chart.png", "image/png", bytes)];
        let request = native_request(&messages, &[], 128).unwrap();

        // The image reached the builder as an image, not as a description.
        let images = request.images_ref();
        assert_eq!(images.len(), 1, "exactly one image is carried");
        assert_eq!(
            (images[0].width(), images[0].height()),
            (7, 5),
            "the decoded image is the one supplied"
        );

        let encoded = serde_json::to_value(request.messages_ref()).unwrap();
        let messages = encoded.as_array().expect("messages array");
        assert_eq!(
            messages.len(),
            2,
            "the tool result and the media travel as two messages: {encoded}"
        );
        let text = encoded.to_string();
        assert!(text.contains("call-file-7"), "call id preserved: {text}");
        assert!(
            text.contains("approved file attached"),
            "tool result text preserved: {text}"
        );
        assert!(
            text.contains("chart.png") && text.contains("image/png"),
            "the media message names the file and its type: {text}"
        );
        // Ordering: the outstanding call is answered before the attachment.
        // `messages_ref` serializes each field as an `Either`, hence `Left`.
        assert_eq!(
            messages[0]["role"]["Left"], "tool",
            "the tool result comes first: {encoded}"
        );
        assert_eq!(
            messages[1]["role"]["Left"], "user",
            "the media follows it: {encoded}"
        );
    }

    /// CONFORMANCE: REQ-PAP-127 / IT-PAP-255
    /// COUNTEREXAMPLE: the in-process adapter keeps only the first PDF page or
    /// sends a separate tool result for every generated image.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "run through scripts/test-macos-pdf-renderer.sh"]
    fn it_pap_255_mistralrs_receives_one_ordered_pdf_image_group() {
        let messages = vec![file_result(
            "report.pdf",
            "application/pdf",
            crate::pdf_renderer::tests::three_page_pdf(),
        )];
        let request = native_request(&messages, &[], 128).unwrap();
        assert_eq!(request.images_ref().len(), 3);
        assert_eq!(request.messages_ref().len(), 2);
        let encoded = serde_json::to_value(request.messages_ref())
            .unwrap()
            .to_string();
        assert_eq!(encoded.matches("call-file-7").count(), 1, "{encoded}");
        for page in 1..=3 {
            assert!(
                encoded.contains(&format!("report-page-{page}-of-3.png")),
                "{encoded}"
            );
        }
    }

    /// UT-PAP-114: the decode is keyed to the *declared* type, so a mismatch is
    /// a refusal rather than a silent re-interpretation.
    #[test]
    fn ut_pap_114_declared_media_type_drives_the_decode() {
        let png = encoded_image(4, 4, image::ImageFormat::Png);
        native_request(&[file_result("ok.png", "image/png", png.clone())], &[], 128)
            .expect("a valid PNG declared as PNG builds");

        for (name, mime, bytes, case) in [
            (
                "shot.jpg",
                "image/jpeg",
                png.clone(),
                "declared/content mismatch",
            ),
            (
                "broken.png",
                "image/png",
                b"not an image at all".to_vec(),
                "corrupt bytes",
            ),
        ] {
            let Err(error) = native_request(&[file_result(name, mime, bytes)], &[], 128) else {
                panic!("{case} must be refused");
            };
            let LlmError::Protocol(message) = error else {
                panic!("{case} must be a protocol refusal, got {error:?}");
            };
            assert!(
                message.contains(name) && message.contains(mime),
                "{case} names the file and declared type: {message}"
            );
        }
    }

    /// UT-PAP-115: both sides of the decoded-pixel bound.
    #[test]
    fn ut_pap_115_oversized_image_is_refused_and_a_normal_one_is_not() {
        // A PNG header claiming more pixels than the ceiling, tiny on disk.
        let side = (MAX_DECODED_PIXELS as f64).sqrt() as u32 + 1024;
        let mut header = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        let mut ihdr = Vec::from(&b"IHDR"[..]);
        ihdr.extend_from_slice(&side.to_be_bytes());
        ihdr.extend_from_slice(&side.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        header.extend_from_slice(&13u32.to_be_bytes());
        header.extend_from_slice(&ihdr);
        header.extend_from_slice(&crc32(&ihdr).to_be_bytes());

        let Err(error) = native_request(&[file_result("huge.png", "image/png", header)], &[], 128)
        else {
            panic!("an image beyond the pixel ceiling must be refused");
        };
        let LlmError::Protocol(message) = error else {
            panic!("expected a protocol refusal, got {error:?}");
        };
        assert!(
            message.contains("huge.png"),
            "the refusal names the file: {message}"
        );

        native_request(
            &[file_result(
                "fine.png",
                "image/png",
                encoded_image(64, 64, image::ImageFormat::Png),
            )],
            &[],
            128,
        )
        .expect("an image inside the bound still builds");
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// Build an `n`-frame animation with the given per-frame delay.
    fn animated_gif(frames: usize, delay_ms: u32) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut buf);
            for i in 0..frames {
                let mut frame = image::RgbaImage::new(8, 8);
                let shade = (i * 255 / frames.max(1)) as u8;
                for pixel in frame.pixels_mut() {
                    *pixel = image::Rgba([shade, 0, 0, 255]);
                }
                encoder
                    .encode_frame(image::Frame::from_parts(
                        frame,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(delay_ms, 1),
                    ))
                    .expect("encode frame");
            }
        }
        buf.into_inner()
    }

    /// A minimal 16-bit PCM WAV, written by hand so the fixture is code rather
    /// than a committed blob.
    fn wav(sample_rate: u32, channels: u16, samples: usize) -> Vec<u8> {
        let data_len = (samples * channels as usize * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..samples * channels as usize {
            out.extend_from_slice(&((i as i16).wrapping_mul(97)).to_le_bytes());
        }
        out
    }

    /// UT-PAP-120: every declarable audio type reaches the model as audio.
    /// The three compressed fixtures are real files, so this fails if the
    /// engine's decoder is ever built without one of their codecs.
    #[test]
    fn ut_pap_120_declared_audio_types_decode_and_are_carried() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("audio/wav", wav(16_000, 1, 4_000)),
            (
                "audio/mpeg",
                include_bytes!("../../../tests/fixtures/tone.mp3").to_vec(),
            ),
            (
                "audio/flac",
                include_bytes!("../../../tests/fixtures/tone.flac").to_vec(),
            ),
            (
                "audio/ogg",
                include_bytes!("../../../tests/fixtures/tone.ogg").to_vec(),
            ),
        ];
        for (mime, bytes) in cases {
            let messages = vec![file_result("clip", mime, bytes)];
            let request = native_request(&messages, &[], 128)
                .unwrap_or_else(|e| panic!("{mime} must be deliverable: {e}"));
            let encoded = serde_json::to_value(request.messages_ref()).unwrap();
            let messages = encoded.as_array().expect("messages array");
            assert_eq!(messages.len(), 2, "{mime}: tool result then media");
            assert_eq!(messages[0]["role"]["Left"], "tool", "{mime}");
            assert_eq!(messages[1]["role"]["Left"], "user", "{mime}");
            assert!(
                encoded.to_string().contains("\"audio\""),
                "{mime} must arrive as an audio part: {encoded}"
            );
        }

        // Every declarable audio type is covered above; a new one must bring
        // its own evidence rather than riding on the others'.
        let declared: Vec<&str> = crate::llm::NATIVE_DELIVERABLE_MIME_TYPES
            .iter()
            .copied()
            .filter(|m| crate::llm::modality_of(m) == Some(crate::llm::Modality::Audio))
            .collect();
        assert_eq!(
            declared,
            ["audio/flac", "audio/mpeg", "audio/ogg", "audio/wav"],
            "adding a declarable audio type requires a fixture in this test"
        );
    }

    /// UT-PAP-120 (bounds and refusals): both audio ceilings, and unreadable
    /// bytes, refuse by name rather than reaching the model.
    #[test]
    fn ut_pap_120_audio_bounds_and_unreadable_bytes_refuse() {
        let oversized = vec![0u8; MAX_AUDIO_BYTES + 1];
        let Err(error) =
            native_request(&[file_result("huge.wav", "audio/wav", oversized)], &[], 128)
        else {
            panic!("an oversized recording must be refused before decoding");
        };
        let LlmError::Protocol(message) = error else {
            panic!("expected a protocol refusal, got {error:?}");
        };
        assert!(message.contains("huge.wav"), "names the file: {message}");

        // Longer than the duration ceiling, but small enough to decode.
        let long = wav(8_000, 1, (MAX_AUDIO_SECONDS as usize + 60) * 8_000);
        assert!(
            long.len() < MAX_AUDIO_BYTES,
            "fixture stays under the byte cap"
        );
        let Err(error) = native_request(&[file_result("long.wav", "audio/wav", long)], &[], 128)
        else {
            panic!("a recording past the duration ceiling must be refused");
        };
        let LlmError::Protocol(message) = error else {
            panic!("expected a protocol refusal, got {error:?}");
        };
        assert!(
            message.contains("long.wav") && message.contains("second"),
            "names the file and the ceiling: {message}"
        );

        let Err(error) = native_request(
            &[file_result(
                "broken.wav",
                "audio/wav",
                b"not audio".to_vec(),
            )],
            &[],
            128,
        ) else {
            panic!("unreadable audio must be refused");
        };
        assert!(matches!(error, LlmError::Protocol(_)));
    }

    /// UT-PAP-121: an animated GIF is film and arrives as video with its own
    /// frame rate; a single-frame one is a picture and stays on the image path.
    #[test]
    fn ut_pap_121_animated_images_are_delivered_as_video() {
        let animated = file_result("loop.gif", "image/gif", animated_gif(3, 100));
        let request = native_request(&[animated], &[], 128).expect("an animation is deliverable");
        let encoded = serde_json::to_value(request.messages_ref()).unwrap();
        assert!(
            encoded.to_string().contains("\"video\""),
            "an animated GIF must arrive as video, not a still: {encoded}"
        );
        assert!(
            request.images_ref().is_empty(),
            "its frames belong to the video input, not the image list"
        );

        let still = file_result("still.gif", "image/gif", animated_gif(1, 100));
        let request = native_request(&[still], &[], 128).expect("a still GIF is deliverable");
        let encoded = serde_json::to_value(request.messages_ref()).unwrap();
        assert!(
            encoded.to_string().contains("\"image\""),
            "a one-frame GIF is a picture: {encoded}"
        );
        assert_eq!(request.images_ref().len(), 1);
    }

    /// UT-PAP-122: frames are sampled evenly to a bound rather than truncated,
    /// so a long animation still shows its ending.
    #[test]
    fn ut_pap_122_long_animations_are_sampled_not_truncated() {
        let frames = MAX_VIDEO_FRAMES * 3 + 7;
        let file = crate::llm::FileInput {
            name: "long.gif".into(),
            mime_type: "image/gif".into(),
            bytes: Arc::new(animated_gif(frames, 40)),
            page_range: None,
        };
        let video = decode_animation(&file)
            .expect("decodes")
            .expect("more than one frame is video");

        assert_eq!(video.frames.len(), MAX_VIDEO_FRAMES, "bounded frame budget");
        assert_eq!(video.sampled_indices.len(), MAX_VIDEO_FRAMES);
        assert_eq!(video.sampled_indices[0], 0, "starts at the beginning");
        assert_eq!(
            *video.sampled_indices.last().unwrap(),
            frames - 1,
            "reaches the end — sampled, not truncated"
        );
        assert!(
            video.sampled_indices.windows(2).all(|w| w[0] < w[1]),
            "indices are strictly increasing"
        );
        // 40 ms per frame is 25 fps; timestamps must reflect the original rate.
        assert!(
            (video.fps - 25.0).abs() < 0.5,
            "frame rate comes from the declared delays, got {}",
            video.fps
        );

        // The even-sampling rule itself, at the boundaries.
        assert_eq!(sampled_indices(3, 24), vec![0, 1, 2], "short stays whole");
        assert_eq!(*sampled_indices(100, 24).last().unwrap(), 99);
        assert_eq!(sampled_indices(0, 24), Vec::<usize>::new());
    }

    /// UT-PAP-116 (adapter half): the declarable set and the decodable set are
    /// the same set. Configuration validates against the former; this decodes
    /// with the latter, so a drift would admit a type nothing can decode.
    #[test]
    fn ut_pap_116_declarable_types_are_exactly_the_decodable_ones() {
        let image_types = crate::llm::NATIVE_DELIVERABLE_MIME_TYPES
            .iter()
            .filter(|m| crate::llm::modality_of(m) == Some(crate::llm::Modality::Image));
        for mime in image_types {
            let format = image_format(mime)
                .unwrap_or_else(|| panic!("declarable type {mime} must map to a decoder format"));
            // Not just table agreement: actually round-trip each declared type,
            // so trimming the decoder's feature list fails here rather than at a
            // user's first attempt to show the model that kind of picture.
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::new(8, 8))
                .write_to(&mut bytes, format)
                .unwrap_or_else(|e| panic!("{mime} must be encodable in this build: {e}"));
            let decoded = decode_image(&crate::llm::FileInput {
                name: format!("fixture.{mime}"),
                mime_type: (*mime).to_string(),
                bytes: Arc::new(bytes.into_inner()),
                page_range: None,
            })
            .unwrap_or_else(|e| panic!("{mime} must be decodable in this build: {e}"));
            assert_eq!((decoded.width(), decoded.height()), (8, 8), "{mime}");
        }
        for mime in ["application/pdf", "video/mp4", "audio/wav", "image/avif"] {
            assert!(
                image_format(mime).is_none(),
                "{mime} must not decode as an image"
            );
        }
    }

    #[test]
    fn invalid_tool_schema_is_rejected() {
        let err = native_tools(&[ToolSpec {
            name: "bad".into(),
            description: "bad".into(),
            parameters: json!(["not", "an", "object"]),
        }])
        .unwrap_err();
        assert!(matches!(err, LlmError::Protocol(message) if message.contains("JSON object")));
    }

    #[test]
    fn unparsed_native_tool_protocol_is_rejected() {
        let err = parse_message_content(Some(r#"<|tool_call>call:insert_after{html:<|"|>"#.into()))
            .unwrap_err();
        assert!(
            matches!(err, LlmError::Protocol(message) if message.contains("unparsed tool call")),
            "raw model protocol must never become an assistant bubble"
        );
    }

    /// TEST-EVIDENCE: UT-PAP-042
    /// UT-PAP-042 / DET-PAP-032: an unfinished Gemma channel is on-device,
    /// but it is still internal protocol rather than a completed answer.
    #[test]
    fn issue_390_unparsed_native_channel_protocol_is_rejected() {
        for content in [
            "<|channel>thought\nI should call the tool, but",
            "thought content without an opening marker<channel|>",
        ] {
            let err = parse_message_content(Some(content.into())).unwrap_err();
            assert!(
                matches!(err, LlmError::Protocol(message) if message.contains("internal channel")),
                "raw native channel syntax must never become an assistant bubble"
            );
        }
        assert!(matches!(
            parse_message_content(Some("green".into())).unwrap(),
            ToolChatResponse::Message(message) if message == "green"
        ));
    }

    /// The checkpoint these smoke tests load, resolved the one way (DET-PAP-104).
    ///
    /// Delegates to `scripts/resolve-native-checkpoint.py` rather than reading
    /// an operator-supplied variable, so the release gate and these tests agree
    /// on what "the pinned checkpoint" means. Panics with the resolver's own
    /// stderr, which names the revision, the directory, and the obtaining
    /// command — there is deliberately no branch here that yields a stand-in.
    fn resolver_output(flag: &str) -> String {
        // DD-094: resolved from the run-time working directory, never through
        // a compile-time path the shared build cache would carry (issue #279).
        let resolver = std::path::Path::new("scripts").join("resolve-native-checkpoint.py");
        let output = std::process::Command::new("python3")
            .arg(&resolver)
            .arg(flag)
            .output()
            .unwrap_or_else(|error| panic!("cannot run {}: {error}", resolver.display()));
        if !output.status.success() {
            panic!(
                "native evidence checkpoint unavailable:\n{}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// The checkpoint directory these smoke tests load.
    fn resolve_native_checkpoint() -> String {
        resolver_output("--path")
    }

    /// The quantized weight file inside it.
    ///
    /// Required, not optional: the pinned repository is a **UQFF** artifact, so
    /// its tensors live in `afq4-*.uqff` rather than in safetensors. Loading the
    /// directory without naming the file fails with "Missing required tensor(s)
    /// … q_proj.weight" — which is exactly how the first version of this helper
    /// broke, resolving the path but leaving the file name unset. An explicit
    /// `PAPYRUS_NATIVE_TEST_UQFF` still wins for an operator pointing at a
    /// checkpoint quantized differently.
    fn resolve_native_uqff() -> Option<String> {
        match std::env::var("PAPYRUS_NATIVE_TEST_UQFF") {
            Ok(declared) if !declared.trim().is_empty() => Some(declared),
            _ => Some(resolver_output("--uqff")),
        }
    }

    /// Opt-in real-model smoke test. It is ignored because it loads weights;
    /// the checkpoint is resolved from the committed pinning, so an ordinary
    /// `cargo test -- --ignored` needs no environment variable.
    #[tokio::test]
    #[ignore = "requires the pinned checkpoint resident (see docs/native-checkpoint.json)"]
    async fn native_real_model_stream_smoke() {
        use futures::StreamExt;

        let model_id = resolve_native_checkpoint();
        let uqff = resolve_native_uqff();
        let client = MistralRsClient::new(
            model_id,
            NativeLlmConfig {
                revision: None,
                quantization: if uqff.is_some() {
                    NativeQuantization::None
                } else {
                    NativeQuantization::Auto4Bit
                },
                uqff,
                force_cpu: false,
                // Gemma 4 may spend dozens of tokens in its hidden reasoning
                // channel before producing visible text. Keep this below the
                // app's 4096 default but large enough to verify two replies.
                max_tokens: 256,
            },
        );
        // This test may run after another hardware-gated test in the same
        // process, in which case the process-wide engine is already warm.
        let initially_loaded = !client.requires_model_load();
        println!("native model initially resident: {initially_loaded}");
        let mut stream = client
            .chat_stream(ChatRequest {
                system: "Answer concisely.".into(),
                user: "Reply with exactly: native inference ready".into(),
            })
            .await
            .expect("stream is established before the model loads");
        let mut output = String::new();
        while let Some(item) = stream.next().await {
            output.push_str(&item.expect("native stream item"));
        }
        println!("native smoke response: {output}");
        assert!(!output.trim().is_empty(), "real model must generate text");
        assert!(
            !client.requires_model_load(),
            "completed first request must leave the model resident"
        );

        let mut second = client
            .chat_stream(ChatRequest {
                system: "Answer concisely.".into(),
                user: "Reply with exactly: resident model reused".into(),
            })
            .await
            .expect("second stream starts from the resident model");
        let mut second_output = String::new();
        while let Some(item) = second.next().await {
            second_output.push_str(&item.expect("second native stream item"));
        }
        println!("native reuse response: {second_output}");
        assert!(
            !second_output.trim().is_empty(),
            "resident model must answer again"
        );
        assert!(
            !client.requires_model_load(),
            "second request must not evict the model"
        );
    }

    /// This process's physical footprint in bytes — the same number `vmmap
    /// --summary` reports, read through `proc_pid_rusage` so it can be sampled
    /// cheaply while a request is in flight. `ri_phys_footprint` sits at offset
    /// 72 of `rusage_info_v2` (a 16-byte uuid then seven `uint64_t`s).
    fn phys_footprint() -> u64 {
        extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::os::raw::c_void) -> i32;
        }
        const RUSAGE_INFO_V2: i32 = 2;
        let mut raw = [0u64; 32];
        let rc = unsafe {
            proc_pid_rusage(
                std::process::id() as i32,
                RUSAGE_INFO_V2,
                raw.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc, 0, "proc_pid_rusage failed");
        raw[9]
    }

    /// Regression bound for issue #346: the per-request memory transient must
    /// scale with the attention working set (~0.5 MB per prompt token on this
    /// checkpoint), not with per-layer retention of the whole prompt's K/V
    /// (~4.2 MB/token before the pinned mistral.rs fix — 16.1/32.6/65.7 GB at
    /// 4k/8k/16k where the fixed code measures 2.0/3.6/7.9 GB). Each row's
    /// ceiling of max(3 GB, 1.5 MB × prompt tokens) sits ~3× above the fixed
    /// behavior, so sampling noise cannot flake it, and ~3× below the defect,
    /// so a reintroduced retention cannot pass it.
    ///
    /// `PAPYRUS_DIAG_TOKENS` (comma-separated token counts) may widen the
    /// sweep for diagnosis; release evidence is 4k then 8k (DET-PAP-032,
    /// UT-PAP-313). Generation is capped at a handful of tokens so prefill
    /// dominates: this measures the cost of reading the prompt, not of
    /// writing an answer.
    // CONFORMANCE: REQ-PAP-057 / UT-PAP-313
    // COUNTEREXAMPLE: the default sweep still includes 16,000 or 32,000
    // tokens, or a 4k prompt whose transient exceeds 6 GB (the 4.2 MB/token
    // hold) passes.
    // TEST-EVIDENCE: UT-PAP-313
    #[tokio::test]
    #[ignore = "loads the pinned checkpoint; 4k/8k transients are several GB (issue #346)"]
    async fn native_real_model_prefill_memory_bound() {
        use futures::StreamExt;
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

        let model_id = resolve_native_checkpoint();
        let uqff = resolve_native_uqff();
        // One client, one `max_tokens`, for every prompt size: `model_key`
        // includes `max_tokens`, so varying it would evict and reload 30 GB of
        // weights between measurements and destroy the baseline.
        let client = MistralRsClient::new(
            model_id,
            NativeLlmConfig {
                revision: None,
                quantization: if uqff.is_some() {
                    NativeQuantization::None
                } else {
                    NativeQuantization::Auto4Bit
                },
                uqff,
                force_cpu: false,
                max_tokens: 8,
            },
        );

        // CONFORMANCE: REQ-PAP-057 / UT-PAP-313
        // COUNTEREXAMPLE: sampling starts before this exact model key is resident,
        // so the lazy checkpoint allocation is mislabeled as 4k prefill memory.
        let (resident_permit, resident_model) = client
            .engine
            .acquire(&client.model_id, &client.config)
            .await
            .expect("resident checkpoint loads before memory sampling");
        drop((resident_permit, resident_model));
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let baseline = phys_footprint();

        let peak = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let sampler = {
            let (peak, stop) = (peak.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    peak.fetch_max(phys_footprint(), Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            })
        };

        let mut rows = Vec::new();
        // `source` is a single tokenizer token for this checkpoint, so the
        // repeat count is the prompt length in tokens to within template
        // overhead. Each step doubles it. `PAPYRUS_DIAG_TOKENS` (comma-separated
        // counts) narrows the sweep for quick instrumented runs.
        let sizes: Vec<usize> = match std::env::var("PAPYRUS_DIAG_TOKENS") {
            Ok(list) => list
                .split(',')
                .map(|t| {
                    t.trim()
                        .parse()
                        .expect("PAPYRUS_DIAG_TOKENS entries are token counts")
                })
                .collect(),
            Err(_) => vec![4_000, 8_000],
        };
        for tokens in sizes {
            peak.store(phys_footprint(), Ordering::Relaxed);
            let started = std::time::Instant::now();
            let mut stream = client
                .chat_stream(ChatRequest {
                    system: "Acknowledge briefly.".into(),
                    user: format!("{}\nAcknowledge.", "source ".repeat(tokens)),
                })
                .await
                .expect("stream starts");
            while let Some(item) = stream.next().await {
                item.expect("measured stream item succeeds");
            }
            let elapsed = started.elapsed();
            let spike = peak.load(Ordering::Relaxed);
            // Let the transient unwind before reading the resting footprint.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let settled = phys_footprint();
            let gb = |b: u64| b as f64 / 1024.0 / 1024.0 / 1024.0;
            println!(
                "#346 tokens={tokens:>6}  peak={:>6.1} GB  settled={:>6.1} GB  \
                 transient={:>6.1} GB  {:.0}s",
                gb(spike),
                gb(settled),
                gb(spike.saturating_sub(settled)),
                elapsed.as_secs_f64(),
            );
            rows.push((tokens, spike.saturating_sub(settled)));
        }

        stop.store(true, Ordering::Relaxed);
        sampler.join().expect("sampler thread");

        println!(
            "#346 baseline (model resident, idle): {:.1} GB",
            baseline as f64 / 1024.0 / 1024.0 / 1024.0
        );
        for pair in rows.windows(2) {
            let ((n0, t0), (n1, t1)) = (pair[0], pair[1]);
            println!(
                "#346 {n0} -> {n1} tokens: transient grew {:.2}x  \
                 (linear predicts 2.00x, quadratic predicts 4.00x)",
                t1 as f64 / t0.max(1) as f64
            );
        }
        // The bound itself: ~3× above the fixed ~0.5 MB/token, ~3× below the
        // ~4.2 MB/token retention defect this test exists to keep out.
        for (tokens, transient) in rows {
            let ceiling = (tokens as u64 * 1_500_000).max(3_000_000_000);
            assert!(
                transient <= ceiling,
                "#346 regression: {tokens}-token prompt held a {:.1} GB transient \
                 (bound {:.1} GB) — prefill tensors are being retained again",
                transient as f64 / 1e9,
                ceiling as f64 / 1e9,
            );
        }
    }

    /// Regression for the Gemma 4 rotating-cache failure that used to surface
    /// as `shape mismatch on target dim, dst: 512, src: 1024 + 0` once the
    /// initial prefill reached its 1,024-token sliding window. The pinned
    /// mistral.rs patch grows that cache before copying a full-window prefill.
    #[tokio::test]
    #[ignore = "requires the pinned checkpoint resident (see docs/native-checkpoint.json)"]
    async fn native_real_model_long_prefill_smoke() {
        use futures::StreamExt;

        let model_id = resolve_native_checkpoint();
        let uqff = resolve_native_uqff();
        let client = MistralRsClient::new(
            model_id,
            NativeLlmConfig {
                revision: None,
                quantization: if uqff.is_some() {
                    NativeQuantization::None
                } else {
                    NativeQuantization::Auto4Bit
                },
                uqff,
                force_cpu: false,
                // Leave room for Gemma 4's hidden reasoning channel and a
                // visible acknowledgement.
                max_tokens: 256,
            },
        );
        let long_source = format!(
            "{}\nFinal sentinel: PAPYRUS_LONG_PREFILL_OK",
            // `source` is a single tokenizer token for this checkpoint. With
            // chat-template/system overhead this is above the 1,024-token
            // sliding-window boundary while remaining a modest request.
            "source ".repeat(1_200)
        );
        let mut stream = client
            .chat_stream(ChatRequest {
                system: "Read the source and acknowledge it briefly.".into(),
                user: long_source,
            })
            .await
            .expect("long-prefill stream starts");
        let mut output = String::new();
        while let Some(item) = stream.next().await {
            output.push_str(&item.expect("long prefill must not fail inference"));
        }
        println!("native long-prefill response: {output}");
        assert!(!output.trim().is_empty(), "long prefill must generate text");
    }

    /// Opt-in real-model evidence that an approved image genuinely reaches the
    /// resident weights and is answered *from its pixels* (REQ-PAP-127). The
    /// image is a solid colour chosen at test time and named nothing: a model
    /// that ignored the attachment and guessed from the prompt cannot pass, and
    /// neither can one that received a description instead of the bytes.
    #[tokio::test]
    #[ignore = "requires the pinned checkpoint resident (see docs/native-checkpoint.json)"]
    async fn native_real_model_image_input_smoke() {
        let model_id = resolve_native_checkpoint();
        let uqff = resolve_native_uqff();
        let client = MistralRsClient::new(
            model_id,
            NativeLlmConfig {
                revision: std::env::var("PAPYRUS_NATIVE_TEST_REVISION").ok(),
                quantization: if uqff.is_some() {
                    NativeQuantization::None
                } else {
                    NativeQuantization::Auto4Bit
                },
                uqff,
                force_cpu: false,
                max_tokens: 128,
            },
        );

        // Every format the bundled entry declares is verified in one model
        // load: a declared type that was never carried is an unverified claim.
        for (mime, format, colour, expected) in [
            ("image/png", image::ImageFormat::Png, [0u8, 200, 0], "green"),
            ("image/jpeg", image::ImageFormat::Jpeg, [200, 0, 0], "red"),
            ("image/webp", image::ImageFormat::WebP, [0, 0, 200], "blue"),
        ] {
            // A solid field of one colour. Nothing in the file name, the tool
            // result, or the question names it.
            let mut canvas = image::RgbImage::new(224, 224);
            for pixel in canvas.pixels_mut() {
                *pixel = image::Rgb(colour);
            }
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(canvas)
                .write_to(&mut bytes, format)
                .expect("encode the fixture");

            let response = client
                .chat_tools(
                    vec![
                        ToolMessage::System("Answer in one word.".into()),
                        ToolMessage::AssistantToolCalls(vec![ToolCall {
                            id: "call-img-1".into(),
                            name: "upload_file".into(),
                            arguments: json!({ "source_id": "s1", "path": "f.png" }),
                            meta: None,
                        }]),
                        ToolMessage::FileResult {
                            call_id: "call-img-1".into(),
                            name: "upload_file".into(),
                            content: "approved file attached".into(),
                            file: crate::llm::FileInput {
                                name: "f".into(),
                                mime_type: mime.into(),
                                bytes: Arc::new(bytes.into_inner()),
                                page_range: None,
                            },
                        },
                        ToolMessage::User(
                            "What is the dominant colour of the attached picture? One word.".into(),
                        ),
                    ],
                    &[],
                )
                .await
                .expect("native image request succeeds");

            let ToolChatResponse::Message(text) = response.response else {
                panic!("expected a text answer for {mime}, got {response:?}");
            };
            println!("native image response ({mime}): {text}");
            assert!(
                text.to_lowercase().contains(expected),
                "the model must answer from the {mime} pixels it was given, got: {text:?}"
            );
        }

        // An animated GIF must arrive as film. The question asks for a colour
        // that exists only in a later frame, so a first-frame-only delivery —
        // the behaviour before DET-PAP-099 — could never answer it.
        let mut animation = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut animation);
            for colour in [[200u8, 0, 0], [0, 200, 0], [0, 0, 200]] {
                let mut frame = image::RgbaImage::new(224, 224);
                for pixel in frame.pixels_mut() {
                    *pixel = image::Rgba([colour[0], colour[1], colour[2], 255]);
                }
                encoder
                    .encode_frame(image::Frame::from_parts(
                        frame,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(500, 1),
                    ))
                    .expect("encode frame");
            }
        }
        let response = client
            .chat_tools(
                vec![
                    ToolMessage::System("Answer with colour names only.".into()),
                    ToolMessage::AssistantToolCalls(vec![ToolCall {
                        id: "call-vid-1".into(),
                        name: "upload_file".into(),
                        arguments: json!({ "source_id": "s1", "path": "clip.gif" }),
                        meta: None,
                    }]),
                    ToolMessage::FileResult {
                        call_id: "call-vid-1".into(),
                        name: "upload_file".into(),
                        content: "approved file attached".into(),
                        file: crate::llm::FileInput {
                            name: "clip".into(),
                            mime_type: "image/gif".into(),
                            bytes: Arc::new(animation.into_inner()),
                            page_range: None,
                        },
                    },
                    ToolMessage::User(
                        "This is a short animation. Name the colour of the LAST frame.".into(),
                    ),
                ],
                &[],
            )
            .await
            .expect("native video request succeeds");
        let ToolChatResponse::Message(text) = response.response else {
            panic!("expected a text answer for the animation, got {response:?}");
        };
        println!("native video response: {text}");
        assert!(
            text.to_lowercase().contains("blue"),
            "the last frame is only visible if the animation was carried as video, got: {text:?}"
        );
    }

    /// Opt-in real-model regression for Papyrus's HTML-valued editing tools.
    #[tokio::test]
    #[ignore = "requires the pinned checkpoint resident (see docs/native-checkpoint.json)"]
    async fn native_real_model_tool_smoke() {
        let model_id = resolve_native_checkpoint();
        let uqff = resolve_native_uqff();
        let client = MistralRsClient::new(
            model_id,
            NativeLlmConfig {
                revision: None,
                quantization: if uqff.is_some() {
                    NativeQuantization::None
                } else {
                    NativeQuantization::Auto4Bit
                },
                uqff,
                force_cpu: false,
                max_tokens: 256,
            },
        );
        let insert_after = crate::authoring::tool_specs()
            .into_iter()
            .find(|tool| tool.name == "insert_after")
            .expect("Papyrus advertises insert_after");
        let response = client
            .chat_tools(
                vec![
                    ToolMessage::System(
                        "Call the supplied document tool exactly as requested. Return no prose."
                            .into(),
                    ),
                    ToolMessage::User(
                        r#"Call insert_after with id p1 and html exactly <iframe src="https://maps.example.test/route?a=1&b=2"></iframe>."#
                            .into(),
                    ),
                ],
                &[insert_after],
            )
            .await
            .expect("native tool request succeeds");
        let ToolChatResponse::Calls(calls) = response.response else {
            panic!("model must emit a structured editing call");
        };
        let call = calls
            .iter()
            .find(|call| call.name == "insert_after")
            .expect("model calls insert_after");
        assert_eq!(call.arguments["id"], "p1");
        let html = call.arguments["html"]
            .as_str()
            .expect("html argument is a string");
        assert!(
            html.contains("<iframe") && html.contains("</iframe>"),
            "HTML survives the Gemma 4 tool protocol: {html:?}"
        );

        let annotated = crate::tools::annotate("<p>Route anchor</p>");
        let edited = crate::tools::apply(
            &annotated,
            &crate::tools::EditOp::InsertAfter {
                id: "p1".into(),
                html: html.into(),
            },
            false,
        )
        .expect("decoded native tool call executes through the real editor");
        let saved = crate::tools::strip(&edited);
        assert!(
            saved.contains("Route anchor") && saved.contains("<iframe"),
            "the native tool call produces a genuine document edit: {saved}"
        );
    }
}

#[cfg(test)]
#[test]
fn ut_pap_245_mistralrs_mcp_catalogue_and_call_roundtrip() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: UQFF tool mapping loses envelope fields or parsing
    // native called-function JSON corrupts escaping before shared dispatch.
    use crate::plugins::authoring::{assert_mcp_test_call, mcp_test_catalogue, mcp_test_envelope};
    for count in [7, 128] {
        let specs = mcp_test_catalogue(count);
        let tools = native_tools(&specs).unwrap();
        assert_eq!(tools.len(), specs.len());
        for (wire, spec) in tools.iter().zip(&specs) {
            assert_eq!(wire.function.name, spec.name);
            assert_eq!(
                wire.function.description.as_deref(),
                Some(spec.description.as_str())
            );
            assert_eq!(
                serde_json::to_value(wire.function.parameters.as_ref().unwrap()).unwrap(),
                spec.parameters
            );
        }
    }
    let response = mistralrs::ChatCompletionResponse {
        id: "reply".into(),
        created: 0,
        model: "local".into(),
        system_fingerprint: "local".into(),
        object: "chat.completion".into(),
        agentic_tool_calls: None,
        files: None,
        session_id: None,
        usage: mistralrs::Usage {
            completion_tokens: 1,
            prompt_tokens: 1,
            total_tokens: 2,
            avg_tok_per_sec: 0.0,
            avg_prompt_tok_per_sec: 0.0,
            avg_compl_tok_per_sec: 0.0,
            total_time_sec: 0.0,
            total_prompt_time_sec: 0.0,
            total_completion_time_sec: 0.0,
        },
        choices: vec![mistralrs::Choice {
            finish_reason: "tool_calls".into(),
            index: 0,
            logprobs: None,
            message: mistralrs::ResponseMessage {
                content: None,
                role: "assistant".into(),
                reasoning_content: None,
                tool_calls: Some(vec![mistralrs::ToolCallResponse {
                    index: 0,
                    id: "call_mcp".into(),
                    tp: mistralrs::ToolCallType::Function,
                    function: mistralrs::CalledFunction {
                        name: "mcp__fixture__tool_0".into(),
                        arguments: mcp_test_envelope().to_string(),
                    },
                }]),
            },
        }],
    };
    assert_mcp_test_call(parse_response(response).unwrap());
}

#[cfg(test)]
#[test]
fn ut_pap_020_mistralrs_tool_calls_finish_without_calls_is_protocol_error() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
    // COUNTEREXAMPLE: mistral.rs finishes with finish_reason=tool_calls and tool_calls=None
    // and silently returns Message("") instead of Protocol.
    let response = mistralrs::ChatCompletionResponse {
        id: "reply".into(),
        created: 0,
        model: "local".into(),
        system_fingerprint: "local".into(),
        object: "chat.completion".into(),
        agentic_tool_calls: None,
        files: None,
        session_id: None,
        usage: mistralrs::Usage {
            completion_tokens: 1,
            prompt_tokens: 1,
            total_tokens: 2,
            avg_tok_per_sec: 0.0,
            avg_prompt_tok_per_sec: 0.0,
            avg_compl_tok_per_sec: 0.0,
            total_time_sec: 0.0,
            total_prompt_time_sec: 0.0,
            total_completion_time_sec: 0.0,
        },
        choices: vec![mistralrs::Choice {
            finish_reason: "tool_calls".into(),
            index: 0,
            logprobs: None,
            message: mistralrs::ResponseMessage {
                content: None,
                role: "assistant".into(),
                reasoning_content: None,
                tool_calls: None,
            },
        }],
    };
    let err = parse_response(response).unwrap_err();
    assert!(
        matches!(err, LlmError::Protocol(ref m) if m.contains("tool_calls") && m.contains("none")),
        "got {err}"
    );
}
