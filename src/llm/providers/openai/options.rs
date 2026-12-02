use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenAiMode {
    #[default]
    Automatic,
    #[serde(alias = "fast")]
    Luna,
    Terra,
    #[serde(alias = "thorough")]
    Sol,
    Astra,
}

impl OpenAiMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Luna => "luna",
            Self::Terra => "terra",
            Self::Sol => "sol",
            Self::Astra => "astra",
        }
    }
}

/// REQ-PAP-404 / DET-PAP-408 (issue #1615): the shared thinking level.
pub type OpenAiReasoningEffort = crate::llm::thinking::ThinkingLevel;

impl OpenAiMode {
    pub fn selection(self, effort: Option<OpenAiReasoningEffort>) -> crate::llm::TurnSelection {
        crate::llm::TurnSelection {
            mode: self.as_str().into(),
            reasoning_effort: effort.map(|value| value.as_str().into()),
        }
    }
}
pub(super) fn decode(
    selection: &crate::llm::TurnSelection,
) -> Result<(OpenAiMode, Option<OpenAiReasoningEffort>), crate::llm::LlmError> {
    let error = |e| crate::llm::LlmError::Protocol(format!("invalid provider selection: {e}"));
    let mode = serde_json::from_value(serde_json::json!(selection.mode)).map_err(error)?;
    let effort = selection
        .reasoning_effort
        .as_ref()
        .map(|value| serde_json::from_value(serde_json::json!(value)))
        .transpose()
        .map_err(error)?;
    Ok((mode, effort))
}
