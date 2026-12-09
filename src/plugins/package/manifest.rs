//! Agent Plugins 1.0.0 `plugin.json` validation (DET-PAP-192).

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{limits::MAX_PLUGIN_MANIFEST_BYTES, schema::PLUGIN_SCHEMA_ID};

const MANIFEST_PATH: &str = "plugin.json";
const ALLOWED_FIELDS: &[&str] = &[
    "$schema",
    "name",
    "version",
    "description",
    "author",
    "homepage",
    "repository",
    "license",
    "keywords",
    "extensions",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAuthor {
    pub name: Option<String>,
    pub email: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema: String,
    pub name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub license: Option<String>,
    pub keywords: Option<Vec<String>>,
    /// Foreign extension values are deliberately opaque to core validation.
    pub extensions: BTreeMap<String, Map<String, Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestSeverity {
    Warning,
    Fatal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDiagnostic {
    pub code: String,
    pub path: String,
    pub severity: ManifestSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestValidation {
    pub manifest: Option<PluginManifest>,
    pub diagnostics: Vec<ManifestDiagnostic>,
}

impl ManifestValidation {
    pub fn is_valid(&self) -> bool {
        self.manifest.is_some()
            && !self
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.severity == ManifestSeverity::Fatal)
    }
}

pub fn validate_manifest(root: &Path) -> ManifestValidation {
    let mut diagnostics = Vec::new();
    let canonical_root = match root.canonicalize() {
        Ok(root) if root.is_dir() => root,
        Ok(_) => {
            fatal(
                &mut diagnostics,
                "package.root.kind",
                ".",
                "plugin root is not a directory",
            );
            return invalid(diagnostics);
        }
        Err(error) => {
            fatal(
                &mut diagnostics,
                "package.root.unreadable",
                ".",
                format!("cannot resolve plugin root: {error}"),
            );
            return invalid(diagnostics);
        }
    };

    let manifest_path = root.join(MANIFEST_PATH);
    let canonical_manifest = match manifest_path.canonicalize() {
        Ok(path) => path,
        Err(error) => {
            fatal(
                &mut diagnostics,
                "manifest.missing",
                MANIFEST_PATH,
                format!("cannot resolve plugin.json: {error}"),
            );
            return invalid(diagnostics);
        }
    };
    if !canonical_manifest.starts_with(&canonical_root) {
        fatal(
            &mut diagnostics,
            "manifest.containment",
            MANIFEST_PATH,
            "plugin.json resolves outside the plugin root",
        );
        return invalid(diagnostics);
    }
    if !canonical_manifest.is_file() {
        fatal(
            &mut diagnostics,
            "manifest.kind",
            MANIFEST_PATH,
            "plugin.json is not a regular file",
        );
        return invalid(diagnostics);
    }

    let metadata = match crate::library_fs::metadata(&canonical_manifest) {
        Ok(metadata) => metadata,
        Err(error) => {
            fatal(
                &mut diagnostics,
                "manifest.unreadable",
                MANIFEST_PATH,
                format!("cannot inspect plugin.json: {error}"),
            );
            return invalid(diagnostics);
        }
    };
    if metadata.len() > MAX_PLUGIN_MANIFEST_BYTES {
        fatal(
            &mut diagnostics,
            "manifest.too_large",
            MANIFEST_PATH,
            format!(
                "plugin.json is {} bytes; the maximum is {MAX_PLUGIN_MANIFEST_BYTES}",
                metadata.len()
            ),
        );
        return invalid(diagnostics);
    }

    let bytes = match crate::library_fs::read(&canonical_manifest) {
        Ok(bytes) => bytes,
        Err(error) => {
            fatal(
                &mut diagnostics,
                "manifest.unreadable",
                MANIFEST_PATH,
                format!("cannot read plugin.json: {error}"),
            );
            return invalid(diagnostics);
        }
    };
    validate_manifest_bytes_inner(&bytes, diagnostics)
}

pub(crate) fn validate_manifest_bytes(bytes: &[u8]) -> ManifestValidation {
    let mut diagnostics = Vec::new();
    if bytes.len() as u64 > MAX_PLUGIN_MANIFEST_BYTES {
        fatal(
            &mut diagnostics,
            "manifest.too_large",
            MANIFEST_PATH,
            format!(
                "plugin.json is {} bytes; the maximum is {MAX_PLUGIN_MANIFEST_BYTES}",
                bytes.len()
            ),
        );
        return invalid(diagnostics);
    }
    validate_manifest_bytes_inner(bytes, diagnostics)
}

fn validate_manifest_bytes_inner(
    bytes: &[u8],
    mut diagnostics: Vec<ManifestDiagnostic>,
) -> ManifestValidation {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            fatal(
                &mut diagnostics,
                "manifest.utf8",
                MANIFEST_PATH,
                format!("plugin.json is not UTF-8: {error}"),
            );
            return invalid(diagnostics);
        }
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            fatal(
                &mut diagnostics,
                "manifest.json",
                MANIFEST_PATH,
                format!("plugin.json is not valid JSON: {error}"),
            );
            return invalid(diagnostics);
        }
    };
    let Some(object) = value.as_object() else {
        fatal(
            &mut diagnostics,
            "manifest.object",
            MANIFEST_PATH,
            "plugin.json must contain one top-level object",
        );
        return invalid(diagnostics);
    };

    for key in object
        .keys()
        .filter(|key| !ALLOWED_FIELDS.contains(&key.as_str()))
    {
        warning(
            &mut diagnostics,
            "manifest.unknown_field",
            format!("{MANIFEST_PATH}/{key}"),
            format!("unknown top-level field '{key}' was ignored"),
        );
    }

    let schema = required_string(object, "$schema", &mut diagnostics);
    if let Some(schema) = schema.as_deref() {
        if schema != PLUGIN_SCHEMA_ID {
            fatal(
                &mut diagnostics,
                "manifest.schema.unsupported",
                format!("{MANIFEST_PATH}/$schema"),
                format!("unsupported Agent Plugins schema '{schema}'"),
            );
        }
    }
    let name = required_string(object, "name", &mut diagnostics);
    if let Some(name) = name.as_deref() {
        if !valid_plugin_name(name) {
            fatal(
                &mut diagnostics,
                "manifest.name",
                format!("{MANIFEST_PATH}/name"),
                "name must be 1-64 lowercase ASCII letters, digits, hyphens, or periods; start and end alphanumeric; and contain neither '--' nor '..'",
            );
        }
    }

    let version = optional_string(object, "version", &mut diagnostics);
    let description = optional_string(object, "description", &mut diagnostics);
    let homepage = optional_string(object, "homepage", &mut diagnostics);
    let repository = optional_string(object, "repository", &mut diagnostics);
    let license = optional_string(object, "license", &mut diagnostics);
    let author = parse_author(object.get("author"), &mut diagnostics);
    let keywords = parse_keywords(object.get("keywords"), &mut diagnostics);
    let extensions = parse_extensions(object.get("extensions"), &mut diagnostics);

    if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == ManifestSeverity::Fatal)
    {
        return invalid(diagnostics);
    }

    ManifestValidation {
        manifest: Some(PluginManifest {
            schema: schema.expect("validated required schema"),
            name: name.expect("validated required name"),
            version,
            description,
            author,
            homepage,
            repository,
            license,
            keywords,
            extensions,
        }),
        diagnostics,
    }
}

fn required_string(
    object: &Map<String, Value>,
    field: &str,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> Option<String> {
    match object.get(field) {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(_) => {
            fatal(
                diagnostics,
                "manifest.required",
                format!("{MANIFEST_PATH}/{field}"),
                format!("required field '{field}' must be a non-empty string"),
            );
            None
        }
        None => {
            fatal(
                diagnostics,
                "manifest.required",
                format!("{MANIFEST_PATH}/{field}"),
                format!("required field '{field}' is missing"),
            );
            None
        }
    }
}

fn optional_string(
    object: &Map<String, Value>,
    field: &str,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> Option<String> {
    match object.get(field) {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            fatal(
                diagnostics,
                "manifest.type",
                format!("{MANIFEST_PATH}/{field}"),
                format!("field '{field}' must be a string"),
            );
            None
        }
    }
}

fn parse_author(
    value: Option<&Value>,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> Option<PluginAuthor> {
    let value = value?;
    let Some(object) = value.as_object() else {
        fatal(
            diagnostics,
            "manifest.author.type",
            format!("{MANIFEST_PATH}/author"),
            "author must be an object",
        );
        return None;
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "name" | "email" | "url") {
            fatal(
                diagnostics,
                "manifest.author.unknown_field",
                format!("{MANIFEST_PATH}/author/{key}"),
                format!("unknown author field '{key}'"),
            );
        }
    }
    Some(PluginAuthor {
        name: optional_string_at(object, "name", "author", diagnostics),
        email: optional_string_at(object, "email", "author", diagnostics),
        url: optional_string_at(object, "url", "author", diagnostics),
    })
}

fn optional_string_at(
    object: &Map<String, Value>,
    field: &str,
    parent: &str,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> Option<String> {
    match object.get(field) {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => {
            fatal(
                diagnostics,
                "manifest.type",
                format!("{MANIFEST_PATH}/{parent}/{field}"),
                format!("field '{parent}.{field}' must be a string"),
            );
            None
        }
    }
}

fn parse_keywords(
    value: Option<&Value>,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> Option<Vec<String>> {
    let value = value?;
    let Some(items) = value.as_array() else {
        fatal(
            diagnostics,
            "manifest.keywords.type",
            format!("{MANIFEST_PATH}/keywords"),
            "keywords must be an array of strings",
        );
        return None;
    };
    let mut keywords = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(value) => keywords.push(value.clone()),
            _ => fatal(
                diagnostics,
                "manifest.keywords.item_type",
                format!("{MANIFEST_PATH}/keywords/{index}"),
                "each keyword must be a string",
            ),
        }
    }
    Some(keywords)
}

fn parse_extensions(
    value: Option<&Value>,
    diagnostics: &mut Vec<ManifestDiagnostic>,
) -> BTreeMap<String, Map<String, Value>> {
    let Some(value) = value else {
        return BTreeMap::new();
    };
    let Some(object) = value.as_object() else {
        warning(
            diagnostics,
            "manifest.extensions.ignored",
            format!("{MANIFEST_PATH}/extensions"),
            "non-object extensions field was ignored",
        );
        return BTreeMap::new();
    };
    let mut extensions = BTreeMap::new();
    for (namespace, value) in object {
        match value.as_object() {
            Some(value) => {
                extensions.insert(namespace.clone(), value.clone());
            }
            None => fatal(
                diagnostics,
                "manifest.extensions.namespace_type",
                format!("{MANIFEST_PATH}/extensions/{namespace}"),
                format!("extension namespace '{namespace}' must contain an object"),
            ),
        }
    }
    extensions
}

fn valid_plugin_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.contains("--") || name.contains("..") {
        return false;
    }
    let bytes = name.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'.')
        })
}

fn warning(
    diagnostics: &mut Vec<ManifestDiagnostic>,
    code: impl Into<String>,
    path: impl Into<String>,
    message: impl Into<String>,
) {
    diagnostics.push(ManifestDiagnostic {
        code: code.into(),
        path: path.into(),
        severity: ManifestSeverity::Warning,
        message: message.into(),
    });
}

fn fatal(
    diagnostics: &mut Vec<ManifestDiagnostic>,
    code: impl Into<String>,
    path: impl Into<String>,
    message: impl Into<String>,
) {
    diagnostics.push(ManifestDiagnostic {
        code: code.into(),
        path: path.into(),
        severity: ManifestSeverity::Fatal,
        message: message.into(),
    });
}

fn invalid(diagnostics: Vec<ManifestDiagnostic>) -> ManifestValidation {
    ManifestValidation {
        manifest: None,
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_manifest(root: &Path, value: &Value) {
        crate::library_fs::create_dir_all(root).unwrap();
        crate::library_fs::write(root.join(MANIFEST_PATH), serde_json::to_vec(value).unwrap())
            .unwrap();
    }

    fn minimal() -> Value {
        json!({"$schema": PLUGIN_SCHEMA_ID, "name": "example.plugin"})
    }

    // CONFORMANCE: REQ-PAP-041 / UT-PAP-239
    // COUNTEREXAMPLE: A conforming field is discarded, a documented warning
    // rejects the package, or opaque extension contents are interpreted.
    #[test]
    fn ut_pap_239_manifest_projects_every_field_and_exception() {
        let temp = tempfile::TempDir::new().unwrap();
        write_manifest(
            temp.path(),
            &json!({
                "$schema": PLUGIN_SCHEMA_ID,
                "name": "example.plugin",
                "version": "",
                "description": "",
                "author": {"name": "", "email": "a@example.test", "url": "not-a-url"},
                "homepage": "not-a-url",
                "repository": "",
                "license": "",
                "keywords": ["", "review"],
                "extensions": {
                    "org.example.foreign": {"arbitrary": [1, false, null], "nested": {"x": 1}}
                },
                "unknown": {"must": "be ignored"}
            }),
        );
        let result = validate_manifest(temp.path());
        assert!(result.is_valid(), "{:#?}", result.diagnostics);
        let manifest = result.manifest.unwrap();
        assert_eq!(manifest.schema, PLUGIN_SCHEMA_ID);
        assert_eq!(manifest.name, "example.plugin");
        assert_eq!(manifest.version.as_deref(), Some(""));
        assert_eq!(manifest.description.as_deref(), Some(""));
        assert_eq!(
            manifest.author,
            Some(PluginAuthor {
                name: Some(String::new()),
                email: Some("a@example.test".into()),
                url: Some("not-a-url".into()),
            })
        );
        assert_eq!(manifest.homepage.as_deref(), Some("not-a-url"));
        assert_eq!(manifest.repository.as_deref(), Some(""));
        assert_eq!(manifest.license.as_deref(), Some(""));
        assert_eq!(
            manifest.keywords,
            Some(vec![String::new(), "review".into()])
        );
        assert_eq!(
            manifest.extensions["org.example.foreign"]["arbitrary"],
            json!([1, false, null])
        );
        assert_eq!(result.diagnostics.len(), 1);
        assert_eq!(result.diagnostics[0].code, "manifest.unknown_field");
        assert_eq!(result.diagnostics[0].path, "plugin.json/unknown");
        assert_eq!(result.diagnostics[0].severity, ManifestSeverity::Warning);

        write_manifest(
            temp.path(),
            &json!({"$schema": PLUGIN_SCHEMA_ID, "name": "minimal", "extensions": false}),
        );
        let ignored = validate_manifest(temp.path());
        assert!(ignored.is_valid());
        assert!(ignored.manifest.unwrap().extensions.is_empty());
        assert_eq!(ignored.diagnostics[0].code, "manifest.extensions.ignored");
        assert_eq!(ignored.diagnostics[0].severity, ManifestSeverity::Warning);
    }

    // CONFORMANCE: REQ-PAP-041 / UT-PAP-239
    // COUNTEREXAMPLE: An unsupported schema, malformed core value, escaping
    // manifest, or invalid extension namespace can still produce a manifest.
    #[test]
    fn ut_pap_239_manifest_rejects_every_fatal_boundary() {
        let cases = [
            (json!({"name": "valid"}), "manifest.required"),
            (
                json!({"$schema": "https://example.test/schema", "name": "valid"}),
                "manifest.schema.unsupported",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "Bad"}),
                "manifest.name",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "a--b"}),
                "manifest.name",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "valid", "version": 1}),
                "manifest.type",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "valid", "author": {"org": "x"}}),
                "manifest.author.unknown_field",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "valid", "author": {"name": false}}),
                "manifest.type",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "valid", "keywords": ["ok", 1]}),
                "manifest.keywords.item_type",
            ),
            (
                json!({"$schema": PLUGIN_SCHEMA_ID, "name": "valid", "extensions": {"org.example": false}}),
                "manifest.extensions.namespace_type",
            ),
        ];
        for (value, expected_code) in cases {
            let temp = tempfile::TempDir::new().unwrap();
            write_manifest(temp.path(), &value);
            let result = validate_manifest(temp.path());
            assert!(!result.is_valid(), "unexpected valid manifest: {value}");
            assert!(result.manifest.is_none());
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|item| item.code == expected_code),
                "missing {expected_code}: {:#?}",
                result.diagnostics
            );
        }

        let missing = tempfile::TempDir::new().unwrap();
        assert_eq!(
            validate_manifest(missing.path()).diagnostics[0].code,
            "manifest.missing"
        );

        let not_root = tempfile::NamedTempFile::new().unwrap();
        assert_eq!(
            validate_manifest(not_root.path()).diagnostics[0].code,
            "package.root.kind"
        );

        let malformed = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(malformed.path().join(MANIFEST_PATH), b"{").unwrap();
        assert_eq!(
            validate_manifest(malformed.path()).diagnostics[0].code,
            "manifest.json"
        );

        let non_utf8 = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(non_utf8.path().join(MANIFEST_PATH), [0xff]).unwrap();
        assert_eq!(
            validate_manifest(non_utf8.path()).diagnostics[0].code,
            "manifest.utf8"
        );

        let non_object = tempfile::TempDir::new().unwrap();
        write_manifest(non_object.path(), &json!([]));
        assert_eq!(
            validate_manifest(non_object.path()).diagnostics[0].code,
            "manifest.object"
        );

        let too_large = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(
            too_large.path().join(MANIFEST_PATH),
            vec![b' '; MAX_PLUGIN_MANIFEST_BYTES as usize + 1],
        )
        .unwrap();
        assert_eq!(
            validate_manifest(too_large.path()).diagnostics[0].code,
            "manifest.too_large"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_239_manifest_symlink_must_remain_contained() {
        use std::os::unix::fs::symlink;

        let package = tempfile::TempDir::new().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        crate::library_fs::write(outside.path(), serde_json::to_vec(&minimal()).unwrap()).unwrap();
        symlink(outside.path(), package.path().join(MANIFEST_PATH)).unwrap();
        let escaped = validate_manifest(package.path());
        assert_eq!(escaped.diagnostics[0].code, "manifest.containment");

        let contained = package.path().join("contained.json");
        crate::library_fs::write(&contained, serde_json::to_vec(&minimal()).unwrap()).unwrap();
        crate::library_fs::remove_file(package.path().join(MANIFEST_PATH)).unwrap();
        symlink("contained.json", package.path().join(MANIFEST_PATH)).unwrap();
        assert!(validate_manifest(package.path()).is_valid());
    }
}
