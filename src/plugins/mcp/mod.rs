//! Agent Plugins 1.0.0 MCP configuration and runtime inputs (DET-PAP-195).

mod config;
mod confinement;
mod connection;
pub(crate) use config::reserved_environment_name;
pub(crate) use confinement::register_library;
#[cfg(test)]
pub(crate) use connection::redact_tool_result;
mod expansion;
pub mod oauth;
pub mod remote;
mod runtime;
mod supervisor;

#[cfg(test)]
mod tests;

pub use config::{
    parse_mcp_config, ExecutableToken, LaunchTemplate, McpConfiguration, McpDiagnostic,
    McpEntryOutcome, RemoteMetadata, RemoteTransport, ValidatedMcpEntry,
};
pub use connection::RmcpConnector;
pub use expansion::expand_once;
pub use runtime::{
    ConnectionPhase, DiscoveredTool, McpConnector, McpSession, RuntimeConnection, RuntimeFailure,
    RuntimeLaunch, RuntimeStage, StateReporter,
};
pub use supervisor::{
    McpSupervisor, McpToolRoute, ProbeResult, RuntimeDiagnostic, ServerFact, ServerRouteKey,
    ServerState, ToolTelemetry,
};
