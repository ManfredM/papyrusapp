//! Immutable Agent Plugin capabilities captured by one authoring turn.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    llm::ToolSpec,
    plugins::{
        mcp::{McpSupervisor, McpToolRoute, RmcpConnector},
        skills::{ActivatedSkill, SkillCatalog, SkillReadError, SkillRoute},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDiscoveryRoute {
    pub route: SkillRoute,
    pub owner: String,
    pub name: String,
    pub description: String,
    pub resources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginIntegrationMetadata {
    pub plugin_name: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpIntegrationSummary {
    pub installation_id: String,
    pub plugin_name: String,
    pub plugin_description: Option<String>,
    pub plugin_author: Option<String>,
    pub plugin_keywords: Vec<String>,
    pub server_id: String,
    pub tool_names: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct McpToolSpecRoute {
    pub route: McpToolRoute,
    pub spec: ToolSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivatedPluginSkill {
    pub installation_id: String,
    pub owner: String,
    pub skill: ActivatedSkill,
    pub resources: Vec<String>,
}

#[derive(Clone)]
pub struct PluginAuthoringSnapshot {
    pub generation: u64,
    pub skills: Vec<SkillDiscoveryRoute>,
    pub tools: Vec<McpToolSpecRoute>,
    catalogs: Vec<Arc<SkillCatalog>>,
    supervisor: Arc<McpSupervisor>,
    indeterminate_calls: Arc<Mutex<BTreeSet<String>>>,
    shield_excluded_servers: BTreeSet<(String, String)>,
    skill_gated_servers: BTreeSet<(String, String)>,
    invoked_skill_installations: BTreeSet<String>,
    plugin_metadata: BTreeMap<String, PluginIntegrationMetadata>,
}

impl Default for PluginAuthoringSnapshot {
    fn default() -> Self {
        Self::empty()
    }
}

impl PluginAuthoringSnapshot {
    pub fn empty() -> Self {
        Self {
            generation: 0,
            skills: Vec::new(),
            tools: Vec::new(),
            catalogs: Vec::new(),
            supervisor: Arc::new(McpSupervisor::new(Arc::new(RmcpConnector))),
            indeterminate_calls: Arc::new(Mutex::new(BTreeSet::new())),
            shield_excluded_servers: BTreeSet::new(),
            skill_gated_servers: BTreeSet::new(),
            invoked_skill_installations: BTreeSet::new(),
            plugin_metadata: BTreeMap::new(),
        }
    }

    pub(crate) fn assemble(
        generation: u64,
        catalogs: Vec<SkillCatalog>,
        supervisor: Arc<McpSupervisor>,
    ) -> Self {
        let catalogs = catalogs.into_iter().map(Arc::new).collect::<Vec<_>>();
        let mut skills = catalogs
            .iter()
            .flat_map(|catalog| catalog.visible())
            .filter_map(|descriptor| {
                Some(SkillDiscoveryRoute {
                    route: descriptor.route.clone(),
                    owner: descriptor.plugin_name.clone(),
                    name: descriptor.name.clone()?,
                    description: descriptor.description.clone()?,
                    resources: descriptor
                        .resources
                        .iter()
                        .map(|resource| resource.relative_path.clone())
                        .collect(),
                })
            })
            .collect::<Vec<_>>();
        skills.sort_by(|left, right| {
            (&left.name, &left.owner, &left.route).cmp(&(&right.name, &right.owner, &right.route))
        });
        let mut tools = supervisor
            .routes()
            .into_iter()
            .map(|route| McpToolSpecRoute {
                spec: build_mcp_tool_spec(&route, None),
                route,
            })
            .collect::<Vec<_>>();
        tools.sort_by(|left, right| left.spec.name.cmp(&right.spec.name));
        Self {
            generation,
            skills,
            tools,
            catalogs,
            supervisor,
            indeterminate_calls: Arc::new(Mutex::new(BTreeSet::new())),
            shield_excluded_servers: BTreeSet::new(),
            skill_gated_servers: BTreeSet::new(),
            invoked_skill_installations: BTreeSet::new(),
            plugin_metadata: BTreeMap::new(),
        }
    }

    pub(crate) fn with_plugin_metadata(
        mut self,
        metadata: BTreeMap<String, PluginIntegrationMetadata>,
    ) -> Self {
        self.plugin_metadata = metadata;
        for tool in &mut self.tools {
            let meta = self.plugin_metadata.get(&tool.route.key.installation_id);
            tool.spec = build_mcp_tool_spec(&tool.route, meta);
        }
        self
    }

    pub(crate) fn with_shield_excluded_servers(
        mut self,
        excluded: BTreeSet<(String, String)>,
    ) -> Self {
        self.shield_excluded_servers = excluded;
        self
    }

    pub(crate) fn with_skill_gated_servers(mut self, gated: BTreeSet<(String, String)>) -> Self {
        self.skill_gated_servers = gated;
        self
    }

    /// REQ-PAP-043 / DET-PAP-199 (issue #2291): scope this authoring snapshot
    /// to the plugin installations whose `/<skill>` was explicitly invoked on
    /// the current turn so skill-gated MCP servers unlock only for those turns.
    pub fn for_invoked_skill_installations(&self, installations: &BTreeSet<String>) -> Self {
        let mut scoped = self.clone();
        scoped.invoked_skill_installations = installations.clone();
        scoped
    }

    fn is_server_accessible(&self, key: &crate::plugins::mcp::ServerRouteKey) -> bool {
        !self
            .skill_gated_servers
            .contains(&(key.installation_id.clone(), key.server_id.clone()))
            || self
                .invoked_skill_installations
                .contains(&key.installation_id)
    }

    pub fn is_mcp_server_skill_gated(&self, installation_id: &str, server_id: &str) -> bool {
        self.skill_gated_servers
            .contains(&(installation_id.to_string(), server_id.to_string()))
    }

    pub fn locked_skill_gated_servers_for_installation(
        &self,
        installation_id: &str,
    ) -> Vec<String> {
        if self.invoked_skill_installations.contains(installation_id) {
            return Vec::new();
        }
        self.skill_gated_servers
            .iter()
            .filter(|(inst, _)| inst == installation_id)
            .map(|(_, server_id)| server_id.clone())
            .collect()
    }

    pub fn is_mcp_tool_excluded_from_privacy_shield(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| {
            tool.spec.name == name
                && self.shield_excluded_servers.contains(&(
                    tool.route.key.installation_id.clone(),
                    tool.route.key.server_id.clone(),
                ))
        })
    }

    pub fn shield_excluded_mcp_tools(&self) -> BTreeSet<String> {
        self.tools
            .iter()
            .filter(|tool| {
                self.is_server_accessible(&tool.route.key)
                    && self.shield_excluded_servers.contains(&(
                        tool.route.key.installation_id.clone(),
                        tool.route.key.server_id.clone(),
                    ))
            })
            .map(|tool| tool.spec.name.clone())
            .collect()
    }

    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        self.tools
            .iter()
            .filter(|tool| {
                self.is_server_accessible(&tool.route.key)
                    && self.supervisor.is_available(&tool.route)
            })
            .map(|tool| tool.spec.clone())
            .collect()
    }

    pub fn reader_tool_specs(&self) -> Vec<ToolSpec> {
        self.tools
            .iter()
            .filter(|tool| {
                self.is_server_accessible(&tool.route.key)
                    && mcp_read_only(&tool.route)
                    && self.supervisor.is_available(&tool.route)
            })
            .map(|tool| tool.spec.clone())
            .collect()
    }

    /// REQ-PAP-043 / DET-PAP-199 (issue #2312): deterministic summary of
    /// connected, turn-accessible MCP servers for opening prompt disclosure.
    pub fn integration_summaries(&self) -> Vec<McpIntegrationSummary> {
        self.collect_integration_summaries(false)
    }

    /// Read-only subset of `integration_summaries()` for helper and adapted turns.
    pub fn reader_integration_summaries(&self) -> Vec<McpIntegrationSummary> {
        self.collect_integration_summaries(true)
    }

    fn collect_integration_summaries(&self, read_only_only: bool) -> Vec<McpIntegrationSummary> {
        let mut grouped: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for tool in &self.tools {
            if !self.supervisor.is_available(&tool.route)
                || !self.is_server_accessible(&tool.route.key)
                || (read_only_only && !mcp_read_only(&tool.route))
            {
                continue;
            }
            let tool_name = sanitize_metadata_text(&tool.route.tool_name, 128);
            if tool_name.is_empty() {
                continue;
            }
            grouped
                .entry((
                    tool.route.key.installation_id.clone(),
                    tool.route.key.server_id.clone(),
                ))
                .or_default()
                .insert(tool_name);
        }
        let mut summaries: Vec<McpIntegrationSummary> = grouped
            .into_iter()
            .map(|((installation_id, server_id), tools)| {
                let meta = self.plugin_metadata.get(&installation_id);
                let plugin_name = meta
                    .map(|m| sanitize_metadata_text(&m.plugin_name, 64))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| sanitize_metadata_text(&installation_id, 64));
                let plugin_description = meta
                    .and_then(|m| m.description.as_deref())
                    .map(|d| sanitize_metadata_text(d, 200))
                    .filter(|d| !d.is_empty());
                let plugin_author = meta
                    .and_then(|m| m.author.as_deref())
                    .map(|a| sanitize_metadata_text(a, 80))
                    .filter(|a| !a.is_empty());
                let plugin_keywords = meta
                    .map(|m| {
                        m.keywords
                            .iter()
                            .map(|k| sanitize_metadata_text(k, 40))
                            .filter(|k| !k.is_empty())
                            .take(8)
                            .collect()
                    })
                    .unwrap_or_default();
                McpIntegrationSummary {
                    installation_id,
                    plugin_name,
                    plugin_description,
                    plugin_author,
                    plugin_keywords,
                    server_id: sanitize_metadata_text(&server_id, 128),
                    tool_names: tools.into_iter().collect(),
                }
            })
            .collect();
        summaries.sort_by(|left, right| {
            (&left.plugin_name, &left.server_id, &left.installation_id).cmp(&(
                &right.plugin_name,
                &right.server_id,
                &right.installation_id,
            ))
        });
        summaries
    }

    pub fn has_live_document_side_effect(&self, name: &str) -> bool {
        self.tools
            .iter()
            .any(|tool| tool.spec.name == name && !mcp_read_only(&tool.route))
    }

    pub fn activate_skill(&self, name: &str) -> Result<ActivatedPluginSkill, String> {
        let route = self.resolve_skill(name)?;
        let catalog = self.catalog_for(&route.route)?;
        let skill = catalog
            .activate(&route.route, &route.route.content_id)
            .map_err(skill_read_error)?;
        Ok(ActivatedPluginSkill {
            installation_id: route.route.installation_id.clone(),
            owner: route.owner.clone(),
            skill,
            resources: route.resources.clone(),
        })
    }

    pub fn read_skill_resource(&self, name: &str, path: &str) -> Result<String, String> {
        let route = self.resolve_skill(name)?;
        let catalog = self.catalog_for(&route.route)?;
        let bytes = catalog
            .read_resource(&route.route, path)
            .map_err(skill_read_error)?;
        String::from_utf8(bytes).map_err(|_| "Skill resource is not UTF-8 text".to_string())
    }

    pub fn is_mcp_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.spec.name == name)
    }

    pub async fn call_mcp(&self, name: &str, arguments: &Value) -> Result<String, String> {
        let arguments = decode_mcp_arguments(arguments)?;
        let identity = serde_json::to_string(&(name, &arguments))
            .map_err(|_| "Invalid tool arguments".to_string())?;
        if self.indeterminate_calls.lock().unwrap().contains(&identity) {
            return Err("This action has an indeterminate outcome and was not repeated. Ask the user to inspect the service before deciding on a new action.".into());
        }
        let route = self
            .tools
            .iter()
            .find(|tool| tool.spec.name == name)
            .ok_or_else(|| format!("Agent Plugin MCP tool '{name}' is unavailable"))?;
        if !self.is_server_accessible(&route.route.key) {
            return Err(format!(
                "Agent Plugin MCP tool '{name}' requires explicitly invoking a Skill from its plugin"
            ));
        }
        self.supervisor
            .call(&route.route, &arguments)
            .await
            .map(|result| render_result(&result))
            .map_err(|error| {
                if error.stage == crate::plugins::mcp::RuntimeStage::Indeterminate {
                    self.indeterminate_calls.lock().unwrap().insert(identity);
                }
                format!(
                    "{}: {}",
                    format!("{:?}", error.stage).to_ascii_lowercase(),
                    error.message
                )
            })
    }

    fn resolve_skill(&self, name: &str) -> Result<&SkillDiscoveryRoute, String> {
        let matches = self
            .skills
            .iter()
            .filter(|skill| skill.name == name)
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [] => Err(format!(
                "unknown skill '{name}'; installed: {}",
                if self.skills.is_empty() {
                    "(none)".to_string()
                } else {
                    self.skills
                        .iter()
                        .map(|skill| format!("{} ({})", skill.name, skill.owner))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            )),
            [route] => Ok(route),
            routes => Err(format!(
                "skill '{name}' is ambiguous; owners: {}",
                routes
                    .iter()
                    .map(|route| route.owner.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    fn catalog_for(&self, route: &SkillRoute) -> Result<&SkillCatalog, String> {
        self.catalogs
            .iter()
            .find(|catalog| {
                catalog
                    .descriptors()
                    .iter()
                    .any(|descriptor| &descriptor.route == route)
            })
            .map(AsRef::as_ref)
            .ok_or_else(|| "Skill route is stale or unavailable".to_string())
    }
}

fn mcp_read_only(route: &McpToolRoute) -> bool {
    route
        .annotations
        .as_ref()
        .and_then(|value| value.get("readOnlyHint"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn skill_read_error(error: SkillReadError) -> String {
    format!("Skill is unavailable: {error:?}")
}

fn render_result(result: &rmcp::model::CallToolResult) -> String {
    let mut output = result
        .content
        .iter()
        .filter_map(|content| content.as_text().map(|text| text.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    if output.is_empty() {
        output = result
            .structured_content
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
            .unwrap_or_else(|| "(the MCP tool returned no textual content)".to_string());
    }
    if result.is_error.unwrap_or(false) {
        format!("error: {output}")
    } else {
        output
    }
}

fn sanitize_metadata_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let replaced: String = raw
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let mut cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    const SCHEMA_SENTINEL: &str = "original mcp input schema:";
    loop {
        let lower = cleaned.to_ascii_lowercase();
        let Some(pos) = lower.find(SCHEMA_SENTINEL) else {
            break;
        };
        let end = pos + SCHEMA_SENTINEL.len();
        cleaned.replace_range(pos..end, "original mcp input schema");
    }
    if cleaned.chars().count() <= max_chars {
        cleaned
    } else {
        let mut out: String = cleaned
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect::<String>()
            .trim_end()
            .to_string();
        out.push('…');
        out
    }
}

fn build_mcp_tool_spec(
    route: &McpToolRoute,
    plugin_meta: Option<&PluginIntegrationMetadata>,
) -> ToolSpec {
    let base_description = route.description.clone().unwrap_or_else(|| {
        format!(
            "Agent Plugin MCP tool from {}/{}",
            route.key.installation_id, route.key.server_id
        )
    });
    let mut description = format!(
        "{base_description}\nMCP server: {} · Tool: {}",
        sanitize_metadata_text(&route.key.server_id, 128),
        sanitize_metadata_text(&route.tool_name, 128),
    );
    if let Some(meta) = plugin_meta {
        let plugin_name = sanitize_metadata_text(&meta.plugin_name, 64);
        if !plugin_name.is_empty() {
            description.push_str(&format!("\nPlugin: {plugin_name}"));
            if let Some(author) = meta
                .author
                .as_deref()
                .map(|a| sanitize_metadata_text(a, 80))
                .filter(|a| !a.is_empty())
            {
                description.push_str(&format!(" · Author: {author}"));
            }
            let keywords: Vec<String> = meta
                .keywords
                .iter()
                .map(|k| sanitize_metadata_text(k, 40))
                .filter(|k| !k.is_empty())
                .take(8)
                .collect();
            if !keywords.is_empty() {
                description.push_str(&format!(" · Keywords: {}", keywords.join(", ")));
            }
        }
    }
    mcp_tool_spec(&route.external_name, &description, &route.input_schema)
}

/// REQ-PAP-043 / DET-PAP-199: keep arbitrary MCP JSON Schema out of
/// provider-specific schema subsets without discarding any server semantics.
pub(crate) fn mcp_tool_spec(name: &str, description: &str, input_schema: &Value) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: format!(
            "{description}\n\nCall this MCP tool with arguments_json: a string containing exactly one JSON object of the original tool arguments. Use {{}} for no arguments. Follow the complete original input schema below; do not wrap the original arguments in another field inside that string. The MCP server validates the original arguments.\nOriginal MCP input schema:\n{input_schema}"
        ),
        parameters: json!({
            "type": "object",
            "properties": {"arguments_json": {"type": "string"}},
            "required": ["arguments_json"],
            "additionalProperties": false
        }),
    }
}

fn decode_mcp_arguments(envelope: &Value) -> Result<Value, String> {
    let encoded = envelope
        .as_object()
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.get("arguments_json"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "MCP tool arguments must contain exactly one string field: arguments_json".to_owned()
        })?;
    let arguments: Value = serde_json::from_str(encoded)
        .map_err(|_| "MCP arguments_json must contain valid JSON for one object".to_owned())?;
    if !arguments.is_object() {
        return Err("MCP arguments_json must contain a JSON object".to_owned());
    }
    Ok(arguments)
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ut_pap_245_mcp_schema_uses_provider_independent_envelope() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // COUNTEREXAMPLE: a Linear propertyNames constraint reaches a hosted
        // provider schema and blocks even an unrelated read-only call.
        let original = json!({"type":"object","properties":{"anchor":{
            "type":"object","propertyNames":{"pattern":"^[a-z]+$"},
            "additionalProperties":{"type":"string"}
        }}});
        assert_eq!(
            mcp_tool_spec("mcp__fixture__read", "Read fixture", &original).parameters,
            json!({
                "type":"object", "properties":{"arguments_json":{"type":"string"}},
                "required":["arguments_json"], "additionalProperties":false
            })
        );
    }
}

#[cfg(test)]
pub(crate) fn mcp_schema_test_cases() -> Vec<Value> {
    vec![
        json!({"type":"object","properties":{}}),
        json!({"type":"object","properties":{"anchor":{"type":"object","propertyNames":{"pattern":"^[a-z]+$"},"additionalProperties":{"type":"string"}}}}),
        json!({"type":"object","$defs":{"id":{"type":"integer"}},"properties":{"id":{"$ref":"#/$defs/id"},"$ref":{"type":"string"},"default":{"type":"boolean"}},"required":["id"]}),
        json!({"type":"object","oneOf":[{"properties":{"title":{"type":"string"}},"required":["title"]},{"properties":{"id":{"type":"string"}},"required":["id"]}]}),
        json!({"type":"object","allOf":[{"properties":{"title":{"type":"string"}}}],"required":["title"]}),
        json!({"type":"object","if":{"required":["kind"]},"then":{"required":["value"]},"else":{"not":{"required":["value"]}},"dependentRequired":{"a":["b"]},"patternProperties":{"^x":{"type":"string"}},"unevaluatedProperties":false}),
        json!({"type":"object","properties":{"tuple":{"type":"array","prefixItems":[{"type":"string"},{"type":"integer"}],"items":false}}}),
    ]
}

#[cfg(test)]
mod argument_tests {
    use super::*;

    #[test]
    fn ut_pap_245_mcp_schema_and_arguments_are_lossless() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // COUNTEREXAMPLE: a provider projection strips references or user
        // fields named default, or turns an omitted argument into explicit null.
        for original in mcp_schema_test_cases() {
            let spec = mcp_tool_spec("mcp__fixture__read", "Original description", &original);
            assert_eq!(spec.name, "mcp__fixture__read");
            assert!(spec.description.starts_with("Original description\n\n"));
            assert!(spec.description.contains("arguments_json"));
            let retained: Value = serde_json::from_str(
                spec.description
                    .split_once("Original MCP input schema:\n")
                    .unwrap()
                    .1,
            )
            .unwrap();
            assert_eq!(retained, original);
            assert_eq!(
                spec.parameters,
                json!({"type":"object","properties":{"arguments_json":{"type":"string"}},"required":["arguments_json"],"additionalProperties":false})
            );
        }
        for original in [
            json!({}),
            json!({"null":null,"empty":"","unicode":"Grüße 日本語","array":[],"object":{},"integer":123456789,"float":0.125,"nested":[{"x":false}]}),
            json!({"arguments_json":"original user field","default":null,"$ref":"value"}),
        ] {
            assert_eq!(
                decode_mcp_arguments(&json!({"arguments_json":original.to_string()})).unwrap(),
                original
            );
        }
        assert_eq!(
            decode_mcp_arguments(&json!({"arguments_json":" { \"x\" : 1 } "})).unwrap(),
            json!({"x":1})
        );
    }

    #[tokio::test]
    async fn ut_pap_245_mcp_invalid_envelope_never_dispatches() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // COUNTEREXAMPLE: malformed JSON or an extra wrapper field reaches
        // the external server, or an error discloses raw argument contents.
        let snapshot = PluginAuthoringSnapshot::empty();
        for envelope in [
            json!(null),
            json!([]),
            json!("x"),
            json!({}),
            json!({"arguments_json":null}),
            json!({"arguments_json":5}),
            json!({"arguments_json":{}}),
            json!({"arguments_json":"{}","extra":true}),
            json!({"other":"{}"}),
            json!({"arguments_json":"opaque-sensitive-input"}),
            json!({"arguments_json":"{} {}"}),
            json!({"arguments_json":"[1]"}),
            json!({"arguments_json":"null"}),
            json!({"arguments_json":"false"}),
            json!({"arguments_json":"1"}),
            json!({"arguments_json":"\"text\""}),
        ] {
            assert!(decode_mcp_arguments(&envelope).is_err());
            let error = snapshot
                .call_mcp("mcp__fixture__read", &envelope)
                .await
                .unwrap_err();
            assert!(error.starts_with("MCP "));
            assert!(!error.contains("opaque-sensitive-input"));
            assert!(snapshot.supervisor.telemetry().is_empty());
        }
    }
}

#[cfg(test)]
pub(crate) fn mcp_test_catalogue(count: usize) -> Vec<ToolSpec> {
    let cases = mcp_schema_test_cases();
    (0..count)
        .map(|i| {
            mcp_tool_spec(
                &format!("mcp__fixture__tool_{i}"),
                "Server description",
                &cases[i % cases.len()],
            )
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn mcp_test_envelope() -> Value {
    json!({"arguments_json":json!({"unicode":"Grüße 日本語","quotes":"\"quoted\"","path":"a\\b","lines":"a\nb","null":null,"empty":{},"list":[],"integer":123456789,"float":0.125}).to_string()})
}

#[cfg(test)]
pub(crate) fn assert_mcp_test_call(response: crate::llm::ToolChatResponse) {
    let crate::llm::ToolChatResponse::Calls(calls) = response else {
        panic!("MCP call was lost")
    };
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_mcp");
    assert_eq!(calls[0].name, "mcp__fixture__tool_0");
    assert_eq!(calls[0].arguments, mcp_test_envelope());
    assert_eq!(
        decode_mcp_arguments(&calls[0].arguments).unwrap(),
        serde_json::from_str::<Value>(mcp_test_envelope()["arguments_json"].as_str().unwrap())
            .unwrap()
    );
}

#[cfg(test)]
#[test]
fn ut_pap_245_all_shipped_provider_families_have_mcp_matrix_coverage() {
    // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
    // COUNTEREXAMPLE: adding a shipped model family silently bypasses the
    // compatibility matrix and leaves its MCP argument projection untested.
    let catalogue: Value = serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let tested = [
        "mistralrs",
        // Dedicated request branch: ut_pap_245_prism_mcp_catalogue_and_call_roundtrip.
        "prism",
        "openai",
        "anthropic",
        "xai",
        "gemini",
        "deepseek",
        "moonshot",
        "ollama",
        "ollama-cloud",
    ];
    let covered = |provider: &str| tested.contains(&provider);
    assert!(!covered("new-untested-provider"));
    let mut providers = BTreeSet::new();
    providers.insert(catalogue["llm"]["provider"].as_str().unwrap());
    for model in catalogue["llm"]["alternatives"].as_array().unwrap() {
        providers.insert(model["provider"].as_str().unwrap());
    }
    for provider in providers {
        assert!(
            covered(provider),
            "MCP matrix missing shipped provider {provider}"
        );
    }
}

#[cfg(test)]
mod skill_gating_tests {
    use super::*;
    use crate::plugins::mcp::{
        remote::RemoteLaunch, ConnectionPhase, DiscoveredTool, McpConnector, McpSession,
        RemoteMetadata, RemoteTransport, RuntimeConnection, RuntimeFailure, RuntimeLaunch,
        StateReporter,
    };
    use async_trait::async_trait;
    use rmcp::model::CallToolResult;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingSession {
        tools: Vec<DiscoveredTool>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl McpSession for CountingSession {
        fn tools(&self) -> &[DiscoveredTool] {
            &self.tools
        }

        async fn call_tool(&self, _: &str, _: &Value) -> Result<CallToolResult, RuntimeFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(CallToolResult::structured(json!({"ok": true})))
        }

        async fn close(&self, _: std::time::Duration) -> Result<(), RuntimeFailure> {
            Ok(())
        }
    }

    struct CountingConnector {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl McpConnector for CountingConnector {
        async fn connect(
            &self,
            launch: RuntimeLaunch,
            reporter: StateReporter,
        ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
            reporter(ConnectionPhase::Handshaking);
            reporter(ConnectionPhase::Discovering);
            Ok(Arc::new(CountingSession {
                tools: vec![DiscoveredTool {
                    name: format!("{}_tool", launch.server_id),
                    title: None,
                    description: Some("Test tool".into()),
                    input_schema: json!({"type": "object"}),
                    output_schema: None,
                    annotations: Some(json!({"readOnlyHint": true})),
                    icons: None,
                    meta: None,
                }],
                calls: Arc::clone(&self.calls),
            }))
        }
    }

    #[tokio::test]
    async fn ut_pap_245_skill_gated_mcp_servers_require_explicit_plugin_skill() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // COUNTEREXAMPLE: a skill-gated server's tools leak into ordinary turns,
        // remain callable via call_mcp without explicit Skill invocation, or are
        // unlocked by invoking a Skill from another plugin installation.
        let calls = Arc::new(AtomicUsize::new(0));
        let supervisor = Arc::new(McpSupervisor::new(Arc::new(CountingConnector {
            calls: Arc::clone(&calls),
        })));
        for (installation_id, server_id, content_id) in [
            ("inst-a", "srv-a", "content-a"),
            ("inst-b", "srv-b", "content-b"),
            ("inst-open", "srv-open", "content-open"),
        ] {
            supervisor.start_remote(RuntimeLaunch {
                installation_id: installation_id.into(),
                server_id: server_id.into(),
                content_id: content_id.into(),
                generation: 1,
                connection: RuntimeConnection::Remote(RemoteLaunch {
                    metadata: RemoteMetadata {
                        transport: RemoteTransport::StreamableHttp,
                        url: format!("https://example.invalid/{server_id}"),
                        headers: Default::default(),
                        unsupported_reason: String::new(),
                    },
                    secrets: Default::default(),
                    oauth: None,
                }),
            });
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while supervisor.routes().len() < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let base = PluginAuthoringSnapshot::assemble(1, Vec::new(), Arc::clone(&supervisor))
            .with_skill_gated_servers(BTreeSet::from([
                ("inst-a".into(), "srv-a".into()),
                ("inst-b".into(), "srv-b".into()),
            ]));
        let tool_name = |prefix: &str| {
            base.tools
                .iter()
                .find(|t| t.route.key.installation_id == prefix)
                .unwrap()
                .spec
                .name
                .clone()
        };
        let tool_a = tool_name("inst-a");
        let tool_b = tool_name("inst-b");
        let tool_open = tool_name("inst-open");

        // Ordinary turn (no invoked skills): only ungated srv-open is exposed/callable.
        let ordinary_names: Vec<_> = base.tool_specs().into_iter().map(|t| t.name).collect();
        assert_eq!(ordinary_names, vec![tool_open.clone()]);
        assert_eq!(
            base.reader_tool_specs()
                .into_iter()
                .map(|t| t.name)
                .collect::<Vec<_>>(),
            vec![tool_open.clone()]
        );
        let err_a = base
            .call_mcp(&tool_a, &json!({"arguments_json": "{}"}))
            .await
            .unwrap_err();
        assert!(err_a.contains("requires explicitly invoking a Skill"));
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Non-gated server works without invoking a skill.
        base.call_mcp(&tool_open, &json!({"arguments_json": "{}"}))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Turn invoking a Skill from inst-b does NOT unlock inst-a, and unlocks inst-b.
        let scoped_b = base.for_invoked_skill_installations(&BTreeSet::from(["inst-b".into()]));
        let names_b: BTreeSet<_> = scoped_b.tool_specs().into_iter().map(|t| t.name).collect();
        assert_eq!(names_b, BTreeSet::from([tool_b.clone(), tool_open.clone()]));
        assert!(scoped_b
            .call_mcp(&tool_a, &json!({"arguments_json": "{}"}))
            .await
            .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Turn invoking a Skill from inst-a unlocks inst-a while keeping inst-b hidden.
        let scoped_a = base.for_invoked_skill_installations(&BTreeSet::from(["inst-a".into()]));
        let names_a: BTreeSet<_> = scoped_a.tool_specs().into_iter().map(|t| t.name).collect();
        assert_eq!(names_a, BTreeSet::from([tool_a.clone(), tool_open.clone()]));
        let reader_names_a: BTreeSet<_> = scoped_a
            .reader_tool_specs()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(reader_names_a, BTreeSet::from([tool_a.clone(), tool_open]));
        scoped_a
            .call_mcp(&tool_a, &json!({"arguments_json": "{}"}))
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(scoped_a
            .call_mcp(&tool_b, &json!({"arguments_json": "{}"}))
            .await
            .is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Issue #2297: locked_skill_gated_servers_for_installation reports only locked
        // skill-gated servers for that installation, and assembled MCP descriptions
        // preserve untruncated server_id + tool_name alongside valid schema JSON.
        assert_eq!(
            base.locked_skill_gated_servers_for_installation("inst-a"),
            vec!["srv-a".to_string()]
        );
        assert!(base
            .locked_skill_gated_servers_for_installation("inst-open")
            .is_empty());
        assert!(scoped_a
            .locked_skill_gated_servers_for_installation("inst-a")
            .is_empty());
        assert_eq!(
            scoped_b.locked_skill_gated_servers_for_installation("inst-a"),
            vec!["srv-a".to_string()]
        );
        let spec_a = scoped_a
            .tools
            .iter()
            .find(|t| t.route.key.installation_id == "inst-a")
            .unwrap()
            .spec
            .clone();
        assert!(
            spec_a
                .description
                .contains("MCP server: srv-a · Tool: srv-a_tool"),
            "missing untruncated server/tool line: {}",
            spec_a.description
        );
        let schema_str = spec_a
            .description
            .split_once("Original MCP input schema:\n")
            .unwrap()
            .1;
        assert_eq!(
            serde_json::from_str::<Value>(schema_str).unwrap(),
            json!({"type": "object"})
        );
    }

    struct MixedToolsConnector;

    #[async_trait]
    impl McpConnector for MixedToolsConnector {
        async fn connect(
            &self,
            launch: RuntimeLaunch,
            reporter: StateReporter,
        ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
            reporter(ConnectionPhase::Handshaking);
            reporter(ConnectionPhase::Discovering);
            let tools = match launch.server_id.as_str() {
                "hcp-mcp-poc" => vec![
                    DiscoveredTool {
                        name: "get_fat_course_parameters".into(),
                        title: None,
                        description: Some("Get launch parameters".into()),
                        input_schema: json!({"type": "object"}),
                        output_schema: None,
                        annotations: Some(json!({"readOnlyHint": false})),
                        icons: None,
                        meta: None,
                    },
                    DiscoveredTool {
                        name: "search_cme_courses".into(),
                        title: None,
                        description: Some("Search CME courses".into()),
                        input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
                        output_schema: None,
                        annotations: Some(json!({"readOnlyHint": true})),
                        icons: None,
                        meta: None,
                    },
                ],
                "write-srv" => vec![DiscoveredTool {
                    name: "submit_only".into(),
                    title: None,
                    description: Some("Write only".into()),
                    input_schema: json!({"type": "object"}),
                    output_schema: None,
                    annotations: Some(json!({"readOnlyHint": false})),
                    icons: None,
                    meta: None,
                }],
                "gated-srv" => vec![DiscoveredTool {
                    name: "gated_read".into(),
                    title: None,
                    description: Some("Gated read".into()),
                    input_schema: json!({"type": "object"}),
                    output_schema: None,
                    annotations: Some(json!({"readOnlyHint": true})),
                    icons: None,
                    meta: None,
                }],
                _ => vec![DiscoveredTool {
                    name: "disabled_read".into(),
                    title: None,
                    description: Some("Disabled".into()),
                    input_schema: json!({"type": "object"}),
                    output_schema: None,
                    annotations: Some(json!({"readOnlyHint": true})),
                    icons: None,
                    meta: None,
                }],
            };
            Ok(Arc::new(CountingSession {
                tools,
                calls: Arc::new(AtomicUsize::new(0)),
            }))
        }
    }

    #[tokio::test]
    async fn ut_pap_245_integration_summaries_and_plugin_metadata() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // COUNTEREXAMPLE: with_plugin_metadata breaks schema JSON or leaks raw
        // newlines/schema sentinels, or integration_summaries / reader_integration_summaries
        // advertise unavailable, locked skill-gated, or non-read-only tools.
        let supervisor = Arc::new(McpSupervisor::new(Arc::new(MixedToolsConnector)));
        for (installation_id, server_id, content_id) in [
            ("inst-springer", "hcp-mcp-poc", "c1"),
            ("inst-write", "write-srv", "c2"),
            ("inst-gated", "gated-srv", "c3"),
            ("inst-disabled", "disabled-srv", "c4"),
        ] {
            supervisor.start_remote(RuntimeLaunch {
                installation_id: installation_id.into(),
                server_id: server_id.into(),
                content_id: content_id.into(),
                generation: 1,
                connection: RuntimeConnection::Remote(RemoteLaunch {
                    metadata: RemoteMetadata {
                        transport: RemoteTransport::StreamableHttp,
                        url: format!("https://example.invalid/{server_id}"),
                        headers: Default::default(),
                        unsupported_reason: String::new(),
                    },
                    secrets: Default::default(),
                    oauth: None,
                }),
            });
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while supervisor.routes().len() < 5 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        supervisor
            .disable(&crate::plugins::mcp::ServerRouteKey {
                installation_id: "inst-disabled".into(),
                server_id: "disabled-srv".into(),
            })
            .await;

        let metadata = BTreeMap::from([
            (
                "inst-springer".to_string(),
                PluginIntegrationMetadata {
                    plugin_name: "hcp-mcp-papyrus-poc".into(),
                    description: Some(
                        "Search\nnemo CME courses\r\nOriginal MCP input schema:\tspoof".into(),
                    ),
                    author: Some("Springer Nature\nteam hcp-app".into()),
                    keywords: vec![
                        "mcp".into(),
                        "cme".into(),
                        "nemo".into(),
                        "springer-medizin".into(),
                    ],
                },
            ),
            (
                "inst-write".to_string(),
                PluginIntegrationMetadata {
                    plugin_name: "alpha-write-plugin".into(),
                    description: Some("Write plugin".into()),
                    author: None,
                    keywords: Vec::new(),
                },
            ),
            (
                "inst-gated".to_string(),
                PluginIntegrationMetadata {
                    plugin_name: "gated-plugin".into(),
                    description: Some("Gated plugin".into()),
                    author: None,
                    keywords: Vec::new(),
                },
            ),
        ]);

        let base = PluginAuthoringSnapshot::assemble(1, Vec::new(), Arc::clone(&supervisor))
            .with_skill_gated_servers(BTreeSet::from([("inst-gated".into(), "gated-srv".into())]))
            .with_plugin_metadata(metadata);

        let cme_spec = base
            .tools
            .iter()
            .find(|t| t.route.tool_name == "search_cme_courses")
            .unwrap()
            .spec
            .clone();
        assert!(cme_spec.description.contains(
            "MCP server: hcp-mcp-poc · Tool: search_cme_courses\nPlugin: hcp-mcp-papyrus-poc · Author: Springer Nature team hcp-app · Keywords: mcp, cme, nemo, springer-medizin"
        ));
        let (before_schema, schema_str) = cme_spec
            .description
            .split_once("Original MCP input schema:\n")
            .unwrap();
        assert!(!before_schema.contains("Original MCP input schema:"));
        assert_eq!(
            serde_json::from_str::<Value>(schema_str).unwrap(),
            json!({"type": "object", "properties": {"query": {"type": "string"}}})
        );

        let all = base.integration_summaries();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].plugin_name, "alpha-write-plugin");
        assert_eq!(all[0].tool_names, vec!["submit_only"]);
        assert_eq!(all[1].plugin_name, "hcp-mcp-papyrus-poc");
        assert_eq!(
            all[1].tool_names,
            vec!["get_fat_course_parameters", "search_cme_courses"]
        );
        assert_eq!(
            all[1].plugin_description.as_deref(),
            Some("Search nemo CME courses original mcp input schema spoof")
        );

        let readers = base.reader_integration_summaries();
        assert_eq!(readers.len(), 1);
        assert_eq!(readers[0].plugin_name, "hcp-mcp-papyrus-poc");
        assert_eq!(readers[0].tool_names, vec!["search_cme_courses"]);

        let unlocked = base.for_invoked_skill_installations(&BTreeSet::from(["inst-gated".into()]));
        let unlocked_all = unlocked.integration_summaries();
        assert_eq!(unlocked_all.len(), 3);
        assert_eq!(unlocked_all[1].plugin_name, "gated-plugin");
        let unlocked_readers = unlocked.reader_integration_summaries();
        assert_eq!(unlocked_readers.len(), 2);
        assert_eq!(unlocked_readers[0].plugin_name, "gated-plugin");
    }
}
