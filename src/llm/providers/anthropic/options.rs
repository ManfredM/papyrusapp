use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnthropicMode {
    #[default]
    Automatic,
    Haiku,
    Sonnet,
    Opus,
    Fable,
}

impl AnthropicMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Haiku => "haiku",
            Self::Sonnet => "sonnet",
            Self::Opus => "opus",
            Self::Fable => "fable",
        }
    }
}

/// REQ-PAP-404 / DET-PAP-408 (issue #1615): the shared thinking level.
pub type AnthropicReasoningEffort = crate::llm::thinking::ThinkingLevel;

impl AnthropicMode {
    pub fn selection(self, effort: Option<AnthropicReasoningEffort>) -> crate::llm::TurnSelection {
        crate::llm::TurnSelection {
            mode: self.as_str().into(),
            reasoning_effort: effort.map(|value| value.as_str().into()),
        }
    }
}
pub(super) fn decode(
    selection: &crate::llm::TurnSelection,
) -> Result<(AnthropicMode, Option<AnthropicReasoningEffort>), crate::llm::LlmError> {
    let error = |e| crate::llm::LlmError::Protocol(format!("invalid provider selection: {e}"));
    let mode = serde_json::from_value(serde_json::json!(selection.mode)).map_err(error)?;
    // DET-PAP-408: only a level of the Anthropic vocabulary (never `none`).
    let anthropic = crate::llm::thinking::vocabulary("anthropic").expect("Anthropic vocabulary");
    let effort = selection
        .reasoning_effort
        .as_ref()
        .map(|value| {
            anthropic.accepts(value).ok_or_else(|| {
                crate::llm::LlmError::Protocol(format!(
                    "invalid provider selection: unknown Anthropic effort `{value}`"
                ))
            })
        })
        .transpose()?;
    Ok((mode, effort))
}
