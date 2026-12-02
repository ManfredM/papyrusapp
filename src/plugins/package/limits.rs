//! Package-wide resource limits from REQ-PAP-227.

pub const MAX_PLUGIN_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_PACKAGE_ENTRIES: usize = 10_000;
pub const MAX_SKILLS: usize = 256;
pub const MAX_MCP_SERVERS: usize = 128;
pub const MAX_PLUGIN_MANIFEST_BYTES: u64 = 256 * 1024;
pub const MAX_MCP_CONFIG_BYTES: u64 = 1024 * 1024;
pub const MAX_SKILL_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const MAX_SKILL_RESOURCE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_MCP_TOOLS: usize = 512;
pub const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;
pub const MAX_DIAGNOSTICS_PER_COMPONENT: usize = 100;
