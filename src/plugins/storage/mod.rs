//! Durable Agent Plugin registry, snapshots, and private data (DET-PAP-193).

use crate::library_fs::OpenOptions;
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

use crate::plugins::credentials::CredentialSource;
use crate::plugins::package::{PluginAuthor, PluginManifest, StagedPlugin};

const REGISTRY_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialMetadata {
    pub server_id: String,
    pub credential_id: String,
    pub label: String,
    pub description: Option<String>,
    pub delivery_name: String,
    #[serde(default)]
    pub target_header: Option<String>,
    #[serde(default)]
    pub bearer: bool,
    pub required: bool,
    pub source: CredentialSource,
    pub configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationSummary {
    pub valid_skills: u32,
    pub invalid_skills: u32,
    pub supported_servers: u32,
    pub unsupported_servers: u32,
    pub invalid_servers: u32,
    pub warning_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreProvenance {
    pub item_id: String,
    pub author_fingerprint: String,
    pub content_hash: String,
    pub version_index: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstallationRecord {
    pub installation_id: String,
    pub plugin_name: String,
    pub plugin_version: Option<String>,
    pub description: Option<String>,
    pub author: Option<PluginAuthor>,
    pub active_content_id: String,
    pub source_display_name: String,
    pub installed_at: String,
    pub reviewed_at: String,
    pub enabled: bool,
    pub skill_preferences: BTreeMap<String, bool>,
    pub server_preferences: BTreeMap<String, bool>,
    #[serde(default)]
    pub server_shield_exclusions: BTreeMap<String, bool>,
    #[serde(default)]
    pub server_skill_gated: BTreeMap<String, bool>,
    pub credentials: Vec<CredentialMetadata>,
    #[serde(default)]
    pub oauth_credentials: BTreeMap<String, Vec<String>>,
    pub validation: ValidationSummary,
    pub last_operation_id: String,
    #[serde(default)]
    pub store_provenance: Option<StoreProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetainedState {
    pub installation_id: String,
    pub plugin_name: String,
    pub data_retained: bool,
    pub credentials_retained: bool,
    pub removed_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Install,
    Replacement,
    Removal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitionRecord {
    pub operation_id: String,
    pub kind: TransitionKind,
    pub prior_revision: u64,
    pub next_revision: u64,
    pub installation_id: String,
    pub content_id: String,
    pub cleanup_pending: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRegistryV1 {
    pub version: u32,
    pub revision: u64,
    pub installations: BTreeMap<String, InstallationRecord>,
    pub retained: BTreeMap<String, RetainedState>,
    pub transition: Option<TransitionRecord>,
}

impl Default for PluginRegistryV1 {
    fn default() -> Self {
        Self {
            version: REGISTRY_VERSION,
            revision: 0,
            installations: BTreeMap::new(),
            retained: BTreeMap::new(),
            transition: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantinedInstallation {
    pub installation_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifiedRegistry {
    pub registry: PluginRegistryV1,
    pub quarantined: Vec<QuarantinedInstallation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    Io { path: PathBuf, message: String },
    Corrupt(String),
    Conflict { expected: u64, actual: u64 },
    UnknownInstallation(String),
    InvalidId(String),
    SnapshotExists(PathBuf),
}

impl std::fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, message } => write!(formatter, "{}: {message}", path.display()),
            Self::Corrupt(message) => write!(formatter, "plugin registry is corrupt: {message}"),
            Self::Conflict { expected, actual } => {
                write!(
                    formatter,
                    "registry revision conflict: expected {expected}, found {actual}"
                )
            }
            Self::UnknownInstallation(id) => {
                write!(formatter, "unknown plugin installation '{id}'")
            }
            Self::InvalidId(id) => write!(formatter, "invalid plugin identity '{id}'"),
            Self::SnapshotExists(path) => {
                write!(formatter, "snapshot already exists: {}", path.display())
            }
        }
    }
}

impl std::error::Error for RegistryError {}

pub struct RegistryStore {
    support_root: PathBuf,
    mutation: Mutex<()>,
}

impl RegistryStore {
    pub fn open(support_root: impl Into<PathBuf>) -> Self {
        let support_root = support_root.into();
        let support_root = if support_root.is_absolute() {
            support_root
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(support_root)
        };
        crate::plugins::mcp::register_library(&support_root);
        Self {
            support_root,
            mutation: Mutex::new(()),
        }
    }

    pub fn registry_path(&self) -> PathBuf {
        self.support_root.join("plugin-registry.json")
    }

    pub(crate) fn support_root(&self) -> &Path {
        &self.support_root
    }

    pub fn snapshot_path(
        &self,
        installation_id: &str,
        content_id: &str,
    ) -> Result<PathBuf, RegistryError> {
        validate_installation_id(installation_id)?;
        validate_content_id(content_id)?;
        Ok(self
            .support_root
            .join("plugins/installations")
            .join(installation_id)
            .join("versions")
            .join(content_id))
    }

    pub fn data_path(&self, installation_id: &str) -> Result<PathBuf, RegistryError> {
        validate_installation_id(installation_id)?;
        let parent = self.support_root.parent().ok_or_else(|| {
            RegistryError::Corrupt("library root has no external runtime location".into())
        })?;
        let name = self
            .support_root
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| RegistryError::Corrupt("library root has no UTF-8 name".into()))?;
        Ok(parent
            .join(format!("{name}.plugin-runtime"))
            .join(installation_id))
    }

    pub fn load_verified(&self) -> Result<VerifiedRegistry, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.transition.is_some() {
            let transition = registry.transition.clone().expect("checked");
            let target_exists = match transition.kind {
                TransitionKind::Install | TransitionKind::Replacement => self
                    .snapshot_path(&transition.installation_id, &transition.content_id)?
                    .is_dir(),
                TransitionKind::Removal => {
                    if !registry
                        .installations
                        .contains_key(&transition.installation_id)
                    {
                        self.finish_removal_cleanup(&registry, &transition.installation_id)?;
                        true
                    } else {
                        false
                    }
                }
            };
            if target_exists {
                registry.revision += 1;
                registry.transition = None;
                self.write_atomic(&registry)?;
            }
        }
        verify_registry(self, registry)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn publish_install(
        &self,
        staged: StagedPlugin,
        manifest: &PluginManifest,
        skill_ids: &[String],
        server_ids: &[String],
        credentials: &[CredentialMetadata],
        validation: ValidationSummary,
        timestamp: &str,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        validate_installation_id(&staged.provisional_installation_id)?;
        validate_content_id(&staged.inventory_digest)?;
        let final_path = self.snapshot_path(
            &staged.provisional_installation_id,
            &staged.inventory_digest,
        )?;
        move_snapshot(&staged.staged_root, &final_path)?;
        let record = InstallationRecord {
            installation_id: staged.provisional_installation_id.clone(),
            plugin_name: manifest.name.clone(),
            plugin_version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            active_content_id: staged.inventory_digest.clone(),
            source_display_name: staged.source.display_name,
            installed_at: timestamp.to_string(),
            reviewed_at: timestamp.to_string(),
            enabled: false,
            skill_preferences: skill_ids.iter().map(|id| (id.clone(), false)).collect(),
            server_preferences: server_ids.iter().map(|id| (id.clone(), false)).collect(),
            server_shield_exclusions: BTreeMap::new(),
            server_skill_gated: BTreeMap::new(),
            credentials: credentials.to_vec(),
            oauth_credentials: BTreeMap::new(),
            validation,
            last_operation_id: operation_id.to_string(),
            store_provenance: None,
        };
        let prior = registry.revision;
        registry
            .installations
            .insert(record.installation_id.clone(), record.clone());
        registry.revision += 1;
        registry.transition = Some(TransitionRecord {
            operation_id: operation_id.to_string(),
            kind: TransitionKind::Install,
            prior_revision: prior,
            next_revision: registry.revision,
            installation_id: record.installation_id.clone(),
            content_id: record.active_content_id.clone(),
            cleanup_pending: false,
        });
        self.write_atomic(&registry)?;
        registry.revision += 1;
        registry.transition = None;
        self.write_atomic(&registry)?;
        let _ = crate::library_fs::remove_dir(&staged.review_root);
        Ok(record)
    }

    /// DET-PAP-334: persist opaque cleanup identities before opening sign-in.
    pub fn record_oauth_identity(
        &self,
        installation: &str,
        server: &str,
        credential: &str,
        expected_revision: u64,
    ) -> Result<(), RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .get_mut(installation)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation.into()))?;
        if !record.server_preferences.contains_key(server) {
            return Err(RegistryError::Corrupt(
                "OAuth server is not owned by the installation".into(),
            ));
        }
        let identities = record.oauth_credentials.entry(server.into()).or_default();
        if !identities.iter().any(|id| id == credential) {
            identities.push(credential.into());
            registry.revision += 1;
            self.write_atomic(&registry)?;
        }
        Ok(())
    }

    pub fn set_preferences(
        &self,
        installation_id: &str,
        expected_revision: u64,
        enabled: bool,
        skill_preferences: BTreeMap<String, bool>,
        server_preferences: BTreeMap<String, bool>,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .get_mut(installation_id)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        if skill_preferences
            .keys()
            .any(|id| !record.skill_preferences.contains_key(id))
            || server_preferences
                .keys()
                .any(|id| !record.server_preferences.contains_key(id))
        {
            return Err(RegistryError::Corrupt(
                "preference names are not owned by the installation".into(),
            ));
        }
        record.enabled = enabled;
        record.skill_preferences = skill_preferences;
        record.server_preferences = server_preferences;
        record.last_operation_id = operation_id.to_string();
        let output = record.clone();
        registry.revision += 1;
        self.write_atomic(&registry)?;
        Ok(output)
    }

    /// Issue #2177 (REQ-PAP-457, DET-PAP-480): record Store provenance on an
    /// installed skill plugin for update detection and author conflict checks.
    pub fn set_store_provenance(
        &self,
        installation_id: &str,
        expected_revision: u64,
        provenance: Option<StoreProvenance>,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .get_mut(installation_id)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        record.store_provenance = provenance;
        record.last_operation_id = operation_id.to_string();
        let output = record.clone();
        registry.revision += 1;
        self.write_atomic(&registry)?;
        Ok(output)
    }

    /// REQ-PAP-378 / DET-PAP-377 (issue #2000): persist whether an MCP server
    /// is explicitly excluded from Privacy Shield placeholder protection.
    pub fn set_server_shield_exclusion(
        &self,
        installation_id: &str,
        expected_revision: u64,
        server_id: &str,
        excluded: bool,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .get_mut(installation_id)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        if !record.server_preferences.contains_key(server_id) {
            return Err(RegistryError::Corrupt(
                "server name is not owned by the installation".into(),
            ));
        }
        record
            .server_shield_exclusions
            .insert(server_id.to_string(), excluded);
        record.last_operation_id = operation_id.to_string();
        let output = record.clone();
        registry.revision += 1;
        self.write_atomic(&registry)?;
        Ok(output)
    }

    /// REQ-PAP-043 / DET-PAP-199 (issue #2291): persist whether an MCP server
    /// requires explicit `/<skill>` invocation from its owning plugin.
    pub fn set_server_skill_gated(
        &self,
        installation_id: &str,
        expected_revision: u64,
        server_id: &str,
        skill_gated: bool,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .get_mut(installation_id)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        if !record.server_preferences.contains_key(server_id) {
            return Err(RegistryError::Corrupt(
                "server name is not owned by the installation".into(),
            ));
        }
        record
            .server_skill_gated
            .insert(server_id.to_string(), skill_gated);
        record.last_operation_id = operation_id.to_string();
        let output = record.clone();
        registry.revision += 1;
        self.write_atomic(&registry)?;
        Ok(output)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn publish_replacement(
        &self,
        installation_id: &str,
        expected_revision: u64,
        staged: StagedPlugin,
        manifest: &PluginManifest,
        skill_ids: &[String],
        server_ids: &[String],
        credentials: &[CredentialMetadata],
        validation: ValidationSummary,
        timestamp: &str,
        operation_id: &str,
    ) -> Result<InstallationRecord, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let previous = registry
            .installations
            .get(installation_id)
            .cloned()
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        validate_content_id(&staged.inventory_digest)?;
        let final_path = self.snapshot_path(installation_id, &staged.inventory_digest)?;
        if final_path.exists() {
            if !final_path.is_dir() {
                return Err(RegistryError::SnapshotExists(final_path));
            }
            crate::library_fs::remove_dir_all(&staged.review_root)
                .map_err(|error| io_error(&staged.review_root, error))?;
        } else {
            move_snapshot(&staged.staged_root, &final_path)?;
            let _ = crate::library_fs::remove_dir(&staged.review_root);
        }
        let skill_preferences = skill_ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    previous.skill_preferences.get(id).copied().unwrap_or(false),
                )
            })
            .collect();
        let server_preferences = server_ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    previous
                        .server_preferences
                        .get(id)
                        .copied()
                        .unwrap_or(false),
                )
            })
            .collect();
        let record = InstallationRecord {
            installation_id: previous.installation_id.clone(),
            plugin_name: manifest.name.clone(),
            plugin_version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            active_content_id: staged.inventory_digest,
            source_display_name: staged.source.display_name,
            installed_at: previous.installed_at,
            reviewed_at: timestamp.to_string(),
            enabled: previous.enabled,
            skill_preferences,
            server_preferences,
            server_shield_exclusions: server_ids
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        previous
                            .server_shield_exclusions
                            .get(id)
                            .copied()
                            .unwrap_or(false),
                    )
                })
                .collect(),
            server_skill_gated: server_ids
                .iter()
                .map(|id| {
                    (
                        id.clone(),
                        previous
                            .server_skill_gated
                            .get(id)
                            .copied()
                            .unwrap_or(false),
                    )
                })
                .collect(),
            credentials: credentials.to_vec(),
            oauth_credentials: previous.oauth_credentials,
            validation,
            last_operation_id: operation_id.to_string(),
            store_provenance: None,
        };
        let prior = registry.revision;
        registry
            .installations
            .insert(installation_id.to_string(), record.clone());
        registry.revision += 1;
        registry.transition = Some(TransitionRecord {
            operation_id: operation_id.to_string(),
            kind: TransitionKind::Replacement,
            prior_revision: prior,
            next_revision: registry.revision,
            installation_id: installation_id.to_string(),
            content_id: record.active_content_id.clone(),
            cleanup_pending: true,
        });
        self.write_atomic(&registry)?;
        registry.revision += 1;
        registry.transition = None;
        self.write_atomic(&registry)?;
        Ok(record)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn remove(
        &self,
        installation_id: &str,
        expected_revision: u64,
        retain_data: bool,
        retain_credentials: bool,
        timestamp: &str,
        operation_id: &str,
    ) -> Result<RetainedState, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let mut registry = self.read_raw()?;
        if registry.revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: registry.revision,
            });
        }
        let record = registry
            .installations
            .remove(installation_id)
            .ok_or_else(|| RegistryError::UnknownInstallation(installation_id.to_string()))?;
        let state = RetainedState {
            installation_id: installation_id.to_string(),
            plugin_name: record.plugin_name,
            data_retained: retain_data && self.data_path(installation_id)?.exists(),
            credentials_retained: retain_credentials
                && (!record.credentials.is_empty() || !record.oauth_credentials.is_empty()),
            removed_at: timestamp.to_string(),
        };
        if state.data_retained || state.credentials_retained {
            registry
                .retained
                .insert(installation_id.to_string(), state.clone());
        } else {
            registry.retained.remove(installation_id);
        }
        let prior = registry.revision;
        registry.revision += 1;
        registry.transition = Some(TransitionRecord {
            operation_id: operation_id.to_string(),
            kind: TransitionKind::Removal,
            prior_revision: prior,
            next_revision: registry.revision,
            installation_id: installation_id.to_string(),
            content_id: record.active_content_id,
            cleanup_pending: true,
        });
        self.write_atomic(&registry)?;
        self.finish_removal_cleanup(&registry, installation_id)?;
        registry.revision += 1;
        registry.transition = None;
        self.write_atomic(&registry)?;
        Ok(state)
    }

    pub fn ensure_plugin_data(&self, installation_id: &str) -> Result<PathBuf, RegistryError> {
        let _guard = self
            .mutation
            .lock()
            .expect("plugin registry mutex poisoned");
        let registry = self.read_raw()?;
        if !registry.installations.contains_key(installation_id) {
            return Err(RegistryError::UnknownInstallation(
                installation_id.to_string(),
            ));
        }
        let path = self.data_path(installation_id)?;
        let legacy = self.support_root.join("plugin-data").join(installation_id);
        if legacy.exists() {
            copy_legacy_plugin_state(&legacy, &path)?;
        }
        crate::library_fs::create_dir_all(&path).map_err(|error| io_error(&path, error))?;
        set_private_directory(&path)?;
        Ok(path)
    }

    fn read_raw(&self) -> Result<PluginRegistryV1, RegistryError> {
        let path = self.registry_path();
        if !path.exists() {
            return Ok(PluginRegistryV1::default());
        }
        let bytes = crate::library_fs::read(&path).map_err(|error| io_error(&path, error))?;
        let registry: PluginRegistryV1 = serde_json::from_slice(&bytes)
            .map_err(|error| RegistryError::Corrupt(error.to_string()))?;
        if registry.version != REGISTRY_VERSION {
            return Err(RegistryError::Corrupt(format!(
                "unsupported version {}",
                registry.version
            )));
        }
        Ok(registry)
    }

    fn write_atomic(&self, registry: &PluginRegistryV1) -> Result<(), RegistryError> {
        let path = self.registry_path();
        let parent = path.parent().expect("registry has parent");
        crate::library_fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        let mut suffix = [0_u8; 8];
        getrandom::fill(&mut suffix).map_err(|error| RegistryError::Corrupt(error.to_string()))?;
        let temporary = parent.join(format!(
            ".plugin-registry.{}.tmp",
            suffix
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let result = (|| {
            let mut file = options
                .open(&temporary)
                .map_err(|error| io_error(&temporary, error))?;
            #[cfg(windows)]
            crate::private_fs::owner_only_file(&temporary)
                .map_err(|error| io_error(&temporary, error))?;
            let bytes = serde_json::to_vec_pretty(registry)
                .map_err(|error| RegistryError::Corrupt(error.to_string()))?;
            file.write_all(&bytes)
                .map_err(|error| io_error(&temporary, error))?;
            file.sync_all()
                .map_err(|error| io_error(&temporary, error))?;
            crate::library_fs::rename(&temporary, &path).map_err(|error| io_error(&path, error))?;
            crate::library_fs::sync_path(parent).map_err(|error| io_error(parent, error))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = crate::library_fs::remove_file(&temporary);
        }
        result
    }

    fn finish_removal_cleanup(
        &self,
        registry: &PluginRegistryV1,
        installation_id: &str,
    ) -> Result<(), RegistryError> {
        validate_installation_id(installation_id)?;
        let installation_root = self
            .support_root
            .join("plugins/installations")
            .join(installation_id);
        if installation_root.exists() {
            crate::library_fs::remove_dir_all(&installation_root)
                .map_err(|error| io_error(&installation_root, error))?;
        }
        let retain_data = registry
            .retained
            .get(installation_id)
            .is_some_and(|state| state.data_retained);
        let data = self.data_path(installation_id)?;
        if !retain_data && data.exists() {
            crate::library_fs::remove_dir_all(&data).map_err(|error| io_error(&data, error))?;
        }
        Ok(())
    }
}

// Legacy state remains recoverable until a separate, explicit cleanup. A
// pre-existing external record is never overwritten by an older library copy.
fn copy_legacy_plugin_state(source: &Path, destination: &Path) -> Result<(), RegistryError> {
    let metadata = crate::library_fs::symlink_metadata(source).map_err(|e| io_error(source, e))?;
    if metadata.file_type().is_symlink() {
        return Err(RegistryError::Corrupt("legacy plugin state contains a symbolic link; review its external destination before enabling the plugin".into()));
    }
    if metadata.is_dir() {
        crate::library_fs::create_dir_all(destination).map_err(|e| io_error(destination, e))?;
        set_private_directory(destination)?;
        for entry in crate::library_fs::read_dir(source).map_err(|e| io_error(source, e))? {
            let entry = entry.map_err(|e| io_error(source, e))?;
            copy_legacy_plugin_state(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else if metadata.is_file() {
        let bytes = crate::library_fs::read(source).map_err(|e| io_error(source, e))?;
        if destination.exists() {
            if crate::library_fs::read(destination).map_err(|e| io_error(destination, e))? != bytes
            {
                return Err(RegistryError::Corrupt("external plugin data differs from legacy data; both copies are preserved for review".into()));
            }
        } else {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)
                .map_err(|e| io_error(destination, e))?;
            file.write_all(&bytes)
                .and_then(|_| file.sync_all())
                .map_err(|e| io_error(destination, e))?;
            if crate::library_fs::read(destination).map_err(|e| io_error(destination, e))? != bytes
            {
                return Err(RegistryError::Corrupt(
                    "external plugin data copy failed verification".into(),
                ));
            }
        }
    } else {
        return Err(RegistryError::Corrupt(
            "legacy plugin state is not a regular file".into(),
        ));
    }
    Ok(())
}

fn verify_registry(
    store: &RegistryStore,
    mut registry: PluginRegistryV1,
) -> Result<VerifiedRegistry, RegistryError> {
    let mut quarantined = Vec::new();
    let ids: Vec<_> = registry.installations.keys().cloned().collect();
    for key in ids {
        let record = &registry.installations[&key];
        let result = (|| {
            validate_installation_id(&key)?;
            if record.installation_id != key {
                return Err(RegistryError::Corrupt(
                    "installation map key mismatch".into(),
                ));
            }
            validate_content_id(&record.active_content_id)?;
            let snapshot = store.snapshot_path(&key, &record.active_content_id)?;
            let expected_parent = store.support_root.join("plugins/installations");
            if !snapshot.starts_with(expected_parent) || !snapshot.is_dir() {
                return Err(RegistryError::Corrupt(
                    "active snapshot is missing or outside storage".into(),
                ));
            }
            Ok(())
        })();
        if let Err(error) = result {
            registry.installations.remove(&key);
            quarantined.push(QuarantinedInstallation {
                installation_id: key,
                reason: error.to_string(),
            });
        }
    }
    Ok(VerifiedRegistry {
        registry,
        quarantined,
    })
}

fn move_snapshot(source: &Path, destination: &Path) -> Result<(), RegistryError> {
    if destination.exists() {
        return Err(RegistryError::SnapshotExists(destination.to_path_buf()));
    }
    let parent = destination.parent().expect("snapshot has parent");
    crate::library_fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
    crate::library_fs::rename(source, destination).map_err(|error| io_error(destination, error))?;
    crate::library_fs::sync_path(parent).map_err(|error| io_error(parent, error))
}

fn validate_installation_id(id: &str) -> Result<(), RegistryError> {
    if id.len() == 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(RegistryError::InvalidId(id.to_string()))
    }
}

fn validate_content_id(id: &str) -> Result<(), RegistryError> {
    if id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(RegistryError::InvalidId(id.to_string()))
    }
}

fn io_error(path: &Path, error: std::io::Error) -> RegistryError {
    RegistryError::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

#[cfg(unix)]
fn set_private_directory(path: &Path) -> Result<(), RegistryError> {
    use std::os::unix::fs::PermissionsExt;
    crate::library_fs::set_permissions(path, crate::library_fs::Permissions::from_mode(0o700))
        .map_err(|error| io_error(path, error))
}

#[cfg(not(unix))]
fn set_private_directory(path: &Path) -> Result<(), RegistryError> {
    // DET-PAP-236 (issue #1159): the Windows owner-only access list.
    crate::private_fs::owner_only_directory(path).map_err(|error| io_error(path, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::package::{PackageIntake, SelectedDirectory, PLUGIN_SCHEMA_ID};
    use std::sync::atomic::AtomicBool;

    fn manifest() -> PluginManifest {
        PluginManifest {
            schema: PLUGIN_SCHEMA_ID.into(),
            name: "same-name".into(),
            version: Some("1.2.3".into()),
            description: Some("description".into()),
            author: Some(PluginAuthor {
                name: Some("Author".into()),
                email: Some("a@example.test".into()),
                url: Some("https://example.test".into()),
            }),
            homepage: None,
            repository: None,
            license: None,
            keywords: Some(vec![]),
            extensions: BTreeMap::new(),
        }
    }

    fn staged(support: &Path) -> StagedPlugin {
        staged_bytes(support, b"package")
    }

    fn staged_bytes(support: &Path, bytes: &[u8]) -> StagedPlugin {
        let source = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(source.path().join("plugin.json"), bytes).unwrap();
        PackageIntake::new(support)
            .stage(
                SelectedDirectory {
                    path: source.path().to_path_buf(),
                },
                &AtomicBool::new(false),
            )
            .unwrap()
    }

    fn summary() -> ValidationSummary {
        ValidationSummary {
            valid_skills: 1,
            invalid_skills: 2,
            supported_servers: 3,
            unsupported_servers: 4,
            invalid_servers: 5,
            warning_count: 6,
        }
    }

    // CONFORMANCE: REQ-PAP-214 / UT-PAP-242
    // COUNTEREXAMPLE: a field is lost, installation starts enabled, plugin data
    // appears during load/review, or registry/snapshot ownership diverges.
    #[test]
    fn ut_pap_242_install_round_trip_is_atomic_and_field_complete() {
        let support = tempfile::TempDir::new().unwrap();
        let store = RegistryStore::open(support.path());
        let empty = store.load_verified().unwrap();
        assert_eq!(empty.registry, PluginRegistryV1::default());
        assert!(empty.quarantined.is_empty());
        assert!(!support.path().join("plugin-data").exists());
        assert!(!store.registry_path().exists());

        let record = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &["skill-a".into(), "skill-b".into()],
                &["server-a".into()],
                &[CredentialMetadata {
                    server_id: "server-a".to_string(),
                    credential_id: "api-key".to_string(),
                    label: "API key".to_string(),
                    description: Some("Distinctive description".to_string()),
                    delivery_name: "SERVICE_API_KEY".to_string(),
                    target_header: None,
                    bearer: false,
                    required: true,
                    source: CredentialSource::Declared,
                    configured: false,
                }],
                summary(),
                "2026-08-08T12:00:00Z",
                "operation-a",
            )
            .unwrap();
        assert_eq!(record.installation_id.len(), 32);
        assert_eq!(record.active_content_id.len(), 64);
        assert_eq!(record.plugin_name, "same-name");
        assert_eq!(record.plugin_version.as_deref(), Some("1.2.3"));
        assert_eq!(record.description.as_deref(), Some("description"));
        assert_eq!(record.author, manifest().author);
        assert_eq!(record.installed_at, "2026-08-08T12:00:00Z");
        assert_eq!(record.reviewed_at, "2026-08-08T12:00:00Z");
        assert!(!record.enabled);
        assert!(!record.skill_preferences["skill-a"]);
        assert!(!record.skill_preferences["skill-b"]);
        assert!(!record.server_preferences["server-a"]);
        assert_eq!(record.credentials.len(), 1);
        assert_eq!(record.credentials[0].server_id, "server-a");
        assert_eq!(record.credentials[0].credential_id, "api-key");
        assert_eq!(record.credentials[0].label, "API key");
        assert_eq!(
            record.credentials[0].description.as_deref(),
            Some("Distinctive description")
        );
        assert_eq!(record.credentials[0].delivery_name, "SERVICE_API_KEY");
        assert!(record.credentials[0].required);
        assert_eq!(record.credentials[0].source, CredentialSource::Declared);
        assert!(!record.credentials[0].configured);
        assert_eq!(record.validation, summary());
        assert_eq!(record.last_operation_id, "operation-a");
        assert!(store
            .snapshot_path(&record.installation_id, &record.active_content_id)
            .unwrap()
            .join("plugin.json")
            .is_file());
        assert!(!support.path().join("plugin-data").exists());

        let loaded = store.load_verified().unwrap();
        assert!(loaded.quarantined.is_empty());
        assert_eq!(loaded.registry.revision, 2);
        assert!(loaded.registry.transition.is_none());
        assert_eq!(
            loaded.registry.installations[&record.installation_id],
            record
        );
        assert_eq!(loaded.registry.retained, BTreeMap::new());
    }

    // CONFORMANCE: REQ-PAP-215 / UT-PAP-242
    // COUNTEREXAMPLE: equal package names share data, load creates data, an
    // unknown installation gets a directory, or the directory is not private.
    #[test]
    fn ut_pap_242_plugin_data_is_lazy_private_and_identity_scoped() {
        let support = tempfile::TempDir::new().unwrap();
        let store = RegistryStore::open(support.path());
        let first = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &[],
                &[],
                &[],
                summary(),
                "t1",
                "o1",
            )
            .unwrap();
        let second = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &[],
                &[],
                &[],
                summary(),
                "t2",
                "o2",
            )
            .unwrap();
        assert_ne!(first.installation_id, second.installation_id);
        assert!(!support.path().join("plugin-data").exists());
        let first_data = store.ensure_plugin_data(&first.installation_id).unwrap();
        let second_data = store.ensure_plugin_data(&second.installation_id).unwrap();
        assert_ne!(first_data, second_data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                crate::library_fs::metadata(first_data)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        assert!(matches!(
            store.ensure_plugin_data("00000000000000000000000000000000"),
            Err(RegistryError::UnknownInstallation(_))
        ));
    }

    // CONFORMANCE: REQ-PAP-214 / UT-PAP-242
    // COUNTEREXAMPLE: a normal relative server.data_dir leaves installed
    // snapshots relative, so valid PLUGIN_ROOT/PLUGIN_DATA MCP paths become
    // invalid after an application restart and the server disappears.
    #[test]
    fn ut_pap_242_relative_support_root_is_resolved_once_at_open() {
        let store = RegistryStore::open("relative-plugin-data");
        assert!(store.support_root.is_absolute());
        assert!(store.support_root.ends_with("relative-plugin-data"));
        let snapshot = store
            .snapshot_path("00000000000000000000000000000000", &"0".repeat(64))
            .unwrap();
        assert!(snapshot.is_absolute());
    }

    #[test]
    fn ut_pap_242_corrupt_installation_quarantines_without_hiding_sibling() {
        let support = tempfile::TempDir::new().unwrap();
        let store = RegistryStore::open(support.path());
        let healthy = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &[],
                &[],
                &[],
                summary(),
                "t",
                "o",
            )
            .unwrap();
        let mut registry = store.read_raw().unwrap();
        let mut corrupt = healthy.clone();
        corrupt.installation_id = "11111111111111111111111111111111".into();
        corrupt.active_content_id = "2".repeat(64);
        registry
            .installations
            .insert(corrupt.installation_id.clone(), corrupt);
        registry.revision += 1;
        store.write_atomic(&registry).unwrap();
        let verified = store.load_verified().unwrap();
        assert_eq!(verified.registry.installations.len(), 1);
        assert_eq!(
            verified.registry.installations[&healthy.installation_id],
            healthy
        );
        assert_eq!(verified.quarantined.len(), 1);
        assert_eq!(
            verified.quarantined[0].installation_id,
            "11111111111111111111111111111111"
        );

        let unknown = PluginRegistryV1 {
            version: 2,
            ..PluginRegistryV1::default()
        };
        store.write_atomic(&unknown).unwrap();
        assert!(matches!(
            store.load_verified(),
            Err(RegistryError::Corrupt(_))
        ));
    }

    // CONFORMANCE: REQ-PAP-217 / UT-PAP-242
    // COUNTEREXAMPLE: replacement changes installation/data identity, enables a
    // new child, preserves a removed child, or removal cleans before withdrawal.
    #[test]
    fn ut_pap_242_replace_and_remove_preserve_only_owned_state() {
        let support = tempfile::TempDir::new().unwrap();
        let store = RegistryStore::open(support.path());
        let installed = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &["keep".into(), "remove".into()],
                &["server".into()],
                &[],
                summary(),
                "installed",
                "install-op",
            )
            .unwrap();
        let data = store
            .ensure_plugin_data(&installed.installation_id)
            .unwrap();
        crate::library_fs::write(data.join("sentinel"), b"persistent").unwrap();
        let preferred = store
            .set_preferences(
                &installed.installation_id,
                2,
                true,
                BTreeMap::from([("keep".into(), true), ("remove".into(), true)]),
                BTreeMap::from([("server".into(), true)]),
                "preference-op",
            )
            .unwrap();
        assert!(preferred.enabled);

        let mut replacement_manifest = manifest();
        replacement_manifest.version = Some("2.0.0".into());
        let replaced = store
            .publish_replacement(
                &installed.installation_id,
                3,
                staged_bytes(support.path(), b"replacement"),
                &replacement_manifest,
                &["keep".into(), "new".into()],
                &["server".into(), "new-server".into()],
                &[],
                summary(),
                "reviewed",
                "replace-op",
            )
            .unwrap();
        assert_eq!(replaced.installation_id, installed.installation_id);
        assert_ne!(replaced.active_content_id, installed.active_content_id);
        assert_eq!(replaced.installed_at, "installed");
        assert_eq!(replaced.reviewed_at, "reviewed");
        assert!(replaced.enabled);
        assert_eq!(
            replaced.skill_preferences,
            BTreeMap::from([("keep".into(), true), ("new".into(), false)])
        );
        assert_eq!(
            replaced.server_preferences,
            BTreeMap::from([("new-server".into(), false), ("server".into(), true)])
        );
        assert_eq!(
            crate::library_fs::read(data.join("sentinel")).unwrap(),
            b"persistent"
        );

        let retained = store
            .remove(
                &installed.installation_id,
                5,
                true,
                false,
                "removed",
                "remove-op",
            )
            .unwrap();
        assert!(retained.data_retained);
        assert!(!retained.credentials_retained);
        assert!(data.join("sentinel").is_file());
        assert!(!support
            .path()
            .join("plugins/installations")
            .join(&installed.installation_id)
            .exists());
        let loaded = store.load_verified().unwrap();
        assert_eq!(loaded.registry.revision, 7);
        assert!(!loaded
            .registry
            .installations
            .contains_key(&installed.installation_id));
        assert_eq!(
            loaded.registry.retained[&installed.installation_id],
            retained
        );
        assert!(loaded.registry.transition.is_none());
    }
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: older endpoint identities disappear on replacement, old
    // registries fail decoding, or a stale sign-in records an unowned identity.
    #[test]
    fn ut_pap_612_oauth_cleanup_inventory_is_durable_and_upgrade_safe() {
        let support = tempfile::TempDir::new().unwrap();
        let store = RegistryStore::open(support.path());
        let installed = store
            .publish_install(
                staged(support.path()),
                &manifest(),
                &[],
                &["server".into()],
                &[],
                summary(),
                "t",
                "o",
            )
            .unwrap();
        let mut legacy = serde_json::to_value(&installed).unwrap();
        legacy.as_object_mut().unwrap().remove("oauth_credentials");
        assert!(serde_json::from_value::<InstallationRecord>(legacy)
            .unwrap()
            .oauth_credentials
            .is_empty());
        assert!(matches!(
            store.record_oauth_identity(&installed.installation_id, "server", "oauth-old", 1),
            Err(RegistryError::Conflict { .. })
        ));
        store
            .record_oauth_identity(&installed.installation_id, "server", "oauth-old", 2)
            .unwrap();
        store
            .record_oauth_identity(&installed.installation_id, "server", "oauth-new", 3)
            .unwrap();
        store
            .record_oauth_identity(&installed.installation_id, "server", "oauth-new", 4)
            .unwrap();
        assert_eq!(store.load_verified().unwrap().registry.revision, 4);
        let replaced = store
            .publish_replacement(
                &installed.installation_id,
                4,
                staged(support.path()),
                &manifest(),
                &[],
                &["server".into()],
                &[],
                summary(),
                "t",
                "replace",
            )
            .unwrap();
        assert_eq!(
            replaced.oauth_credentials["server"],
            ["oauth-old", "oauth-new"]
        );
        let retained = store
            .remove(&installed.installation_id, 6, false, true, "t", "remove")
            .unwrap();
        assert!(retained.credentials_retained);
    }
}
