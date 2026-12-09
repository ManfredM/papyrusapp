use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

use crate::plugins::package::limits::MAX_SKILL_MANIFEST_BYTES;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SkillRoute {
    pub installation_id: String,
    pub content_id: String,
    pub directory_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillResourceKind {
    Script,
    Reference,
    Asset,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillResourceDescriptor {
    pub relative_path: String,
    pub kind: SkillResourceKind,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    pub fatal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDescriptor {
    pub route: SkillRoute,
    pub plugin_name: String,
    pub plugin_version: Option<String>,
    pub directory_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub allowed_tools: Option<String>,
    pub unknown_fields: Vec<String>,
    pub valid: bool,
    pub preferred_enabled: bool,
    pub effective_enabled: bool,
    pub preview: String,
    pub resources: Vec<SkillResourceDescriptor>,
    pub diagnostics: Vec<SkillDiagnostic>,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMap<String, String>,
    pub allowed_tools: Option<String>,
    pub unknown_fields: Vec<String>,
    pub diagnostics: Vec<SkillDiagnostic>,
}

impl ParsedFrontmatter {
    pub fn valid(&self) -> bool {
        !self.diagnostics.iter().any(|diagnostic| diagnostic.fatal)
    }
}

pub(super) fn read_frontmatter_only(path: &Path) -> ParsedFrontmatter {
    let metadata = match crate::library_fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return one_error(
                "skill.manifest.unreadable",
                path,
                format!("cannot inspect SKILL.md: {error}"),
            );
        }
    };
    if metadata.len() > MAX_SKILL_MANIFEST_BYTES {
        return one_error(
            "skill.manifest.too_large",
            path,
            format!(
                "SKILL.md is {} bytes; the maximum is {MAX_SKILL_MANIFEST_BYTES}",
                metadata.len()
            ),
        );
    }
    let file = match crate::library_fs::File::open(path) {
        Ok(file) => file,
        Err(error) => {
            return one_error(
                "skill.manifest.unreadable",
                path,
                format!("cannot open SKILL.md: {error}"),
            );
        }
    };
    read_frontmatter_from_reader(path, BufReader::new(file))
}

pub(crate) fn read_frontmatter_str(path: &Path, text: &str) -> ParsedFrontmatter {
    if text.len() as u64 > MAX_SKILL_MANIFEST_BYTES {
        return one_error(
            "skill.manifest.too_large",
            path,
            format!(
                "SKILL.md is {} bytes; the maximum is {MAX_SKILL_MANIFEST_BYTES}",
                text.len()
            ),
        );
    }
    read_frontmatter_from_reader(path, std::io::Cursor::new(text.as_bytes()))
}

fn read_frontmatter_from_reader(path: &Path, mut reader: impl BufRead) -> ParsedFrontmatter {
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(_) if trim_line_end(&line) == "---" => {}
        Ok(_) => {
            return one_error(
                "skill.frontmatter.open",
                path,
                "SKILL.md must begin with an exact '---' line",
            );
        }
        Err(error) => {
            return one_error(
                "skill.manifest.utf8",
                path,
                format!("cannot decode SKILL.md frontmatter as UTF-8: {error}"),
            );
        }
    }

    let mut yaml = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => {
                return one_error(
                    "skill.frontmatter.close",
                    path,
                    "SKILL.md frontmatter has no closing '---' line",
                );
            }
            Ok(_) if trim_line_end(&line) == "---" => break,
            Ok(_) => {
                yaml.push_str(&line);
                if yaml.len() as u64 > MAX_SKILL_MANIFEST_BYTES {
                    return one_error(
                        "skill.frontmatter.too_large",
                        path,
                        "SKILL.md frontmatter exceeds the manifest bound",
                    );
                }
            }
            Err(error) => {
                return one_error(
                    "skill.manifest.utf8",
                    path,
                    format!("cannot decode SKILL.md frontmatter as UTF-8: {error}"),
                );
            }
        }
    }

    let value: Value = match serde_yaml::from_str(&yaml) {
        Ok(value) => value,
        Err(error) => {
            return one_error(
                "skill.frontmatter.yaml",
                path,
                format!("invalid YAML frontmatter: {error}"),
            );
        }
    };
    let Value::Mapping(mapping) = value else {
        return one_error(
            "skill.frontmatter.mapping",
            path,
            "SKILL.md frontmatter must be a YAML mapping",
        );
    };
    parse_mapping(path, &mapping)
}

fn parse_mapping(path: &Path, mapping: &Mapping) -> ParsedFrontmatter {
    let mut parsed = ParsedFrontmatter::default();
    let mut fields = BTreeMap::<String, &Value>::new();
    for (key, value) in mapping {
        let Some(key) = key.as_str() else {
            parsed.diagnostics.push(diagnostic(
                "skill.frontmatter.key_type",
                path,
                "frontmatter keys must be strings",
                true,
            ));
            continue;
        };
        fields.insert(key.to_string(), value);
    }

    parsed.name = required_scalar(path, &fields, "name", &mut parsed.diagnostics);
    parsed.description = required_scalar(path, &fields, "description", &mut parsed.diagnostics);
    parsed.license = optional_scalar(path, &fields, "license", &mut parsed.diagnostics);
    parsed.compatibility = optional_scalar(path, &fields, "compatibility", &mut parsed.diagnostics);
    parsed.allowed_tools = optional_scalar(path, &fields, "allowed-tools", &mut parsed.diagnostics);
    parsed.metadata = parse_metadata(
        path,
        fields.get("metadata").copied(),
        &mut parsed.diagnostics,
    );

    for key in fields.keys() {
        if !matches!(
            key.as_str(),
            "name" | "description" | "license" | "compatibility" | "metadata" | "allowed-tools"
        ) {
            parsed.unknown_fields.push(key.clone());
            parsed.diagnostics.push(diagnostic(
                "skill.frontmatter.unknown_field",
                path,
                format!("unknown frontmatter field '{key}' has no Papyrus semantics"),
                false,
            ));
        }
    }

    if let Some(name) = parsed.name.as_deref() {
        if !valid_skill_name(name) {
            parsed.diagnostics.push(diagnostic(
                "skill.name",
                path,
                "name must be 1-64 lowercase ASCII letters, digits, or hyphens; start and end alphanumeric; and contain no '--'",
                true,
            ));
        }
    }
    if let Some(description) = parsed.description.as_deref() {
        if !(1..=1024).contains(&description.chars().count()) {
            parsed.diagnostics.push(diagnostic(
                "skill.description.length",
                path,
                "description must contain 1-1024 characters",
                true,
            ));
        }
    }
    if let Some(compatibility) = parsed.compatibility.as_deref() {
        if !(1..=500).contains(&compatibility.chars().count()) {
            parsed.diagnostics.push(diagnostic(
                "skill.compatibility.length",
                path,
                "compatibility must contain 1-500 characters when present",
                true,
            ));
        }
    }
    parsed
}

fn required_scalar(
    path: &Path,
    fields: &BTreeMap<String, &Value>,
    field: &str,
    diagnostics: &mut Vec<SkillDiagnostic>,
) -> Option<String> {
    match fields.get(field).copied() {
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            diagnostics.push(diagnostic(
                "skill.frontmatter.type",
                path,
                format!("required field '{field}' must be a string"),
                true,
            ));
            None
        }
        None => {
            diagnostics.push(diagnostic(
                "skill.frontmatter.required",
                path,
                format!("required field '{field}' is missing"),
                true,
            ));
            None
        }
    }
}

fn optional_scalar(
    path: &Path,
    fields: &BTreeMap<String, &Value>,
    field: &str,
    diagnostics: &mut Vec<SkillDiagnostic>,
) -> Option<String> {
    match fields.get(field).copied() {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            diagnostics.push(diagnostic(
                "skill.frontmatter.type",
                path,
                format!("optional field '{field}' must be a string"),
                true,
            ));
            None
        }
    }
}

fn parse_metadata(
    path: &Path,
    value: Option<&Value>,
    diagnostics: &mut Vec<SkillDiagnostic>,
) -> BTreeMap<String, String> {
    let Some(value) = value else {
        return BTreeMap::new();
    };
    let Value::Mapping(mapping) = value else {
        diagnostics.push(diagnostic(
            "skill.metadata.type",
            path,
            "metadata must be a string-to-string mapping",
            true,
        ));
        return BTreeMap::new();
    };
    let mut metadata = BTreeMap::new();
    for (key, value) in mapping {
        match (key.as_str(), value.as_str()) {
            (Some(key), Some(value)) => {
                metadata.insert(key.to_string(), value.to_string());
            }
            _ => diagnostics.push(diagnostic(
                "skill.metadata.entry_type",
                path,
                "every metadata key and value must be a string",
                true,
            )),
        }
    }
    metadata
}

fn valid_skill_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.contains("--") {
        return false;
    }
    let bytes = name.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn trim_line_end(line: &str) -> &str {
    line.strip_suffix("\n")
        .unwrap_or(line)
        .strip_suffix("\r")
        .unwrap_or_else(|| line.strip_suffix("\n").unwrap_or(line))
}

fn one_error(code: &str, path: &Path, message: impl Into<String>) -> ParsedFrontmatter {
    ParsedFrontmatter {
        diagnostics: vec![diagnostic(code, path, message, true)],
        ..ParsedFrontmatter::default()
    }
}

pub(super) fn diagnostic(
    code: impl Into<String>,
    path: &Path,
    message: impl Into<String>,
    fatal: bool,
) -> SkillDiagnostic {
    SkillDiagnostic {
        code: code.into(),
        path: path.to_string_lossy().into_owned(),
        message: message.into(),
        fatal,
    }
}

pub(super) fn preview(description: Option<&str>) -> String {
    description.unwrap_or_default().chars().take(160).collect()
}
