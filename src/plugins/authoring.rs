//! Immutable Agent Plugin capabilities captured by one authoring turn.

use std::{
    collections::BTreeSet,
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

#[derive(Debug, Clone)]
pub struct McpToolSpecRoute {
    pub route: McpToolRoute,
    pub spec: ToolSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivatedPluginSkill {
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
                spec: mcp_tool_spec(
                    &route.external_name,
                    &route.description.clone().unwrap_or_else(|| {
                        format!(
                            "Agent Plugin MCP tool from {}/{}",
                            route.key.installation_id, route.key.server_id
                        )
                    }),
                    &route.input_schema,
                ),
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
        }
    }

    pub(crate) fn with_shield_excluded_servers(
        mut self,
        excluded: BTreeSet<(String, String)>,
    ) -> Self {
        self.shield_excluded_servers = excluded;
        self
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
                self.shield_excluded_servers.contains(&(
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
            .filter(|tool| self.supervisor.is_available(&tool.route))
            .map(|tool| tool.spec.clone())
            .collect()
    }

    pub fn reader_tool_specs(&self) -> Vec<ToolSpec> {
        self.tools
            .iter()
            .filter(|tool| mcp_read_only(&tool.route) && self.supervisor.is_available(&tool.route))
            .map(|tool| tool.spec.clone())
            .collect()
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
