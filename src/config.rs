//! Configuration loader (SYS-PAP-013, DET-PAP-021): resolve startup
//! configuration from required `papyrus.yaml` in the working directory.
//! Environment variables supply only secret values under names declared in
//! that file (DD-010): one file, one place to look. A malformed
//! file or an unrecognized `llm.provider` fails startup with an explicit
//! error — never a silent fallback.

use std::path::PathBuf;

use serde::Deserialize;

#[path = "configuration/discovery.rs"]
mod discovery;
pub use discovery::{discovery_model, model_config_identity, GEMINI_AUTHORING_MINIMUM_ERROR};
pub(crate) use discovery::{
    gemini_authoring_family, parse_gemini_authoring_id, select_gemini_image_model,
};
use discovery::{resolve_alternatives_with_secret_reader, resolve_model_selection, ModelDiscovery};

const CONFIG_PATH: &str = "papyrus.yaml";
pub(crate) const KNOWN_PROVIDERS: &[&str] = &[
    "ollama",
    "ollama-cloud",
    "gemini",
    "openai",
    "anthropic",
    "xai",
    "moonshot",
    "deepseek",
    "mistralrs",
    "prism",
];

/// REQ-PAP-354 / DET-PAP-347 (#1206): the adapters that do not discover
/// their models, each with its reason. Every other known provider must.
pub const DISCOVERY_EXEMPT: &[(&str, &str)] = &[
    ("mistralrs", "no list API: bundled in-process weights"),
    ("prism", "no list API: bundled local weights"),
    ("ollama", "owner 2026-10-24: local Ollama is no longer used"),
];

/// The cloud providers — those that send document content to a hosted endpoint
/// and require an API key (DD-014, REQ-PAP-039).
pub fn requires_api_key(provider: &str) -> bool {
    matches!(
        provider,
        "gemini" | "openai" | "anthropic" | "xai" | "moonshot" | "deepseek" | "ollama-cloud"
    )
}

/// Where a model is served from, as the picker states it to the user
/// (REQ-PAP-101, DD-061). `local` is a privacy claim — whether the document
/// stays on this machine — so it is derived from the same `provider` string
/// that selects the client implementation, never from a display label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub display: &'static str,
    pub local: bool,
}

/// Map a provider to its serving origin (DD-061). There is deliberately **no
/// default origin**: a provider this does not recognize yields `None` rather
/// than a plausible-but-wrong destination or a silent `local: false`. Total
/// over `KNOWN_PROVIDERS`, so the `None` case is unreachable for any provider
/// that passed `resolve_llm` validation. Because `provider` is a validated
/// String rather than an enum the compiler cannot prove that totality —
/// UT-PAP-082 iterates `KNOWN_PROVIDERS` to enforce it instead, and fails when
/// a provider is added here without an origin.
pub fn serving_origin(provider: &str) -> Option<Origin> {
    serving_origin_for(provider, crate::native_engine::selected())
}

/// DET-PAP-214: origin depends on the process-wide native engine for a
/// `mistralrs` YAML entry.
pub fn serving_origin_for(
    provider: &str,
    engine: crate::native_engine::NativeEngineKind,
) -> Option<Origin> {
    use crate::native_engine::NativeEngineKind;
    let (display, local) = match provider {
        "ollama" => ("Ollama · this machine", true),
        "prism" => ("Papyrus · this machine", true),
        "mistralrs" => match engine {
            NativeEngineKind::MistralRs => ("Papyrus · in-process", true),
            NativeEngineKind::LlamaCpp => ("Papyrus · this machine", true),
        },
        "xai" => ("xAI", false),
        "openai" => ("OpenAI", false),
        "anthropic" => ("Anthropic", false),
        "gemini" => ("Google", false),
        "moonshot" => ("Moonshot", false),
        "deepseek" => ("DeepSeek", false),
        "ollama-cloud" => ("Ollama Cloud", false),
        "lent" => ("Lent by peer", false),
        _ => return None,
    };
    Some(Origin { display, local })
}

/// DET-PAP-102: whether a provider runs **inside** the Papyrus process, so a
/// file handed to it never travels anywhere. Narrower than `Origin::local`:
/// Ollama is on this machine but is a separate server reached over HTTP. Kept
/// beside `serving_origin` so one place answers where a model runs.
pub fn in_process(provider: &str) -> bool {
    in_process_for(provider, crate::native_engine::selected())
}

/// DET-PAP-214: llama.cpp chat is a child process, so files travel.
pub fn in_process_for(provider: &str, engine: crate::native_engine::NativeEngineKind) -> bool {
    matches!(provider, "mistralrs") && engine == crate::native_engine::NativeEngineKind::MistralRs
}

/// REQ-PAP-343 / UT-PAP-619: the dedicated authenticated Prism child is a
/// local file handoff. Other provider consent policies remain unchanged.
pub fn local_file_handoff(provider: &str) -> bool {
    provider == "prism" || in_process(provider)
}

/// An optional display string: absent, empty, and whitespace-only all mean
/// "not declared" (REQ-PAP-101). Never substitutes a generated value.
fn optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Resolve the `llm.alternatives` registry (REQ-PAP-040), each entry with its
/// own provider-aware key env. Declaration order is the presentation order
/// (DD-060): the returned Vec is never sorted, here or downstream.
fn resolve_alternatives(alternatives: &[FileModelAlt]) -> Result<Vec<ModelChoice>, ConfigError> {
    resolve_alternatives_with_secret_reader(alternatives, read_secret)
}

fn required(value: Option<String>, field: &str) -> Result<String, ConfigError> {
    value
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| ConfigError::MissingField(field.into()))
}

fn read_secret(name: &str) -> Option<String> {
    crate::secrets::get(name)
}

/// Resolve one LLM config (primary or alternative): required YAML values,
/// provider validation, cloud-key requirement, and web-search guard
/// (DET-PAP-021, REQ-PAP-039/040). Pure — the key is resolved by the caller.
// Primary and alternative model entries intentionally pass the same complete
// file-derived fields through this one validation boundary.
#[allow(clippy::too_many_arguments)]
fn resolve_llm(
    provider: Option<String>,
    model: Option<String>,
    url: Option<String>,
    key_env: Option<&str>,
    resolved_key: Option<String>,
    web_search: Option<bool>,
    thinking_level: Option<String>,
    chaining: Option<bool>,
    context_window: Option<u64>,
    capabilities: &FileCapabilities,
    native: &FileNativeConfig,
    loop_file: &FileToolLoopConfig,
) -> Result<LlmConfig, ConfigError> {
    let provider = required(provider, "llm.provider")?;
    if !KNOWN_PROVIDERS.contains(&provider.as_str()) {
        return Err(ConfigError::UnknownProvider(provider));
    }
    let model = required(model, "llm.model")?;
    // REQ-PAP-341: dedicated provider routing is independent of the legacy engine switch.
    if provider == "prism" && model != crate::llm::gguf_pin::PRISM_MODEL {
        return Err(ConfigError::Native(format!(
            "Prism supports only {}",
            crate::llm::gguf_pin::PRISM_MODEL
        )));
    }
    if provider == "prism" && url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
        return Err(ConfigError::Native(
            "Prism is a bundled local runtime; remove llm.url".into(),
        ));
    }
    if provider == "mistralrs" && model == crate::llm::gguf_pin::PRISM_MODEL {
        return Err(ConfigError::Native(
            "Bonsai 2 requires provider 'prism'; upstream llama.cpp cannot run its rotated weights"
                .into(),
        ));
    }
    let url = if matches!(provider.as_str(), "mistralrs" | "prism") {
        url.unwrap_or_default()
    } else {
        required(url, "llm.url")?
    };
    let api_key = resolved_key;
    let api_key_env = key_env.map(str::to_owned);
    if requires_api_key(&provider) {
        key_env
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| ConfigError::MissingField("llm.api_key_env".into()))?;
    }
    let web_search =
        web_search.ok_or_else(|| ConfigError::MissingField("llm.web_search".into()))?;
    if web_search && !matches!(provider.as_str(), "gemini" | "openai" | "anthropic" | "xai") {
        return Err(ConfigError::WebSearchUnsupported(provider));
    }
    if let Some(level) = thinking_level.as_deref() {
        // DET-PAP-021 1c (issue #350): the option is accepted for every
        // provider with a reasoning-effort control, each with exactly its own
        // documented vocabulary — one provider's value is never accepted for
        // another, and a provider without a control keeps the explicit
        // rejection rather than a silently ignored key.
        // REQ-PAP-404 / DET-PAP-408 (issue #1615): one vocabulary; OpenAI,
        // Anthropic and xAI choose their level per conversation instead.
        let Some(vocabulary) = crate::llm::thinking::configurable(&provider, &model) else {
            if crate::llm::thinking::vocabulary(&provider).is_some() {
                return Err(ConfigError::Yaml(format!(
                    "model '{model}' declares llm.thinking_level but provider '{provider}' chooses its thinking level per conversation — remove the option"
                )));
            }
            return Err(ConfigError::Yaml(format!(
                "model '{model}' declares llm.thinking_level but provider '{provider}' has no reasoning-effort control — remove the option"
            )));
        };
        let accepted = vocabulary.names();
        if vocabulary.accepts(level).is_none() {
            let expected = accepted
                .iter()
                .map(|value| format!("'{value}'"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ConfigError::Yaml(format!(
                "model '{model}' llm.thinking_level '{level}' is not supported for provider '{provider}'; expected one of {expected}"
            )));
        }
    }
    // DET-PAP-021 1e (DD-068 revised, issue #350): within-turn chaining is
    // meaningful only where the provider holds conversation state; anywhere
    // else the declaration is a named error, never silently ignored.
    if chaining == Some(true) && !matches!(provider.as_str(), "gemini" | "xai") {
        return Err(ConfigError::Yaml(format!(
            "model '{model}' declares llm.chaining but provider '{provider}' has no server-held conversation state — remove the option"
        )));
    }
    // REQ-PAP-123: a declared capacity of zero can only be a mistake, and
    // ignoring it silently would make the editor report a wrong share.
    if context_window == Some(0) {
        return Err(ConfigError::Yaml(format!(
            "model '{model}' llm.context_window must be greater than zero; remove the field if the capacity is unknown"
        )));
    }
    let file_upload = resolve_file_upload(&provider, &model, capabilities)?;
    let native = if provider == "mistralrs" {
        let quantization = match native
            .quantization
            .as_deref()
            .ok_or_else(|| ConfigError::MissingField("llm.quantization".into()))?
        {
            "none" => NativeQuantization::None,
            "auto-4bit" => NativeQuantization::Auto4Bit,
            other => {
                return Err(ConfigError::Native(format!(
                    "unknown llm.quantization '{other}'; expected 'none' or 'auto-4bit'"
                )))
            }
        };
        let force_cpu = match native
            .device
            .as_deref()
            .ok_or_else(|| ConfigError::MissingField("llm.device".into()))?
        {
            "auto" => false,
            "cpu" => true,
            other => {
                return Err(ConfigError::Native(format!(
                    "unknown llm.device '{other}'; expected 'auto' or 'cpu'"
                )))
            }
        };
        let max_tokens = native
            .max_tokens
            .ok_or_else(|| ConfigError::MissingField("llm.max_tokens".into()))?;
        if max_tokens == 0 {
            return Err(ConfigError::Native(
                "llm.max_tokens must be greater than zero".into(),
            ));
        }
        Some(NativeLlmConfig {
            revision: native.revision.clone(),
            uqff: native.uqff.clone(),
            quantization,
            force_cpu,
            max_tokens,
        })
    } else {
        None
    };
    let max_iterations = loop_file
        .max_iterations
        .ok_or_else(|| ConfigError::MissingField("llm.tool_loop.max_iterations".into()))?;
    if max_iterations == 0 {
        return Err(ConfigError::Yaml(
            "llm.tool_loop.max_iterations must be greater than zero".into(),
        ));
    }
    let tool_loop = ToolLoopConfig {
        max_iterations,
        max_identical_calls: loop_file
            .max_identical_calls
            .ok_or_else(|| ConfigError::MissingField("llm.tool_loop.max_identical_calls".into()))?,
        max_stale_reads: loop_file
            .max_stale_reads
            .ok_or_else(|| ConfigError::MissingField("llm.tool_loop.max_stale_reads".into()))?,
        max_no_progress_writes: loop_file.max_no_progress_writes.ok_or_else(|| {
            ConfigError::MissingField("llm.tool_loop.max_no_progress_writes".into())
        })?,
        // Absent reads as disabled rather than failing startup: installed
        // configurations predate the key, and reconciliation backfills the
        // shipped entries' values at the next Finder launch (DET-PAP-106).
        max_request_chars: loop_file.max_request_chars.unwrap_or(0),
    };
    Ok(LlmConfig {
        provider,
        model,
        url,
        inference_geo: None,
        api_key_env,
        api_key,
        web_search,
        thinking_level,
        chaining: chaining.unwrap_or(false),
        context_window,
        file_upload,
        native,
        tool_loop,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    pub port: u16,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmConfig {
    pub provider: String,
    pub model: String,
    pub url: String,
    /// Optional provider inference geography parameter (e.g. Anthropic `inference_geo`).
    pub inference_geo: Option<String>,
    /// YAML-declared secret variable name for cloud providers.
    pub api_key_env: Option<String>,
    /// Required for cloud providers (Gemini, xAI, Moonshot, Ollama Cloud);
    /// ignored by local Ollama.
    pub api_key: Option<String>,
    /// Ground authoring in provider server-side web search (REQ-PAP-025),
    /// explicit opt-in (default false).
    pub web_search: bool,
    /// Optional provider reasoning-effort level (DET-PAP-021 1c, issue #350).
    /// Per provider: Gemini `low`/`medium`/`high`; Moonshot
    /// `low`/`high`/`max`; DeepSeek `none`/`low`/`high`/`max`. Absent means
    /// the provider default (for Moonshot and DeepSeek the adapter keeps
    /// requesting `max`); providers without a reasoning-effort control reject
    /// the option.
    pub thinking_level: Option<String>,
    /// Within-turn provider-held conversation state (DET-PAP-021 1e, DD-068
    /// revised): opt-in, gemini/xai only, absent means the stateless default.
    pub chaining: bool,
    /// How many tokens this model holds in one request (REQ-PAP-123, DET-PAP-021
    /// 1d). `None` means unknown — never replaced by a default here; the one
    /// provider-side default lives in the Ollama client, which pins the window
    /// it requests.
    pub context_window: Option<u64>,
    /// Exact YAML-declared MIME allowlist for native provider file input.
    pub file_upload: Option<FileUploadCapability>,
    /// Present only for the in-process mistral.rs provider (REQ-PAP-057).
    pub native: Option<NativeLlmConfig>,
    pub tool_loop: ToolLoopConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUploadCapability {
    pub mime_types: Vec<String>,
}

impl FileUploadCapability {
    pub fn fingerprint(&self, provider: &str, model: &str) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let mut types = self.mime_types.clone();
        types.sort();
        let mut hasher = Sha256::new();
        hasher.update(provider.as_bytes());
        hasher.update([0]);
        hasher.update(model.as_bytes());
        for value in types {
            hasher.update([0]);
            hasher.update(value.as_bytes());
        }
        let digest = hasher.finalize();
        let mut fingerprint = String::with_capacity(digest.len() * 2);
        for byte in digest {
            write!(fingerprint, "{byte:02x}").expect("hex encoding cannot fail");
        }
        fingerprint
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeLlmConfig {
    /// Optional immutable Hugging Face revision or local model revision.
    pub revision: Option<String>,
    /// Optional pre-quantized UQFF shard. Remaining numbered shards are discovered automatically.
    pub uqff: Option<String>,
    pub quantization: NativeQuantization,
    /// Force CPU even when an accelerator backend was compiled in.
    pub force_cpu: bool,
    /// Maximum number of new tokens generated by one native request.
    pub max_tokens: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeQuantization {
    None,
    Auto4Bit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditingConfig {
    /// When true, tool edits are rejected if they would place an element where
    /// HTML does not permit it (e.g. a `<p>` replacing a `<tr>`). Default false
    /// (permissive): trust the stable-id tools and the model, and swap models
    /// rather than tighten rules (DD-012).
    pub strict_html: bool,
}

/// Tunable provider-independent tool-loop safeguards (REQ-PAP-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLoopConfig {
    pub max_iterations: usize,
    /// Zero disables this pattern-specific guard.
    pub max_identical_calls: usize,
    /// Zero disables this pattern-specific guard.
    pub max_stale_reads: usize,
    /// Zero disables this pattern-specific guard.
    pub max_no_progress_writes: usize,
    /// Request-size bound for the tool loop (REQ-PAP-021, issue #346): over
    /// this many characters, the oldest completed tool exchanges are elided.
    /// Zero disables the bound; an absent key reads as zero so an installed
    /// configuration predating it still starts. The shipped registry enables
    /// it only for the in-process native entry (issue #350 owns
    /// provider-general call optimization).
    pub max_request_chars: usize,
}

/// One selectable model in the registry (REQ-PAP-040): a label plus a
/// fully-resolved LLM config.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    pub label: String,
    /// Optional one-sentence description shown under the label in the picker
    /// (REQ-PAP-101). `None` stays `None` — never substituted with invented
    /// prose; the picker then describes the model from capability facts alone.
    pub blurb: Option<String>,
    pub llm: LlmConfig,
}

/// The presentation fields of a registry entry — the ones above `llm` in
/// `ModelChoice`. They are application-owned: the launch-time registry
/// reconciliation (DET-PAP-106) makes an installed file follow the release
/// for exactly these keys, while every other key stays user-owned. A new
/// presentation field must be added here as well as to `ModelChoice`.
pub const PRESENTATION_KEYS: &[&str] = &["label", "blurb"];

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub server: ServerConfig,
    pub llm: LlmConfig,
    /// Human-readable label for the primary/default model in the model picker.
    pub llm_label: String,
    /// Optional description for the primary model (REQ-PAP-101).
    pub llm_blurb: Option<String>,
    /// Additional models the user can switch to at runtime (REQ-PAP-040);
    /// the primary `llm` is the default. Empty unless `llm.alternatives` is set.
    pub alternatives: Vec<ModelChoice>,
    pub editing: EditingConfig,
    /// Ceilings for local-source search (REQ-PAP-152).
    pub search: crate::local_search::SearchLimits,
    /// Whether the speech ability may exist at all (REQ-PAP-166, DD-120).
    /// True unless `dictation.enabled: false` is set.
    pub dictation_enabled: bool,
    /// Accurate published weights or efficient four-bit runtime weights.
    pub dictation_model: crate::llm::speech::SpeechProfile,
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Yaml(String),
    MissingFile(String),
    MissingField(String),
    UnknownProvider(String),
    WebSearchUnsupported(String),
    Native(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "cannot read config file: {e}"),
            ConfigError::Yaml(m) => write!(f, "invalid papyrus.yaml: {m}"),
            ConfigError::MissingFile(path) => write!(
                f,
                "required configuration file '{path}' is missing or empty"
            ),
            ConfigError::MissingField(field) => {
                write!(f, "papyrus.yaml is missing required field '{field}'")
            }
            ConfigError::UnknownProvider(p) => write!(
                f,
                "unknown llm.provider '{p}'; known providers: {}",
                KNOWN_PROVIDERS.join(", ")
            ),
            ConfigError::WebSearchUnsupported(p) => write!(
                f,
                "llm.web_search is not supported by llm.provider '{p}' — remove the option \
                 or switch to a provider with built-in search (gemini or xai)"
            ),
            ConfigError::Native(m) => write!(f, "invalid mistral.rs configuration: {m}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Raw shape of `papyrus.yaml`. Options let validation report stable dotted
/// field names instead of relying on serde's structural error wording.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileConfig {
    #[serde(default)]
    server: FileServerConfig,
    #[serde(default)]
    llm: FileLlmConfig,
    #[serde(default)]
    editing: FileEditingConfig,
    /// Local-source behaviour that is not per-model (REQ-PAP-152).
    #[serde(default)]
    sources: FileSourcesConfig,
    /// Dictation (REQ-PAP-166). Optional on purpose: absent means on —
    /// the appliance arrives working — and the key exists only as the veto
    /// of DD-120.
    #[serde(default)]
    dictation: FileDictationConfig,
}

/// The `dictation:` block (DD-120): optional enablement and precision profile.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileDictationConfig {
    enabled: Option<bool>,
    model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileSourcesConfig {
    #[serde(default)]
    search: FileSearchConfig,
}

/// Every ceiling a local search runs under (REQ-PAP-152). All required: a
/// bound the deployment did not choose is not a bound anybody agreed to.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileSearchConfig {
    max_directories: Option<usize>,
    max_files: Option<usize>,
    max_bytes: Option<u64>,
    max_file_bytes: Option<u64>,
    max_matches: Option<usize>,
    max_elapsed_ms: Option<u64>,
    max_result_bytes: Option<usize>,
    max_line_bytes: Option<usize>,
    max_context_lines: Option<usize>,
    max_pattern_bytes: Option<usize>,
    max_pattern_program_bytes: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileEditingConfig {
    strict_html: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileToolLoopConfig {
    max_iterations: Option<usize>,
    max_identical_calls: Option<usize>,
    max_stale_reads: Option<usize>,
    max_no_progress_writes: Option<usize>,
    max_request_chars: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileServerConfig {
    port: Option<u16>,
    data_dir: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileLlmConfig {
    /// Human-readable name for the primary model; required during validation.
    label: Option<String>,
    /// Optional one-sentence description (REQ-PAP-101).
    blurb: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    discovery: Option<ModelDiscovery>,
    url: Option<String>,
    /// Name of the environment variable holding the API key (DD-014).
    api_key_env: Option<String>,
    /// Ground authoring in provider server-side web search (REQ-PAP-025).
    web_search: Option<bool>,
    /// Optional provider reasoning-effort level (DET-PAP-021 1c).
    thinking_level: Option<String>,
    /// Within-turn provider-held conversation state (DET-PAP-021 1e).
    chaining: Option<bool>,
    /// Optional declared capacity in tokens (DET-PAP-021 1d, REQ-PAP-123).
    context_window: Option<u64>,
    #[serde(default)]
    capabilities: FileCapabilities,
    #[serde(flatten)]
    native: FileNativeConfig,
    #[serde(default)]
    tool_loop: FileToolLoopConfig,
    /// Additional switchable models (REQ-PAP-040).
    #[serde(default)]
    alternatives: Vec<FileModelAlt>,
}

/// A `llm.alternatives[]` entry — a switchable model (REQ-PAP-040).
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileModelAlt {
    label: Option<String>,
    /// Optional one-sentence description (REQ-PAP-101).
    blurb: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    discovery: Option<ModelDiscovery>,
    url: Option<String>,
    api_key_env: Option<String>,
    web_search: Option<bool>,
    /// Optional provider reasoning-effort level (DET-PAP-021 1c).
    thinking_level: Option<String>,
    /// Within-turn provider-held conversation state (DET-PAP-021 1e).
    chaining: Option<bool>,
    /// Optional declared capacity in tokens (DET-PAP-021 1d, REQ-PAP-123).
    context_window: Option<u64>,
    #[serde(default)]
    capabilities: FileCapabilities,
    #[serde(flatten)]
    native: FileNativeConfig,
    #[serde(default)]
    tool_loop: FileToolLoopConfig,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileCapabilities {
    file_upload: Option<FileUploadCapabilityFile>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileUploadCapabilityFile {
    #[serde(default)]
    mime_types: Vec<String>,
}

fn resolve_file_upload(
    provider: &str,
    model: &str,
    capabilities: &FileCapabilities,
) -> Result<Option<FileUploadCapability>, ConfigError> {
    let Some(file_upload) = &capabilities.file_upload else {
        return Ok(None);
    };
    // DET-PAP-100: the in-process native provider is a file-input transport too
    // (REQ-PAP-127) — it just carries bytes into the resident model instead of
    // to a server.
    if !matches!(
        provider,
        "gemini"
            | "openai"
            | "anthropic"
            | "xai"
            | "moonshot"
            | "deepseek"
            | "mistralrs"
            | "prism"
            | "ollama-cloud"
    ) {
        return Err(ConfigError::Yaml(format!(
            "model '{model}' declares capabilities.file_upload but provider '{provider}' has no file-input adapter"
        )));
    }
    if file_upload.mime_types.is_empty() {
        return Err(ConfigError::Yaml(format!(
            "model '{model}' capabilities.file_upload.mime_types must not be empty"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for mime in &file_upload.mime_types {
        let valid = !mime.is_empty()
            && mime.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'/' | b'+' | b'-' | b'.')
            })
            && mime
                .split_once('/')
                .is_some_and(|(kind, subtype)| !kind.is_empty() && !subtype.is_empty())
            && !mime.contains('*')
            && !mime.contains(';');
        if !valid {
            return Err(ConfigError::Yaml(format!(
                "model '{model}' has invalid exact lowercase MIME type '{mime}' in capabilities.file_upload.mime_types"
            )));
        }
        if !seen.insert(mime) {
            return Err(ConfigError::Yaml(format!(
                "model '{model}' repeats MIME type '{mime}' in capabilities.file_upload.mime_types"
            )));
        }
        if provider == "ollama-cloud" && !crate::llm::ollama::supports_file_type(mime) {
            return Err(ConfigError::Yaml(format!(
                "Ollama Cloud cannot deliver declared MIME type '{mime}'"
            )));
        }
        // DET-PAP-100: a native entry may declare only what the adapter can
        // actually deliver. Failing here keeps an undeliverable declaration
        // from surfacing later as a model that inexplicably ignores a file.
        if provider == "prism"
            && !["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&mime.as_str())
        {
            return Err(ConfigError::Yaml(format!("Bonsai cannot deliver declared MIME type '{mime}'; supported: PNG, JPEG, WebP, GIF")));
        }
        if provider == "mistralrs" {
            if let Some(reason) = crate::llm::native_delivery_error(mime) {
                return Err(ConfigError::Yaml(format!(
                    "model '{model}' declares MIME type '{mime}' the in-process provider cannot deliver: {reason}"
                )));
            }
        }
    }
    let mut mime_types = file_upload.mime_types.clone();
    // REQ-PAP-127 / DET-PAP-100: the Mac bundle can turn a PDF into bounded
    // page images before either local vision adapter sees it. This is an
    // effective platform capability, not a claim that the checkpoint decodes
    // PDF, and it must never widen a hosted or image-incapable declaration.
    #[cfg(target_os = "macos")]
    if matches!(provider, "mistralrs" | "prism")
        && mime_types.iter().any(|mime| mime.starts_with("image/"))
        && !mime_types.iter().any(|mime| mime == "application/pdf")
    {
        mime_types.push("application/pdf".into());
    }
    Ok(Some(FileUploadCapability { mime_types }))
}

/// Provider-specific fields used only by `provider: mistralrs`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct FileNativeConfig {
    revision: Option<String>,
    uqff: Option<String>,
    quantization: Option<String>,
    device: Option<String>,
    max_tokens: Option<usize>,
}

impl Config {
    /// Resolve complete configuration from required `./papyrus.yaml`.
    pub fn load() -> Result<Config, ConfigError> {
        let file = Self::read_file(std::path::Path::new(CONFIG_PATH))?;
        // DD-014: the sole, deliberate env-var read in the system — the secret
        // is not configuration; its *name* is (llm.api_key_env). Resolved here
        // (I/O) so from_file stays pure.
        let key_env = file.llm.api_key_env.clone();
        let resolved_key = key_env.as_deref().and_then(read_secret);
        // Resolve the alternatives registry (REQ-PAP-040) — each with its own
        // provider-aware key env — before `file` is moved into from_file.
        let alternatives = resolve_alternatives(&file.llm.alternatives)?;
        let mut config = Self::from_file(file, resolved_key)?;
        config.alternatives = alternatives;
        Ok(config)
    }

    fn read_file(path: &std::path::Path) -> Result<FileConfig, ConfigError> {
        if !path.exists() {
            return Err(ConfigError::MissingFile(path.display().to_string()));
        }
        let raw = crate::library_fs::read_to_string(path).map_err(ConfigError::Io)?;
        if raw.trim().is_empty() {
            return Err(ConfigError::MissingFile(path.display().to_string()));
        }
        serde_yaml::from_str(&raw)
            .map_err(|e| ConfigError::Yaml(format!("{}: {e}", path.display())))
    }

    /// Pure validation/conversion; secret I/O is performed by `load`.
    fn from_file(file: FileConfig, resolved_key: Option<String>) -> Result<Config, ConfigError> {
        let port = file
            .server
            .port
            .ok_or_else(|| ConfigError::MissingField("server.port".into()))?;
        let data_dir = required(file.server.data_dir, "server.data_dir")?;
        let key_env = file.llm.api_key_env.as_deref();
        let llm = resolve_llm(
            file.llm.provider.clone(),
            resolve_model_selection(
                file.llm.provider.as_deref(),
                file.llm.model.clone(),
                file.llm.discovery,
                file.llm.context_window,
                file.llm.thinking_level.as_deref(),
            )?,
            file.llm.url,
            key_env,
            resolved_key,
            file.llm.web_search,
            file.llm.thinking_level.clone(),
            file.llm.chaining,
            file.llm.context_window,
            &file.llm.capabilities,
            &file.llm.native,
            &file.llm.tool_loop,
        )?;
        let llm_label = required(file.llm.label, "llm.label")?;
        let llm_blurb = optional_text(file.llm.blurb);
        let strict_html = file
            .editing
            .strict_html
            .ok_or_else(|| ConfigError::MissingField("editing.strict_html".into()))?;
        let search = resolve_search(&file.sources.search)?;
        // DD-120: absent means on. Only an explicit `dictation.enabled:
        // false` turns the ability off.
        let dictation_enabled = file.dictation.enabled.unwrap_or(true);
        let dictation_model = match file.dictation.model.as_deref().unwrap_or("accurate") {
            "accurate" => crate::llm::speech::SpeechProfile::Accurate,
            "efficient" => crate::llm::speech::SpeechProfile::Efficient,
            value => {
                return Err(ConfigError::Yaml(format!(
                    "dictation.model must be 'accurate' or 'efficient', got '{value}'"
                )))
            }
        };

        Ok(Config {
            server: ServerConfig {
                port,
                data_dir: PathBuf::from(data_dir),
            },
            llm,
            llm_label,
            llm_blurb,
            alternatives: Vec::new(), // filled by load() (needs env reads)
            editing: EditingConfig { strict_html },
            search,
            dictation_enabled,
            dictation_model,
        })
    }
}

/// REQ-PAP-152: resolve the search ceilings. Every field is required, zero is
/// refused for all of them — a ceiling of nothing would make the tool answer
/// nothing while claiming a limit was reached — and the result cap is held
/// below what `file_read` may return, so search can never be the larger of the
/// two ways to move file bytes into a model's context.
fn resolve_search(
    file: &FileSearchConfig,
) -> Result<crate::local_search::SearchLimits, ConfigError> {
    fn positive_usize(value: Option<usize>, field: &str) -> Result<usize, ConfigError> {
        match value {
            None => Err(ConfigError::MissingField(field.into())),
            Some(0) => Err(ConfigError::MissingField(format!(
                "{field} must be greater than zero"
            ))),
            Some(value) => Ok(value),
        }
    }
    fn positive_u64(value: Option<u64>, field: &str) -> Result<u64, ConfigError> {
        match value {
            None => Err(ConfigError::MissingField(field.into())),
            Some(0) => Err(ConfigError::MissingField(format!(
                "{field} must be greater than zero"
            ))),
            Some(value) => Ok(value),
        }
    }
    let max_result_bytes =
        positive_usize(file.max_result_bytes, "sources.search.max_result_bytes")?;
    if max_result_bytes >= crate::local_sources::MAX_READ_BYTES {
        return Err(ConfigError::MissingField(format!(
            "sources.search.max_result_bytes must be below the {} byte file_read cap",
            crate::local_sources::MAX_READ_BYTES
        )));
    }
    Ok(crate::local_search::SearchLimits {
        max_directories: positive_usize(file.max_directories, "sources.search.max_directories")?,
        max_files: positive_usize(file.max_files, "sources.search.max_files")?,
        max_bytes: positive_u64(file.max_bytes, "sources.search.max_bytes")?,
        max_file_bytes: positive_u64(file.max_file_bytes, "sources.search.max_file_bytes")?,
        max_matches: positive_usize(file.max_matches, "sources.search.max_matches")?,
        max_elapsed: std::time::Duration::from_millis(positive_u64(
            file.max_elapsed_ms,
            "sources.search.max_elapsed_ms",
        )?),
        max_result_bytes,
        max_line_bytes: positive_usize(file.max_line_bytes, "sources.search.max_line_bytes")?,
        max_context_lines: positive_usize(
            file.max_context_lines,
            "sources.search.max_context_lines",
        )?,
        max_pattern_bytes: positive_usize(
            file.max_pattern_bytes,
            "sources.search.max_pattern_bytes",
        )?,
        max_pattern_program_bytes: positive_usize(
            file.max_pattern_program_bytes,
            "sources.search.max_pattern_program_bytes",
        )?,
    })
}

#[cfg(test)]
#[path = "configuration/tests.rs"]
mod tests;
