use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use rmcp::model::CallToolResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugins::credentials::LaunchEnvironment;

use super::LaunchTemplate;

pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// REQ-PAP-222 / DET-PAP-195 (issue #1318): a stdio server's start (spawn and
/// MCP initialize) may take as long as it keeps making progress, but no longer
/// than this; without progress for `STARTUP_TIMEOUT` it has stalled.
pub const STARTUP_LIMIT: Duration = Duration::from_secs(600);
/// Issue #1318: attempts a stdio server gets when its start or tool discovery
/// stalls; a package manager keeps completed downloads, so each makes progress.
pub const STDIO_START_ATTEMPTS: u32 = 3;
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionPhase {
    Starting,
    Handshaking,
    Discovering,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStage {
    Spawn,
    Handshake,
    Discovery,
    Call,
    Shutdown,
    Crash,
    Transport,
    Authorization,
    Protocol,
    Indeterminate,
    RateLimited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeFailure {
    pub stage: RuntimeStage,
    pub message: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    #[serde(default)]
    pub retry_after: Option<u64>,
}

impl RuntimeFailure {
    pub fn new(stage: RuntimeStage, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
            exit_code: None,
            signal: None,
            retry_after: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveredTool {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Option<Value>,
    pub icons: Option<Value>,
    pub meta: Option<Value>,
}

pub struct RuntimeLaunch {
    pub installation_id: String,
    pub server_id: String,
    pub content_id: String,
    pub generation: u64,
    pub connection: RuntimeConnection,
}

pub enum RuntimeConnection {
    Stdio {
        template: LaunchTemplate,
        environment: LaunchEnvironment,
    },
    Remote(super::remote::RemoteLaunch),
}

impl std::fmt::Debug for RuntimeLaunch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeLaunch")
            .field("installation_id", &self.installation_id)
            .field("server_id", &self.server_id)
            .field("content_id", &self.content_id)
            .field("generation", &self.generation)
            .finish()
    }
}

pub type StateReporter = Arc<dyn Fn(ConnectionPhase) + Send + Sync>;

#[async_trait]
pub trait McpSession: Send + Sync {
    fn tools(&self) -> &[DiscoveredTool];

    fn needs_rediscovery(&self) -> bool {
        false
    }

    fn recovery(&self) -> Option<super::remote::RemoteLaunch> {
        None
    }

    async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<CallToolResult, RuntimeFailure>;

    async fn close(&self, timeout: Duration) -> Result<(), RuntimeFailure>;
}

#[async_trait]
pub trait McpConnector: Send + Sync {
    async fn connect(
        &self,
        launch: RuntimeLaunch,
        reporter: StateReporter,
    ) -> Result<Arc<dyn McpSession>, RuntimeFailure>;
}
