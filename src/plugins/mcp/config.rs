use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

use reqwest::{
    header::{HeaderName, HeaderValue},
    Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plugins::package::{
    limits::{MAX_MCP_CONFIG_BYTES, MAX_MCP_SERVERS},
    schema::MCP_SCHEMA_ID,
};

use super::expansion::expand_once;

const TOP_LEVEL_FIELDS: &[&str] = &["$schema", "mcpServers"];
const STDIO_FIELDS: &[&str] = &["type", "command", "args", "env", "cwd"];
const REMOTE_FIELDS: &[&str] = &["type", "url", "headers"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum McpConfiguration {
    Absent,
    Invalid {
        diagnostic: McpDiagnostic,
    },
    Valid {
        schema: String,
        entries: Vec<ValidatedMcpEntry>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedMcpEntry {
    pub server_id: String,
    pub outcome: McpEntryOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum McpEntryOutcome {
    SupportedStdio(LaunchTemplate),
    SupportedRemote(RemoteMetadata),
    UnsupportedRemote(RemoteMetadata),
    Invalid(McpDiagnostic),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchTemplate {
    /// The exact standard `command` string, retained as one token.
    pub command: String,
    pub executable: ExecutableToken,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub plugin_root: PathBuf,
    pub plugin_data: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "resolution", content = "value")]
pub enum ExecutableToken {
    SearchPath(String),
    PluginRelative(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RemoteTransport {
    StreamableHttp,
    Sse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteMetadata {
    pub transport: RemoteTransport,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub unsupported_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}

impl McpDiagnostic {
    fn new(code: &str, path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Parse a present root `mcp.json`. Missing-file discovery is represented by
/// [`McpConfiguration::Absent`] by the package loader.
pub fn parse_mcp_config(bytes: &[u8], plugin_root: &Path, plugin_data: &Path) -> McpConfiguration {
    if bytes.len() as u64 > MAX_MCP_CONFIG_BYTES {
        return file_invalid(
            "mcp.too_large",
            format!(
                "mcp.json is {} bytes; the maximum is {MAX_MCP_CONFIG_BYTES}",
                bytes.len()
            ),
        );
    }
    let root = match normalized_absolute(plugin_root) {
        Ok(root) => root,
        Err(message) => return file_invalid("mcp.plugin_root", message),
    };
    let data = match normalized_absolute(plugin_data) {
        Ok(data) => data,
        Err(message) => return file_invalid("mcp.plugin_data", message),
    };
    let (Some(root_text), Some(data_text)) = (root.to_str(), data.to_str()) else {
        return file_invalid(
            "mcp.path_encoding",
            "PLUGIN_ROOT and PLUGIN_DATA must be representable as UTF-8",
        );
    };

    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(error) => return file_invalid("mcp.json", format!("invalid JSON: {error}")),
    };
    let Some(object) = value.as_object() else {
        return file_invalid("mcp.object", "mcp.json must contain one top-level object");
    };
    if let Some(field) = unknown_field(object, TOP_LEVEL_FIELDS) {
        return file_invalid(
            "mcp.top_level.unknown",
            format!("unknown top-level field '{field}'"),
        );
    }
    let Some(schema) = object.get("$schema").and_then(Value::as_str) else {
        return file_invalid("mcp.schema.missing", "$schema must be a string");
    };
    if schema != MCP_SCHEMA_ID {
        return file_invalid(
            "mcp.schema.unsupported",
            format!("unsupported Agent Plugins MCP schema '{schema}'"),
        );
    }
    let Some(servers) = object.get("mcpServers").and_then(Value::as_object) else {
        return file_invalid("mcp.servers.object", "mcpServers must be an object");
    };
    if servers.len() > MAX_MCP_SERVERS {
        return file_invalid(
            "mcp.servers.too_many",
            format!(
                "mcpServers has {} entries; the maximum is {MAX_MCP_SERVERS}",
                servers.len()
            ),
        );
    }

    // UT-PAP-241 pins stable sorting by server id. serde_json's map only
    // iterates sorted while no dependency enables `preserve_order`; that
    // feature is additive across the workspace, so sort explicitly instead of
    // depending on a flag any dependency may toggle (issue #499).
    let mut entries: Vec<ValidatedMcpEntry> = servers
        .iter()
        .map(|(server_id, value)| ValidatedMcpEntry {
            server_id: server_id.clone(),
            outcome: parse_entry(server_id, value, &root, &data, root_text, data_text),
        })
        .collect();
    entries.sort_by(|a, b| a.server_id.cmp(&b.server_id));
    McpConfiguration::Valid {
        schema: schema.to_string(),
        entries,
    }
}

fn parse_entry(
    server_id: &str,
    value: &Value,
    root: &Path,
    data: &Path,
    root_text: &str,
    data_text: &str,
) -> McpEntryOutcome {
    let path = format!("mcp.json/mcpServers/{server_id}");
    let Some(object) = value.as_object() else {
        return invalid_entry("mcp.entry.object", path, "server entry must be an object");
    };
    let Some(transport) = object.get("type").and_then(Value::as_str) else {
        return invalid_entry(
            "mcp.entry.type",
            format!("{path}/type"),
            "type must be a string",
        );
    };
    match transport {
        "stdio" => parse_stdio(object, &path, root, data, root_text, data_text),
        "streamable-http" => parse_remote(object, &path, RemoteTransport::StreamableHttp),
        "sse" => parse_remote(object, &path, RemoteTransport::Sse),
        other => invalid_entry(
            "mcp.entry.type.unsupported",
            format!("{path}/type"),
            format!("unknown MCP transport '{other}'"),
        ),
    }
}

fn parse_stdio(
    object: &Map<String, Value>,
    path: &str,
    root: &Path,
    data: &Path,
    root_text: &str,
    data_text: &str,
) -> McpEntryOutcome {
    if let Some(field) = unknown_field(object, STDIO_FIELDS) {
        return invalid_entry(
            "mcp.stdio.unknown_field",
            format!("{path}/{field}"),
            format!("unknown stdio field '{field}'"),
        );
    }
    let Some(command) = object.get("command").and_then(Value::as_str) else {
        return invalid_entry(
            "mcp.stdio.command",
            format!("{path}/command"),
            "command must be a non-empty string",
        );
    };
    if command.is_empty() || command.contains('\0') {
        return invalid_entry(
            "mcp.stdio.command",
            format!("{path}/command"),
            "command must be a non-empty executable token without NUL",
        );
    }
    let executable = if command.starts_with("./") {
        match contained_join(root, command) {
            Ok(resolved) => ExecutableToken::PluginRelative(resolved),
            Err(message) => {
                return invalid_entry(
                    "mcp.stdio.command.containment",
                    format!("{path}/command"),
                    message,
                );
            }
        }
    } else if command.contains('/') || command.contains('\\') {
        return invalid_entry(
            "mcp.stdio.command.form",
            format!("{path}/command"),
            "command must be a bare executable name or start with './'",
        );
    } else {
        ExecutableToken::SearchPath(command.to_string())
    };

    let args = match optional_string_array(object, "args") {
        Ok(args) => args
            .into_iter()
            .map(|argument| expand_once(&argument, root_text, data_text))
            .collect(),
        Err(message) => {
            return invalid_entry("mcp.stdio.args", format!("{path}/args"), message);
        }
    };
    let env = match optional_env(object, root_text, data_text) {
        Ok(env) => env,
        Err((field, message)) => {
            return invalid_entry("mcp.stdio.env", format!("{path}/env/{field}"), message);
        }
    };
    let cwd = match object.get("cwd") {
        None => root.to_path_buf(),
        Some(Value::String(cwd)) => match resolve_cwd(cwd, root, data, root_text, data_text) {
            Ok(cwd) => cwd,
            Err(message) => {
                return invalid_entry("mcp.stdio.cwd", format!("{path}/cwd"), message);
            }
        },
        Some(_) => {
            return invalid_entry(
                "mcp.stdio.cwd",
                format!("{path}/cwd"),
                "cwd must be a string",
            );
        }
    };

    McpEntryOutcome::SupportedStdio(LaunchTemplate {
        command: command.to_string(),
        executable,
        args,
        env,
        cwd,
        plugin_root: root.to_path_buf(),
        plugin_data: data.to_path_buf(),
    })
}

fn parse_remote(
    object: &Map<String, Value>,
    path: &str,
    transport: RemoteTransport,
) -> McpEntryOutcome {
    if let Some(field) = unknown_field(object, REMOTE_FIELDS) {
        return invalid_entry(
            "mcp.remote.unknown_field",
            format!("{path}/{field}"),
            format!("unknown remote field '{field}'"),
        );
    }
    let Some(url_text) = object.get("url").and_then(Value::as_str) else {
        return invalid_entry(
            "mcp.remote.url",
            format!("{path}/url"),
            "url must be a non-empty string",
        );
    };
    match validate_remote_url(url_text) {
        Ok(_) => {}
        Err(message) => {
            return invalid_entry("mcp.remote.url", format!("{path}/url"), message);
        }
    }
    let headers = match optional_headers(object) {
        Ok(headers) => headers,
        Err((field, message)) => {
            return invalid_entry(
                "mcp.remote.headers",
                format!("{path}/headers/{field}"),
                message,
            );
        }
    };
    let metadata = RemoteMetadata {
        transport,
        url: url_text.to_string(),
        headers,
        unsupported_reason: "Legacy HTTP+SSE is not supported; use Streamable HTTP".to_string(),
    };
    if transport == RemoteTransport::StreamableHttp {
        McpEntryOutcome::SupportedRemote(metadata)
    } else {
        McpEntryOutcome::UnsupportedRemote(metadata)
    }
}

fn optional_string_array(object: &Map<String, Value>, field: &str) -> Result<Vec<String>, String> {
    let Some(value) = object.get(field) else {
        return Ok(Vec::new());
    };
    let Some(values) = value.as_array() else {
        return Err(format!("{field} must be an array of strings"));
    };
    values
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{field} must contain only strings"))
        })
        .collect()
}

fn optional_env(
    object: &Map<String, Value>,
    root: &str,
    data: &str,
) -> Result<BTreeMap<String, String>, (String, String)> {
    let Some(value) = object.get("env") else {
        return Ok(BTreeMap::new());
    };
    let Some(values) = value.as_object() else {
        return Err((
            "env".to_string(),
            "env must be an object of strings".to_string(),
        ));
    };
    let mut output = BTreeMap::new();
    for (name, value) in values {
        if name.is_empty() || name.contains('\0') || name.contains('=') {
            return Err((
                name.clone(),
                "environment name must be non-empty and contain neither NUL nor '='".to_string(),
            ));
        }
        if reserved_environment_name(name) {
            return Err((
                name.clone(),
                "environment variable is reserved by Papyrus".to_string(),
            ));
        }
        let Some(value) = value.as_str() else {
            return Err((
                name.clone(),
                "environment value must be a string".to_string(),
            ));
        };
        if value.contains('\0') {
            return Err((
                name.clone(),
                "environment value must not contain NUL".to_string(),
            ));
        }
        output.insert(name.clone(), expand_once(value, root, data));
    }
    Ok(output)
}

fn optional_headers(
    object: &Map<String, Value>,
) -> Result<BTreeMap<String, String>, (String, String)> {
    let Some(value) = object.get("headers") else {
        return Ok(BTreeMap::new());
    };
    let Some(values) = value.as_object() else {
        return Err((
            "headers".to_string(),
            "headers must be an object of strings".to_string(),
        ));
    };
    let mut normalized = BTreeSet::new();
    let mut output = BTreeMap::new();
    for (name, value) in values {
        let Some(value) = value.as_str() else {
            return Err((name.clone(), "header value must be a string".to_string()));
        };
        if super::remote::reserved_header(name) {
            return Err((name.clone(), "reserved MCP protocol header".into()));
        }
        if HeaderName::from_bytes(name.as_bytes()).is_err() {
            return Err((name.clone(), "invalid HTTP header name".to_string()));
        }
        if HeaderValue::from_str(value).is_err() {
            return Err((name.clone(), "invalid HTTP header value".to_string()));
        }
        let folded = name.to_ascii_lowercase();
        if !normalized.insert(folded) {
            return Err((
                name.clone(),
                "duplicate case-insensitive HTTP header name".to_string(),
            ));
        }
        output.insert(name.clone(), value.to_string());
    }
    Ok(output)
}

fn validate_remote_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "url must be absolute HTTP or HTTPS".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("url must be absolute HTTP or HTTPS".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("url must not contain user information".to_string());
    }
    if url.fragment().is_some() {
        return Err("url must not contain a fragment".to_string());
    }
    if url.scheme() == "http" && !loopback_host(url.host_str().expect("host checked")) {
        return Err("non-loopback MCP endpoints must use HTTPS".to_string());
    }
    Ok(url)
}

fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn resolve_cwd(
    configured: &str,
    root: &Path,
    data: &Path,
    root_text: &str,
    data_text: &str,
) -> Result<PathBuf, String> {
    if configured.contains('\0') {
        return Err("cwd must not contain NUL".to_string());
    }
    let (base, relative) = if configured.starts_with("./") {
        (root, true)
    } else if configured == "${PLUGIN_ROOT}" || configured.starts_with("${PLUGIN_ROOT}/") {
        (root, false)
    } else if configured == "${PLUGIN_DATA}" || configured.starts_with("${PLUGIN_DATA}/") {
        (data, false)
    } else {
        return Err("cwd must start with './', '${PLUGIN_ROOT}', or '${PLUGIN_DATA}'".to_string());
    };
    let expanded = expand_once(configured, root_text, data_text);
    let candidate = if relative {
        root.join(expanded.strip_prefix("./").expect("prefix checked"))
    } else {
        PathBuf::from(expanded)
    };
    let normalized = normalize_lexical(&candidate)?;
    if !normalized.starts_with(base) {
        return Err("cwd resolves outside its selected root".to_string());
    }
    Ok(normalized)
}

fn contained_join(root: &Path, configured: &str) -> Result<PathBuf, String> {
    let suffix = configured
        .strip_prefix("./")
        .ok_or_else(|| "plugin-relative command must start with './'".to_string())?;
    let resolved = normalize_lexical(&root.join(suffix))?;
    if !resolved.starts_with(root) {
        return Err("command resolves outside the plugin root".to_string());
    }
    Ok(resolved)
}

fn normalized_absolute(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("path '{}' must be absolute", path.display()));
    }
    normalize_lexical(path)
}

fn normalize_lexical(path: &Path) -> Result<PathBuf, String> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err("path escapes its filesystem root".to_string());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn unknown_field<'a>(object: &'a Map<String, Value>, allowed: &[&str]) -> Option<&'a str> {
    object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
        .map(String::as_str)
}

pub(crate) fn reserved_environment_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "PLUGIN_ROOT"
            | "PLUGIN_DATA"
            | "PATH"
            | "PATHEXT"
            | "HOME"
            | "USERPROFILE"
            | "TMPDIR"
            | "TEMP"
            | "TMP"
            | "LANG"
            | "LC_ALL"
            | "BASH_ENV"
            | "ENV"
            | "ZDOTDIR"
            | "NODE_OPTIONS"
            | "RUBYOPT"
            | "PERL5OPT"
            | "JAVA_TOOL_OPTIONS"
            | "JDK_JAVA_OPTIONS"
            | "IFS"
            | "SYSTEMROOT"
            | "SYSTEMDRIVE"
            | "WINDIR"
            | "COMSPEC"
            | "APPDATA"
            | "LOCALAPPDATA"
            | "HOMEDRIVE"
            | "HOMEPATH"
    ) || upper.starts_with("PAPYRUS_")
        || upper.starts_with("DYLD_")
        || upper.starts_with("LD_")
        || upper.starts_with("XDG_")
        || upper.starts_with("PYTHON")
}

fn file_invalid(code: &str, message: impl Into<String>) -> McpConfiguration {
    McpConfiguration::Invalid {
        diagnostic: McpDiagnostic::new(code, "mcp.json", message),
    }
}

fn invalid_entry(
    code: &str,
    path: impl Into<String>,
    message: impl Into<String>,
) -> McpEntryOutcome {
    McpEntryOutcome::Invalid(McpDiagnostic::new(code, path, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn roots() -> (PathBuf, PathBuf) {
        // Issue #1169: an absolute root on the platform running the test.
        let base = if cfg!(windows) { "C:/tmp" } else { "/tmp" };
        (
            PathBuf::from(format!("{base}/plugin-${{PLUGIN_DATA}}")),
            PathBuf::from(format!("{base}/plugin-data")),
        )
    }

    fn parse(value: Value) -> McpConfiguration {
        let (root, data) = roots();
        parse_mcp_config(&serde_json::to_vec(&value).unwrap(), &root, &data)
    }

    fn config(servers: Value) -> Value {
        json!({"$schema": MCP_SCHEMA_ID, "mcpServers": servers})
    }

    fn entries(configuration: McpConfiguration) -> Vec<ValidatedMcpEntry> {
        match configuration {
            McpConfiguration::Valid { schema, entries } => {
                assert_eq!(schema, MCP_SCHEMA_ID);
                entries
            }
            other => panic!("expected valid MCP top-level, got {other:?}"),
        }
    }

    /// CONFORMANCE: REQ-PAP-221 / UT-PAP-241
    /// COUNTEREXAMPLE: file-wide validation accepts the wrong schema or lets Identifier renumbering must preserve this executable evidence mapping.
    /// CONFORMANCE: REQ-PAP-221 / UT-PAP-455
    /// COUNTEREXAMPLE: a dependency enabling serde_json's `preserve_order`
    /// reorders the review projection and launch sequence behind the parser.
    #[test]
    fn ut_pap_283_entry_order_survives_parser_map_order() {
        let parsed = entries(parse(config(json!({
            "zeta": {"type": "stdio", "command": "node"},
            "mid": {"type": "stdio", "command": "node"},
            "alpha": {"type": "stdio", "command": "node"}
        }))));
        let ids: Vec<&str> = parsed
            .iter()
            .map(|entry| entry.server_id.as_str())
            .collect();
        assert_eq!(ids, ["alpha", "mid", "zeta"]);
    }

    /// one malformed entry hide its conforming stdio and remote siblings.
    #[test]
    fn ut_pap_241_file_and_entry_failure_boundaries_are_exact() {
        let (root, data) = roots();
        assert!(matches!(
            parse_mcp_config(b"not-json", &root, &data),
            McpConfiguration::Invalid { diagnostic } if diagnostic.code == "mcp.json"
        ));
        assert!(matches!(
            parse(json!({"$schema": "wrong", "mcpServers": {}})),
            McpConfiguration::Invalid { diagnostic } if diagnostic.code == "mcp.schema.unsupported"
        ));
        assert!(matches!(
            parse(json!({"$schema": MCP_SCHEMA_ID, "mcpServers": {}, "extra": true})),
            McpConfiguration::Invalid { diagnostic } if diagnostic.code == "mcp.top_level.unknown"
        ));
        let parsed = entries(parse(config(json!({
            "z-invalid": {"type": "stdio", "command": "node", "extra": true},
            "a-valid": {
                "type": "stdio",
                "command": "runner name;literal",
                "args": ["", "two words", "λ", ";$(still-literal)"],
                "env": {"VISIBLE-NAME": "ok"}
            },
            "remote": {"type": "streamable-http", "url": "https://example.test/mcp"}
        }))));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].server_id, "a-valid");
        assert_eq!(parsed[1].server_id, "remote");
        assert_eq!(parsed[2].server_id, "z-invalid");
        match &parsed[0].outcome {
            McpEntryOutcome::SupportedStdio(plan) => {
                assert_eq!(plan.command, "runner name;literal");
                assert_eq!(
                    plan.executable,
                    ExecutableToken::SearchPath("runner name;literal".to_string())
                );
                assert_eq!(plan.args, ["", "two words", "λ", ";$(still-literal)"]);
                assert_eq!(plan.env["VISIBLE-NAME"], "ok");
                assert_eq!(plan.cwd, root);
                assert_eq!(plan.plugin_root, root);
                assert_eq!(plan.plugin_data, data);
            }
            other => panic!("expected supported stdio, got {other:?}"),
        }
        assert!(matches!(
            parsed[1].outcome,
            McpEntryOutcome::SupportedRemote(_)
        ));
        assert!(matches!(parsed[2].outcome, McpEntryOutcome::Invalid(_)));

        let mut many = Map::new();
        for index in 0..=MAX_MCP_SERVERS {
            many.insert(
                format!("server-{index}"),
                json!({"type": "stdio", "command": "node"}),
            );
        }
        assert!(matches!(
            parse(config(Value::Object(many))),
            McpConfiguration::Invalid { diagnostic } if diagnostic.code == "mcp.servers.too_many"
        ));
    }

    /// CONFORMANCE: REQ-PAP-221 / UT-PAP-241
    /// COUNTEREXAMPLE: replacements recurse through an inserted root, expand
    /// an unknown placeholder, split argv, or allow command/cwd traversal.
    #[test]
    fn ut_pap_241_expansion_and_launch_plan_preserve_tokens_and_containment() {
        let (root, data) = roots();
        let root_text = if cfg!(windows) {
            r"C:\tmp\plugin-${PLUGIN_DATA}"
        } else {
            "/tmp/plugin-${PLUGIN_DATA}"
        };
        let data_text = if cfg!(windows) {
            r"C:\tmp\plugin-data"
        } else {
            "/tmp/plugin-data"
        };
        let parsed = entries(parse(config(json!({
            "stdio": {
                "type": "stdio",
                "command": "./bin/server",
                "args": [
                    "${PLUGIN_ROOT}:${PLUGIN_DATA}:${PLUGIN_ROOT}",
                    "${UNKNOWN}",
                    "one token with spaces"
                ],
                "env": {"CONFIG": "before-${PLUGIN_DATA}-after"},
                "cwd": "${PLUGIN_DATA}/state/../cache"
            },
            "bad-command": {"type": "stdio", "command": "./../escape"},
            "bad-cwd": {
                "type": "stdio",
                "command": "node",
                "cwd": "${PLUGIN_ROOT}/../escape"
            },
            "reserved": {
                "type": "stdio",
                "command": "node",
                "env": {"PLUGIN_ROOT": "bad"}
            }
        }))));
        let stdio = parsed
            .iter()
            .find(|entry| entry.server_id == "stdio")
            .unwrap();
        let plan = match &stdio.outcome {
            McpEntryOutcome::SupportedStdio(plan) => plan,
            other => panic!("expected stdio plan, got {other:?}"),
        };
        assert_eq!(plan.command, "./bin/server");
        assert_eq!(
            plan.executable,
            ExecutableToken::PluginRelative(root.join("bin").join("server"))
        );
        assert_eq!(plan.args[0], format!("{root_text}:{data_text}:{root_text}"));
        assert_eq!(plan.args[1], "${UNKNOWN}");
        assert_eq!(plan.args[2], "one token with spaces");
        assert_eq!(plan.env["CONFIG"], format!("before-{data_text}-after"));
        assert_eq!(plan.cwd, data.join("cache"));
        for id in ["bad-command", "bad-cwd", "reserved"] {
            let entry = parsed.iter().find(|entry| entry.server_id == id).unwrap();
            assert!(matches!(entry.outcome, McpEntryOutcome::Invalid(_)));
        }
    }

    /// CONFORMANCE: REQ-PAP-221 / UT-PAP-241
    /// COUNTEREXAMPLE: an invalid remote URL/header is called unsupported, or
    /// a valid unsupported transport loses its literal package metadata.
    #[test]
    fn ut_pap_241_remote_validity_is_distinct_from_transport_support() {
        let parsed = entries(parse(config(json!({
            "https": {
                "type": "streamable-http",
                "url": "https://example.test/mcp?literal=${PLUGIN_ROOT}",
                "headers": {"X-Literal": "${PLUGIN_DATA}"}
            },
            "loopback": {"type": "sse", "url": "http://127.0.0.1:3000/events"},
            "insecure": {"type": "streamable-http", "url": "http://example.test/mcp"},
            "userinfo": {"type": "sse", "url": "https://user@example.test/mcp"},
            "fragment": {"type": "sse", "url": "https://example.test/mcp#x"},
            "duplicate-header": {
                "type": "streamable-http",
                "url": "https://example.test/mcp",
                "headers": {"X-Test": "a", "x-test": "b"}
            }
        }))));
        let https = parsed
            .iter()
            .find(|entry| entry.server_id == "https")
            .unwrap();
        match &https.outcome {
            McpEntryOutcome::SupportedRemote(remote) => {
                assert_eq!(remote.transport, RemoteTransport::StreamableHttp);
                assert_eq!(
                    remote.url,
                    "https://example.test/mcp?literal=${PLUGIN_ROOT}"
                );
                assert_eq!(remote.headers["X-Literal"], "${PLUGIN_DATA}");
                assert!(remote.unsupported_reason.contains("Legacy HTTP+SSE"));
            }
            other => panic!("expected supported remote, got {other:?}"),
        }
        let loopback = parsed
            .iter()
            .find(|entry| entry.server_id == "loopback")
            .unwrap();
        assert!(matches!(
            loopback.outcome,
            McpEntryOutcome::UnsupportedRemote(RemoteMetadata {
                transport: RemoteTransport::Sse,
                ..
            })
        ));
        for id in ["insecure", "userinfo", "fragment", "duplicate-header"] {
            let entry = parsed.iter().find(|entry| entry.server_id == id).unwrap();
            assert!(matches!(entry.outcome, McpEntryOutcome::Invalid(_)));
        }
    }

    #[test]
    fn ut_pap_241_single_pass_expander_does_not_rescan_replacements() {
        assert_eq!(
            expand_once(
                "${PLUGIN_ROOT}/${PLUGIN_DATA}/${UNKNOWN}",
                "/root/${PLUGIN_DATA}",
                "/data"
            ),
            "/root/${PLUGIN_DATA}//data/${UNKNOWN}"
        );
    }

    /// CONFORMANCE: REQ-PAP-220 / UT-PAP-241
    /// COUNTEREXAMPLE: mcp.json env accepts PATH, HOME, TMPDIR, XDG_*, ZDOTDIR,
    /// JAVA_TOOL_OPTIONS, PYTHONUSERBASE, LANG, LC_ALL, IFS, or PATHEXT overrides.
    #[test]
    fn ut_pap_241_blocks_bootstrap_directory_path_locale_and_shell_env_overrides() {
        for forbidden in [
            "PATH",
            "path",
            "PATHEXT",
            "HOME",
            "USERPROFILE",
            "TMPDIR",
            "TEMP",
            "TMP",
            "XDG_CONFIG_HOME",
            "xdg_cache_home",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "LANG",
            "LC_ALL",
            "ZDOTDIR",
            "JAVA_TOOL_OPTIONS",
            "JDK_JAVA_OPTIONS",
            "PYTHONUSERBASE",
            "PYTHONINSPECT",
            "IFS",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "COMSPEC",
            "APPDATA",
            "LOCALAPPDATA",
            "HOMEDRIVE",
            "HOMEPATH",
        ] {
            let parsed = entries(parse(config(json!({
                "bad": {
                    "type": "stdio",
                    "command": "node",
                    "env": { forbidden: "/tmp/override" }
                }
            }))));
            assert!(
                matches!(&parsed[0].outcome, McpEntryOutcome::Invalid(diag) if diag.message == "environment variable is reserved by Papyrus"),
                "expected {forbidden} to be rejected as reserved, got {:?}",
                parsed[0].outcome
            );
        }

        let allowed = entries(parse(config(json!({
            "good": {
                "type": "stdio",
                "command": "node",
                "env": { "DEBUG": "1", "API_URL": "https://api.example.test" }
            }
        }))));
        assert!(matches!(
            allowed[0].outcome,
            McpEntryOutcome::SupportedStdio(_)
        ));
    }
}
