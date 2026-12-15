//! LLM provider layer (SYS-PAP-009, DET-PAP-012): provider-neutral trait for
//! streamed chat completion. Concrete providers (Ollama today, anything else
//! tomorrow) implement `LlmClient`; the rest of Papyrus sees only the trait
//! (DD-006). Default provider is local — AI never leaves the machine unless
//! the user explicitly configures otherwise (REQ-PAP-NF-003).

#[path = "providers/anthropic/mod.rs"]
pub mod anthropic;
#[path = "core/conversation.rs"]
mod conversation;
#[path = "core/latest_models.rs"]
mod latest_models;
#[path = "core/web_search.rs"]
pub mod web_search;
pub(crate) use latest_models::LatestModels;
#[path = "providers/deepseek.rs"]
pub mod deepseek;
#[path = "core/endpoints.rs"]
pub mod endpoints;
#[path = "providers/gemini.rs"]
pub mod gemini;
#[path = "local/gguf/acquire.rs"]
pub mod gguf_acquire;
#[path = "local/gguf/pin.rs"]
pub mod gguf_pin;
#[path = "providers/leased.rs"]
pub mod leased;
#[path = "local/llama/saved_reads.rs"]
pub mod llama_saved_reads;
#[path = "local/llama/server.rs"]
pub mod llama_server;
#[path = "local/llama/client.rs"]
pub mod llamacpp;
#[cfg(feature = "native-inference")]
#[path = "local/mistralrs.rs"]
pub mod mistralrs;
#[path = "providers/moonshot.rs"]
pub mod moonshot;
#[path = "providers/ollama.rs"]
pub mod ollama;
#[path = "providers/openai/mod.rs"]
pub mod openai;
#[path = "core/registry.rs"]
mod registry;
#[path = "evaluation/reliability.rs"]
pub mod reliability_eval;
#[path = "core/routing.rs"]
mod routing;
#[path = "core/schema.rs"]
mod schema;
#[path = "speech/mod.rs"]
pub mod speech;
#[cfg(any(test, all(feature = "native-inference", target_os = "macos")))]
#[path = "speech/listening.rs"]
pub mod speech_listening;
#[cfg(feature = "native-inference")]
#[path = "speech/native.rs"]
pub mod speech_native;
#[cfg(any(test, all(feature = "native-inference", target_os = "macos")))]
#[path = "speech/nemotron.rs"]
pub mod speech_nemotron;
#[path = "speech/worker.rs"]
pub mod speech_worker;
#[path = "core/thinking.rs"]
pub mod thinking;
#[path = "core/transport_diagnostics.rs"]
pub(crate) mod transport_diagnostics;
#[path = "providers/xai.rs"]
pub mod xai;

pub use anthropic::options::{AnthropicMode, AnthropicReasoningEffort};
pub use conversation::{
    BoundConversation, ConversationContext, ConversationKey, ConversationLease, ConversationScope,
    HistoryAvailability,
};
pub use llamacpp::LlamaCppClient;
pub(crate) use openai::is_configuration_schema_error;
pub use openai::options::{OpenAiMode, OpenAiReasoningEffort};
pub use openai::session::{
    OpenAiCompactionState, OpenAiConversationLease, OpenAiConversationState,
};
pub use registry::client_from_config;
pub use routing::{
    ModelRoute, ResolvedTurn, RoutedModelCapability, RoutedProviderCapabilities, TurnRouteRequest,
    TurnSelection,
};
pub(crate) use schema::validate_tool_arguments;

use std::pin::Pin;
use std::sync::Arc;

use futures::Stream;

/// REQ-PAP-021 / DET-PAP-012: two hours per generation operation (issue #1619;
/// thirty minutes before), for every provider,
/// including the response stream. Stop still drops the pending future.
pub const GENERATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

pub(crate) fn generation_http_client() -> reqwest::Client {
    crate::http_client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(GENERATION_TIMEOUT)
        .build()
        .expect("model generation HTTP client")
}

#[cfg(test)]
pub(crate) mod generation_deadline_tests {
    use super::*;
    use futures::StreamExt;

    #[tokio::test]
    async fn ut_pap_020_generation_stream_allows_two_hours() {
        assert_two_hour_stream(generation_http_client()).await;
    }

    pub(crate) async fn assert_two_hour_stream(http: reqwest::Client) {
        // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
        // COUNTEREXAMPLE: body reading times out at 120/180 seconds or at the
        // old thirty minutes (issue #1619), or the production HTTP deadline is
        // infinite rather than two hours.
        assert_eq!(GENERATION_TIMEOUT, std::time::Duration::from_secs(7200));
        let app = axum::Router::new().route(
            "/",
            axum::routing::get(|| async {
                axum::body::Body::from_stream(
                    futures::stream::once(async { Ok::<_, std::io::Error>("first") })
                        .chain(futures::stream::pending()),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = http.get(format!("http://{address}/")).send().await.unwrap();
        let mut bytes = response.bytes_stream();
        assert_eq!(&bytes.next().await.unwrap().unwrap()[..], b"first");
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(181)).await;
        assert!(
            futures::poll!(bytes.next()).is_pending(),
            "old deadline must not kill the stream"
        );
        tokio::time::advance(std::time::Duration::from_secs(1620)).await;
        assert!(
            futures::poll!(bytes.next()).is_pending(),
            "the old thirty-minute deadline must not kill the stream"
        );
        tokio::time::advance(std::time::Duration::from_secs(5398)).await;
        assert!(
            futures::poll!(bytes.next()).is_pending(),
            "allow the full two-hour budget"
        );
        tokio::time::advance(std::time::Duration::from_secs(2)).await;
        assert!(bytes.next().await.unwrap().unwrap_err().is_timeout());
        tokio::time::resume();
        server.abort();
    }
}

#[cfg(test)]
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub system: String,
    pub user: String,
}

/// Optional 1-based inclusive page range requested when rendering a local PDF
/// attachment (REQ-PAP-127 / DET-PAP-099).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PdfPageRange {
    pub start_page: Option<usize>,
    pub end_page: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileInput {
    pub name: String,
    pub mime_type: String,
    pub bytes: Arc<Vec<u8>>,
    pub page_range: Option<PdfPageRange>,
}

/// The input modality a declared media type belongs to (DET-PAP-099). Declared
/// types are exact and wildcard-free (DET-PAP-054), so the top-level type is a
/// total classifier over the declarable set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modality {
    Image,
    Video,
    Audio,
}

/// Classify a declared media type. `None` means it belongs to no modality a
/// model can take as input — configuration rejects those before they reach an
/// adapter.
pub fn modality_of(mime_type: &str) -> Option<Modality> {
    match mime_type.split_once('/') {
        Some(("image", subtype)) if !subtype.is_empty() => Some(Modality::Image),
        Some(("video", subtype)) if !subtype.is_empty() => Some(Modality::Video),
        Some(("audio", subtype)) if !subtype.is_empty() => Some(Modality::Audio),
        _ => None,
    }
}

/// Media types the in-process native provider can actually deliver today
/// (DET-PAP-100). This is the single source of truth for what a `mistralrs`
/// entry may declare; the adapter's decode tables are asserted against it by
/// UT-PAP-116 and UT-PAP-120 so the two cannot drift.
///
/// `image/gif` and `image/webp` appear here as image types but carry frames
/// when they are animated, and are then delivered as video (DET-PAP-099).
pub const NATIVE_DELIVERABLE_MIME_TYPES: &[&str] = &[
    "audio/flac",
    "audio/mpeg",
    "audio/ogg",
    "audio/wav",
    "image/bmp",
    "image/gif",
    "image/jpeg",
    "image/png",
    "image/tiff",
    "image/webp",
];

/// Why a declared media type cannot be delivered to an in-process native model,
/// or `None` when it can (DET-PAP-100, DD-075). A container video format has no
/// demuxer in the tree yet, so declaring one is a named configuration error
/// rather than a runtime surprise.
pub fn native_delivery_error(mime_type: &str) -> Option<String> {
    if NATIVE_DELIVERABLE_MIME_TYPES.contains(&mime_type) {
        return None;
    }
    match modality_of(mime_type) {
        None => Some("it is not an image, video, or audio media type".into()),
        Some(Modality::Video) => Some(
            "container video has no decoder in this build; an animated image/gif or image/webp \
             is delivered as video instead"
                .into(),
        ),
        Some(Modality::Audio) => Some(format!(
            "no bundled audio decoder handles it; deliverable audio types are {}",
            deliverable_of(Modality::Audio).join(", ")
        )),
        Some(Modality::Image) => Some(format!(
            "no bundled image decoder handles it; deliverable image types are {}",
            deliverable_of(Modality::Image).join(", ")
        )),
    }
}

/// The deliverable types of one modality, for diagnostics that tell the reader
/// what they *can* declare rather than only what they cannot.
fn deliverable_of(modality: Modality) -> Vec<&'static str> {
    NATIVE_DELIVERABLE_MIME_TYPES
        .iter()
        .copied()
        .filter(|mime| modality_of(mime) == Some(modality))
        .collect()
}

#[derive(Debug, Clone)]
pub enum LlmError {
    /// Endpoint not reachable / refused before any token was produced.
    Unavailable(String),
    /// Provider sent a malformed response mid-stream.
    Protocol(String),
    /// The provider accepted the request but model execution failed.
    Inference(String),
    /// A provider request completed with stated usage, then failed a local check.
    Accounted(String, Option<Box<TokenUsage>>),
    /// Local engine rejected the request because the prompt exceeded its live context window.
    ContextOverflow {
        prompt_tokens: Option<u64>,
        context_window: Option<u64>,
        detail: String,
    },
    /// REQ-PAP-402 / DET-PAP-403 (issue #1597): the inner failure is
    /// temporary (network, timeout, busy, server error). The marker changes
    /// nothing the author reads: wording, usage and cause are the inner
    /// error's. Build it with [`LlmError::transient`], never nested.
    Transient(Box<LlmError>),
}

/// DET-PAP-403: the error kinds providers stream when they are busy or failing
/// on their side (Anthropic, OpenAI and Google Gemini spellings).
pub fn transient_error_kind(kind: &str) -> bool {
    matches!(
        kind,
        "overloaded_error"
            | "api_error"
            | "rate_limit_error"
            | "server_error"
            | "rate_limit_exceeded"
            | "UNAVAILABLE"
            | "RESOURCE_EXHAUSTED"
            | "INTERNAL"
            | "DEADLINE_EXCEEDED"
    )
}

/// DET-PAP-403: the HTTP statuses that say "try again later": request
/// timeout, too many requests, and server errors other than 501 (not
/// implemented) and 505 (version not supported), which no retry can change.
pub fn transient_status(status: reqwest::StatusCode) -> bool {
    let code = status.as_u16();
    code == 408 || code == 429 || (status.is_server_error() && code != 501 && code != 505)
}

impl LlmError {
    pub fn accounted(message: impl Into<String>, usage: Option<TokenUsage>) -> Self {
        Self::Accounted(message.into(), usage.map(Box::new))
    }

    pub fn accounted_usage(&self) -> Option<&TokenUsage> {
        match self {
            LlmError::Accounted(_, usage) => usage.as_deref(),
            LlmError::Transient(inner) => inner.accounted_usage(),
            _ => None,
        }
    }

    /// DET-PAP-403: mark `error` as temporary; marking twice keeps one marker.
    pub fn transient(error: LlmError) -> Self {
        match error {
            marked @ LlmError::Transient(_) => marked,
            inner => LlmError::Transient(Box::new(inner)),
        }
    }

    /// DET-PAP-403: mark `error` exactly when the provider's HTTP status says
    /// the request may succeed later ([`transient_status`]).
    pub fn transient_if(status: reqwest::StatusCode, error: LlmError) -> Self {
        if transient_status(status) {
            Self::transient(error)
        } else {
            error
        }
    }

    /// REQ-PAP-402: whether the author may simply try this request again.
    pub fn is_transient(&self) -> bool {
        matches!(self, LlmError::Transient(_))
    }

    /// REQ-PAP-402 / DET-PAP-403 (issue #2254): whether a dialog turn failure
    /// should offer **Try again** when no document edits landed. Covers all
    /// transient provider faults plus mid-stream/protocol failures across every
    /// provider, while excluding local configuration/schema errors and unmarked
    /// refusals/auth/balance/policy blocks.
    pub fn is_retryable_in_dialog(&self) -> bool {
        if self.failure_cause() == "configuration" {
            return false;
        }
        self.is_transient() || matches!(self.inner(), LlmError::Protocol(_))
    }

    /// The error without its temporary marker, for code that matches a
    /// specific variant.
    pub fn inner(&self) -> &LlmError {
        match self {
            LlmError::Transient(inner) => inner,
            other => other,
        }
    }

    /// DET-PAP-231: local schema/configuration failures are not model-reasoning
    /// faults. HTTP error events carry this as `cause`.
    pub fn failure_cause(&self) -> &'static str {
        if is_configuration_schema_error(self) {
            "configuration"
        } else {
            "model"
        }
    }

    /// Keep the inner protocol/inference wording and attach provider-stated
    /// usage from a completed request that later failed a local check.
    pub fn with_stated_usage(self, usage: Option<TokenUsage>) -> Self {
        match self {
            LlmError::Accounted(message, existing) => {
                LlmError::Accounted(message, existing.or_else(|| usage.map(Box::new)))
            }
            LlmError::Protocol(message)
            | LlmError::Inference(message)
            | LlmError::Unavailable(message) => Self::accounted(message, usage),
            LlmError::ContextOverflow { detail, .. } => Self::accounted(detail, usage),
            LlmError::Transient(inner) => Self::transient(inner.with_stated_usage(usage)),
        }
    }
}

/// Classify a `reqwest` send failure. Connect refusal never left this
/// machine. A timeout or other post-connect send/header fault is a
/// dispatched request whose cost is unknown.
pub fn dispatched_http_send_error(error: reqwest::Error, message: String) -> LlmError {
    // DET-PAP-403: a timeout or a connection that failed may succeed later.
    if error.is_timeout() {
        LlmError::transient(LlmError::accounted(message, None))
    } else if error.is_connect() || error.status().is_none() {
        LlmError::transient(LlmError::Unavailable(message))
    } else {
        LlmError::accounted(message, None)
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmError::Unavailable(msg) => write!(f, "LLM unavailable: {msg}"),
            LlmError::Protocol(msg) | LlmError::Accounted(msg, _) => {
                write!(f, "LLM protocol error: {msg}")
            }
            LlmError::Inference(msg) => write!(f, "LLM inference error: {msg}"),
            LlmError::ContextOverflow { detail, .. } => write!(f, "{detail}"),
            LlmError::Transient(inner) => inner.fmt(f),
        }
    }
}

impl std::error::Error for LlmError {}

pub type TokenStream = Pin<Box<dyn Stream<Item = Result<String, LlmError>> + Send>>;

/// Where a streaming tool step hands assistant text as it is produced
/// (DET-PAP-012 4, DD-127). A plain `&dyn Fn` keeps the trait object-safe.
pub type TextSink<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// REQ-PAP-047 / DET-PAP-012 (issue #1619): what the model is doing inside
/// one long step, when its provider reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelActivity {
    Thinking,
    /// The first search query, when the provider names it.
    Searching(Option<String>),
    Writing,
    /// The provider ended the connection; Papyrus is resuming the same step.
    Reconnecting,
}

impl ModelActivity {
    /// The turn event the dialog renders (DET-PAP-016 4a2).
    pub fn event(&self) -> serde_json::Value {
        let (activity, query) = match self {
            ModelActivity::Thinking => ("thinking", None),
            ModelActivity::Searching(query) => ("searching", query.as_deref()),
            ModelActivity::Writing => ("writing", None),
            ModelActivity::Reconnecting => ("reconnecting", None),
        };
        let mut event = serde_json::json!({ "type": "model_activity", "activity": activity });
        if let Some(query) = query {
            event["query"] = serde_json::json!(query);
        }
        event
    }
}

pub type ActivitySink<'a> = &'a (dyn Fn(ModelActivity) + Send + Sync);

/// Provider-neutral display streams for one tool step (DET-PAP-012 5b).
#[derive(Clone, Copy)]
pub struct ToolStreamSinks<'a> {
    pub output: TextSink<'a>,
    pub reasoning_summary: TextSink<'a>,
    pub activity: ActivitySink<'a>,
}

fn discard_text(_: &str) {}
fn discard_activity(_: ModelActivity) {}

impl<'a> ToolStreamSinks<'a> {
    pub fn output_only(output: TextSink<'a>) -> Self {
        Self {
            output,
            ..Self::silent()
        }
    }

    /// Sinks that discard everything.
    pub fn silent() -> Self {
        Self {
            output: &discard_text,
            reasoning_summary: &discard_text,
            activity: &discard_activity,
        }
    }
}

/// One dialog turn's provider-held conversation (DET-PAP-012 5, DD-068
/// revised): every stored id the turn created, how much of the message list
/// the stored chain already represents, and the client whose `Drop`-time
/// deletion guarantees no outcome — completion, failure, watchdog stop, or a
/// user Stop dropping the turn future — leaves the chain behind.
pub struct ChainState {
    ids: Vec<String>,
    /// Every object a provider took into its own file store this turn
    /// (DET-PAP-012 5a). The stored conversation keeps referring to these, so
    /// they share the chain's lifetime rather than their own step's.
    files: Vec<String>,
    covered: usize,
    reconstructing: bool,
    client: Arc<dyn LlmClient>,
}

impl ChainState {
    pub fn new(client: Arc<dyn LlmClient>) -> Self {
        ChainState {
            ids: Vec::new(),
            files: Vec::new(),
            covered: 0,
            reconstructing: false,
            client,
        }
    }

    /// The newest stored id — what the next chained request references.
    pub fn previous(&self) -> Option<&str> {
        self.ids.last().map(String::as_str)
    }

    /// How many leading messages the stored chain already represents. A
    /// chaining provider sends only the suffix past this point, skipping
    /// `AssistantToolCalls` echoes inside it — the provider holds its own
    /// steps, and resending them is waste (and, for Gemini, a signature
    /// hazard).
    pub fn covered(&self) -> usize {
        self.covered
    }

    /// REQ-PAP-024 / DET-PAP-022: opt into full reconstruction once per
    /// turn without losing any stored ids or files that close/drop must delete.
    pub(crate) fn begin_reconstruction(&mut self) -> bool {
        if self.reconstructing {
            return false;
        }
        self.reconstructing = true;
        true
    }

    pub(crate) fn reconstructing(&self) -> bool {
        self.reconstructing
    }

    /// Record one successful chained response: its stored id, and that the
    /// provider now holds everything the call was given.
    pub fn advance(&mut self, id: String, covered: usize) {
        self.ids.push(id);
        self.covered = covered;
    }

    /// Record files a successful chained step uploaded, for deletion when the
    /// turn ends (DET-PAP-012 5a, DD-068 rev 2.135). Only a step that advanced
    /// the chain calls this: a failed step leaves nothing that can name its
    /// upload, so the provider deletes it at the point of failure instead.
    pub fn retain_files(&mut self, ids: Vec<String>) {
        self.files.extend(ids);
    }

    /// Delete every stored id at the provider, explicitly, then every file the
    /// stored ids referred to — reference before referent. Best-effort: a
    /// deletion lost to a fault is bounded by the provider's own retention
    /// clock (DD-068), never retried into a hang.
    pub async fn close(&mut self) {
        let ids = std::mem::take(&mut self.ids);
        let files = std::mem::take(&mut self.files);
        if !ids.is_empty() {
            self.client.delete_chain(&ids).await;
        }
        if !files.is_empty() {
            self.client.delete_files(&files).await;
        }
    }
}

impl Drop for ChainState {
    fn drop(&mut self) {
        if self.ids.is_empty() && self.files.is_empty() {
            return;
        }
        // The turn future was dropped (user Stop) or unwound without close():
        // spawn the deletion detached. Outside a runtime — synchronous tests —
        // there is nothing to spawn on, and nothing was stored by them either.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let ids = std::mem::take(&mut self.ids);
            let files = std::mem::take(&mut self.files);
            let client = Arc::clone(&self.client);
            handle.spawn(async move {
                if !ids.is_empty() {
                    client.delete_chain(&ids).await;
                }
                if !files.is_empty() {
                    client.delete_files(&files).await;
                }
            });
        }
    }
}

/// A tool the model may call (DET-PAP-019). `parameters` is a JSON Schema.
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// A tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    /// Opaque provider metadata, replayed verbatim when the call is echoed
    /// back (e.g. Gemini's part-level `thoughtSignature`, which Gemini 3.x
    /// REQUIRES on replayed functionCall parts). `None` for providers that
    /// need nothing (Ollama) and for scripted/test calls.
    pub meta: Option<serde_json::Value>,
}

/// A message in a tool-calling conversation.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolMessage {
    System(String),
    User(String),
    Assistant(String),
    /// The assistant turn that requested tool calls — must precede the matching
    /// tool results so the model can correlate them.
    AssistantToolCalls(Vec<ToolCall>),
    ToolResult {
        call_id: String,
        name: String,
        content: String,
    },
    /// An approved file result. Bytes remain server-side and are mapped to the
    /// selected provider's native file-input representation.
    FileResult {
        call_id: String,
        name: String,
        content: String,
        file: FileInput,
    },
}

/// One step of a tool-calling exchange: either the model's final text, or a
/// batch of tool calls to execute and feed back.
#[derive(Debug, Clone)]
pub enum ToolChatResponse {
    Message(String),
    Calls(Vec<ToolCall>),
}

/// What one model call cost, exactly as the provider stated it (DET-PAP-094).
/// Each count is independently present or absent: a provider that reports only
/// some of them reports only those, and nothing here is ever estimated.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub total: Option<u64>,
    /// This provider's accounting contract requires an explicit normalized
    /// total. When true, missing or overflowing total data must not fall back
    /// to a partial `input + output` sum (REQ-PAP-124, REQ-PAP-268).
    pub total_required: bool,
    /// Input tokens the provider states it served from its own cache at a
    /// discount (DET-PAP-094 3a). Independent of the other counts: a stated
    /// usage object without it maps to `None`, and the call stays measured.
    pub cached: Option<u64>,
    /// Input tokens the provider states it wrote into a prompt cache. This is
    /// distinct from cache reads because the two carry different cost and
    /// lifecycle meaning in Anthropic's contract (REQ-PAP-268).
    pub cache_creation: Option<u64>,
    /// Provider-native dimensions that do not fit the cross-provider token
    /// headline. They remain optional and exact; adapters never synthesize
    /// these fields for a provider that did not state them (REQ-PAP-268).
    pub details: Option<ProviderUsageDetails>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderUsageDetails {
    pub cache_creation_5m: Option<u64>,
    pub cache_creation_1h: Option<u64>,
    pub thinking_tokens: Option<u64>,
    /// Known thinking is a subtotal, not a complete breakdown, because at least
    /// one aggregated attempt omitted this detail.
    pub thinking_tokens_partial: bool,
    pub web_search_requests: Option<u64>,
    pub web_fetch_requests: Option<u64>,
    pub service_tier: Option<String>,
    pub inference_geo: Option<String>,
    /// DET-PAP-431: prompt tokens a local engine states it did not have to
    /// read again. Not a priced cache read: it never enters `cached`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_prompt_tokens: Option<u64>,
    /// DET-PAP-450: whole milliseconds a local engine states it spent
    /// reading the prompt and writing the reply of this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_ms: Option<u64>,
}

impl TokenUsage {
    /// Tokens this call consumed. The provider's own total wins over the sum of
    /// input and output — Gemini's total, for instance, includes thought and
    /// tool-use tokens that the two named counts exclude, and those are real
    /// spend. Falls back to the sum only when the provider stated both parts
    /// and no total; otherwise the cost is unknown, never guessed.
    pub fn consumed(&self) -> Option<u64> {
        match (self.total, self.total_required, self.input, self.output) {
            (Some(total), _, _, _) => Some(total),
            (None, true, _, _) => None,
            (None, false, Some(input), Some(output)) => Some(input.saturating_add(output)),
            _ => None,
        }
    }

    /// Map a provider's usage object by field name — the only way a count
    /// enters Papyrus. `None` when the object states no usable count at all,
    /// so "reported nothing" and "reported zero" stay distinguishable.
    /// `cached` arrives pre-parsed because two providers nest it (DET-PAP-094
    /// 3a); each provider reads it with [`token_count`] from its documented
    /// location, so the same not-a-non-negative-integer rule applies.
    pub(crate) fn from_fields(
        object: &serde_json::Value,
        input: &str,
        output: &str,
        total: Option<&str>,
        cached: Option<u64>,
    ) -> Option<TokenUsage> {
        let usage = TokenUsage {
            input: token_count(object, input),
            output: token_count(object, output),
            total: total.and_then(|key| token_count(object, key)),
            total_required: false,
            cached,
            cache_creation: None,
            details: None,
        };
        if usage == TokenUsage::default() {
            None
        } else {
            Some(usage)
        }
    }
}

/// One token count from a provider payload. Anything that is not a
/// non-negative integer — absent, a string, a float, negative — is "not
/// stated". A provider that changes shape degrades the note, never the answer.
pub(crate) fn token_count(object: &serde_json::Value, key: &str) -> Option<u64> {
    object.get(key).and_then(serde_json::Value::as_u64)
}

/// One tool-calling step plus what that call cost (DET-PAP-094). A struct
/// rather than a tuple so a provider that reports nothing says so by name.
#[derive(Debug, Clone)]
pub struct ToolChatStep {
    pub response: ToolChatResponse,
    pub usage: Option<TokenUsage>,
    /// Stable identity for document accounting (DET-PAP-302). Stream updates
    /// reuse the same value; a new step is a distinct call.
    pub call_id: String,
    /// Provider-request measurements captured at the exact execution boundary.
    /// Only adapters that can measure the serialized request populate it.
    pub telemetry: Vec<ModelRequestTelemetry>,
    /// True when this step is local bookkeeping and did not call a provider.
    pub local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequestTelemetry {
    pub provider: String,
    pub phase: String,
    pub request_bytes: u64,
    pub latency_ms: u64,
    pub outcome: String,
    pub usage: Option<TokenUsage>,
}

pub(crate) fn mint_usage_call_id() -> String {
    let mut buf = [0u8; 16];
    getrandom::fill(&mut buf).expect("OS random number generator unavailable");
    crate::store::hex(&buf)
}

impl ToolChatStep {
    pub fn new(response: ToolChatResponse, usage: Option<TokenUsage>) -> Self {
        ToolChatStep {
            response,
            usage,
            call_id: mint_usage_call_id(),
            telemetry: Vec::new(),
            local: false,
        }
    }

    /// A step whose provider stated no usage.
    pub fn unmeasured(response: ToolChatResponse) -> Self {
        ToolChatStep {
            response,
            usage: None,
            call_id: mint_usage_call_id(),
            telemetry: Vec::new(),
            local: false,
        }
    }

    /// A local synthetic step that did not call a provider.
    pub fn local(response: ToolChatResponse) -> Self {
        ToolChatStep {
            response,
            usage: None,
            call_id: mint_usage_call_id(),
            telemetry: Vec::new(),
            local: true,
        }
    }

    pub fn with_telemetry(mut self, telemetry: ModelRequestTelemetry) -> Self {
        self.telemetry.push(telemetry);
        self
    }

    pub fn with_telemetry_attempts(mut self, telemetry: Vec<ModelRequestTelemetry>) -> Self {
        self.telemetry = telemetry;
        self
    }
}

/// One dialog turn's token account (DET-PAP-095). A tool-using turn makes
/// several calls; every one of them is real spend, so the total sums them,
/// while the peak — the fullest single request — is tracked separately.
///
/// The honesty rule lives here, once: a turn reports figures only when EVERY
/// call it completed was measured. A partial sum presented as a total is a
/// wrong number, and the whole value of the note is that its numbers are real.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnUsage {
    calls: u32,
    measured: u32,
    tokens: u64,
    peak: u64,
    cached: u64,
    cache_creation: u64,
    /// DET-PAP-450: a local engine's unpriced reuse and its stated times.
    /// `None` until a call states one; `timed` counts calls that stated both times.
    reused: Option<u64>,
    read_ms: u64,
    write_ms: u64,
    timed: u32,
}

impl TurnUsage {
    /// REQ-PAP-240: merge real worker accounts without turning partial usage into a total.
    pub fn merge(&mut self, other: Self) {
        self.calls = self.calls.saturating_add(other.calls);
        self.measured = self.measured.saturating_add(other.measured);
        self.tokens = self.tokens.saturating_add(other.tokens);
        self.peak = self.peak.max(other.peak);
        self.cached = self.cached.saturating_add(other.cached);
        self.cache_creation = self.cache_creation.saturating_add(other.cache_creation);
        self.reused = match (self.reused, other.reused) {
            (None, None) => None,
            (left, right) => Some(left.unwrap_or(0).saturating_add(right.unwrap_or(0))),
        };
        self.read_ms = self.read_ms.saturating_add(other.read_ms);
        self.write_ms = self.write_ms.saturating_add(other.write_ms);
        self.timed = self.timed.saturating_add(other.timed);
    }

    /// Account for one *completed* model call. A call that never returned is
    /// not recorded: Papyrus was not told what it cost and will not invent it.
    pub fn record(&mut self, usage: Option<TokenUsage>) {
        self.calls = self.calls.saturating_add(1);
        if let Some(consumed) = usage.as_ref().and_then(TokenUsage::consumed) {
            self.measured = self.measured.saturating_add(1);
            self.tokens = self.tokens.saturating_add(consumed);
            self.peak = self.peak.max(consumed);
            // DD-070's one asymmetry: within a stated usage object, silence
            // about cache reads is the provider stating none were billed, so a
            // measured call without the count contributes zero rather than
            // making the turn's reuse sum unknown.
            self.cached = self
                .cached
                .saturating_add(usage.as_ref().and_then(|usage| usage.cached).unwrap_or(0));
            self.cache_creation = self.cache_creation.saturating_add(
                usage
                    .as_ref()
                    .and_then(|usage| usage.cache_creation)
                    .unwrap_or(0),
            );
            // DET-PAP-450: a local engine's reuse and times, kept apart from
            // the priced cache reads above.
            let details = usage.as_ref().and_then(|usage| usage.details.as_ref());
            if let Some(reused) = details.and_then(|details| details.reused_prompt_tokens) {
                self.reused = Some(self.reused.unwrap_or(0).saturating_add(reused));
            }
            if let Some((read, write)) =
                details.and_then(|details| details.read_ms.zip(details.write_ms))
            {
                self.read_ms = self.read_ms.saturating_add(read);
                self.write_ms = self.write_ms.saturating_add(write);
                self.timed = self.timed.saturating_add(1);
            }
        }
    }

    fn complete(&self) -> bool {
        self.calls > 0 && self.calls == self.measured
    }

    /// Tokens the whole turn consumed, or `None` when any call went unmeasured.
    pub fn tokens(&self) -> Option<u64> {
        self.complete().then_some(self.tokens)
    }

    /// The fullest single request-plus-response the turn reached — how full the
    /// model actually got — or `None` when any call went unmeasured.
    pub fn peak(&self) -> Option<u64> {
        self.complete().then_some(self.peak)
    }

    /// Input tokens the providers stated they served from cache across the
    /// turn, or `None` when any call went unmeasured. `Some(0)` is a real
    /// statement — the wire carries it and the note omits it (DET-PAP-096 3a).
    pub fn cached(&self) -> Option<u64> {
        self.complete().then_some(self.cached)
    }

    pub fn cache_creation(&self) -> Option<u64> {
        self.complete().then_some(self.cache_creation)
    }

    /// DET-PAP-450: prompt tokens a local engine stated it did not read again
    /// across the turn; `None` when a call went unmeasured or none stated one.
    pub fn reused(&self) -> Option<u64> {
        self.reused.filter(|_| self.complete())
    }

    /// DET-PAP-450: the engine's stated reading and writing time of the whole
    /// turn in milliseconds; `None` unless every call stated both.
    pub fn engine_time(&self) -> Option<(u64, u64)> {
        (self.complete() && self.timed == self.calls).then_some((self.read_ms, self.write_ms))
    }

    pub fn counted_calls(&self) -> u32 {
        self.calls
    }

    pub fn measured_calls(&self) -> u32 {
        self.measured
    }
}

#[async_trait::async_trait]
pub trait LlmClient: Send + Sync {
    /// REQ-PAP-354: complete discovery constrains existing evaluated policies.
    fn set_current_model_catalogue(&self, _models: &std::collections::BTreeSet<String>) {}
    /// Some marks an evaluated Auto client, including a retired policy.
    fn auto_policy_is_current(&self) -> Option<bool> {
        None
    }
    /// Human-readable provider/model identifier, e.g. `ollama/llama3.2`.
    fn name(&self) -> String;

    /// Whether this client wraps outbound hosted model requests with Privacy Shield.
    fn is_privacy_shielded(&self) -> bool {
        false
    }

    /// Whether this provider/model supports tool calling (DET-PAP-019).
    fn supports_tools(&self) -> bool {
        false
    }

    /// Whether this request must first load/switch a local model. Remote and
    /// already-ready providers return false so the UI does not claim every turn
    /// is loading weights.
    fn requires_model_load(&self) -> bool {
        false
    }

    /// How many tokens this model holds in one request (REQ-PAP-123), or `None`
    /// when Papyrus has not been told. This is the capacity of the request
    /// Papyrus actually makes — a configured declaration, or, where Papyrus
    /// pins the window itself, exactly the value it sends — never a published
    /// specification figure it cannot confirm applies here.
    fn context_window(&self) -> Option<u64> {
        None
    }

    /// Provider-neutral projection of authenticated routed-model choices.
    /// Fixed models and providers without a virtual routed entry expose none;
    /// provider-specific identifiers remain inside their adapter.
    async fn routed_capabilities(&self) -> Result<Option<RoutedProviderCapabilities>, LlmError> {
        Ok(None)
    }

    /// Resolve a virtual provider into the one concrete client used for this
    /// complete turn. Fixed model clients return `None` without side effects.
    async fn resolve_turn(
        &self,
        _request: TurnRouteRequest,
    ) -> Result<Option<ResolvedTurn>, LlmError> {
        Ok(None)
    }

    /// Create a bounded document insight. Only the OpenAI virtual provider
    /// implements this; fixed execution clients and every other provider opt out.
    async fn summarize_document(
        &self,
        _visible_text: &str,
        _structure: &crate::document_insights::Structure,
    ) -> Result<Option<crate::document_insights::InsightDraft>, LlmError> {
        Ok(None)
    }

    /// Release one durable provider-held context. Providers without durable
    /// identity/document context are deliberately no-ops.
    async fn release_remote_context(&self, _id: &str) -> Result<(), LlmError> {
        Ok(())
    }

    /// DET-PAP-271: endpoint/account identity for private local context ownership.
    /// Values contain a credential fingerprint, never the credential itself.
    fn persistent_context_identity(&self) -> Option<(String, String)> {
        None
    }

    /// DET-PAP-269: protect a conversation before snapshotting its history.
    /// The caller holds this opaque provider-owned lease through persistence.
    async fn acquire_conversation_lease(
        &self,
        _scope: ConversationScope<'_>,
    ) -> Option<Box<dyn ConversationLease>> {
        None
    }

    /// Opt-in document-bound execution. The adapter owns private storage and
    /// native IDs; shared authoring sees only the actual bound context facts.
    async fn bind_conversation(
        &self,
        _scope: ConversationScope<'_>,
        _history: &[ToolMessage],
    ) -> Result<Option<BoundConversation>, LlmError> {
        Ok(None)
    }
    fn finish_context_history(&self, _history: &[ToolMessage]) -> Result<(), LlmError> {
        Ok(())
    }
    /// A routed adapter may supply an isolated execution client for helpers.
    fn unbound_helper_client(&self) -> Option<Arc<dyn LlmClient>> {
        None
    }
    /// Adapter execution protocols may require additional authoring rules.
    fn authoring_system_prompt(&self) -> Option<String> {
        None
    }
    fn retains_document_context(&self) -> bool {
        false
    }
    fn context_maintenance_usage(&self) -> Vec<Option<TokenUsage>> {
        Vec::new()
    }

    /// Delete journaled objects with durable progress. Unsupported clients must
    /// never claim that a private context has been cleaned up.
    async fn release_saved_context(&self, _path: &std::path::Path) -> Result<(), LlmError> {
        Err(LlmError::Protocol(
            "provider does not own saved context cleanup".into(),
        ))
    }

    async fn resume_saved_context(&self, _path: &std::path::Path) -> Result<(), LlmError> {
        Ok(())
    }
    async fn finish_document_context(&self) -> Result<(), LlmError> {
        Ok(())
    }
    fn context_cleanup_pending(&self) -> bool {
        false
    }

    /// REQ-PAP-345 / DET-PAP-340: actual adapter capability, independent of
    /// legacy provider names. Other local engines have no budget dial.
    fn local_thinking(&self) -> Option<serde_json::Value> {
        None
    }

    /// DET-PAP-340: adapters with local overrides reject unsupported models
    /// and values before inference, including direct request construction.
    fn validate_thinking_override(&self, _level: Option<&str>) -> Result<(), LlmError> {
        Ok(())
    }

    /// Apply a per-turn thinking level without mutating the registry client.
    /// Default: this provider has no dial, so the original client is kept.
    fn with_thinking_override(&self, _level: Option<&str>) -> Option<Arc<dyn LlmClient>> {
        None
    }

    /// REQ-PAP-025 (issue #1361): this client for one turn without the
    /// provider's web search. Default: the provider has none to remove.
    fn without_web_search(&self) -> Option<Arc<dyn LlmClient>> {
        None
    }

    /// Start a streamed chat completion. Providers yield answer text
    /// incrementally; a non-streaming provider may yield a single item.
    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError>;

    /// One tool-calling step, with what that call cost. Default: unsupported.
    async fn chat_tools(
        &self,
        _messages: Vec<ToolMessage>,
        _tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        Err(LlmError::Protocol("tool calling not supported".into()))
    }

    /// One tool-calling step whose assistant text is handed to `on_text` as
    /// the provider emits it (DD-127, DET-PAP-012 4) — interim remarks and the
    /// final reply, never reasoning or tool syntax — resolving to exactly the
    /// step `chat_tools` would return, usage included. Default: no streaming,
    /// one whole step, so a provider without streaming-beside-tools keeps
    /// whole-step delivery with no code change.
    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let _ = streams;
        self.chat_tools(messages, tools).await
    }

    /// Test seam (issue #1619): the whole-response request that `chat_tools`
    /// sent before research jobs were streamed, so wire tests written against
    /// whole answers keep exercising that parsing. Default: `chat_tools`.
    #[cfg(test)]
    async fn chat_tools_whole(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.chat_tools(messages, tools).await
    }

    /// Whether this entry opted into within-turn provider-held conversation
    /// state (DET-PAP-012 5, DD-068 revised). Default: stateless.
    fn supports_chaining(&self) -> bool {
        false
    }

    /// One tool step against the turn's stored chain. Default: the chain is
    /// ignored untouched and the step goes the ordinary streamed way, so every
    /// provider without server-held state needs no code at all.
    async fn chat_tools_chained(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        _chain: &mut ChainState,
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        self.chat_tools_stream(messages, tools, streams).await
    }

    /// Delete stored chain objects at the provider, best-effort. Default:
    /// nothing is stored, nothing to delete.
    async fn delete_chain(&self, _ids: &[String]) {}

    /// Delete files the turn uploaded into the provider's own file store,
    /// best-effort (DET-PAP-012 5a). Default: a provider that inlines its file
    /// bytes leaves no object behind, so there is nothing to delete.
    async fn delete_files(&self, _ids: &[String]) {}
}

/// Scripted provider (SYS-PAP-009): deterministic `LlmClient` for tests and
/// offline development — proves the pipeline is provider-agnostic. Optionally
/// scripts a sequence of tool-calling responses (DET-PAP-019).
/// Issue #1114: computes a scripted answer from a request's system prompt and user content.
pub type Responder = std::sync::Arc<dyn Fn(&str, &str) -> String + Send + Sync>;

pub struct ScriptedClient {
    script: Vec<Result<String, LlmError>>,
    tool_script: std::sync::Mutex<std::collections::VecDeque<ToolChatResponse>>,
    loop_call: Option<ToolCall>,
    tools_enabled: bool,
    /// Every message list received by `chat_tools`, for test assertions on
    /// what actually reached the model (e.g. IT-PAP-012 recall wiring).
    received: std::sync::Mutex<Vec<Vec<ToolMessage>>>,
    /// Tool names offered on each `chat_tools` call, in call order.
    received_tools: std::sync::Mutex<Vec<Vec<String>>>,
    /// Usage returned per `chat_tools` call, in order (DET-PAP-094). Empty
    /// means this client reports nothing — the degraded path a real provider
    /// without usage takes, which is exactly what makes it testable.
    usage_script: std::sync::Mutex<std::collections::VecDeque<Option<TokenUsage>>>,
    /// Text fragments handed to the sink per `chat_tools_stream` call, in
    /// order (DD-127). Empty means this client streams nothing — the default
    /// whole-step path a non-streaming provider takes.
    stream_script: std::sync::Mutex<std::collections::VecDeque<Vec<String>>>,
    context_window: Option<u64>,
    /// Errors returned after the tool script is exhausted, in order.
    error_script: std::sync::Mutex<std::collections::VecDeque<LlmError>>,
    /// Issue #1106: the system prompt of every `chat_stream` call, in order.
    received_systems: std::sync::Mutex<Vec<String>>,
    /// Issue #1113: the user content of every `chat_stream` call, in order.
    received_users: std::sync::Mutex<Vec<String>>,
    /// Issue #1114: answers computed from the request instead of the script.
    responder: Option<Responder>,
}

impl ScriptedClient {
    /// Issue #1106: the system prompts `chat_stream` received, in order.
    pub fn received_systems(&self) -> Vec<String> {
        self.received_systems.lock().unwrap().clone()
    }

    /// Issue #1114: a client that answers each `chat_stream` call from its
    /// system prompt and user content.
    pub fn with_responder(
        responder: impl Fn(&str, &str) -> String + Send + Sync + 'static,
    ) -> Self {
        let mut client = Self::new(Vec::new());
        client.responder = Some(std::sync::Arc::new(responder));
        client
    }

    /// Issue #1113: the user contents `chat_stream` received, in order.
    pub fn received_users(&self) -> Vec<String> {
        self.received_users.lock().unwrap().clone()
    }

    pub fn new(script: Vec<Result<String, LlmError>>) -> Self {
        ScriptedClient {
            script,
            tool_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            loop_call: None,
            tools_enabled: false,
            received: std::sync::Mutex::new(Vec::new()),
            received_tools: std::sync::Mutex::new(Vec::new()),
            usage_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            stream_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            context_window: None,
            error_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            received_systems: std::sync::Mutex::new(Vec::new()),
            received_users: std::sync::Mutex::new(Vec::new()),
            responder: None,
        }
    }

    /// Convenience: a client that streams the given text in small chunks.
    pub fn from_text(text: &str) -> Self {
        let tokens = text
            .as_bytes()
            .chunks(7)
            .map(|c| Ok(String::from_utf8_lossy(c).to_string()))
            .collect();
        ScriptedClient::new(tokens)
    }

    /// A tool-capable client that returns the given tool-chat responses in order.
    pub fn with_tools(responses: Vec<ToolChatResponse>) -> Self {
        ScriptedClient {
            script: Vec::new(),
            tool_script: std::sync::Mutex::new(responses.into()),
            loop_call: None,
            tools_enabled: true,
            received: std::sync::Mutex::new(Vec::new()),
            received_tools: std::sync::Mutex::new(Vec::new()),
            usage_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            stream_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            context_window: None,
            error_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            received_systems: std::sync::Mutex::new(Vec::new()),
            received_users: std::sync::Mutex::new(Vec::new()),
            responder: None,
        }
    }

    /// A tool-capable client that always returns the same tool call — used to
    /// verify the loop's iteration bound (REQ-PAP-021).
    pub fn always_calling(call: ToolCall) -> Self {
        ScriptedClient {
            script: Vec::new(),
            tool_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            loop_call: Some(call),
            tools_enabled: true,
            received: std::sync::Mutex::new(Vec::new()),
            received_tools: std::sync::Mutex::new(Vec::new()),
            usage_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            stream_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            context_window: None,
            error_script: std::sync::Mutex::new(std::collections::VecDeque::new()),
            received_systems: std::sync::Mutex::new(Vec::new()),
            received_users: std::sync::Mutex::new(Vec::new()),
            responder: None,
        }
    }
}

impl ScriptedClient {
    /// The message lists `chat_tools` has received so far (in call order).
    pub fn requests(&self) -> Vec<Vec<ToolMessage>> {
        self.received.lock().unwrap().clone()
    }

    /// Tool names offered on each `chat_tools` call (in call order).
    pub fn offered_tools(&self) -> Vec<Vec<String>> {
        self.received_tools.lock().unwrap().clone()
    }

    /// Report the given usage per call, in order (DET-PAP-095 tests). A call
    /// past the end of the script reports nothing, so a test can script an
    /// unmeasured tail without a second client.
    pub fn reporting_usage(self, usage: Vec<Option<TokenUsage>>) -> Self {
        *self.usage_script.lock().unwrap() = usage.into();
        self
    }

    pub fn with_context_window(mut self, window: Option<u64>) -> Self {
        self.context_window = window;
        self
    }

    /// Stream the given text fragments per `chat_tools_stream` call, in order
    /// (DD-127 tests). A call past the end of the script streams nothing —
    /// the whole-step path a non-streaming provider takes.
    pub fn streaming_text(self, fragments: Vec<Vec<String>>) -> Self {
        *self.stream_script.lock().unwrap() = fragments.into();
        self
    }

    /// Fail the next `chat_tools` call after any remaining scripted tool
    /// responses, with an accounted or transport error.
    pub fn then_fail(self, error: LlmError) -> Self {
        self.error_script.lock().unwrap().push_back(error);
        self
    }
}

#[async_trait::async_trait]
impl LlmClient for ScriptedClient {
    fn name(&self) -> String {
        "scripted".to_string()
    }

    fn supports_tools(&self) -> bool {
        self.tools_enabled
    }

    fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    async fn chat_stream(&self, request: ChatRequest) -> Result<TokenStream, LlmError> {
        if let Some(responder) = &self.responder {
            let answer = responder(&request.system, &request.user);
            self.received_systems.lock().unwrap().push(request.system);
            self.received_users.lock().unwrap().push(request.user);
            return Ok(Box::pin(futures::stream::iter(vec![Ok(answer)])));
        }
        self.received_systems.lock().unwrap().push(request.system);
        self.received_users.lock().unwrap().push(request.user);
        Ok(Box::pin(futures::stream::iter(self.script.clone())))
    }

    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
    ) -> Result<ToolChatStep, LlmError> {
        self.received.lock().unwrap().push(messages);
        self.received_tools
            .lock()
            .unwrap()
            .push(tools.iter().map(|spec| spec.name.clone()).collect());
        let usage = self.usage_script.lock().unwrap().pop_front().flatten();
        if let Some(call) = &self.loop_call {
            return Ok(ToolChatStep::new(
                ToolChatResponse::Calls(vec![call.clone()]),
                usage,
            ));
        }
        if let Some(response) = self.tool_script.lock().unwrap().pop_front() {
            return Ok(ToolChatStep::new(response, usage));
        }
        if let Some(error) = self.error_script.lock().unwrap().pop_front() {
            return Err(error);
        }
        Err(LlmError::Protocol(
            "scripted tool responses exhausted".into(),
        ))
    }

    async fn chat_tools_stream(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[ToolSpec],
        streams: ToolStreamSinks<'_>,
    ) -> Result<ToolChatStep, LlmError> {
        let fragments = self.stream_script.lock().unwrap().pop_front();
        for fragment in fragments.unwrap_or_default() {
            (streams.output)(&fragment);
        }
        self.chat_tools(messages, tools).await
    }
}

#[cfg(test)]
#[path = "core/tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) mod attachment_tests;

/// UT-PAP-968 (issue #1597): a local provider endpoint that answers every
/// request with `status` and a provider-shaped error body. Returns its base URL.
#[cfg(test)]
pub(crate) async fn status_endpoint(status: u16) -> String {
    let status = axum::http::StatusCode::from_u16(status).expect("HTTP status");
    let app = axum::Router::new().fallback(move || async move {
        (
            status,
            [("content-type", "application/json")],
            serde_json::json!({"error":{"message":"scripted failure","type":"scripted","code":"scripted"}})
                .to_string(),
        )
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind status endpoint");
    let address = listener.local_addr().expect("status endpoint address");
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve status endpoint")
    });
    format!("http://{address}")
}

/// UT-PAP-968: the statuses a provider test drives, with whether each must be
/// marked temporary.
#[cfg(test)]
pub(crate) const UT_PAP_968_STATUSES: [(u16, bool); 5] = [
    (503, true),
    (429, true),
    (500, true),
    (400, false),
    (401, false),
];

// REQ-PAP-084 / DET-PAP-054: upload original bytes without a local size ceiling.
pub(crate) fn multipart_file(file: &FileInput) -> reqwest::multipart::Part {
    let bytes = file.bytes.clone();
    let length = bytes.len() as u64;
    let stream = async_stream::stream! {
        for chunk in bytes.chunks(64 * 1024) {
            yield Ok::<Vec<u8>, std::io::Error>(chunk.to_vec());
        }
    };
    reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), length)
        .file_name(file.name.clone())
}
