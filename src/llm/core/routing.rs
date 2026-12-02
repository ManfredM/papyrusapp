//! Provider-neutral turn routing and provider-scoped route contracts.

use super::{LlmClient, TokenUsage, ToolMessage, ToolSpec};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutedModelCapability {
    pub mode: String,
    pub model: String,
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutedProviderCapabilities {
    pub automatic: bool,
    pub models: Vec<RoutedModelCapability>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ModelRoute {
    #[serde(default = "default_route_provider")]
    pub provider: String,
    pub policy: String,
    /// Provider-native requested mode (`automatic`, OpenAI Luna/Terra/Sol, or
    /// Anthropic Haiku/Sonnet/Opus, or Gemini Flash Lite/Flash/Pro/Argon);
    /// serialized directly into route history.
    #[serde(deserialize_with = "deserialize_route_mode")]
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub router_model: Option<String>,
    pub selected_model: String,
    pub reasoning_effort: String,
    pub insight_used: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

fn default_route_provider() -> String {
    "openai".into()
}

fn deserialize_route_mode<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    Ok(match value.as_str() {
        "fast" => "luna".into(),
        "thorough" => "sol".into(),
        _ => value,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnSelection {
    pub mode: String,
    pub reasoning_effort: Option<String>,
}
impl Default for TurnSelection {
    fn default() -> Self {
        Self {
            mode: "automatic".into(),
            reasoning_effort: None,
        }
    }
}

pub struct TurnRouteRequest {
    pub instruction: String,
    pub selection: TurnSelection,
    pub insight: Option<String>,
    /// REQ-PAP-192/193/196/354: local revision-bound orientation and exact
    /// passages built from the current authored document for task routing. Fixed providers do
    /// not resolve turns and therefore never receive this projection.
    pub document_context: Option<String>,
    /// REQ-PAP-247/354: bounded, untrusted attached-source inventory supplied to
    /// provider task routing. Papyrus does not infer relevance from this inventory.
    pub source_context: Option<String>,
    /// REQ-PAP-192/193: locally stored, visible dialog supplied only to the
    /// OpenAI virtual resolver. Default fixed providers ignore this request
    /// wholesale and therefore retain their existing prompt/chain behavior.
    pub visible_history: Vec<ToolMessage>,
    /// Adapter-owned context lookup; native persistence never crosses routing.
    pub scope: Option<super::ConversationKey>,
    /// REQ-PAP-247: OpenAI Automatic validates its structured task contract
    /// against the exact catalogue offered to this turn. Fixed providers do
    /// not resolve turns and never inspect this field.
    pub available_tools: Vec<ToolSpec>,
}

pub struct ResolvedTurn {
    pub client: Arc<dyn LlmClient>,
    pub route: ModelRoute,
    pub router_usage: Option<TokenUsage>,
    pub compaction_called: bool,
    pub compaction_usage: Option<TokenUsage>,
}
