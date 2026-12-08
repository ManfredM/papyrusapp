//! Design manager (SYS-PAP-004, DET-PAP-007): the catalogue of design
//! systems, loaded from the `designs/` directory at startup (DD-016,
//! REQ-PAP-027). Two package shapes: a flat `<id>.css` file is a style-only
//! design system; a directory `<id>/` with `design.yaml` + `styles.css` +
//! component templates is a full design system whose components the dialog
//! can compose from (REQ-PAP-028). Loading fails fast on anything malformed —
//! never a silent skip.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A reusable content element of a design system: a documented purpose and an
/// HTML template the dialog instantiates (structure and classes preserved).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Component {
    pub name: String,
    pub description: String,
    pub template: String,
    /// The template carries behavior (embedded script + data-* parameters,
    /// DD-017); instantiation adapts parameters, never the script.
    pub interactive: bool,
}

/// Component metadata as exposed by the API (no template payload).
#[derive(Debug, Clone, Serialize)]
pub struct ComponentInfo {
    pub name: String,
    pub description: String,
    pub interactive: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DesignInfo {
    pub name: String,
    pub label: String,
    pub description: String,
    pub components: Vec<ComponentInfo>,
}

#[derive(Debug)]
pub enum DesignError {
    UnknownDesign(String),
    InvalidInspection(String),
    /// Startup-time loading failure — names the offending path (REQ-PAP-027).
    Load(String),
}

impl std::fmt::Display for DesignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DesignError::UnknownDesign(name) => write!(f, "unknown design '{name}'"),
            DesignError::InvalidInspection(message) => {
                write!(f, "invalid style inspection: {message}")
            }
            DesignError::Load(msg) => write!(f, "cannot load design systems: {msg}"),
        }
    }
}

impl std::error::Error for DesignError {}

#[derive(Debug, Clone)]
struct DesignSystem {
    name: String,
    label: String,
    description: String,
    css: String,
    components: Vec<Component>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ShippedStyle {
    pub key: String,
    pub source_style_id: String,
    pub saved_version: u32,
    pub package_hash: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StyleShipment {
    schema_version: u32,
    pub generation_id: String,
    workspace_content: String,
    pub styles: Vec<ShippedStyle>,
}

/// Shape of a package's `design.yaml` manifest.
#[derive(Debug, Deserialize)]
struct Manifest {
    label: String,
    description: String,
    #[serde(default)]
    components: Vec<ManifestComponent>,
}

#[derive(Debug, Deserialize)]
struct ManifestComponent {
    name: String,
    description: String,
    file: String,
    #[serde(default)]
    interactive: bool,
}

#[derive(Debug, Clone)]
pub struct DesignCatalog {
    systems: Vec<DesignSystem>,
    shipment: Option<StyleShipment>,
    shipment_workspace: Option<String>,
    saved_example_html: Option<String>,
}

const DEFAULT_DESIGN: &str = "plain";

/// DET-PAP-007 / issue #366 L3: a manifest names a component file inside its
/// own package. A relative path of plain names only — no `..`, no root, no
/// prefix — and, once symlinks are resolved, still inside the package, the
/// same containment the skill assets have. A file that does not exist is left
/// to the read, which names it.
fn package_file(dir: &Path, file: &str) -> Result<std::path::PathBuf, &'static str> {
    use std::path::Component;
    let relative = Path::new(file);
    if file.is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("must be a path inside the design package");
    }
    let path = dir.join(relative);
    if let (Ok(root), Ok(resolved)) = (
        crate::library_fs::canonicalize(dir),
        crate::library_fs::canonicalize(&path),
    ) {
        if !resolved.starts_with(&root) {
            return Err("resolves outside the design package");
        }
    }
    Ok(path)
}

impl DesignCatalog {
    /// REQ-PAP-059/027 / DET-PAP-034: immutable resources belong to the
    /// running bundle; a persistent support copy is never shipment authority.
    pub fn load_for_launch(
        bundle: Option<&Path>,
        development_root: &Path,
    ) -> Result<Self, DesignError> {
        let Some(bundle) = bundle else {
            return Self::load(development_root);
        };
        Self::load_shipment(&bundle.join("Contents/Resources/designs"))
    }

    /// Load a packaged design shipment; its `shipment.json` manifest is
    /// required (macOS bundle resources and Windows package resources alike).
    pub fn load_shipment(root: &Path) -> Result<Self, DesignError> {
        let manifest = root.join("shipment.json");
        if !manifest.is_file() {
            return Err(DesignError::Load(format!(
                "required bundled shipment '{}' not found",
                manifest.display()
            )));
        }
        Self::load(root).map_err(|error| {
            DesignError::Load(format!("bundled designs '{}': {error}", root.display()))
        })
    }

    /// Add one verified immutable user package to an owned snapshot (REQ-PAP-317).
    pub(crate) fn add_published(
        &mut self,
        name: String,
        label: String,
        description: String,
        css: String,
        components: Vec<Component>,
    ) -> Result<(), DesignError> {
        if !name.starts_with("style-") || self.systems.iter().any(|s| s.name == name) {
            return Err(DesignError::Load(
                "published catalogue key collides with a design".into(),
            ));
        }
        self.systems.push(DesignSystem {
            name,
            label,
            description,
            css,
            components,
        });
        self.systems.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }
    /// Scan the designs directory once at startup (DET-PAP-007). Deterministic
    /// order (sorted by id); every malformed input is an explicit `Load` error.
    pub fn load(dir: &Path) -> Result<DesignCatalog, DesignError> {
        if !dir.is_dir() {
            return Err(DesignError::Load(format!(
                "designs directory '{}' not found",
                dir.display()
            )));
        }
        let mut entries: Vec<_> = crate::library_fs::read_dir(dir)
            .map_err(|e| DesignError::Load(format!("cannot read '{}': {e}", dir.display())))?
            .collect::<Result<_, _>>()
            .map_err(|e| DesignError::Load(format!("cannot read '{}': {e}", dir.display())))?;
        entries.sort_by_key(|e| e.file_name());

        let mut systems = Vec::new();
        for entry in entries {
            let path = entry.path();
            if path.is_file() && path.extension().is_some_and(|e| e == "css") {
                systems.push(Self::load_flat(&path)?);
            } else if path.is_dir() {
                systems.push(Self::load_package(&path)?);
            }
            // Anything else (stray files) is ignored — it is not a design shape.
        }
        if !systems.iter().any(|s| s.name == DEFAULT_DESIGN) {
            return Err(DesignError::Load(format!(
                "default design '{DEFAULT_DESIGN}' not found in '{}'",
                dir.display()
            )));
        }
        let shipment_path = dir.join("shipment.json");
        let (shipment, shipment_workspace, saved_example_html) = if shipment_path.exists() {
            let raw = crate::library_fs::read_to_string(&shipment_path).map_err(|e| {
                DesignError::Load(format!("cannot read '{}': {e}", shipment_path.display()))
            })?;
            let shipment: StyleShipment = serde_json::from_str(&raw).map_err(|e| {
                DesignError::Load(format!(
                    "invalid shipment '{}': {e}",
                    shipment_path.display()
                ))
            })?;
            if shipment.schema_version != 2
                || shipment.generation_id.len() != 32
                || !shipment
                    .generation_id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
                || shipment.workspace_content != "workspace-content.json"
            {
                return Err(DesignError::Load(format!(
                    "invalid shipment identity in '{}'",
                    shipment_path.display()
                )));
            }
            let keys: BTreeSet<_> = shipment.styles.iter().map(|style| &style.key).collect();
            let source_ids: BTreeSet<_> = shipment
                .styles
                .iter()
                .map(|style| &style.source_style_id)
                .collect();
            let catalogue_keys: BTreeSet<_> = systems.iter().map(|system| &system.name).collect();
            if keys.len() != shipment.styles.len()
                || source_ids.len() != shipment.styles.len()
                || keys != catalogue_keys
            {
                return Err(DesignError::Load(format!(
                    "shipment '{}' must map every design and source identity exactly once",
                    shipment_path.display()
                )));
            }
            for style in &shipment.styles {
                if style.saved_version == 0 {
                    return Err(DesignError::Load(format!(
                        "shipment saved version is zero for '{}'",
                        style.key
                    )));
                }
                let system = systems
                    .iter()
                    .find(|system| system.name == style.key)
                    .unwrap();
                if style.package_hash != package_hash(system)? {
                    return Err(DesignError::Load(format!(
                        "shipment package hash differs for '{}'",
                        style.key
                    )));
                }
            }
            let workspace_path = dir.join(&shipment.workspace_content);
            let workspace = crate::library_fs::read_to_string(&workspace_path).map_err(|e| {
                DesignError::Load(format!("cannot read '{}': {e}", workspace_path.display()))
            })?;
            let workspace_value: Value = serde_json::from_str(&workspace).map_err(|e| {
                DesignError::Load(format!(
                    "invalid shipment workspace '{}': {e}",
                    workspace_path.display()
                ))
            })?;
            let example_html = workspace_value
                .get("exampleHtml")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    DesignError::Load(format!(
                        "shipment workspace '{}' has no string exampleHtml",
                        workspace_path.display()
                    ))
                })?
                .to_owned();
            (Some(shipment), Some(workspace), Some(example_html))
        } else {
            (None, None, None)
        };
        let catalogue = DesignCatalog {
            systems,
            shipment,
            shipment_workspace,
            saved_example_html,
        };
        if catalogue.shipment.is_some() {
            crate::style_workspace::builtins::validate_shipment(&catalogue)
                .map_err(|error| DesignError::Load(error.to_string()))?;
        }
        Ok(catalogue)
    }

    /// Flat `<id>.css` → style-only design system. Label is the capitalized
    /// id; the description comes from the CSS's leading
    /// `/* Papyrus design: <id> — <text> */` comment when present.
    fn load_flat(path: &Path) -> Result<DesignSystem, DesignError> {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| DesignError::Load(format!("bad design file name '{}'", path.display())))?
            .to_string();
        let css = crate::library_fs::read_to_string(path)
            .map_err(|e| DesignError::Load(format!("cannot read '{}': {e}", path.display())))?;
        let description = css
            .lines()
            .next()
            .and_then(|l| l.split('—').nth(1))
            .map(|d| {
                let d = d.trim().trim_end_matches("*/").trim();
                let mut c = d.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "Style-only design".to_string());
        let mut label_chars = name.chars();
        let label = label_chars
            .next()
            .map(|f| f.to_uppercase().collect::<String>() + label_chars.as_str())
            .unwrap_or_default();
        Ok(DesignSystem {
            name,
            label,
            description,
            css,
            components: Vec::new(),
        })
    }

    /// Directory package: `design.yaml` + `styles.css` + component templates.
    fn load_package(dir: &Path) -> Result<DesignSystem, DesignError> {
        let name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| {
                DesignError::Load(format!("bad design directory name '{}'", dir.display()))
            })?
            .to_string();
        let manifest_path = dir.join("design.yaml");
        let manifest_raw = crate::library_fs::read_to_string(&manifest_path).map_err(|e| {
            DesignError::Load(format!("cannot read '{}': {e}", manifest_path.display()))
        })?;
        let manifest: Manifest = serde_yaml::from_str(&manifest_raw).map_err(|e| {
            DesignError::Load(format!(
                "invalid manifest '{}': {e}",
                manifest_path.display()
            ))
        })?;
        let css_path = dir.join("styles.css");
        let css = crate::library_fs::read_to_string(&css_path)
            .map_err(|e| DesignError::Load(format!("cannot read '{}': {e}", css_path.display())))?;
        let mut components = Vec::new();
        for c in manifest.components {
            let template_path = package_file(dir, &c.file).map_err(|reason| {
                DesignError::Load(format!(
                    "component '{}' of design '{name}': file '{}' {reason}",
                    c.name, c.file
                ))
            })?;
            let template = crate::library_fs::read_to_string(&template_path).map_err(|e| {
                DesignError::Load(format!(
                    "component '{}' of design '{name}': cannot read '{}': {e}",
                    c.name,
                    template_path.display()
                ))
            })?;
            components.push(Component {
                name: c.name,
                description: c.description,
                template: template.trim_end().to_string(),
                interactive: c.interactive,
            });
        }
        Ok(DesignSystem {
            name,
            label: manifest.label,
            description: manifest.description,
            css,
            components,
        })
    }

    fn system(&self, name: &str) -> Result<&DesignSystem, DesignError> {
        self.systems
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| DesignError::UnknownDesign(name.to_string()))
    }

    pub fn list(&self) -> Vec<DesignInfo> {
        self.systems
            .iter()
            .map(|s| DesignInfo {
                name: s.name.clone(),
                label: s.label.clone(),
                description: s.description.clone(),
                components: s
                    .components
                    .iter()
                    .map(|c| ComponentInfo {
                        name: c.name.clone(),
                        description: c.description.clone(),
                        interactive: c.interactive,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Unknown names are an explicit error — no fallback to the default.
    pub fn css(&self, name: &str) -> Result<&str, DesignError> {
        Ok(self.system(name)?.css.as_str())
    }

    /// The design's components (empty for style-only systems).
    pub fn components(&self, name: &str) -> Result<&[Component], DesignError> {
        Ok(self.system(name)?.components.as_slice())
    }

    /// REQ-PAP-028 / DET-PAP-007: minimal-data inspection of exactly the
    /// effective saved style selected by the document. The caller supplies
    /// the selected key; there is deliberately no style selector in arguments.
    pub fn inspect(&self, name: &str, arguments: &Value) -> Result<Value, DesignError> {
        let system = self.system(name)?;
        let fields = arguments
            .as_object()
            .ok_or_else(|| DesignError::InvalidInspection("arguments must be an object".into()))?;
        let allowed = ["field", "name", "offset", "limit"];
        if let Some(extra) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
            return Err(DesignError::InvalidInspection(format!(
                "unknown argument '{extra}'"
            )));
        }
        if fields.is_empty() {
            return Ok(json!({
                "style": {
                    "key": system.name,
                    "label": system.label,
                    "description": system.description,
                },
                "css": { "totalLength": system.css.chars().count() },
                "exampleHtml": {
                    "available": self.saved_example_html.is_some(),
                    "totalLength": self.saved_example_html.as_deref().unwrap_or("").chars().count(),
                },
                "components": system.components.iter().map(|component| json!({
                    "name": component.name,
                    "description": component.description,
                    "interactive": component.interactive,
                    "templateLength": component.template.chars().count(),
                })).collect::<Vec<_>>(),
            }));
        }

        let field = fields
            .get("field")
            .and_then(Value::as_str)
            .ok_or_else(|| DesignError::InvalidInspection("field is required".into()))?;
        let component_name = fields.get("name");
        let (target, source) = match field {
            "css" => {
                if component_name.is_some() {
                    return Err(DesignError::InvalidInspection(
                        "css reads do not accept a component name".into(),
                    ));
                }
                (json!({"styleKey":name,"field":"css"}), system.css.as_str())
            }
            "exampleHtml" => {
                if component_name.is_some() {
                    return Err(DesignError::InvalidInspection(
                        "exampleHtml reads do not accept a component name".into(),
                    ));
                }
                let source = self.saved_example_html.as_deref().ok_or_else(|| {
                    DesignError::InvalidInspection(
                        "the selected catalogue has no saved shared example".into(),
                    )
                })?;
                (json!({"styleKey":name,"field":"exampleHtml"}), source)
            }
            "component" => {
                let component_name = component_name.and_then(Value::as_str).ok_or_else(|| {
                    let available: Vec<_> =
                        system.components.iter().map(|c| c.name.as_str()).collect();
                    let hint = if available.is_empty() {
                        "this style defines no components".to_string()
                    } else {
                        format!(
                            "Available components: [{}]. Call inspect_style with {{\"field\": \"component\", \"name\": \"<name>\"}}",
                            available.join(", ")
                        )
                    };
                    DesignError::InvalidInspection(format!(
                        "component reads require a string name from the overview. {hint}"
                    ))
                })?;
                let component = system
                    .components
                    .iter()
                    .find(|component| component.name == component_name)
                    .ok_or_else(|| {
                        DesignError::InvalidInspection(format!(
                            "unknown component '{component_name}'"
                        ))
                    })?;
                (
                    json!({"styleKey":name,"field":"component","name":component_name,"interactive":component.interactive}),
                    component.template.as_str(),
                )
            }
            other => {
                return Err(DesignError::InvalidInspection(format!(
                    "unknown field '{other}'"
                )))
            }
        };
        let offset = fields
            .get("offset")
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .ok_or_else(|| {
                        DesignError::InvalidInspection("offset must be nonnegative".into())
                    })
            })
            .transpose()?
            .unwrap_or(0);
        let limit = fields
            .get("limit")
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .ok_or_else(|| {
                        DesignError::InvalidInspection("limit must be nonnegative".into())
                    })
            })
            .transpose()?
            .unwrap_or(8192);
        if limit > 32768 {
            return Err(DesignError::InvalidInspection(
                "limit exceeds 32768 characters".into(),
            ));
        }
        let total = source.chars().count();
        if offset > total {
            return Err(DesignError::InvalidInspection(
                "offset exceeds field length".into(),
            ));
        }
        let text = source.chars().skip(offset).take(limit).collect::<String>();
        let length = text.chars().count();
        Ok(json!({
            "target": target,
            "source": {
                "field": field,
                "text": text,
                "offset": offset,
                "length": length,
                "totalLength": total,
                "complete": offset == 0 && length == total,
            }
        }))
    }

    pub(crate) fn set_saved_example_html(&mut self, example_html: String) {
        self.saved_example_html = Some(example_html);
    }

    pub fn default_design(&self) -> &str {
        DEFAULT_DESIGN
    }

    pub(crate) fn style_shipment(&self) -> Option<(&StyleShipment, &str)> {
        self.shipment
            .as_ref()
            .zip(self.shipment_workspace.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn revised_shipment_for_test(
        &self,
        key: &str,
        description: &str,
        css_suffix: &str,
    ) -> Self {
        let mut revised = self.clone();
        let shipment = revised.shipment.as_mut().expect("test shipment");
        shipment.generation_id = "11111111111111111111111111111111".into();
        let shipped = shipment
            .styles
            .iter_mut()
            .find(|style| style.key == key)
            .expect("test shipped style");
        let source_id = shipped.source_style_id.clone();
        let system = revised
            .systems
            .iter_mut()
            .find(|system| system.name == key)
            .expect("test design system");
        system.description = description.into();
        system.css.push_str(css_suffix);
        shipped.package_hash = package_hash(system).expect("test package hash");
        let mut workspace: serde_json::Value = serde_json::from_str(
            revised
                .shipment_workspace
                .as_deref()
                .expect("test shipment workspace"),
        )
        .expect("test workspace JSON");
        workspace["styles"][&source_id]["description"] = description.into();
        let definitions = workspace["elements"].as_array_mut().expect("test elements");
        let definition = definitions
            .iter_mut()
            .rev()
            .find_map(|element| {
                let item = element["definitionsByStyle"][&source_id].as_object_mut()?;
                let definition = item.get_mut("definition")?.as_object_mut()?;
                definition
                    .get_mut("css")?
                    .as_str()
                    .filter(|css| !css.is_empty())?;
                definition.get_mut("css")
            })
            .expect("test style CSS definition");
        *definition = format!("{}{}", definition.as_str().unwrap(), css_suffix).into();
        revised.shipment_workspace = Some(serde_json::to_string(&workspace).unwrap());
        revised
    }
}

#[derive(Serialize)]
struct PackageHash<'a> {
    label: &'a str,
    description: &'a str,
    css: &'a str,
    components: &'a [Component],
}

fn package_hash(system: &DesignSystem) -> Result<String, DesignError> {
    let bytes = serde_json::to_vec(&PackageHash {
        label: &system.label,
        description: &system.description,
        css: &system.css,
        components: &system.components,
    })
    .map_err(|e| DesignError::Load(format!("cannot hash design '{}': {e}", system.name)))?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy_tree(source: &Path, destination: &Path) {
        crate::library_fs::create_dir_all(destination).unwrap();
        for entry in crate::library_fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let target = destination.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                crate::library_fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn repo_designs() -> DesignCatalog {
        // DD-094: resolved from the run-time working directory (cargo runs
        // test binaries at the package root) — a compile-time path would bake
        // this checkout's location into the shared build cache (issue #279).
        DesignCatalog::load(Path::new("designs")).expect("shipped designs directory loads")
    }

    #[test]
    fn ut_pap_585_installed_upgrade_uses_running_bundle() {
        // CONFORMANCE: REQ-PAP-059 / UT-PAP-585
        // COUNTEREXAMPLE: an existing or corrupt support catalogue masks the
        // running bundle, leaving six old labels and no editable shipment.
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Papyrus.app");
        let bundled = bundle.join("Contents/Resources/designs");
        copy_tree(Path::new("designs"), &bundled);
        let support = temp.path().join("support/designs");
        crate::library_fs::create_dir_all(&support).unwrap();
        let legacy = support.join("plain.css");
        let expected = [
            ("aurora", "Arctic Current"),
            ("editorial", "Vermilion Press"),
            ("manuscript", "Quiet Archive"),
            ("nebula", "Violet Orbit"),
            ("plain", "Nordic Paper"),
            ("pop-art", "Electric Pop"),
            ("prestige", "Midnight Gold"),
        ];
        for (bytes, corrupt) in [
            ("body { color: purple; }", false),
            ("legacy unchanged", true),
        ] {
            crate::library_fs::write(&legacy, bytes).unwrap();
            if corrupt {
                crate::library_fs::write(support.join("shipment.json"), "invalid support shipment")
                    .unwrap();
            }
            let catalogue = DesignCatalog::load_for_launch(Some(&bundle), &support).unwrap();
            assert_eq!(catalogue.list().len(), 7, "exact shipped catalogue count");
            for ((key, label), info) in expected.iter().zip(catalogue.list()) {
                assert_eq!(&info.name, key, "stable package identity");
                assert_eq!(&info.label, label, "reviewed package label");
                assert_eq!(
                    catalogue.css(key).unwrap(),
                    crate::library_fs::read_to_string(bundled.join(key).join("styles.css"))
                        .unwrap(),
                    "current CSS for {key}"
                );
            }
            assert!(
                catalogue.style_shipment().is_some(),
                "editable shipment available"
            );
            assert_eq!(
                crate::library_fs::read_to_string(&legacy).unwrap(),
                bytes,
                "old support is preserved"
            );
            if corrupt {
                assert_eq!(
                    crate::library_fs::read_to_string(support.join("shipment.json")).unwrap(),
                    "invalid support shipment"
                );
            } else {
                assert!(!support.join("shipment.json").exists());
            }
        }
        crate::library_fs::remove_file(support.join("shipment.json")).unwrap();
        let development = DesignCatalog::load_for_launch(None, &support).unwrap();
        assert_eq!(development.list().len(), 1, "CLI keeps independent root");
        assert_eq!(development.css("plain").unwrap(), "legacy unchanged");
        assert!(development.style_shipment().is_none());
    }

    #[test]
    fn ut_pap_585_invalid_bundle_refuses_support_fallback() {
        // CONFORMANCE: REQ-PAP-059 / UT-PAP-585
        // COUNTEREXAMPLE: a missing/corrupt signed shipment silently loads a
        // valid support copy or returns an error without the offending path.
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Papyrus.app");
        let bundled = bundle.join("Contents/Resources/designs");
        let source = Path::new("designs").to_path_buf();
        for (file, replacement) in [
            ("shipment.json", None),
            ("shipment.json", Some("invalid")),
            ("workspace-content.json", None),
            ("workspace-content.json", Some("{}")),
            ("plain/styles.css", Some("body { color: red; }")),
        ] {
            if bundled.exists() {
                crate::library_fs::remove_dir_all(&bundled).unwrap();
            }
            copy_tree(&source, &bundled);
            match replacement {
                Some(bytes) => crate::library_fs::write(bundled.join(file), bytes).unwrap(),
                None => crate::library_fs::remove_file(bundled.join(file)).unwrap(),
            }
            let error = DesignCatalog::load_for_launch(Some(&bundle), &source)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&bundled.display().to_string()),
                "path-bearing startup failure for {file}: {error}"
            );
        }
    }

    /// UT-PAP-010 (traces to DET-PAP-007)
    #[test]
    fn ut_pap_010_design_system_loading() {
        let catalog = repo_designs();

        // CONFORMANCE: REQ-PAP-027 / UT-PAP-010
        // COUNTEREXAMPLE: the active shipment omits Pop Art, keeps the old flat
        // Plain/Manuscript files, or any style lacks the shared component set.
        // Step 1: all seven revised styles are complete design-system packages.
        let list = catalog.list();
        assert_eq!(
            list.iter()
                .map(|design| design.name.as_str())
                .collect::<Vec<_>>(),
            [
                "aurora",
                "editorial",
                "manuscript",
                "nebula",
                "plain",
                "pop-art",
                "prestige",
            ]
        );
        for expected in ["plain", "manuscript", "pop-art"] {
            let info = list
                .iter()
                .find(|d| d.name == expected)
                .unwrap_or_else(|| panic!("catalogue must contain design '{expected}'"));
            assert!(
                !info.label.is_empty(),
                "label of '{expected}' must be non-empty"
            );
            assert!(
                !info.description.is_empty(),
                "description of '{expected}' must be non-empty"
            );
            assert_eq!(info.components.len(), 7, "{expected} is a complete package");
        }
        let editorial = list
            .iter()
            .find(|d| d.name == "editorial")
            .expect("the example design system is shipped (SREQ-PAP-013)");
        assert_eq!(editorial.label, "Vermilion Press");
        assert!(!editorial.description.is_empty());
        assert!(
            editorial.components.len() >= 4,
            "the example defines several components"
        );
        for c in catalog.components("editorial").expect("components resolve") {
            assert!(
                !c.name.is_empty() && !c.description.is_empty(),
                "component documented"
            );
            assert!(
                c.template.contains('<'),
                "component '{}' has an HTML template",
                c.name
            );
        }
        // Full systems share one component vocabulary (UT-PAP-010 step 1):
        // identical names across editorial/prestige/aurora, so a design swap
        // restyles a document without restructuring it.
        let vocab: Vec<String> = catalog
            .components("editorial")
            .unwrap()
            .iter()
            .map(|c| c.name.clone())
            .collect();
        for system in [
            "aurora",
            "editorial",
            "manuscript",
            "nebula",
            "plain",
            "pop-art",
            "prestige",
        ] {
            let info = list
                .iter()
                .find(|d| d.name == system)
                .unwrap_or_else(|| panic!("{system} shipped"));
            assert!(!info.label.is_empty() && !info.description.is_empty());
            let comps = catalog.components(system).unwrap();
            assert!(comps.len() >= 6, "{system} defines the full vocabulary");
            let names: Vec<String> = comps.iter().map(|c| c.name.clone()).collect();
            assert_eq!(names, vocab, "{system} shares the component vocabulary");
            // Step 1a (DD-017): each ships the interactive bar-chart with
            // behavior + data-* parameters + idempotent init guard.
            let chart = comps
                .iter()
                .find(|c| c.name == "bar-chart")
                .expect("bar-chart present");
            assert!(
                chart.interactive,
                "{system} bar-chart is marked interactive"
            );
            assert!(
                chart.template.contains("<script>"),
                "live component embeds its behavior"
            );
            assert!(
                chart.template.contains("data-values"),
                "parameters are data-* attributes"
            );
            assert!(
                chart.template.contains("data-pap-init"),
                "idempotent init guard present"
            );
            assert!(
                comps.iter().filter(|c| !c.interactive).count() >= 4,
                "static components default to interactive=false"
            );
        }

        // Step 2: package CSS equals the file; unknown design is an explicit error.
        let plain_file = Path::new("designs/plain/styles.css");
        assert_eq!(
            catalog.css("plain").expect("plain css"),
            crate::library_fs::read_to_string(plain_file).unwrap(),
            "flat design CSS is served verbatim"
        );
        assert!(matches!(
            catalog.css("does-not-exist"),
            Err(DesignError::UnknownDesign(_))
        ));
        assert!(matches!(
            catalog.components("does-not-exist"),
            Err(DesignError::UnknownDesign(_))
        ));

        // CONFORMANCE: REQ-PAP-028 / UT-PAP-010
        // COUNTEREXAMPLE: inspection preloads source, selects another style,
        // slices UTF-8 bytes, drops embedded JavaScript, or exposes a draft.
        let overview = catalog.inspect("pop-art", &json!({})).unwrap();
        assert_eq!(overview["style"]["key"], "pop-art");
        assert_eq!(overview["style"]["label"], "Electric Pop");
        assert_eq!(
            overview["style"]["description"],
            "Comic-print Pop Art style with bold outlines and halftone dots"
        );
        assert_eq!(
            overview["css"]["totalLength"],
            catalog.css("pop-art").unwrap().chars().count()
        );
        let shared_example: Value =
            serde_json::from_str(include_str!("../designs/workspace-content.json")).unwrap();
        let shared_example = shared_example["exampleHtml"].as_str().unwrap();
        assert_eq!(overview["exampleHtml"]["available"], true);
        assert_eq!(
            overview["exampleHtml"]["totalLength"],
            shared_example.chars().count()
        );
        assert_eq!(
            overview["components"].as_array().unwrap().len(),
            catalog.components("pop-art").unwrap().len()
        );
        assert!(
            overview.to_string().len()
                < catalog.css("pop-art").unwrap().len() + shared_example.len(),
            "overview must remain smaller than the omitted source"
        );
        assert!(!overview.to_string().contains(":root"));
        assert!(!overview.to_string().contains("<script>"));
        assert!(!overview.to_string().contains("Papyrus Gazette"));

        let css = catalog.css("pop-art").unwrap();
        let css_read = catalog
            .inspect("pop-art", &json!({"field":"css","offset":3,"limit":11}))
            .unwrap();
        assert_eq!(css_read.as_object().unwrap().len(), 2);
        assert_eq!(
            css_read["target"],
            json!({"styleKey":"pop-art","field":"css"})
        );
        assert_eq!(
            css_read["source"],
            json!({
                "field":"css",
                "text":css.chars().skip(3).take(11).collect::<String>(),
                "offset":3,
                "length":11,
                "totalLength":css.chars().count(),
                "complete":false
            })
        );
        assert!(css_read.get("style").is_none());
        assert!(css_read.get("components").is_none());

        let chart = catalog
            .components("pop-art")
            .unwrap()
            .iter()
            .find(|component| component.name == "bar-chart")
            .unwrap();
        let component_read = catalog
            .inspect(
                "pop-art",
                &json!({"field":"component","name":"bar-chart","limit":32768}),
            )
            .unwrap();
        assert_eq!(
            component_read["target"],
            json!({"styleKey":"pop-art","field":"component","name":"bar-chart","interactive":true})
        );
        assert_eq!(component_read["source"]["text"], chart.template);
        assert_eq!(component_read["source"]["complete"], true);
        assert!(component_read["source"]["text"]
            .as_str()
            .unwrap()
            .contains("<script>"));

        let example_read = catalog
            .inspect(
                "pop-art",
                &json!({"field":"exampleHtml","offset":0,"limit":32768}),
            )
            .unwrap();
        assert_eq!(example_read["source"]["text"], shared_example);
        assert_eq!(example_read["source"]["complete"], true);
        let end = catalog
            .inspect(
                "pop-art",
                &json!({"field":"css","offset":css.chars().count(),"limit":10}),
            )
            .unwrap();
        assert_eq!(end["source"]["text"], "");
        assert_eq!(end["source"]["length"], 0);
        assert_eq!(end["source"]["complete"], false);

        for invalid in [
            json!({"style":"plain"}),
            json!({"field":"css","name":"bar-chart"}),
            json!({"field":"component"}),
            json!({"field":"component","name":"missing"}),
            json!({"field":"exampleHtml","name":"bar-chart"}),
            json!({"field":"css","limit":32769}),
            json!({"field":"css","offset":css.chars().count()+1}),
        ] {
            assert!(matches!(
                catalog.inspect("pop-art", &invalid),
                Err(DesignError::InvalidInspection(_))
            ));
        }
        // CONFORMANCE: REQ-PAP-455 / UT-PAP-1197
        // COUNTEREXAMPLE: omitting `name` on field="component" returns an opaque
        // error instead of listing available components and invocation syntax.
        let Err(DesignError::InvalidInspection(msg)) =
            catalog.inspect("pop-art", &json!({"field":"component"}))
        else {
            panic!("expected InvalidInspection");
        };
        assert!(
            msg.contains("Available components:") && msg.contains("bar-chart"),
            "{msg}"
        );
        assert!(
            msg.contains("\"field\": \"component\"") && msg.contains("\"name\""),
            "{msg}"
        );
        assert!(matches!(
            catalog.inspect("missing", &json!({})),
            Err(DesignError::UnknownDesign(_))
        ));

        let mut unicode = catalog.clone();
        unicode
            .add_published(
                "style-unicode".into(),
                "Élan".into(),
                "Unicode fixture".into(),
                "a🙂bc".into(),
                vec![Component {
                    name: "live".into(),
                    description: "Unicode behavior".into(),
                    template: "<p>é</p><script>λ()</script>".into(),
                    interactive: true,
                }],
            )
            .unwrap();
        unicode.set_saved_example_html("A🙂BC".into());
        let unicode_read = unicode
            .inspect(
                "style-unicode",
                &json!({"field":"css","offset":1,"limit":1}),
            )
            .unwrap();
        assert_eq!(unicode_read["source"]["text"], "🙂");
        assert_eq!(unicode_read["source"]["totalLength"], 4);

        // Step 3: default design resolves.
        assert_eq!(catalog.default_design(), "plain");
        assert!(catalog.css(catalog.default_design()).is_ok());

        // Step 4: fail-fast error paths (guard both sides: valid fixture loads,
        // each broken variant errors naming the path).
        let tmp = tempfile::TempDir::new().unwrap();
        let base = tmp.path().join("designs");
        crate::library_fs::create_dir(&base).unwrap();
        crate::library_fs::write(
            base.join("plain.css"),
            "/* Papyrus design: plain — test */\nbody{}",
        )
        .unwrap();
        let pkg = base.join("cards");
        crate::library_fs::create_dir(&pkg).unwrap();
        crate::library_fs::write(
            pkg.join("design.yaml"),
            "label: Cards\ndescription: test\ncomponents:\n  - name: card\n    description: a card\n    file: components/card.html\n",
        )
        .unwrap();
        crate::library_fs::write(pkg.join("styles.css"), ".pap-card{}").unwrap();
        crate::library_fs::create_dir(pkg.join("components")).unwrap();
        crate::library_fs::write(
            pkg.join("components/card.html"),
            "<div class=\"pap-card\"><p>x</p></div>",
        )
        .unwrap();
        let ok = DesignCatalog::load(&base).expect("valid fixture loads");
        assert_eq!(ok.components("cards").unwrap().len(), 1);
        assert!(
            !ok.components("cards").unwrap()[0].interactive,
            "flag defaults to false"
        );

        // Missing designs directory.
        let err = DesignCatalog::load(&tmp.path().join("nope")).unwrap_err();
        assert!(
            matches!(err, DesignError::Load(ref m) if m.contains("nope")),
            "got {err}"
        );
        // Manifest referencing a missing template file.
        crate::library_fs::remove_file(pkg.join("components/card.html")).unwrap();
        let err = DesignCatalog::load(&base).unwrap_err();
        assert!(
            matches!(err, DesignError::Load(ref m) if m.contains("card.html")),
            "got {err}"
        );
        crate::library_fs::write(pkg.join("components/card.html"), "<div></div>").unwrap();
        // Malformed manifest.
        crate::library_fs::write(pkg.join("design.yaml"), "label: [not, closed").unwrap();
        let err = DesignCatalog::load(&base).unwrap_err();
        assert!(
            matches!(err, DesignError::Load(ref m) if m.contains("design.yaml")),
            "got {err}"
        );
        // Package without a manifest.
        crate::library_fs::remove_file(pkg.join("design.yaml")).unwrap();
        let err = DesignCatalog::load(&base).unwrap_err();
        assert!(
            matches!(err, DesignError::Load(ref m) if m.contains("design.yaml")),
            "got {err}"
        );
        // Directory without the default design.
        crate::library_fs::remove_dir_all(&pkg).unwrap();
        crate::library_fs::remove_file(base.join("plain.css")).unwrap();
        let err = DesignCatalog::load(&base).unwrap_err();
        assert!(
            matches!(err, DesignError::Load(ref m) if m.contains("plain")),
            "got {err}"
        );
    }

    #[test]
    fn ut_pap_762_component_files_stay_inside_the_package() {
        // CONFORMANCE: REQ-PAP-027 / UT-PAP-762
        // COUNTEREXAMPLE: a manifest naming `../outside.html`, an absolute path,
        // or a symlink out of the package loads the outside file as a template.
        let tmp = tempfile::TempDir::new().unwrap();
        let base = tmp.path().join("designs");
        crate::library_fs::create_dir(&base).unwrap();
        crate::library_fs::write(
            base.join("plain.css"),
            "/* Papyrus design: plain — test */\nbody{}",
        )
        .unwrap();
        let pkg = base.join("cards");
        crate::library_fs::create_dir(&pkg).unwrap();
        crate::library_fs::write(pkg.join("styles.css"), ".pap-card{}").unwrap();
        crate::library_fs::create_dir(pkg.join("components")).unwrap();
        crate::library_fs::write(pkg.join("components/card.html"), "<div></div>").unwrap();
        crate::library_fs::write(tmp.path().join("outside.html"), "<p>outside</p>").unwrap();
        let manifest = |file: &str| {
            format!("label: Cards\ndescription: test\ncomponents:\n  - name: card\n    description: a card\n    file: {file}\n")
        };
        crate::library_fs::write(pkg.join("design.yaml"), manifest("components/card.html"))
            .unwrap();
        assert!(
            DesignCatalog::load(&base).is_ok(),
            "the contained file loads"
        );

        let absolute = tmp.path().join("outside.html").display().to_string();
        for escape in [
            "../../outside.html",
            "components/../../../outside.html",
            absolute.as_str(),
        ] {
            crate::library_fs::write(pkg.join("design.yaml"), manifest(escape)).unwrap();
            let err = DesignCatalog::load(&base).unwrap_err();
            assert!(
                matches!(err, DesignError::Load(ref m)
                    if m.contains("component 'card'") && m.contains("must be a path inside the design package")),
                "{escape}: got {err}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                tmp.path().join("outside.html"),
                pkg.join("components/link.html"),
            )
            .unwrap();
            crate::library_fs::write(pkg.join("design.yaml"), manifest("components/link.html"))
                .unwrap();
            let err = DesignCatalog::load(&base).unwrap_err();
            assert!(
                matches!(err, DesignError::Load(ref m)
                    if m.contains("component 'card'") && m.contains("resolves outside the design package")),
                "symlink escape: got {err}"
            );
        }

        crate::library_fs::write(pkg.join("design.yaml"), manifest("components/card.html"))
            .unwrap();
        assert!(
            DesignCatalog::load(&base).is_ok(),
            "the contained file still loads"
        );
    }

    #[test]
    fn ut_pap_585_shipment_saved_versions_are_required() {
        // CONFORMANCE: REQ-PAP-325 / UT-PAP-585
        // COUNTEREXAMPLE: first admission accepts a missing or zero reviewed
        // saved version and can therefore invent version state for a user.
        let temp = tempfile::tempdir().unwrap();
        let copied = temp.path().join("designs");
        copy_tree(Path::new("designs"), &copied);
        let shipment_path = copied.join("shipment.json");
        let mut shipment: Value =
            serde_json::from_slice(&crate::library_fs::read(&shipment_path).unwrap()).unwrap();
        shipment["styles"][0]["savedVersion"] = Value::from(0);
        crate::library_fs::write(
            &shipment_path,
            serde_json::to_vec_pretty(&shipment).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            DesignCatalog::load(&copied),
            Err(DesignError::Load(message)) if message.contains("saved version is zero")
        ));

        shipment["styles"][0]
            .as_object_mut()
            .unwrap()
            .remove("savedVersion");
        crate::library_fs::write(
            &shipment_path,
            serde_json::to_vec_pretty(&shipment).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            DesignCatalog::load(&copied),
            Err(DesignError::Load(message)) if message.contains("missing field `savedVersion`")
        ));
    }
}
