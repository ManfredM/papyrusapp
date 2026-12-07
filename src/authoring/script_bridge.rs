//! DET-PAP-440 / DET-PAP-442 (issue #1756): the tool loop's answer to a
//! `run_script` call.
//! Every call the script makes comes back here and passes the loop's own
//! gates, in the loop's order, before the loop's own dispatch answers it.

use serde_json::{json, Map, Value};
use tokio::sync::mpsc::UnboundedSender;

use super::call_path::{self, Sources};
use super::model_tools::library::LibraryTurn;
use super::turn::{local_tool_argument_error, ConversationDomain};
use super::*;
use crate::llm::{ToolCall, ToolSpec};
use crate::plugins::authoring::McpToolSpecRoute;
use crate::script_tool::{self, ScriptHost, ScriptOutcome};

/// What one script's calls may see: the turn as the loop holds it.
pub(crate) struct ScriptBridge<'a> {
    pub specs: &'a [ToolSpec],
    /// The tools advertised now: a local catalogue's active set
    /// (DET-PAP-339), or all of `specs`.
    pub advertised: &'a [ToolSpec],
    pub local: bool,
    pub domain: Option<&'a dyn ConversationDomain>,
    /// The loop's working copy, which a script's edits change (DET-PAP-443).
    pub working: &'a mut String,
    pub initial_body: &'a str,
    pub strict: bool,
    pub history: &'a [ChatTurn],
    pub components: &'a [Component],
    pub plugins: &'a PluginAuthoringSnapshot,
    pub events: &'a UnboundedSender<Value>,
    /// DD-112: whether the selected model may read files and folders.
    pub read_tools: bool,
    pub privacy_shield_active: bool,
    pub sources: Sources<'a>,
    pub library: Option<&'a LibraryTurn>,
    pub calls: u64,
    /// Set by an editing call, for the loop's own `write_attempted`.
    pub write_attempted: bool,
    /// Editing calls that changed the working copy.
    pub edits: u64,
}

fn script_error(text: String) -> Result<String, String> {
    match text.strip_prefix("error: ") {
        Some(message) => Err(message.to_string()),
        None => Ok(text),
    }
}

impl ScriptBridge<'_> {
    /// DET-PAP-440 steps 1–7 for one script call.
    pub(crate) async fn answer(
        &mut self,
        function: &str,
        arguments: Map<String, Value>,
    ) -> Result<String, String> {
        // 0. DET-PAP-442: finding connected tools calls no tool.
        if function == script_tool::SEARCH_TOOLS {
            return self.search_tools(&arguments);
        }
        // 1. Only the reading tools and the turn's connected tools.
        let connected = self.plugins.is_mcp_tool(function);
        let editing = script_tool::SCRIPT_EDITS.contains(&function);
        if !connected && !editing && !script_tool::SCRIPT_CALLABLE.contains(&function) {
            return Err(format!("{function} is not available inside scripts"));
        }
        if connected
            && self.privacy_shield_active
            && !self
                .plugins
                .is_mcp_tool_excluded_from_privacy_shield(function)
        {
            return Err(format!(
                "{function} is blocked from scripts while Privacy Shield is active unless its MCP server is excluded in Settings"
            ));
        }
        // 2. Offered to this model in this turn. A connected tool needs only
        // the turn's catalogue: the helper is handed names, not definitions,
        // so a local model's deferred connected tools need no find_tools.
        let offered = |specs: &[ToolSpec]| specs.iter().any(|spec| spec.name == function);
        if !offered(self.specs) || (!connected && !offered(self.advertised)) {
            return Err(format!("{function} is not offered in this conversation"));
        }
        self.calls += 1;
        // DET-PAP-442: a connected tool carries the direct call's envelope.
        let arguments = if connected {
            json!({ "arguments_json": Value::Object(arguments).to_string() })
        } else {
            Value::Object(arguments)
        };
        let call = ToolCall {
            id: format!("script-{}", self.calls),
            name: function.to_string(),
            arguments,
            meta: None,
        };
        // 3. The loop's validation of the arguments against the schema.
        let schemas = if connected {
            self.specs
        } else {
            self.advertised
        };
        if let Some(error) = local_tool_argument_error(&call, schemas) {
            return script_error(error);
        }
        // 4. The content domain's admission, exactly as for a direct call.
        if let Some(domain) = self.domain {
            domain.check_live().map_err(|error| error.to_string())?;
            domain.authorize_call(&call, self.working.as_str())?;
        }
        // 5. The helper-role rule: helpers never reach live-document effects.
        if let Some(message) = call_path::helper_role_refusal(self.specs, self.plugins, function) {
            return Err(message.into());
        }
        // 6. The same progress a direct call shows (issue #1563).
        let _ = self
            .events
            .send(json!({ "type": "tool", "name": function }));
        // 7. The loop's own answer for that tool, in the loop's order.
        if LibraryTurn::handles(function) {
            return match self.library {
                Some(library) => Box::pin(library.answer(&call)).await,
                None => Err(call_path::LIBRARY_UNAVAILABLE.into()),
            };
        }
        if let Some(domain) = self.domain.filter(|domain| domain.handles(function)) {
            self.write_attempted |= domain.is_write(function);
            let (text, _) = domain
                .dispatch(&call)
                .await
                .map_err(|error| error.to_string())?;
            return script_error(text);
        }
        if call_path::is_source_read(&call) {
            let answer =
                call_path::source_read(self.read_tools, self.sources, self.events, &call).await;
            return script_error(answer.into_text());
        }
        // DET-PAP-443: an edit through the loop's own write path.
        if editing {
            self.write_attempted = true;
            let before = self.working.clone();
            let text = call_path::apply_edit(
                &call,
                self.working,
                self.initial_body,
                self.sources,
                self.strict,
                self.history,
                self.components,
                self.plugins,
                self.events,
            );
            if *self.working != before {
                self.edits += 1;
            }
            return script_error(text);
        }
        if connected {
            return match self.plugins.call_mcp(function, &call.arguments).await {
                Ok(text) => script_error(text),
                Err(message) => Err(message),
            };
        }
        let outcome = if self.local && function == "get_outline" {
            outline_part(self.working.as_str(), &call, tools::LOCAL_PAGE_BUDGET)
        } else {
            dispatch_with_images(
                &call,
                self.working.as_str(),
                self.initial_body,
                &[],
                self.strict,
                self.history,
                self.components,
                self.plugins,
            )
        };
        script_error(outcome.result_text)
    }
}

impl ScriptBridge<'_> {
    /// DET-PAP-442: the turn's connected tools matching `query`, best first.
    fn search_tools(&self, arguments: &Map<String, Value>) -> Result<String, String> {
        let query = match arguments.get("query") {
            Some(Value::String(query)) if arguments.len() == 1 => query,
            _ => return Err("search_tools takes one keyword argument, query, a str".into()),
        };
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let mut found: Vec<(usize, &McpToolSpecRoute)> = self
            .plugins
            .tools
            .iter()
            .filter(|tool| self.specs.iter().any(|spec| spec.name == tool.spec.name))
            .filter(|tool| {
                !(self.privacy_shield_active
                    && !self
                        .plugins
                        .is_mcp_tool_excluded_from_privacy_shield(&tool.spec.name))
            })
            .filter_map(|tool| {
                let names = format!("{} {}", tool.spec.name, tool.route.tool_name).to_lowercase();
                let text = format!(
                    "{} {}",
                    tool.route.title.as_deref().unwrap_or(""),
                    tool.route.description.as_deref().unwrap_or("")
                )
                .to_lowercase();
                let score: usize = words
                    .iter()
                    .map(|word| {
                        if names.contains(word.as_str()) {
                            10
                        } else if text.contains(word.as_str()) {
                            1
                        } else {
                            0
                        }
                    })
                    .sum();
                (words.is_empty() || score > 0).then_some((score, tool))
            })
            .collect();
        found.sort_by(|(left_score, left), (right_score, right)| {
            right_score
                .cmp(left_score)
                .then_with(|| left.spec.name.cmp(&right.spec.name))
        });
        let tools: Vec<Value> = found
            .iter()
            .map(|(_, tool)| {
                json!({
                    "name": tool.spec.name,
                    "title": tool.route.title,
                    "description": tool.route.description,
                    "input_schema": tool.route.input_schema,
                    "read_only": !self.plugins.has_live_document_side_effect(&tool.spec.name),
                })
            })
            .collect();
        Ok(json!({ "count": tools.len(), "tools": tools }).to_string())
    }
}

#[async_trait::async_trait]
impl ScriptHost for ScriptBridge<'_> {
    async fn call(
        &mut self,
        function: &str,
        arguments: Map<String, Value>,
    ) -> Result<String, String> {
        self.answer(function, arguments).await
    }
}

/// The `run_script` tool result for `call`.
pub(crate) async fn run_script_call(call: &ToolCall, bridge: &mut ScriptBridge<'_>) -> String {
    let script = match arg_str(call, "script") {
        Ok(script) => script,
        Err(message) => return format!("error: {message}"),
    };
    let Some(executable) = script_tool::helper_executable() else {
        return ScriptOutcome::failed(
            script_tool::FailureKind::Protocol,
            "the script helper is not installed",
        )
        .tool_text();
    };
    let filtered_specs: Vec<ToolSpec>;
    let handed_specs = if bridge.privacy_shield_active {
        filtered_specs = bridge
            .specs
            .iter()
            .filter(|spec| {
                !bridge.plugins.is_mcp_tool(&spec.name)
                    || bridge
                        .plugins
                        .is_mcp_tool_excluded_from_privacy_shield(&spec.name)
            })
            .cloned()
            .collect();
        filtered_specs.as_slice()
    } else {
        bridge.specs
    };
    let functions = script_tool::handed_functions(handed_specs);
    // DET-PAP-443: a failed script leaves the working copy as it found it.
    let before = bridge.working.clone();
    let outcome = script_tool::run(&executable, &script, &functions, &mut *bridge).await;
    if matches!(outcome, ScriptOutcome::Failed { .. }) && bridge.edits > 0 {
        *bridge.working = before;
        let _ = bridge
            .events
            .send(json!({ "type": "canvas", "body_html": tools::strip(bridge.working.as_str()) }));
    }
    let text = outcome.tool_text_with_edits(bridge.edits);
    // DET-PAP-440: one content-free line per script, read by the
    // qualification run (DET-PAP-448).
    let status = match &outcome {
        ScriptOutcome::Finished { .. } => "finished".to_string(),
        ScriptOutcome::Failed { kind, .. } => {
            format!("failed {}", format!("{kind:?}").to_lowercase())
        }
    };
    eprintln!(
        "[papyrus] run_script: {status}, {} calls, {} edits, {} result bytes",
        bridge.calls,
        bridge.edits,
        text.len()
    );
    text
}
