use std::{path::Component, path::Path};

use serde::{Deserialize, Serialize};

use super::{SkillDescriptor, SkillRoute};
use crate::plugins::package::limits::{MAX_SKILL_MANIFEST_BYTES, MAX_SKILL_RESOURCE_BYTES};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivatedSkill {
    pub route: SkillRoute,
    pub name: String,
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillReadError {
    Unknown,
    Invalid,
    Disabled,
    StaleGeneration,
    Escapes,
    NotRegular,
    TooLarge { bytes: u64, maximum: u64 },
    Unreadable(String),
    InvalidUtf8,
    Changed,
}

pub(super) fn activate(
    snapshot_root: &Path,
    content_id: &str,
    descriptors: &[SkillDescriptor],
    route: &SkillRoute,
    generation: &str,
) -> Result<ActivatedSkill, SkillReadError> {
    if generation != content_id || route.content_id != content_id {
        return Err(SkillReadError::StaleGeneration);
    }
    let descriptor = descriptors
        .iter()
        .find(|descriptor| &descriptor.route == route)
        .ok_or(SkillReadError::Unknown)?;
    if !descriptor.valid {
        return Err(SkillReadError::Invalid);
    }
    if !descriptor.effective_enabled {
        return Err(SkillReadError::Disabled);
    }
    let skill_root = contained_skill_root(snapshot_root, &route.directory_id)?;
    let manifest = contained_file(&skill_root, Path::new("SKILL.md"), MAX_SKILL_MANIFEST_BYTES)?;
    let bytes = crate::library_fs::read(&manifest)
        .map_err(|error| SkillReadError::Unreadable(error.to_string()))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| SkillReadError::InvalidUtf8)?;
    let (yaml, body) = split_complete_frontmatter(text).ok_or(SkillReadError::Changed)?;
    let parsed: serde_yaml::Value =
        serde_yaml::from_str(yaml).map_err(|_| SkillReadError::Changed)?;
    let name = parsed
        .as_mapping()
        .and_then(|mapping| mapping.get(serde_yaml::Value::String("name".into())))
        .and_then(serde_yaml::Value::as_str)
        .ok_or(SkillReadError::Changed)?;
    if descriptor.name.as_deref() != Some(name) || name != descriptor.directory_id {
        return Err(SkillReadError::Changed);
    }
    Ok(ActivatedSkill {
        route: route.clone(),
        name: name.to_string(),
        instructions: body.to_string(),
    })
}

pub(super) fn read_resource(
    snapshot_root: &Path,
    descriptors: &[SkillDescriptor],
    route: &SkillRoute,
    relative_path: &str,
) -> Result<Vec<u8>, SkillReadError> {
    let descriptor = descriptors
        .iter()
        .find(|descriptor| &descriptor.route == route)
        .ok_or(SkillReadError::Unknown)?;
    if !descriptor.valid {
        return Err(SkillReadError::Invalid);
    }
    if !descriptor.effective_enabled {
        return Err(SkillReadError::Disabled);
    }
    let relative = Path::new(relative_path);
    if relative_path.is_empty()
        || relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(SkillReadError::Escapes);
    }
    if relative_path == "SKILL.md" {
        return Err(SkillReadError::Unknown);
    }
    if !descriptor
        .resources
        .iter()
        .any(|resource| resource.relative_path == relative_path.replace('\\', "/"))
    {
        return Err(SkillReadError::Unknown);
    }
    let skill_root = contained_skill_root(snapshot_root, &route.directory_id)?;
    let file = contained_file(&skill_root, relative, MAX_SKILL_RESOURCE_BYTES)?;
    crate::library_fs::read(file).map_err(|error| SkillReadError::Unreadable(error.to_string()))
}

fn contained_skill_root(
    snapshot_root: &Path,
    directory_id: &str,
) -> Result<std::path::PathBuf, SkillReadError> {
    let skills_root = snapshot_root
        .join("skills")
        .canonicalize()
        .map_err(|error| SkillReadError::Unreadable(error.to_string()))?;
    let skill_root = skills_root
        .join(directory_id)
        .canonicalize()
        .map_err(|error| SkillReadError::Unreadable(error.to_string()))?;
    if !skill_root.starts_with(&skills_root) || !skill_root.is_dir() {
        return Err(SkillReadError::Escapes);
    }
    Ok(skill_root)
}

fn contained_file(
    root: &Path,
    relative: &Path,
    maximum: u64,
) -> Result<std::path::PathBuf, SkillReadError> {
    let file = root
        .join(relative)
        .canonicalize()
        .map_err(|error| SkillReadError::Unreadable(error.to_string()))?;
    if !file.starts_with(root) {
        return Err(SkillReadError::Escapes);
    }
    if !file.is_file() {
        return Err(SkillReadError::NotRegular);
    }
    let bytes = crate::library_fs::metadata(&file)
        .map_err(|error| SkillReadError::Unreadable(error.to_string()))?
        .len();
    if bytes > maximum {
        return Err(SkillReadError::TooLarge { bytes, maximum });
    }
    Ok(file)
}

fn split_complete_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    if let Some(index) = rest.find("\n---\n") {
        return Some((&rest[..index], &rest[index + 5..]));
    }
    if let Some(index) = rest.find("\r\n---\r\n") {
        return Some((&rest[..index], &rest[index + 9..]));
    }
    None
}
