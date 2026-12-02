use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::plugins::package::PluginManifest;

pub const PAPYRUS_EXTENSION_NAMESPACE: &str = "com.papyrus.app";
const EXTENSION_FIELDS: &[&str] = &["credentials", "oauth"];
const CREDENTIAL_FIELDS: &[&str] = &[
    "server",
    "id",
    "label",
    "description",
    "required",
    "target_env",
    "target_header",
    "bearer",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialSource {
    Declared,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialDescriptor {
    pub server_id: String,
    pub credential_id: String,
    pub label: String,
    pub description: Option<String>,
    pub required: bool,
    pub target_env: String,
    pub target_header: Option<String>,
    pub bearer: bool,
    pub source: CredentialSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PapyrusExtensionDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PapyrusExtensionValidation {
    pub declared: bool,
    pub credentials: Vec<CredentialDescriptor>,
    pub diagnostic: Option<PapyrusExtensionDiagnostic>,
}

impl PapyrusExtensionValidation {
    pub fn is_valid(&self) -> bool {
        self.diagnostic.is_none()
    }
}

pub fn parse_papyrus_extension(
    manifest: &PluginManifest,
    server_ids: &BTreeSet<String>,
) -> PapyrusExtensionValidation {
    let Some(extension) = manifest.extensions.get(PAPYRUS_EXTENSION_NAMESPACE) else {
        return PapyrusExtensionValidation {
            declared: false,
            credentials: Vec::new(),
            diagnostic: None,
        };
    };
    let invalid = |code: &str, path: String, message: String| PapyrusExtensionValidation {
        declared: true,
        credentials: Vec::new(),
        diagnostic: Some(PapyrusExtensionDiagnostic {
            code: code.to_string(),
            path,
            message,
        }),
    };
    if let Some(field) = unknown_field(extension, EXTENSION_FIELDS) {
        return invalid(
            "credentials.extension.unknown_field",
            format!("plugin.json/extensions/{PAPYRUS_EXTENSION_NAMESPACE}/{field}"),
            format!("unknown Papyrus extension field '{field}'"),
        );
    }
    if let Some(oauth) = extension.get("oauth") {
        let Some(servers) = oauth.as_object() else {
            return invalid(
                "oauth.object",
                "oauth".into(),
                "oauth must map server identities to client configuration".into(),
            );
        };
        for (server, value) in servers {
            if !server_ids.contains(server) {
                return invalid(
                    "oauth.server",
                    format!("oauth/{server}"),
                    "OAuth configuration references an unknown server".into(),
                );
            }
            let Ok(config) =
                serde_json::from_value::<crate::plugins::mcp::oauth::OAuthConfig>(value.clone())
            else {
                return invalid(
                    "oauth.configuration",
                    format!("oauth/{server}"),
                    "Invalid OAuth client configuration".into(),
                );
            };
            if config
                .client_id
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 2048)
                || (config.client_id.is_some() && config.client_metadata_url.is_some())
                || config.client_metadata_url.as_ref().is_some_and(|v| {
                    reqwest::Url::parse(v)
                        .map(|url| {
                            url.scheme() != "https"
                                || url.host_str().is_none()
                                || !url.username().is_empty()
                                || url.password().is_some()
                                || url.fragment().is_some()
                        })
                        .unwrap_or(true)
                })
            {
                return invalid(
                    "oauth.configuration",
                    format!("oauth/{server}"),
                    "Choose one non-empty client identity or HTTPS client metadata URL".into(),
                );
            }
        }
    }
    let Some(value) = extension.get("credentials") else {
        return PapyrusExtensionValidation {
            declared: true,
            credentials: Vec::new(),
            diagnostic: None,
        };
    };
    let Some(entries) = value.as_array() else {
        return invalid(
            "credentials.array",
            format!("plugin.json/extensions/{PAPYRUS_EXTENSION_NAMESPACE}/credentials"),
            "credentials must be an array".to_string(),
        );
    };
    let mut credentials = Vec::with_capacity(entries.len());
    let mut identities = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for (index, value) in entries.iter().enumerate() {
        let base =
            format!("plugin.json/extensions/{PAPYRUS_EXTENSION_NAMESPACE}/credentials/{index}");
        let Some(object) = value.as_object() else {
            return invalid(
                "credentials.object",
                base,
                "credential descriptor must be an object".to_string(),
            );
        };
        if let Some(field) = unknown_field(object, CREDENTIAL_FIELDS) {
            return invalid(
                "credentials.unknown_field",
                format!("{base}/{field}"),
                format!("unknown credential field '{field}'"),
            );
        }
        let server_id = match required_string(object, "server") {
            Ok(value) => value,
            Err(message) => {
                return invalid("credentials.server", format!("{base}/server"), message)
            }
        };
        if !server_ids.contains(&server_id) {
            return invalid(
                "credentials.server.unknown",
                format!("{base}/server"),
                format!("credential references unknown MCP server '{server_id}'"),
            );
        }
        let credential_id = match required_string(object, "id") {
            Ok(value) => value,
            Err(message) => return invalid("credentials.id", format!("{base}/id"), message),
        };
        if !valid_credential_id(&credential_id) {
            return invalid(
                "credentials.id",
                format!("{base}/id"),
                "id must be 1-64 lowercase ASCII letters, digits, hyphens, or periods; start and end alphanumeric; and contain neither '--' nor '..'".to_string(),
            );
        }
        let label = match required_string(object, "label") {
            Ok(value) => value,
            Err(message) => return invalid("credentials.label", format!("{base}/label"), message),
        };
        if !(1..=128).contains(&label.chars().count()) {
            return invalid(
                "credentials.label",
                format!("{base}/label"),
                "label must contain 1-128 characters".to_string(),
            );
        }
        let description = match optional_string(object, "description") {
            Ok(value) => value,
            Err(message) => {
                return invalid(
                    "credentials.description",
                    format!("{base}/description"),
                    message,
                );
            }
        };
        if description
            .as_ref()
            .is_some_and(|value| value.chars().count() > 512)
        {
            return invalid(
                "credentials.description",
                format!("{base}/description"),
                "description must contain at most 512 characters".to_string(),
            );
        }
        let required = match object.get("required").and_then(Value::as_bool) {
            Some(value) => value,
            None => {
                return invalid(
                    "credentials.required",
                    format!("{base}/required"),
                    "required must be a boolean".to_string(),
                );
            }
        };
        let target_header = match optional_string(object, "target_header") {
            Ok(value) => value,
            Err(message) => return invalid("credentials.target_header", base.clone(), message),
        };
        if target_header.as_ref().is_some_and(|name| {
            name.len() > 128
                || reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_err()
                || crate::plugins::mcp::remote::reserved_header(name)
        }) {
            return invalid(
                "credentials.target_header",
                base.clone(),
                "Invalid or reserved HTTP header target".into(),
            );
        }
        if target_header.is_some() && object.contains_key("target_env") {
            return invalid(
                "credentials.target",
                base.clone(),
                "Choose one credential delivery target".into(),
            );
        }
        let bearer = match object.get("bearer") {
            None => false,
            Some(Value::Bool(value)) => *value,
            _ => {
                return invalid(
                    "credentials.bearer",
                    base.clone(),
                    "bearer must be a boolean".into(),
                )
            }
        };
        if bearer
            && !target_header
                .as_ref()
                .is_some_and(|h| h.eq_ignore_ascii_case("authorization"))
        {
            return invalid(
                "credentials.bearer",
                base.clone(),
                "Bearer delivery requires the Authorization header".into(),
            );
        }
        let target_env = if target_header.is_some() {
            String::new()
        } else {
            match required_string(object, "target_env") {
                Ok(value) => value,
                Err(message) => {
                    return invalid(
                        "credentials.target_env",
                        format!("{base}/target_env"),
                        message,
                    );
                }
            }
        };
        if target_header.is_none() && (!valid_target_env(&target_env) || target_env.len() > 128) {
            return invalid(
                "credentials.target_env",
                format!("{base}/target_env"),
                "target_env must be 1-128 ASCII letters, digits, or underscores and begin with a letter or underscore".to_string(),
            );
        }
        if reserved_target(&target_env) {
            return invalid(
                "credentials.target_env.reserved",
                format!("{base}/target_env"),
                "PLUGIN_ROOT and PLUGIN_DATA are reserved".to_string(),
            );
        }
        if !identities.insert((server_id.clone(), credential_id.clone())) {
            return invalid(
                "credentials.duplicate_id",
                base,
                "duplicate credential id within one MCP server".to_string(),
            );
        }
        let target_key = target_header
            .as_ref()
            .map(|h| format!("header:{}", h.to_ascii_lowercase()))
            .unwrap_or_else(|| equivalent_name(&target_env));
        if !targets.insert((server_id.clone(), target_key)) {
            return invalid(
                "credentials.duplicate_target",
                base,
                "duplicate credential target within one MCP server".to_string(),
            );
        }
        credentials.push(CredentialDescriptor {
            server_id,
            credential_id,
            label,
            description,
            required,
            target_env,
            target_header,
            bearer,
            source: CredentialSource::Declared,
        });
    }
    credentials.sort_by(|left, right| {
        (&left.server_id, &left.credential_id).cmp(&(&right.server_id, &right.credential_id))
    });
    PapyrusExtensionValidation {
        declared: true,
        credentials,
        diagnostic: None,
    }
}

pub fn manual_binding(
    server_ids: &BTreeSet<String>,
    server_id: &str,
    credential_id: &str,
    label: &str,
    target_env: &str,
) -> Result<CredentialDescriptor, PapyrusExtensionDiagnostic> {
    let path = "manual-credential";
    if !server_ids.contains(server_id) {
        return Err(diagnostic(
            "credentials.server.unknown",
            path,
            "manual credential must reference an existing MCP server",
        ));
    }
    if !valid_credential_id(credential_id) {
        return Err(diagnostic(
            "credentials.id",
            path,
            "manual credential id is invalid",
        ));
    }
    if !(1..=128).contains(&label.chars().count()) {
        return Err(diagnostic(
            "credentials.label",
            path,
            "manual credential label must contain 1-128 characters",
        ));
    }
    if !valid_target_env(target_env) || target_env.len() > 128 || reserved_target(target_env) {
        return Err(diagnostic(
            "credentials.target_env",
            path,
            "manual credential target is invalid or reserved",
        ));
    }
    Ok(CredentialDescriptor {
        server_id: server_id.to_string(),
        credential_id: credential_id.to_string(),
        label: label.to_string(),
        description: None,
        required: false,
        target_env: target_env.to_string(),
        target_header: None,
        bearer: false,
        source: CredentialSource::Manual,
    })
}

fn required_string(object: &Map<String, Value>, field: &str) -> Result<String, String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("{field} must be a non-empty string"))
}

fn optional_string(object: &Map<String, Value>, field: &str) -> Result<Option<String>, String> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("{field} must be a string")),
    }
}

fn unknown_field<'a>(object: &'a Map<String, Value>, allowed: &[&str]) -> Option<&'a str> {
    object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
        .map(String::as_str)
}

fn valid_credential_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes
            .last()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        })
        && !value.contains("--")
        && !value.contains("..")
}

pub(crate) fn valid_target_env(value: &str) -> bool {
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
        && bytes.all(|byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

pub(crate) fn reserved_target(value: &str) -> bool {
    let upper = value.to_ascii_uppercase();
    crate::plugins::mcp::reserved_environment_name(value)
        || matches!(
            upper.as_str(),
            "HOME"
                | "PATH"
                | "TMPDIR"
                | "TEMP"
                | "TMP"
                | "USERPROFILE"
                | "XDG_CONFIG_HOME"
                | "XDG_CACHE_HOME"
                | "XDG_DATA_HOME"
                | "LANG"
                | "LC_ALL"
        )
        || upper.starts_with("PYTHON")
}

pub(crate) fn equivalent_name(value: &str) -> String {
    #[cfg(windows)]
    {
        value.to_ascii_uppercase()
    }
    #[cfg(not(windows))]
    {
        value.to_string()
    }
}

fn diagnostic(code: &str, path: &str, message: &str) -> PapyrusExtensionDiagnostic {
    PapyrusExtensionDiagnostic {
        code: code.to_string(),
        path: path.to_string(),
        message: message.to_string(),
    }
}
