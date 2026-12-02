use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};

use super::{
    format::{diagnostic, preview, read_frontmatter_only},
    reader::{activate, read_resource, ActivatedSkill, SkillReadError},
    SkillDescriptor, SkillDiagnostic, SkillResourceDescriptor, SkillResourceKind, SkillRoute,
};
use crate::plugins::package::limits::{MAX_PACKAGE_ENTRIES, MAX_SKILLS};

#[derive(Debug)]
pub enum SkillCatalogError {
    Snapshot(String),
    SkillsLocation(String),
    TooManySkills { found: usize, maximum: usize },
    InventoryLimit { maximum: usize },
}

impl std::fmt::Display for SkillCatalogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Snapshot(message) | Self::SkillsLocation(message) => formatter.write_str(message),
            Self::TooManySkills { found, maximum } => {
                write!(
                    formatter,
                    "plugin has {found} Skills; the maximum is {maximum}"
                )
            }
            Self::InventoryLimit { maximum } => {
                write!(
                    formatter,
                    "Skill resource inventory exceeds {maximum} entries"
                )
            }
        }
    }
}

impl std::error::Error for SkillCatalogError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillLookupError {
    Unknown(String),
    Ambiguous {
        name: String,
        routes: Vec<SkillRoute>,
    },
}

#[derive(Debug)]
pub struct SkillCatalog {
    snapshot_root: PathBuf,
    content_id: String,
    descriptors: Vec<SkillDescriptor>,
    diagnostics: Vec<SkillDiagnostic>,
}

impl SkillCatalog {
    #[allow(clippy::too_many_arguments)]
    pub fn discover(
        snapshot_root: &Path,
        installation_id: impl Into<String>,
        content_id: impl Into<String>,
        plugin_name: impl Into<String>,
        plugin_version: Option<String>,
        plugin_enabled: bool,
        enabled_directories: &BTreeSet<String>,
    ) -> Result<Self, SkillCatalogError> {
        let snapshot_root = snapshot_root.canonicalize().map_err(|error| {
            SkillCatalogError::Snapshot(format!(
                "cannot resolve plugin snapshot '{}': {error}",
                snapshot_root.display()
            ))
        })?;
        if !snapshot_root.is_dir() {
            return Err(SkillCatalogError::Snapshot(format!(
                "plugin snapshot '{}' is not a directory",
                snapshot_root.display()
            )));
        }
        let installation_id = installation_id.into();
        let content_id = content_id.into();
        let plugin_name = plugin_name.into();
        let skills_path = snapshot_root.join("skills");
        if !skills_path.exists() {
            return Ok(Self {
                snapshot_root,
                content_id,
                descriptors: Vec::new(),
                diagnostics: Vec::new(),
            });
        }
        let canonical_skills = skills_path.canonicalize().map_err(|error| {
            SkillCatalogError::SkillsLocation(format!(
                "cannot resolve Skills location '{}': {error}",
                skills_path.display()
            ))
        })?;
        if !canonical_skills.starts_with(&snapshot_root) || !canonical_skills.is_dir() {
            return Err(SkillCatalogError::SkillsLocation(format!(
                "Skills location '{}' is not a contained directory",
                skills_path.display()
            )));
        }

        let mut entries = crate::library_fs::read_dir(&canonical_skills)
            .map_err(|error| {
                SkillCatalogError::SkillsLocation(format!(
                    "cannot read Skills location '{}': {error}",
                    skills_path.display()
                ))
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| SkillCatalogError::SkillsLocation(error.to_string()))?;
        entries.sort_by_key(crate::library_fs::DirEntry::file_name);

        let mut candidates = Vec::new();
        let mut diagnostics = Vec::new();
        for entry in entries {
            let path = entry.path();
            let Ok(skill_root) = path.canonicalize() else {
                diagnostics.push(diagnostic(
                    "skill.directory.unreadable",
                    &path,
                    "cannot resolve Skill directory",
                    true,
                ));
                continue;
            };
            if !skill_root.starts_with(&canonical_skills) || !skill_root.is_dir() {
                diagnostics.push(diagnostic(
                    "skill.directory.containment",
                    &path,
                    "Skill directory is not a contained directory",
                    true,
                ));
                continue;
            }
            let skill_manifest = path.join("SKILL.md");
            if !skill_manifest.exists() {
                continue;
            }
            let Ok(canonical_manifest) = skill_manifest.canonicalize() else {
                diagnostics.push(diagnostic(
                    "skill.manifest.unreadable",
                    &skill_manifest,
                    "cannot resolve SKILL.md",
                    true,
                ));
                continue;
            };
            if !canonical_manifest.starts_with(&skill_root) || !canonical_manifest.is_file() {
                diagnostics.push(diagnostic(
                    "skill.manifest.containment",
                    &skill_manifest,
                    "SKILL.md is not a contained regular file",
                    true,
                ));
                continue;
            }
            candidates.push((entry.file_name().to_string_lossy().into_owned(), skill_root));
        }
        if candidates.len() > MAX_SKILLS {
            return Err(SkillCatalogError::TooManySkills {
                found: candidates.len(),
                maximum: MAX_SKILLS,
            });
        }

        let mut descriptors = Vec::with_capacity(candidates.len());
        for (directory_id, skill_root) in candidates {
            let manifest_path = skill_root.join("SKILL.md");
            let mut frontmatter = read_frontmatter_only(&manifest_path);
            if frontmatter.name.as_deref() != Some(directory_id.as_str()) {
                frontmatter.diagnostics.push(diagnostic(
                    "skill.name.directory_mismatch",
                    &manifest_path,
                    format!("Skill name must equal parent directory '{directory_id}'"),
                    true,
                ));
            }
            let resources = collect_resources(&skill_root)?;
            let valid = frontmatter.valid();
            let preferred_enabled = enabled_directories.contains(&directory_id);
            let effective_enabled = valid && plugin_enabled && preferred_enabled;
            descriptors.push(SkillDescriptor {
                route: SkillRoute {
                    installation_id: installation_id.clone(),
                    content_id: content_id.clone(),
                    directory_id: directory_id.clone(),
                },
                plugin_name: plugin_name.clone(),
                plugin_version: plugin_version.clone(),
                directory_id,
                name: frontmatter.name,
                description: frontmatter.description.clone(),
                license: frontmatter.license,
                compatibility: frontmatter.compatibility,
                metadata: frontmatter.metadata,
                allowed_tools: frontmatter.allowed_tools,
                unknown_fields: frontmatter.unknown_fields,
                valid,
                preferred_enabled,
                effective_enabled,
                preview: preview(frontmatter.description.as_deref()),
                resources,
                diagnostics: frontmatter.diagnostics,
            });
        }

        Ok(Self {
            snapshot_root,
            content_id,
            descriptors,
            diagnostics,
        })
    }

    pub fn descriptors(&self) -> &[SkillDescriptor] {
        &self.descriptors
    }

    pub fn diagnostics(&self) -> &[SkillDiagnostic] {
        &self.diagnostics
    }

    pub fn visible(&self) -> Vec<&SkillDescriptor> {
        self.descriptors
            .iter()
            .filter(|descriptor| descriptor.effective_enabled)
            .collect()
    }

    pub fn resolve_visible_name(&self, name: &str) -> Result<SkillRoute, SkillLookupError> {
        let routes: Vec<_> = self
            .visible()
            .into_iter()
            .filter(|descriptor| descriptor.name.as_deref() == Some(name))
            .map(|descriptor| descriptor.route.clone())
            .collect();
        match routes.as_slice() {
            [] => Err(SkillLookupError::Unknown(name.to_string())),
            [route] => Ok(route.clone()),
            _ => Err(SkillLookupError::Ambiguous {
                name: name.to_string(),
                routes,
            }),
        }
    }

    pub fn activate(
        &self,
        route: &SkillRoute,
        generation: &str,
    ) -> Result<ActivatedSkill, SkillReadError> {
        activate(
            &self.snapshot_root,
            &self.content_id,
            &self.descriptors,
            route,
            generation,
        )
    }

    pub fn read_resource(
        &self,
        route: &SkillRoute,
        relative_path: &str,
    ) -> Result<Vec<u8>, SkillReadError> {
        read_resource(&self.snapshot_root, &self.descriptors, route, relative_path)
    }
}

fn collect_resources(skill_root: &Path) -> Result<Vec<SkillResourceDescriptor>, SkillCatalogError> {
    let mut resources = Vec::new();
    let mut stack = vec![skill_root.to_path_buf()];
    let mut visited = HashSet::new();
    while let Some(directory) = stack.pop() {
        let canonical = directory.canonicalize().map_err(|error| {
            SkillCatalogError::SkillsLocation(format!(
                "cannot resolve Skill resource directory '{}': {error}",
                directory.display()
            ))
        })?;
        if !canonical.starts_with(skill_root) || !visited.insert(canonical.clone()) {
            continue;
        }
        let mut entries = crate::library_fs::read_dir(&canonical)
            .map_err(|error| SkillCatalogError::SkillsLocation(error.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| SkillCatalogError::SkillsLocation(error.to_string()))?;
        entries.sort_by_key(crate::library_fs::DirEntry::file_name);
        for entry in entries {
            if resources.len() + stack.len() >= MAX_PACKAGE_ENTRIES {
                return Err(SkillCatalogError::InventoryLimit {
                    maximum: MAX_PACKAGE_ENTRIES,
                });
            }
            let path = entry.path();
            let Ok(resolved) = path.canonicalize() else {
                continue;
            };
            if !resolved.starts_with(skill_root) {
                continue;
            }
            if resolved.is_dir() {
                stack.push(resolved);
                continue;
            }
            if !resolved.is_file() {
                continue;
            }
            let relative = path
                .strip_prefix(skill_root)
                .or_else(|_| resolved.strip_prefix(skill_root))
                .map_err(|error| SkillCatalogError::SkillsLocation(error.to_string()))?;
            let relative = relative.to_string_lossy().replace('\\', "/");
            if relative == "SKILL.md" {
                continue;
            }
            let kind = match relative.split('/').next() {
                Some("scripts") => SkillResourceKind::Script,
                Some("references") => SkillResourceKind::Reference,
                Some("assets") => SkillResourceKind::Asset,
                _ => SkillResourceKind::Other,
            };
            let bytes = crate::library_fs::metadata(&resolved)
                .map_err(|error| SkillCatalogError::SkillsLocation(error.to_string()))?
                .len();
            resources.push(SkillResourceDescriptor {
                relative_path: relative,
                kind,
                bytes,
            });
        }
    }
    resources.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(resources)
}
