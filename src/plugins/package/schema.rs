//! Immutable upstream Agent Plugins 1.0.0 schemas (DET-PAP-192).
//!
//! The validator selects these embedded bytes by exact canonical identifier.
//! It never downloads a schema while inspecting a package.

use sha2::{Digest, Sha256};

pub const PLUGIN_SCHEMA_ID: &str = "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";
pub const MCP_SCHEMA_ID: &str = "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json";

pub const PLUGIN_SCHEMA_BYTES: &[u8] =
    include_bytes!("../schemas/agent-plugins/1.0.0/plugin.schema.json");
pub const MCP_SCHEMA_BYTES: &[u8] =
    include_bytes!("../schemas/agent-plugins/1.0.0/mcp.schema.json");

pub const PLUGIN_SCHEMA_SHA256: &str =
    "0a4aad95ce337878ad38802ebf0daa3fde76abe3f65400c86bcbb1ec0b3ab883";
pub const MCP_SCHEMA_SHA256: &str =
    "6539175bfcdf43085855183e86da40ea94b166547a72b47ae9a0a390516d3acb";

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // CONFORMANCE: REQ-PAP-041 / UT-PAP-239
    // COUNTEREXAMPLE: Papyrus embeds changed schema bytes, selects a non-canonical
    // schema identifier, or requires a network fetch before parsing a package.
    #[test]
    fn ut_pap_239_official_schema_bytes_are_immutable_and_local() {
        assert_eq!(sha256_hex(PLUGIN_SCHEMA_BYTES), PLUGIN_SCHEMA_SHA256);
        assert_eq!(sha256_hex(MCP_SCHEMA_BYTES), MCP_SCHEMA_SHA256);

        let plugin: serde_json::Value =
            serde_json::from_slice(PLUGIN_SCHEMA_BYTES).expect("embedded plugin schema is JSON");
        let mcp: serde_json::Value =
            serde_json::from_slice(MCP_SCHEMA_BYTES).expect("embedded MCP schema is JSON");
        assert_eq!(plugin["$id"], PLUGIN_SCHEMA_ID);
        assert_eq!(mcp["$id"], MCP_SCHEMA_ID);
        assert_eq!(
            plugin["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(
            mcp["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );

        // The only schema inputs exposed by this module are compile-time bytes
        // and identifiers. There is deliberately no URL/client parameter.
        assert!(PLUGIN_SCHEMA_BYTES.starts_with(b"{\n"));
        assert!(MCP_SCHEMA_BYTES.starts_with(b"{\n"));
    }
}
