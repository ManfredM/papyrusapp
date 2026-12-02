use serde::{Deserialize, Serialize};
pub const DEFAULT_SAMPLE_HTML: &str = include_str!("../../static/design-workspace-sample.html");
pub const SCHEMA_VERSION: u32 = 1;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    pub model_id: String,
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_effort: Option<String>,
}

impl ModelSelection {
    pub fn from_choice(choice: &crate::model_selection::ModelChoice) -> Self {
        Self {
            model_id: choice.model.to_string(),
            thinking: choice.thinking.clone(),
            route_mode: choice.route.clone(),
            thinking_effort: choice.thinking.clone(),
        }
    }

    pub fn to_choice(&self) -> Result<Option<crate::model_selection::ModelChoice>, String> {
        if self.model_id.trim().is_empty() || self.model_id == "auto" {
            return Ok(None);
        }
        crate::model_selection::ModelChoice::from_style_workspace(
            Some(&self.model_id),
            self.route_mode.as_deref(),
            self.thinking.as_deref(),
            self.thinking_effort.as_deref(),
        )
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDrafts {
    pub revision: u64,
    pub ordinary: String,
    pub comments: Vec<serde_json::Value>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope<T> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub workspace_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub code: String,
    pub target: Option<serde_json::Value>,
    pub path: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub target: Option<serde_json::Value>,
    pub path: Option<String>,
    pub retryable: bool,
}

impl<T> Envelope<T> {
    pub fn ok(request_id: Option<String>, revision: u64, data: T) -> Self {
        Self {
            ok: true,
            request_id,
            workspace_revision: Some(revision),
            data: Some(data),
            changes: Vec::new(),
            diagnostics: Vec::new(),
            error: None,
        }
    }

    pub fn fail(
        request_id: Option<String>,
        revision: Option<u64>,
        code: &str,
        message: &str,
        retryable: bool,
    ) -> Envelope<T> {
        Envelope {
            ok: false,
            request_id,
            workspace_revision: revision,
            data: None,
            changes: Vec::new(),
            diagnostics: Vec::new(),
            error: Some(ErrorBody {
                code: code.into(),
                message: message.into(),
                target: None,
                path: None,
                retryable,
            }),
        }
    }
}
