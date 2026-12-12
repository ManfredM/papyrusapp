//! Closed, non-secret Agent Plugin lifecycle projections (DET-PAP-197).

use serde::{Deserialize, Serialize};

use crate::plugins::{
    credentials::CredentialSource,
    mcp::{DiscoveredTool, RuntimeDiagnostic, ServerState},
    package::{ManifestDiagnostic, PluginAuthor},
    skills::{SkillDiagnostic, SkillResourceDescriptor},
    storage::{QuarantinedInstallation, RetainedState, ValidationSummary},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginActionsDto {
    pub can_enable: bool,
    pub can_replace: bool,
    pub can_remove: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSummaryDto {
    pub installation_id: String,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub enabled: bool,
    pub status: String,
    pub skill_count: usize,
    pub server_count: usize,
    pub credential_count: usize,
    pub configured_credential_count: usize,
    pub warning_count: u32,
    pub source_display_name: String,
    pub installed_at: String,
    pub reviewed_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginCollectionDto {
    pub revision: u64,
    pub items: Vec<PluginSummaryDto>,
    pub retained: Vec<RetainedState>,
    pub quarantined: Vec<QuarantinedInstallation>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentActionsDto {
    pub can_enable: bool,
    pub can_open: bool,
    pub can_test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDto {
    pub installation_id: String,
    pub content_id: String,
    pub directory_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub preview: String,
    pub valid: bool,
    pub preferred_enabled: bool,
    pub effective_enabled: bool,
    pub resources: Vec<SkillResourceDescriptor>,
    pub diagnostics: Vec<SkillDiagnostic>,
    pub actions: ComponentActionsDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialActionsDto {
    pub can_add: bool,
    pub can_replace: bool,
    pub can_remove: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialDto {
    pub installation_id: String,
    pub server_id: String,
    pub credential_id: String,
    pub label: String,
    pub description: Option<String>,
    pub delivery_name: String,
    pub required: bool,
    pub configured: bool,
    pub source: CredentialSource,
    pub actions: CredentialActionsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDto {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: serde_json::Value,
    pub output_schema: Option<serde_json::Value>,
    pub annotations: Option<serde_json::Value>,
    pub icons: Option<serde_json::Value>,
    pub meta: Option<serde_json::Value>,
}

impl From<DiscoveredTool> for ToolDto {
    fn from(tool: DiscoveredTool) -> Self {
        Self {
            name: tool.name,
            title: tool.title,
            description: tool.description,
            input_schema: tool.input_schema,
            output_schema: tool.output_schema,
            annotations: tool.annotations,
            icons: tool.icons,
            meta: tool.meta,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerDto {
    pub installation_id: String,
    pub content_id: String,
    pub server_id: String,
    pub transport: String,
    pub endpoint: Option<String>,
    pub can_sign_in: bool,
    pub signed_in: bool,
    pub supported: bool,
    /// REQ-PAP-413: a local server on a platform that defers local plugin
    /// servers (issue #1165); remote servers are never marked.
    #[serde(default)]
    pub unavailable_on_platform: bool,
    pub valid: bool,
    pub preferred_enabled: bool,
    pub effective_enabled: bool,
    /// REQ-PAP-378 / DET-PAP-377 (issue #2000): fail-safe default `false`
    /// keeps Privacy Shield active for this server unless explicitly excluded.
    #[serde(default)]
    pub exclude_from_privacy_shield: bool,
    /// REQ-PAP-043 / DET-PAP-199 (issue #2291): default `false` makes tools
    /// available on every turn; `true` requires explicitly invoking a Skill
    /// from this server's plugin via `/<skill>`.
    #[serde(default)]
    pub skill_gated: bool,
    pub state: ServerState,
    pub last_attempt_at: Option<String>,
    pub diagnostic: Option<RuntimeDiagnostic>,
    pub tool_count: usize,
    pub tools: Vec<ToolDto>,
    pub calls: u64,
    pub successes: u64,
    pub failures: u64,
    pub visible_environment_names: Vec<String>,
    pub credentials: Vec<CredentialDto>,
    pub configuration_diagnostics: Vec<LifecycleDiagnosticDto>,
    pub actions: ComponentActionsDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleDiagnosticDto {
    pub code: String,
    pub path: String,
    pub severity: String,
    pub message: String,
}

impl From<ManifestDiagnostic> for LifecycleDiagnosticDto {
    fn from(diagnostic: ManifestDiagnostic) -> Self {
        Self {
            code: diagnostic.code,
            path: diagnostic.path,
            severity: format!("{:?}", diagnostic.severity).to_ascii_lowercase(),
            message: diagnostic.message,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginDetailDto {
    pub summary: PluginSummaryDto,
    pub active_content_id: String,
    pub skills: Vec<SkillDto>,
    pub servers: Vec<ServerDto>,
    pub credentials: Vec<CredentialDto>,
    pub validation: ValidationSummary,
    pub actions: PluginActionsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerAuthorizationDto {
    pub detail: PluginDetailDto,
    pub notice: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewComponentDto {
    #[serde(default)]
    pub transport: Option<String>,
    pub component_id: String,
    pub kind: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub state: String,
    pub diagnostic: Option<LifecycleDiagnosticDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginReviewDto {
    pub review_id: String,
    pub provisional_installation_id: String,
    pub replacement_installation_id: Option<String>,
    pub source_display_name: String,
    pub resolved_location: String,
    pub content_id: String,
    pub entry_count: usize,
    pub total_bytes: u64,
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub skills: Vec<ReviewComponentDto>,
    pub servers: Vec<ReviewComponentDto>,
    pub credentials: Vec<CredentialDto>,
    pub diagnostics: Vec<LifecycleDiagnosticDto>,
    pub validation: ValidationSummary,
    pub installable: bool,
    pub can_cancel: bool,
    pub can_install: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationDto {
    pub operation_id: String,
    pub revision: u64,
    pub installation_id: Option<String>,
    pub review_id: Option<String>,
    pub component_id: Option<String>,
    pub state: String,
    pub notice: String,
}
