//! Agent Plugin lifecycle coordinator (DET-PAP-197).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, RwLock,
    },
};

use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use zeroize::Zeroizing;

use crate::plugins::{
    authoring::{PluginAuthoringSnapshot, PluginIntegrationMetadata},
    credentials::{
        build_launch_environment, parse_papyrus_extension, CredentialDescriptor,
        CredentialIdentity, CredentialVault, KeychainCredentialVault,
    },
    mcp::{
        parse_mcp_config, McpConfiguration, McpEntryOutcome, McpSupervisor, RmcpConnector,
        RuntimeConnection, RuntimeLaunch, ServerFact, ServerRouteKey, ServerState,
    },
    package::{validate_manifest, PackageIntake, SelectedDirectory, StagedPlugin},
    projection::{
        ComponentActionsDto, CredentialActionsDto, CredentialDto, LifecycleDiagnosticDto,
        MutationDto, PluginActionsDto, PluginCollectionDto, PluginDetailDto, PluginReviewDto,
        PluginSummaryDto, ReviewComponentDto, ServerAuthorizationDto, ServerDto, SkillDto, ToolDto,
    },
    skills::{SkillCatalog, SkillResourceKind},
    storage::{
        CredentialMetadata, InstallationRecord, RegistryError, RegistryStore, StoreProvenance,
        ValidationSummary,
    },
    store_package::{
        extract_verified_package, valid_skill_slug, SkillPackageVerdict, SkillPackageVerification,
    },
};

const PAGE_SIZE: usize = 50;
type ConfiguredCredentialKey = (String, String, String);
type ConfiguredCredentialSet = BTreeSet<ConfiguredCredentialKey>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OfferEligibleSkillInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OfferEligibleSkillPlugin {
    pub installation_id: String,
    pub plugin_name: String,
    pub version: Option<String>,
    pub description: Option<String>,
    pub skills: Vec<OfferEligibleSkillInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreSkillInstallState {
    NotInstalled,
    InstalledSame {
        installation_id: String,
    },
    InstalledOlder {
        installation_id: String,
        installed_version: u64,
    },
    NameConflict {
        installation_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginServiceError {
    ReviewNotFound(String),
    InstallationNotFound(String),
    ComponentNotFound(String),
    NotInstallable,
    InvalidState(String),
    Storage(String),
    Package(String),
    Credential(String),
}

impl std::fmt::Display for PluginServiceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReviewNotFound(id) => write!(formatter, "plugin review '{id}' was not found"),
            Self::InstallationNotFound(id) => {
                write!(formatter, "plugin installation '{id}' was not found")
            }
            Self::ComponentNotFound(id) => {
                write!(formatter, "plugin component '{id}' was not found")
            }
            Self::NotInstallable => formatter.write_str("plugin review is not installable"),
            Self::InvalidState(message)
            | Self::Storage(message)
            | Self::Package(message)
            | Self::Credential(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for PluginServiceError {}

impl From<RegistryError> for PluginServiceError {
    fn from(error: RegistryError) -> Self {
        match error {
            RegistryError::UnknownInstallation(id) => Self::InstallationNotFound(id),
            other => Self::Storage(other.to_string()),
        }
    }
}

#[derive(Clone)]
struct ReviewSession {
    staged: StagedPlugin,
    manifest: crate::plugins::package::ManifestValidation,
    skills: Vec<crate::plugins::skills::SkillDescriptor>,
    skill_diagnostics: Vec<crate::plugins::skills::SkillDiagnostic>,
    mcp: McpConfiguration,
    credentials: Vec<CredentialDescriptor>,
    credential_diagnostic: Option<crate::plugins::credentials::PapyrusExtensionDiagnostic>,
    validation: ValidationSummary,
    replacement_installation_id: Option<String>,
}

pub struct PluginService {
    store: RegistryStore,
    support_root: PathBuf,
    reviews: Mutex<HashMap<String, ReviewSession>>,
    vault: Arc<dyn CredentialVault>,
    supervisor: Arc<McpSupervisor>,
    generation: AtomicU64,
    authoring_generation: AtomicU64,
    authoring: RwLock<Arc<PluginAuthoringSnapshot>>,
    lifecycle: tokio::sync::Mutex<()>,
    oauth: Mutex<HashMap<ServerRouteKey, Arc<crate::plugins::mcp::oauth::OAuthClient>>>,
}

impl PluginService {
    pub fn open(support_root: impl Into<PathBuf>) -> Self {
        Self::with_dependencies(
            support_root,
            Arc::new(KeychainCredentialVault),
            Arc::new(McpSupervisor::new(Arc::new(RmcpConnector))),
        )
    }

    pub fn with_dependencies(
        support_root: impl Into<PathBuf>,
        vault: Arc<dyn CredentialVault>,
        supervisor: Arc<McpSupervisor>,
    ) -> Self {
        let store = RegistryStore::open(support_root);
        let support_root = store.support_root().to_path_buf();
        Self {
            store,
            support_root,
            reviews: Mutex::new(HashMap::new()),
            vault,
            supervisor,
            generation: AtomicU64::new(1),
            authoring_generation: AtomicU64::new(1),
            authoring: RwLock::new(Arc::new(PluginAuthoringSnapshot::empty())),
            lifecycle: tokio::sync::Mutex::new(()),
            oauth: Mutex::new(HashMap::new()),
        }
    }

    pub fn authoring_snapshot(&self) -> Arc<PluginAuthoringSnapshot> {
        let _ = self.refresh_authoring_snapshot();
        Arc::clone(
            &self
                .authoring
                .read()
                .expect("plugin authoring snapshot lock poisoned"),
        )
    }

    pub fn review_directory(&self, path: &Path) -> Result<PluginReviewDto, PluginServiceError> {
        let staged = PackageIntake::new(&self.support_root)
            .stage(
                SelectedDirectory {
                    path: path.to_path_buf(),
                },
                &AtomicBool::new(false),
            )
            .map_err(|error| PluginServiceError::Package(error.to_string()))?;
        let review = inspect_review(&self.store, staged, None)?;
        let dto = self.project_review(&review);
        self.reviews
            .lock()
            .expect("plugin review lock poisoned")
            .insert(review.staged.review_id.clone(), review);
        Ok(dto)
    }

    pub fn review_replacement_directory(
        &self,
        installation_id: &str,
        path: &Path,
    ) -> Result<PluginReviewDto, PluginServiceError> {
        let installed = self.installation(installation_id)?;
        let staged = PackageIntake::new(&self.support_root)
            .stage(
                SelectedDirectory {
                    path: path.to_path_buf(),
                },
                &AtomicBool::new(false),
            )
            .map_err(|error| PluginServiceError::Package(error.to_string()))?;
        let review = inspect_review(&self.store, staged, Some(installation_id.to_string()))?;
        if review
            .manifest
            .manifest
            .as_ref()
            .is_some_and(|manifest| manifest.name != installed.plugin_name)
        {
            let actual = review
                .manifest
                .manifest
                .as_ref()
                .map(|manifest| manifest.name.as_str())
                .unwrap_or("invalid plugin");
            let message = format!(
                "replacement package '{actual}' does not match installed plugin '{}'",
                installed.plugin_name
            );
            review
                .staged
                .cancel()
                .map_err(|error| PluginServiceError::Package(error.to_string()))?;
            return Err(PluginServiceError::InvalidState(message));
        }
        let dto = self.project_review(&review);
        self.reviews
            .lock()
            .expect("plugin review lock poisoned")
            .insert(review.staged.review_id.clone(), review);
        Ok(dto)
    }

    pub fn review(&self, review_id: &str) -> Result<PluginReviewDto, PluginServiceError> {
        let reviews = self.reviews.lock().expect("plugin review lock poisoned");
        let review = reviews
            .get(review_id)
            .ok_or_else(|| PluginServiceError::ReviewNotFound(review_id.to_string()))?;
        Ok(self.project_review(review))
    }

    pub fn cancel_review(&self, review_id: &str) -> Result<MutationDto, PluginServiceError> {
        let review = self
            .reviews
            .lock()
            .expect("plugin review lock poisoned")
            .remove(review_id)
            .ok_or_else(|| PluginServiceError::ReviewNotFound(review_id.to_string()))?;
        for descriptor in &review.credentials {
            let identity = CredentialIdentity::new(
                &review.staged.provisional_installation_id,
                &descriptor.server_id,
                &descriptor.credential_id,
            )
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
            self.vault
                .delete(&identity)
                .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        }
        review
            .staged
            .cancel()
            .map_err(|error| PluginServiceError::Package(error.to_string()))?;
        Ok(MutationDto {
            operation_id: random_id()?,
            revision: self.store.load_verified()?.registry.revision,
            installation_id: None,
            review_id: Some(review_id.to_string()),
            component_id: None,
            state: "cancelled".into(),
            notice: "Plugin review cancelled; nothing was installed.".into(),
        })
    }

    pub fn set_review_credential(
        &self,
        review_id: &str,
        server_id: &str,
        credential_id: &str,
        value: &[u8],
    ) -> Result<PluginReviewDto, PluginServiceError> {
        let reviews = self.reviews.lock().expect("plugin review lock poisoned");
        let review = reviews
            .get(review_id)
            .ok_or_else(|| PluginServiceError::ReviewNotFound(review_id.to_string()))?;
        if review.replacement_installation_id.is_some() {
            return Err(PluginServiceError::InvalidState(
                "replacement review cannot change active credentials before commit".into(),
            ));
        }
        if !review.credentials.iter().any(|descriptor| {
            descriptor.server_id == server_id && descriptor.credential_id == credential_id
        }) {
            return Err(PluginServiceError::ComponentNotFound(format!(
                "{server_id}/{credential_id}"
            )));
        }
        let identity = CredentialIdentity::new(
            &review.staged.provisional_installation_id,
            server_id,
            credential_id,
        )
        .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        self.vault
            .set(&identity, value)
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        Ok(self.project_review(review))
    }

    pub async fn install_disabled(
        &self,
        review_id: &str,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let review = self
            .reviews
            .lock()
            .expect("plugin review lock poisoned")
            .remove(review_id)
            .ok_or_else(|| PluginServiceError::ReviewNotFound(review_id.to_string()))?;
        if review.replacement_installation_id.is_some() {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::InvalidState(
                "replacement review must use the replacement confirmation route".into(),
            ));
        }
        let Some(manifest) = review.manifest.manifest.as_ref() else {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::NotInstallable);
        };
        if !self.project_review(&review).installable {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::NotInstallable);
        }
        let skill_ids = review
            .skills
            .iter()
            .map(|skill| skill.directory_id.clone())
            .collect::<Vec<_>>();
        let server_ids = server_ids(&review.mcp).into_iter().collect::<Vec<_>>();
        let credentials = review
            .credentials
            .iter()
            .map(|descriptor| {
                self.credential_metadata(&review.staged.provisional_installation_id, descriptor)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let installation_id = review.staged.provisional_installation_id.clone();
        let operation_id = random_id()?;
        self.store.publish_install(
            review.staged,
            manifest,
            &skill_ids,
            &server_ids,
            &credentials,
            review.validation,
            &now(),
            &operation_id,
        )?;
        self.detail(&installation_id).await
    }

    pub async fn confirm_replacement(
        &self,
        review_id: &str,
        expected_revision: u64,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let review = self
            .reviews
            .lock()
            .expect("plugin review lock poisoned")
            .remove(review_id)
            .ok_or_else(|| PluginServiceError::ReviewNotFound(review_id.to_string()))?;
        let Some(installation_id) = review.replacement_installation_id.clone() else {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::InvalidState(
                "installation review cannot be confirmed as a replacement".into(),
            ));
        };
        let Some(manifest) = review.manifest.manifest.as_ref() else {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::NotInstallable);
        };
        if !self.project_review(&review).installable {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::NotInstallable);
        }
        let previous = self.installation(&installation_id)?;
        if manifest.name != previous.plugin_name {
            self.reviews
                .lock()
                .expect("plugin review lock poisoned")
                .insert(review_id.to_string(), review);
            return Err(PluginServiceError::InvalidState(
                "replacement package identity changed after review".into(),
            ));
        }
        let skill_ids = review
            .skills
            .iter()
            .map(|skill| skill.directory_id.clone())
            .collect::<Vec<_>>();
        let server_ids = server_ids(&review.mcp).into_iter().collect::<Vec<_>>();
        let credentials = review
            .credentials
            .iter()
            .map(|descriptor| self.credential_metadata(&installation_id, descriptor))
            .collect::<Result<Vec<_>, _>>()?;
        self.cancel_oauth(&installation_id);
        for server_id in previous.server_preferences.keys() {
            self.supervisor
                .disable(&ServerRouteKey {
                    installation_id: installation_id.clone(),
                    server_id: server_id.clone(),
                })
                .await;
        }
        let operation_id = random_id()?;
        let published = self.store.publish_replacement(
            &installation_id,
            expected_revision,
            review.staged.clone(),
            manifest,
            &skill_ids,
            &server_ids,
            &credentials,
            review.validation.clone(),
            &now(),
            &operation_id,
        );
        let record = match published {
            Ok(record) => record,
            Err(error) => {
                self.reconcile(&previous).await;
                self.reviews
                    .lock()
                    .expect("plugin review lock poisoned")
                    .insert(review_id.to_string(), review);
                return Err(error.into());
            }
        };
        self.reconcile(&record).await;
        self.detail(&installation_id).await
    }

    /// Issue #2177 (REQ-PAP-456, DET-PAP-480): list installed skill-only
    /// plugins eligible to be packaged and offered in the Papyrus Store.
    pub fn offer_eligible_skill_plugins(
        &self,
    ) -> Result<Vec<OfferEligibleSkillPlugin>, PluginServiceError> {
        let verified = self.store.load_verified()?;
        let mut eligible = Vec::new();
        for record in verified.registry.installations.values() {
            if !record.server_preferences.is_empty() || !valid_skill_slug(&record.plugin_name) {
                continue;
            }
            let Ok(snapshot) = self
                .store
                .snapshot_path(&record.installation_id, &record.active_content_id)
            else {
                continue;
            };
            if snapshot.join("mcp.json").exists() {
                continue;
            }
            let manifest_check = validate_manifest(&snapshot);
            if !manifest_check.is_valid()
                || manifest_check
                    .diagnostics
                    .iter()
                    .any(|d| d.code == "manifest.unknown_field")
            {
                continue;
            }
            let Ok(catalog) = SkillCatalog::discover(
                &snapshot,
                &record.installation_id,
                &record.active_content_id,
                &record.plugin_name,
                record.plugin_version.clone(),
                true,
                &BTreeSet::new(),
            ) else {
                continue;
            };
            if !catalog.diagnostics().is_empty() || catalog.descriptors().is_empty() {
                continue;
            }
            let mut valid = true;
            let mut skills = Vec::new();
            for skill in catalog.descriptors() {
                if !skill.valid
                    || skill.resources.iter().any(|r| {
                        !matches!(
                            r.kind,
                            SkillResourceKind::Reference | SkillResourceKind::Asset
                        )
                    })
                {
                    valid = false;
                    break;
                }
                let (Some(name), Some(description)) = (&skill.name, &skill.description) else {
                    valid = false;
                    break;
                };
                skills.push(OfferEligibleSkillInfo {
                    name: name.clone(),
                    description: description.clone(),
                });
            }
            if !valid || skills.is_empty() {
                continue;
            }
            eligible.push(OfferEligibleSkillPlugin {
                installation_id: record.installation_id.clone(),
                plugin_name: record.plugin_name.clone(),
                version: record.plugin_version.clone(),
                description: record.description.clone(),
                skills,
            });
        }
        eligible.sort_by(|a, b| a.plugin_name.cmp(&b.plugin_name));
        Ok(eligible)
    }

    pub fn plugin_snapshot_path(
        &self,
        installation_id: &str,
    ) -> Result<PathBuf, PluginServiceError> {
        let record = self.installation(installation_id)?;
        self.store
            .snapshot_path(&record.installation_id, &record.active_content_id)
            .map_err(Into::into)
    }

    pub fn store_skill_install_state(
        &self,
        plugin_name: &str,
        author_fingerprint: &str,
        content_hash: &str,
    ) -> Result<StoreSkillInstallState, PluginServiceError> {
        let verified = self.store.load_verified()?;
        if let Some(record) = verified
            .registry
            .installations
            .values()
            .find(|record| record.plugin_name == plugin_name)
        {
            if let Some(prov) = &record.store_provenance {
                if prov.author_fingerprint == author_fingerprint {
                    if prov.content_hash == content_hash {
                        return Ok(StoreSkillInstallState::InstalledSame {
                            installation_id: record.installation_id.clone(),
                        });
                    }
                    return Ok(StoreSkillInstallState::InstalledOlder {
                        installation_id: record.installation_id.clone(),
                        installed_version: prov.version_index,
                    });
                }
            }
            return Ok(StoreSkillInstallState::NameConflict {
                installation_id: record.installation_id.clone(),
            });
        }
        Ok(StoreSkillInstallState::NotInstalled)
    }

    /// Issue #2177 (REQ-PAP-457, DET-PAP-480): install or update a verified
    /// Store skill package, record Store provenance, and enable the plugin and
    /// all of its valid skills immediately so `/skill` works in chat right away.
    pub async fn install_or_update_store_skill(
        &self,
        verified: &SkillPackageVerification,
        item_id: &str,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        if verified.verdict != SkillPackageVerdict::Verified {
            return Err(PluginServiceError::InvalidState(
                "skill package signature does not verify".into(),
            ));
        }
        let _lifecycle = self.lifecycle.lock().await;
        let state = self.store_skill_install_state(
            &verified.plugin_name,
            &verified.author,
            &verified.content_hash,
        )?;
        let existing_id = match state {
            StoreSkillInstallState::NameConflict { .. } => {
                return Err(PluginServiceError::InvalidState(
                    "plugin_name_conflict".into(),
                ));
            }
            StoreSkillInstallState::InstalledSame { installation_id } => {
                let record = self.installation(&installation_id)?;
                let mut skills = record.skill_preferences.clone();
                for value in skills.values_mut() {
                    *value = true;
                }
                let revision = self.store.load_verified()?.registry.revision;
                let _ = self.store.set_preferences(
                    &installation_id,
                    revision,
                    true,
                    skills,
                    BTreeMap::new(),
                    &random_id()?,
                )?;
                let revision = self.store.load_verified()?.registry.revision;
                let _ = self.store.set_store_provenance(
                    &installation_id,
                    revision,
                    Some(StoreProvenance {
                        item_id: item_id.to_string(),
                        author_fingerprint: verified.author.clone(),
                        content_hash: verified.content_hash.clone(),
                        version_index: verified.version_index,
                    }),
                    &random_id()?,
                )?;
                self.reconcile(&self.installation(&installation_id)?).await;
                return self.detail(&installation_id).await;
            }
            StoreSkillInstallState::InstalledOlder {
                installation_id, ..
            } => Some(installation_id),
            StoreSkillInstallState::NotInstalled => None,
        };

        let extract_parent = self
            .support_root
            .join(format!("plugins/store-extract-{}", random_id()?));
        let extract_dir = extract_parent.join(&verified.plugin_name);
        let stage_result = (|| -> Result<ReviewSession, PluginServiceError> {
            extract_verified_package(verified, &extract_dir)
                .map_err(PluginServiceError::Package)?;
            let staged = PackageIntake::new(&self.support_root)
                .stage(
                    SelectedDirectory {
                        path: extract_dir.clone(),
                    },
                    &AtomicBool::new(false),
                )
                .map_err(|error| PluginServiceError::Package(error.to_string()))?;
            inspect_review(&self.store, staged, existing_id.clone())
        })();
        let _ = crate::library_fs::remove_dir_all(&extract_parent);
        let review = stage_result?;
        let Some(manifest) = review.manifest.manifest.as_ref() else {
            let _ = review.staged.cancel();
            return Err(PluginServiceError::NotInstallable);
        };
        if !self.project_review(&review).installable
            || !server_ids(&review.mcp).is_empty()
            || review.skills.is_empty()
        {
            let _ = review.staged.cancel();
            return Err(PluginServiceError::NotInstallable);
        }
        let skill_ids: Vec<String> = review
            .skills
            .iter()
            .map(|skill| skill.directory_id.clone())
            .collect();
        let target_id = if let Some(installation_id) = existing_id {
            let expected_revision = self.store.load_verified()?.registry.revision;
            self.store.publish_replacement(
                &installation_id,
                expected_revision,
                review.staged,
                manifest,
                &skill_ids,
                &[],
                &[],
                review.validation,
                &now(),
                &random_id()?,
            )?;
            installation_id
        } else {
            let installation_id = review.staged.provisional_installation_id.clone();
            self.store.publish_install(
                review.staged,
                manifest,
                &skill_ids,
                &[],
                &[],
                review.validation,
                &now(),
                &random_id()?,
            )?;
            installation_id
        };

        let enabled_skills = review
            .skills
            .iter()
            .map(|skill| (skill.directory_id.clone(), skill.valid))
            .collect();
        let revision = self.store.load_verified()?.registry.revision;
        let _ = self.store.set_preferences(
            &target_id,
            revision,
            true,
            enabled_skills,
            BTreeMap::new(),
            &random_id()?,
        )?;
        let revision = self.store.load_verified()?.registry.revision;
        let record = self.store.set_store_provenance(
            &target_id,
            revision,
            Some(StoreProvenance {
                item_id: item_id.to_string(),
                author_fingerprint: verified.author.clone(),
                content_hash: verified.content_hash.clone(),
                version_index: verified.version_index,
            }),
            &random_id()?,
        )?;
        self.reconcile(&record).await;
        self.detail(&target_id).await
    }

    pub async fn collection(
        &self,
        cursor: Option<&str>,
    ) -> Result<PluginCollectionDto, PluginServiceError> {
        let verified = self.store.load_verified()?;
        let mut ids = verified
            .registry
            .installations
            .keys()
            .filter(|id| cursor.is_none_or(|cursor| id.as_str() > cursor))
            .take(PAGE_SIZE + 1)
            .cloned()
            .collect::<Vec<_>>();
        let next_cursor = (ids.len() > PAGE_SIZE).then(|| ids[PAGE_SIZE - 1].clone());
        ids.truncate(PAGE_SIZE);
        let records = ids
            .iter()
            .map(|id| verified.registry.installations[id].clone())
            .collect::<Vec<_>>();
        let configured = self.configured_credentials(&records).await?;
        let mut items = Vec::with_capacity(ids.len());
        for record in &records {
            items.push(self.summary(record, &configured)?);
        }
        Ok(PluginCollectionDto {
            revision: verified.registry.revision,
            items,
            retained: verified.registry.retained.into_values().collect(),
            quarantined: verified.quarantined,
            next_cursor,
        })
    }

    pub async fn reconcile_startup(&self) -> Result<(), PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let records = self
            .store
            .load_verified()?
            .registry
            .installations
            .into_values()
            .collect::<Vec<_>>();
        for record in records {
            self.reconcile(&record).await;
        }
        self.refresh_authoring_snapshot()?;
        Ok(())
    }

    pub async fn detail(
        &self,
        installation_id: &str,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let verified = self.store.load_verified()?;
        let record = verified
            .registry
            .installations
            .get(installation_id)
            .cloned()
            .ok_or_else(|| PluginServiceError::InstallationNotFound(installation_id.to_string()))?;
        let configured = self
            .configured_credentials(std::slice::from_ref(&record))
            .await?;
        let components = self.components(&record, &configured)?;
        Ok(PluginDetailDto {
            summary: self.summary(&record, &configured)?,
            active_content_id: record.active_content_id.clone(),
            skills: components.skills,
            servers: components.servers,
            credentials: components.credentials,
            validation: record.validation.clone(),
            actions: PluginActionsDto {
                can_enable: true,
                can_replace: true,
                can_remove: true,
            },
        })
    }

    pub async fn set_plugin_enabled(
        &self,
        installation_id: &str,
        expected_revision: u64,
        enabled: bool,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let record = self.update_preferences(
            installation_id,
            expected_revision,
            Some(enabled),
            None,
            None,
        )?;
        self.reconcile(&record).await;
        self.detail(installation_id).await
    }

    /// REQ-PAP-378 / DET-PAP-377 (issue #2000): update per-server Privacy Shield
    /// exclusion and immediately refresh the authoring snapshot.
    pub async fn set_server_shield_exclusion(
        &self,
        installation_id: &str,
        server_id: &str,
        expected_revision: u64,
        excluded: bool,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store.set_server_shield_exclusion(
            installation_id,
            expected_revision,
            server_id,
            excluded,
            &random_id()?,
        )?;
        self.refresh_authoring_snapshot()?;
        self.detail(installation_id).await
    }

    /// REQ-PAP-043 / DET-PAP-199 (issue #2291): update per-server Skill-gating
    /// preference and immediately refresh the authoring snapshot.
    pub async fn set_server_skill_gated(
        &self,
        installation_id: &str,
        server_id: &str,
        expected_revision: u64,
        skill_gated: bool,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store.set_server_skill_gated(
            installation_id,
            expected_revision,
            server_id,
            skill_gated,
            &random_id()?,
        )?;
        self.refresh_authoring_snapshot()?;
        self.detail(installation_id).await
    }

    pub async fn set_skill_enabled(
        &self,
        installation_id: &str,
        skill_id: &str,
        expected_revision: u64,
        enabled: bool,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let record = self.update_preferences(
            installation_id,
            expected_revision,
            None,
            Some((skill_id, enabled)),
            None,
        )?;
        self.reconcile(&record).await;
        self.detail(installation_id).await
    }

    pub async fn set_server_enabled(
        &self,
        installation_id: &str,
        server_id: &str,
        expected_revision: u64,
        enabled: bool,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let record = self.update_preferences(
            installation_id,
            expected_revision,
            None,
            None,
            Some((server_id, enabled)),
        )?;
        self.reconcile(&record).await;
        self.detail(installation_id).await
    }

    pub async fn set_credential(
        &self,
        installation_id: &str,
        server_id: &str,
        credential_id: &str,
        value: &[u8],
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let record = self.installation(installation_id)?;
        if !record.credentials.iter().any(|credential| {
            credential.server_id == server_id && credential.credential_id == credential_id
        }) {
            return Err(PluginServiceError::ComponentNotFound(format!(
                "{server_id}/{credential_id}"
            )));
        }
        let identity = CredentialIdentity::new(installation_id, server_id, credential_id)
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        let vault = Arc::clone(&self.vault);
        let value = Zeroizing::new(value.to_vec());
        tokio::task::spawn_blocking(move || vault.set(&identity, value.as_slice()))
            .await
            .map_err(|_| {
                PluginServiceError::Credential(
                    "plugin credential storage worker stopped unexpectedly".to_string(),
                )
            })?
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        self.reconcile(&record).await;
        self.detail(installation_id).await
    }

    pub async fn delete_credential(
        &self,
        installation_id: &str,
        server_id: &str,
        credential_id: &str,
    ) -> Result<PluginDetailDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let record = self.installation(installation_id)?;
        if !record.credentials.iter().any(|credential| {
            credential.server_id == server_id && credential.credential_id == credential_id
        }) {
            return Err(PluginServiceError::ComponentNotFound(format!(
                "{server_id}/{credential_id}"
            )));
        }
        let identity = CredentialIdentity::new(installation_id, server_id, credential_id)
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        let vault = Arc::clone(&self.vault);
        tokio::task::spawn_blocking(move || vault.delete(&identity))
            .await
            .map_err(|_| {
                PluginServiceError::Credential(
                    "plugin credential storage worker stopped unexpectedly".to_string(),
                )
            })?
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        self.reconcile(&record).await;
        self.detail(installation_id).await
    }

    pub async fn probe_server(
        &self,
        installation_id: &str,
        server_id: &str,
    ) -> Result<ServerDto, PluginServiceError> {
        let record = self.installation(installation_id)?;
        let connection = if let Ok(metadata) = self.remote_metadata(&record, server_id) {
            self.remote_connection(&record, server_id, metadata)?
        } else {
            let (template, credentials) = self.launch_inputs(&record, server_id)?;
            let environment = build_launch_environment(
                &template,
                installation_id,
                server_id,
                &credentials,
                self.vault.as_ref(),
            )
            .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
            RuntimeConnection::Stdio {
                template,
                environment,
            }
        };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst);
        let probe = self
            .supervisor
            .probe(RuntimeLaunch {
                installation_id: installation_id.to_string(),
                server_id: server_id.to_string(),
                content_id: record.active_content_id.clone(),
                generation,
                connection,
            })
            .await;
        if probe.fact.state != ServerState::Connected {
            let message = probe
                .fact
                .diagnostic
                .map(|diagnostic| diagnostic.message)
                .unwrap_or_else(|| "MCP connection test failed".to_string());
            return Err(PluginServiceError::InvalidState(message));
        }
        self.detail(installation_id)
            .await?
            .servers
            .into_iter()
            .find(|server| server.server_id == server_id)
            .ok_or_else(|| PluginServiceError::ComponentNotFound(server_id.to_string()))
    }

    pub async fn remove(
        &self,
        installation_id: &str,
        expected_revision: u64,
        retain_data: bool,
        retain_credentials: bool,
    ) -> Result<MutationDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let actual_revision = self.store.load_verified()?.registry.revision;
        if actual_revision != expected_revision {
            return Err(PluginServiceError::Storage(
                RegistryError::Conflict {
                    expected: expected_revision,
                    actual: actual_revision,
                }
                .to_string(),
            ));
        }
        let record = self.installation(installation_id)?;
        let remote_clients = record
            .server_preferences
            .keys()
            .filter_map(|server| {
                self.remote_metadata(&record, server)
                    .ok()
                    .and_then(|m| self.oauth_client(&record, server, &m.url).ok())
            })
            .collect::<Vec<_>>();
        self.cancel_oauth(installation_id);

        for server_id in record.server_preferences.keys() {
            self.supervisor
                .disable(&ServerRouteKey {
                    installation_id: installation_id.to_string(),
                    server_id: server_id.clone(),
                })
                .await;
        }
        if !retain_credentials {
            for client in remote_clients {
                client
                    .disconnect()
                    .await
                    .map_err(PluginServiceError::Credential)?;
            }
            for (server, identities) in &record.oauth_credentials {
                for credential in identities {
                    let identity = CredentialIdentity::new(installation_id, server, credential)
                        .map_err(|e| PluginServiceError::Credential(e.to_string()))?;
                    self.vault
                        .delete(&identity)
                        .map_err(|e| PluginServiceError::Credential(e.to_string()))?;
                }
            }
            for credential in &record.credentials {
                let identity = CredentialIdentity::new(
                    installation_id,
                    &credential.server_id,
                    &credential.credential_id,
                )
                .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
                self.vault
                    .delete(&identity)
                    .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
            }
        }
        let operation_id = random_id()?;
        let _ = self.store.remove(
            installation_id,
            expected_revision,
            retain_data,
            retain_credentials,
            &now(),
            &operation_id,
        )?;
        self.refresh_authoring_snapshot()?;
        Ok(MutationDto {
            operation_id,
            revision: self.store.load_verified()?.registry.revision,
            installation_id: Some(installation_id.to_string()),
            review_id: None,
            component_id: None,
            state: "removed".into(),
            notice: "Plugin removed.".into(),
        })
    }

    /// DET-PAP-041 / UT-PAP-353: install bundled example plugins into a
    /// development support directory. Existing names are replaced only when
    /// the snapshot identity changes; enablement and credentials are kept.
    pub async fn seed_bundled_packages(
        &self,
        packages_root: &Path,
    ) -> Result<(), PluginServiceError> {
        let mut packages = crate::library_fs::read_dir(packages_root)
            .map_err(|error| {
                PluginServiceError::Package(format!(
                    "cannot read {}: {error}",
                    packages_root.display()
                ))
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join("plugin.json").is_file())
            .collect::<Vec<_>>();
        packages.sort();
        for package in packages {
            if let Err(error) = self.seed_one_bundled_package(&package).await {
                eprintln!(
                    "[papyrus] bundled plugin {} was not installed: {error}",
                    package.display()
                );
            }
        }
        Ok(())
    }

    async fn seed_one_bundled_package(&self, package: &Path) -> Result<(), PluginServiceError> {
        let name = plugin_manifest_name(package)?;
        let collection = self.collection(None).await?;
        if let Some(item) = collection.items.iter().find(|item| item.name == name) {
            let current = self.detail(&item.installation_id).await?;
            let review = self.review_replacement_directory(&item.installation_id, package)?;
            if !review.installable || review.content_id == current.active_content_id {
                self.cancel_review(&review.review_id)?;
                return Ok(());
            }
            self.confirm_replacement(&review.review_id, collection.revision)
                .await?;
            return Ok(());
        }
        let review = self.review_directory(package)?;
        if !review.installable {
            self.cancel_review(&review.review_id)?;
            return Err(PluginServiceError::NotInstallable);
        }
        let installed = self.install_disabled(&review.review_id).await?;
        let installation_id = installed.summary.installation_id;
        let revision = self.collection(None).await?.revision;
        let detail = self
            .set_plugin_enabled(&installation_id, revision, true)
            .await?;
        for skill in detail.skills {
            if skill.preferred_enabled {
                continue;
            }
            let revision = self.collection(None).await?.revision;
            self.set_skill_enabled(&installation_id, &skill.directory_id, revision, true)
                .await?;
        }
        Ok(())
    }

    fn installation(&self, id: &str) -> Result<InstallationRecord, PluginServiceError> {
        self.store
            .load_verified()?
            .registry
            .installations
            .get(id)
            .cloned()
            .ok_or_else(|| PluginServiceError::InstallationNotFound(id.to_string()))
    }

    fn update_preferences(
        &self,
        installation_id: &str,
        expected_revision: u64,
        parent: Option<bool>,
        skill: Option<(&str, bool)>,
        server: Option<(&str, bool)>,
    ) -> Result<InstallationRecord, PluginServiceError> {
        let record = self.installation(installation_id)?;
        let mut skills = record.skill_preferences.clone();
        let mut servers = record.server_preferences.clone();
        if let Some((id, value)) = skill {
            let Some(preference) = skills.get_mut(id) else {
                return Err(PluginServiceError::ComponentNotFound(id.to_string()));
            };
            *preference = value;
        }
        if let Some((id, value)) = server {
            let Some(preference) = servers.get_mut(id) else {
                return Err(PluginServiceError::ComponentNotFound(id.to_string()));
            };
            *preference = value;
        }
        self.store
            .set_preferences(
                installation_id,
                expected_revision,
                parent.unwrap_or(record.enabled),
                skills,
                servers,
                &random_id()?,
            )
            .map_err(Into::into)
    }

    async fn reconcile(&self, record: &InstallationRecord) {
        let Ok(snapshot) = self
            .store
            .snapshot_path(&record.installation_id, &record.active_content_id)
        else {
            return;
        };
        let data = match self.store.data_path(&record.installation_id) {
            Ok(path) => path,
            Err(_) => return,
        };
        let mcp = read_mcp(&snapshot, &data);
        let descriptors = descriptors_from_record(record);
        let entries = match mcp {
            McpConfiguration::Valid { entries, .. } => entries,
            McpConfiguration::Absent | McpConfiguration::Invalid { .. } => Vec::new(),
        };
        for entry in entries {
            let key = ServerRouteKey {
                installation_id: record.installation_id.clone(),
                server_id: entry.server_id.clone(),
            };
            match entry.outcome {
                // REQ-PAP-413 / DET-PAP-417: where local plugin servers are
                // deferred, the server is neither searched for nor started.
                McpEntryOutcome::SupportedStdio(_)
                    if !crate::platform::local_plugin_servers_available() =>
                {
                    let _ = self.supervisor.disable(&key).await;
                    let _ = self.supervisor.set_inactive_fact(inactive_fact(
                        key,
                        Some(record.active_content_id.clone()),
                        ServerState::Unsupported,
                    ));
                }
                McpEntryOutcome::SupportedStdio(template) => {
                    let preferred = record
                        .server_preferences
                        .get(&entry.server_id)
                        .copied()
                        .unwrap_or(false);
                    if !record.enabled || !preferred {
                        let _ = self.supervisor.disable(&key).await;
                        let _ = self.supervisor.set_inactive_fact(inactive_fact(
                            key,
                            Some(record.active_content_id.clone()),
                            ServerState::Disabled,
                        ));
                        continue;
                    }
                    let environment = match build_launch_environment(
                        &template,
                        &record.installation_id,
                        &entry.server_id,
                        &descriptors,
                        self.vault.as_ref(),
                    ) {
                        Ok(environment) => environment,
                        Err(_) => {
                            let _ = self.supervisor.disable(&key).await;
                            let _ = self.supervisor.set_inactive_fact(inactive_fact(
                                key,
                                Some(record.active_content_id.clone()),
                                ServerState::WaitingCredential,
                            ));
                            continue;
                        }
                    };
                    let generation = self.generation.fetch_add(1, Ordering::SeqCst);
                    let _ = self
                        .supervisor
                        .enable(RuntimeLaunch {
                            installation_id: record.installation_id.clone(),
                            server_id: entry.server_id,
                            content_id: record.active_content_id.clone(),
                            generation,
                            connection: RuntimeConnection::Stdio {
                                template,
                                environment,
                            },
                        })
                        .await;
                }
                McpEntryOutcome::SupportedRemote(remote) => {
                    let preferred = record
                        .server_preferences
                        .get(&entry.server_id)
                        .copied()
                        .unwrap_or(false);
                    if !record.enabled || !preferred {
                        if let Some(client) = self.oauth.lock().unwrap().remove(&key) {
                            client.cancel();
                        }
                        let _ = self.supervisor.disable(&key).await;
                        let _ = self.supervisor.set_inactive_fact(inactive_fact(
                            key,
                            Some(record.active_content_id.clone()),
                            ServerState::Disabled,
                        ));
                        continue;
                    }
                    match self.remote_connection(record, &entry.server_id, remote) {
                        Ok(connection) => {
                            self.supervisor.start_remote(RuntimeLaunch {
                                installation_id: record.installation_id.clone(),
                                server_id: entry.server_id,
                                content_id: record.active_content_id.clone(),
                                generation: self.generation.fetch_add(1, Ordering::SeqCst),
                                connection,
                            });
                        }
                        Err(_) => {
                            let _ = self.supervisor.disable(&key).await;
                            let _ = self.supervisor.set_inactive_fact(inactive_fact(
                                key,
                                Some(record.active_content_id.clone()),
                                ServerState::WaitingCredential,
                            ));
                        }
                    }
                }
                McpEntryOutcome::UnsupportedRemote(_) => {
                    let _ = self.supervisor.disable(&key).await;
                    let _ = self.supervisor.set_inactive_fact(inactive_fact(
                        key,
                        Some(record.active_content_id.clone()),
                        ServerState::Unsupported,
                    ));
                }
                McpEntryOutcome::Invalid(_) => {
                    let _ = self.supervisor.disable(&key).await;
                    let _ = self.supervisor.set_inactive_fact(inactive_fact(
                        key,
                        Some(record.active_content_id.clone()),
                        ServerState::Invalid,
                    ));
                }
            }
        }
        let _ = self.refresh_authoring_snapshot();
    }

    fn refresh_authoring_snapshot(&self) -> Result<(), PluginServiceError> {
        let records = self
            .store
            .load_verified()?
            .registry
            .installations
            .into_values()
            .collect::<Vec<_>>();
        let mut shield_excluded_servers = BTreeSet::new();
        let mut skill_gated_servers = BTreeSet::new();
        let mut plugin_metadata = BTreeMap::new();
        let mut catalogs = Vec::with_capacity(records.len());
        for record in records {
            for (server_id, excluded) in &record.server_shield_exclusions {
                if *excluded {
                    shield_excluded_servers
                        .insert((record.installation_id.clone(), server_id.clone()));
                }
            }
            for (server_id, gated) in &record.server_skill_gated {
                if *gated {
                    skill_gated_servers.insert((record.installation_id.clone(), server_id.clone()));
                }
            }
            let snapshot = self
                .store
                .snapshot_path(&record.installation_id, &record.active_content_id)?;
            let manifest = validate_manifest(&snapshot).manifest;
            let description = record
                .description
                .clone()
                .or_else(|| manifest.as_ref().and_then(|m| m.description.clone()));
            let author = manifest
                .as_ref()
                .and_then(|m| m.author.as_ref())
                .and_then(|a| a.name.clone());
            let keywords = manifest
                .as_ref()
                .and_then(|m| m.keywords.clone())
                .unwrap_or_default();
            plugin_metadata.insert(
                record.installation_id.clone(),
                PluginIntegrationMetadata {
                    plugin_name: record.plugin_name.clone(),
                    description,
                    author,
                    keywords,
                },
            );
            let enabled = record
                .skill_preferences
                .iter()
                .filter_map(|(id, enabled)| enabled.then_some(id.clone()))
                .collect::<BTreeSet<_>>();
            catalogs.push(
                SkillCatalog::discover(
                    &snapshot,
                    &record.installation_id,
                    &record.active_content_id,
                    &record.plugin_name,
                    record.plugin_version.clone(),
                    record.enabled,
                    &enabled,
                )
                .map_err(|error| PluginServiceError::Package(error.to_string()))?,
            );
        }
        let generation = self.authoring_generation.fetch_add(1, Ordering::SeqCst);
        let snapshot =
            PluginAuthoringSnapshot::assemble(generation, catalogs, Arc::clone(&self.supervisor))
                .with_shield_excluded_servers(shield_excluded_servers)
                .with_skill_gated_servers(skill_gated_servers)
                .with_plugin_metadata(plugin_metadata);
        *self
            .authoring
            .write()
            .expect("plugin authoring snapshot lock poisoned") = Arc::new(snapshot);
        Ok(())
    }

    async fn configured_credentials(
        &self,
        records: &[InstallationRecord],
    ) -> Result<ConfiguredCredentialSet, PluginServiceError> {
        let identities = records
            .iter()
            .flat_map(|record| {
                record.credentials.iter().filter_map(|credential| {
                    let identity = CredentialIdentity::new(
                        &record.installation_id,
                        &credential.server_id,
                        &credential.credential_id,
                    )
                    .ok()?;
                    Some((
                        (
                            record.installation_id.clone(),
                            credential.server_id.clone(),
                            credential.credential_id.clone(),
                        ),
                        identity,
                    ))
                })
            })
            .collect::<Vec<_>>();
        let vault = Arc::clone(&self.vault);
        tokio::task::spawn_blocking(move || {
            identities
                .into_iter()
                .filter_map(|(key, identity)| {
                    vault
                        .configured(&identity)
                        .ok()
                        .filter(|configured| *configured)
                        .map(|_| key)
                })
                .collect()
        })
        .await
        .map_err(|_| {
            PluginServiceError::Credential(
                "plugin credential storage worker stopped unexpectedly".to_string(),
            )
        })
    }

    fn summary(
        &self,
        record: &InstallationRecord,
        configured: &ConfiguredCredentialSet,
    ) -> Result<PluginSummaryDto, PluginServiceError> {
        let configured_count = record
            .credentials
            .iter()
            .filter(|credential| {
                credential_is_configured(configured, &record.installation_id, credential)
            })
            .count();
        let status = if !record.enabled {
            "disabled"
        } else if record.credentials.iter().any(|credential| {
            credential.required
                && !credential_is_configured(configured, &record.installation_id, credential)
        }) {
            "credential_required"
        } else {
            let components = self.components(record, configured)?;
            integration_readiness_status(
                &components
                    .servers
                    .iter()
                    .map(|server| (&server.state, server.tool_count))
                    .collect::<Vec<_>>(),
                components
                    .skills
                    .iter()
                    .any(|skill| skill.valid && skill.effective_enabled),
            )
        };
        Ok(PluginSummaryDto {
            installation_id: record.installation_id.clone(),
            name: record.plugin_name.clone(),
            version: record.plugin_version.clone(),
            description: record.description.clone(),
            author: record.author.clone(),
            enabled: record.enabled,
            status: status.into(),
            skill_count: record.skill_preferences.len(),
            server_count: record.server_preferences.len(),
            credential_count: record.credentials.len(),
            configured_credential_count: configured_count,
            warning_count: record.validation.warning_count,
            source_display_name: record.source_display_name.clone(),
            installed_at: record.installed_at.clone(),
            reviewed_at: record.reviewed_at.clone(),
        })
    }

    fn components(
        &self,
        record: &InstallationRecord,
        configured: &ConfiguredCredentialSet,
    ) -> Result<Components, PluginServiceError> {
        let snapshot = self
            .store
            .snapshot_path(&record.installation_id, &record.active_content_id)?;
        let data = self.store.data_path(&record.installation_id)?;
        let enabled_skills = record
            .skill_preferences
            .iter()
            .filter_map(|(id, enabled)| enabled.then_some(id.clone()))
            .collect::<BTreeSet<_>>();
        let catalog = SkillCatalog::discover(
            &snapshot,
            &record.installation_id,
            &record.active_content_id,
            &record.plugin_name,
            record.plugin_version.clone(),
            record.enabled,
            &enabled_skills,
        )
        .map_err(|error| PluginServiceError::Package(error.to_string()))?;
        let skills = catalog
            .descriptors()
            .iter()
            .map(|skill| SkillDto {
                installation_id: skill.route.installation_id.clone(),
                content_id: skill.route.content_id.clone(),
                directory_id: skill.directory_id.clone(),
                name: skill.name.clone(),
                description: skill.description.clone(),
                license: skill.license.clone(),
                compatibility: skill.compatibility.clone(),
                preview: skill.preview.clone(),
                valid: skill.valid,
                preferred_enabled: skill.preferred_enabled,
                effective_enabled: skill.effective_enabled,
                resources: skill.resources.clone(),
                diagnostics: skill.diagnostics.clone(),
                actions: ComponentActionsDto {
                    can_enable: skill.valid,
                    can_open: true,
                    can_test: false,
                },
            })
            .collect();
        let mcp = read_mcp(&snapshot, &data);
        let credentials = record
            .credentials
            .iter()
            .map(|metadata| {
                self.credential_dto_with_state(
                    &record.installation_id,
                    metadata,
                    credential_is_configured(configured, &record.installation_id, metadata),
                )
            })
            .collect::<Vec<_>>();
        let mut servers = Vec::new();
        if let McpConfiguration::Valid { entries, .. } = mcp {
            for entry in entries {
                servers.push(self.server_dto(record, entry, &credentials));
            }
        }
        Ok(Components {
            skills,
            servers,
            credentials,
        })
    }

    fn server_dto(
        &self,
        record: &InstallationRecord,
        entry: crate::plugins::mcp::ValidatedMcpEntry,
        all_credentials: &[CredentialDto],
    ) -> ServerDto {
        let key = ServerRouteKey {
            installation_id: record.installation_id.clone(),
            server_id: entry.server_id.clone(),
        };
        let preferred = record
            .server_preferences
            .get(&entry.server_id)
            .copied()
            .unwrap_or(false);
        let scoped_credentials = all_credentials
            .iter()
            .filter(|credential| credential.server_id == entry.server_id)
            .cloned()
            .collect::<Vec<_>>();
        let missing_required = scoped_credentials
            .iter()
            .any(|credential| credential.required && !credential.configured);
        let endpoint = match &entry.outcome {
            McpEntryOutcome::SupportedRemote(remote)
            | McpEntryOutcome::UnsupportedRemote(remote) => {
                Some(crate::plugins::mcp::remote::safe_endpoint(&remote.url))
            }
            _ => None,
        };
        let remote = if let McpEntryOutcome::SupportedRemote(remote) = &entry.outcome {
            Some(remote)
        } else {
            None
        };
        let has_authorization = remote.is_some_and(|r| {
            r.headers
                .keys()
                .any(|h| h.eq_ignore_ascii_case("authorization"))
        }) || record.credentials.iter().any(|c| {
            c.server_id == entry.server_id
                && c.target_header
                    .as_ref()
                    .is_some_and(|h| h.eq_ignore_ascii_case("authorization"))
        });
        let signed_in = remote
            .filter(|_| !has_authorization)
            .and_then(|r| self.oauth_client(record, &entry.server_id, &r.url).ok())
            .is_some_and(|c| c.configured());
        let (transport, supported, valid, names, configuration_diagnostics) = match &entry.outcome {
            McpEntryOutcome::SupportedStdio(template) => (
                "stdio".to_string(),
                crate::platform::local_plugin_servers_available(),
                true,
                template.env.keys().cloned().collect(),
                Vec::new(),
            ),
            McpEntryOutcome::SupportedRemote(_) => {
                ("streamable-http".into(), true, true, Vec::new(), Vec::new())
            }
            McpEntryOutcome::UnsupportedRemote(remote) => (
                format!("{:?}", remote.transport).to_ascii_lowercase(),
                false,
                true,
                Vec::new(),
                vec![LifecycleDiagnosticDto {
                    code: "mcp.transport.unsupported".into(),
                    path: format!("mcp.json/mcpServers/{}", entry.server_id),
                    severity: "warning".into(),
                    message: remote.unsupported_reason.clone(),
                }],
            ),
            McpEntryOutcome::Invalid(diagnostic) => (
                "invalid".into(),
                false,
                false,
                Vec::new(),
                vec![LifecycleDiagnosticDto {
                    code: diagnostic.code.clone(),
                    path: diagnostic.path.clone(),
                    severity: "fatal".into(),
                    message: diagnostic.message.clone(),
                }],
            ),
        };
        let fact = self.supervisor.fact(&key).unwrap_or_else(|| {
            let state = if !valid {
                ServerState::Invalid
            } else if !supported {
                ServerState::Unsupported
            } else if !record.enabled || !preferred {
                ServerState::Disabled
            } else if missing_required {
                ServerState::WaitingCredential
            } else {
                ServerState::Stopped
            };
            inactive_fact(key.clone(), Some(record.active_content_id.clone()), state)
        });
        let routes = self
            .supervisor
            .routes()
            .into_iter()
            .filter(|route| route.key == key)
            .collect::<Vec<_>>();
        let tools = routes
            .iter()
            .map(|route| ToolDto {
                name: route.tool_name.clone(),
                title: route.title.clone(),
                description: route.description.clone(),
                input_schema: route.input_schema.clone(),
                output_schema: route.output_schema.clone(),
                annotations: route.annotations.clone(),
                icons: route.icons.clone(),
                meta: route.meta.clone(),
            })
            .collect::<Vec<_>>();
        let telemetry = self
            .supervisor
            .telemetry()
            .into_iter()
            .filter(|item| item.key == key)
            .collect::<Vec<_>>();
        let unavailable_on_platform =
            transport == "stdio" && !crate::platform::local_plugin_servers_available();
        let exclude_from_privacy_shield = record
            .server_shield_exclusions
            .get(&entry.server_id)
            .copied()
            .unwrap_or(false);
        let skill_gated = record
            .server_skill_gated
            .get(&entry.server_id)
            .copied()
            .unwrap_or(false);
        ServerDto {
            installation_id: record.installation_id.clone(),
            content_id: record.active_content_id.clone(),
            server_id: entry.server_id,
            transport,
            endpoint,
            can_sign_in: remote.is_some()
                && !has_authorization
                && record.enabled
                && preferred
                && (signed_in || matches!(fact.state, ServerState::AwaitingAuthorization)),
            signed_in,
            supported,
            unavailable_on_platform,
            valid,
            preferred_enabled: preferred,
            exclude_from_privacy_shield,
            skill_gated,
            effective_enabled: record.enabled
                && preferred
                && supported
                && valid
                && !missing_required
                && matches!(fact.state, ServerState::Connected),
            state: fact.state,
            last_attempt_at: fact.last_attempt_at,
            diagnostic: fact.diagnostic,
            tool_count: tools.len().max(fact.tool_count),
            tools,
            calls: telemetry.iter().map(|item| item.calls).sum(),
            successes: telemetry.iter().map(|item| item.successes).sum(),
            failures: telemetry.iter().map(|item| item.failures).sum(),
            visible_environment_names: names,
            credentials: scoped_credentials,
            configuration_diagnostics,
            actions: ComponentActionsDto {
                can_enable: valid && supported,
                can_open: true,
                can_test: valid && supported && !missing_required,
            },
        }
    }

    fn credential_metadata(
        &self,
        installation_id: &str,
        descriptor: &CredentialDescriptor,
    ) -> Result<CredentialMetadata, PluginServiceError> {
        let identity = CredentialIdentity::new(
            installation_id,
            &descriptor.server_id,
            &descriptor.credential_id,
        )
        .map_err(|error| PluginServiceError::Credential(error.to_string()))?;
        Ok(CredentialMetadata {
            server_id: descriptor.server_id.clone(),
            credential_id: descriptor.credential_id.clone(),
            label: descriptor.label.clone(),
            description: descriptor.description.clone(),
            delivery_name: descriptor
                .target_header
                .clone()
                .unwrap_or_else(|| descriptor.target_env.clone()),
            target_header: descriptor.target_header.clone(),
            bearer: descriptor.bearer,
            required: descriptor.required,
            source: descriptor.source,
            configured: self.vault.configured(&identity).unwrap_or(false),
        })
    }

    fn credential_dto(
        &self,
        installation_id: &str,
        metadata: &CredentialMetadata,
    ) -> CredentialDto {
        let configured = self.metadata_configured(installation_id, metadata);
        self.credential_dto_with_state(installation_id, metadata, configured)
    }

    fn credential_dto_with_state(
        &self,
        installation_id: &str,
        metadata: &CredentialMetadata,
        configured: bool,
    ) -> CredentialDto {
        CredentialDto {
            installation_id: installation_id.to_string(),
            server_id: metadata.server_id.clone(),
            credential_id: metadata.credential_id.clone(),
            label: metadata.label.clone(),
            description: metadata.description.clone(),
            delivery_name: metadata.delivery_name.clone(),
            required: metadata.required,
            configured,
            source: metadata.source,
            actions: CredentialActionsDto {
                can_add: !configured,
                can_replace: configured,
                can_remove: configured,
            },
        }
    }

    fn metadata_configured(&self, installation_id: &str, metadata: &CredentialMetadata) -> bool {
        CredentialIdentity::new(
            installation_id,
            &metadata.server_id,
            &metadata.credential_id,
        )
        .ok()
        .and_then(|identity| self.vault.configured(&identity).ok())
        .unwrap_or(false)
    }

    fn launch_inputs(
        &self,
        record: &InstallationRecord,
        server_id: &str,
    ) -> Result<
        (
            crate::plugins::mcp::LaunchTemplate,
            Vec<CredentialDescriptor>,
        ),
        PluginServiceError,
    > {
        let snapshot = self
            .store
            .snapshot_path(&record.installation_id, &record.active_content_id)?;
        let data = self.store.data_path(&record.installation_id)?;
        let McpConfiguration::Valid { entries, .. } = read_mcp(&snapshot, &data) else {
            return Err(PluginServiceError::ComponentNotFound(server_id.to_string()));
        };
        let template = entries
            .into_iter()
            .find(|entry| entry.server_id == server_id)
            .and_then(|entry| match entry.outcome {
                McpEntryOutcome::SupportedStdio(template) => Some(template),
                _ => None,
            })
            .ok_or_else(|| PluginServiceError::ComponentNotFound(server_id.to_string()))?;
        Ok((template, descriptors_from_record(record)))
    }

    fn remote_connection(
        &self,
        record: &InstallationRecord,
        server: &str,
        metadata: crate::plugins::mcp::RemoteMetadata,
    ) -> Result<RuntimeConnection, PluginServiceError> {
        let mut secrets = std::collections::BTreeMap::new();
        for descriptor in descriptors_from_record(record)
            .iter()
            .filter(|d| d.server_id == server)
        {
            let header = descriptor.target_header.as_ref().ok_or_else(|| {
                PluginServiceError::Credential(
                    "Remote credentials require an explicit HTTP header target".into(),
                )
            })?;
            let identity =
                CredentialIdentity::new(&record.installation_id, server, &descriptor.credential_id)
                    .map_err(|e| PluginServiceError::Credential(e.to_string()))?;
            let value = self.vault.read_for_launch(&identity).map_err(|_| {
                PluginServiceError::Credential(
                    "Cannot read the remote credential from protected storage".into(),
                )
            })?;
            match value {
                None if descriptor.required => {
                    return Err(PluginServiceError::Credential(
                        "Save the required HTTP credential before connecting".into(),
                    ))
                }
                None => {}
                Some(value) => {
                    let value = std::str::from_utf8(&value).map_err(|_| {
                        PluginServiceError::Credential("Invalid HTTP credential encoding".into())
                    })?;
                    if value.is_empty() {
                        return Err(PluginServiceError::Credential(
                            "Empty HTTP credential".into(),
                        ));
                    }
                    secrets.insert(
                        header.clone(),
                        Zeroizing::new(if descriptor.bearer {
                            format!("Bearer {value}")
                        } else {
                            value.to_string()
                        }),
                    );
                }
            }
        }
        let oauth = if metadata
            .headers
            .keys()
            .chain(secrets.keys())
            .any(|name| name.eq_ignore_ascii_case("authorization"))
        {
            None
        } else {
            Some(self.oauth_client(record, server, &metadata.url)?)
        };
        Ok(RuntimeConnection::Remote(
            crate::plugins::mcp::remote::RemoteLaunch {
                metadata,
                secrets,
                oauth,
            },
        ))
    }

    fn oauth_client(
        &self,
        record: &InstallationRecord,
        server: &str,
        endpoint: &str,
    ) -> Result<Arc<crate::plugins::mcp::oauth::OAuthClient>, PluginServiceError> {
        let key = ServerRouteKey {
            installation_id: record.installation_id.clone(),
            server_id: server.into(),
        };
        let mut clients = self.oauth.lock().unwrap();
        if let Some(client) = clients
            .get(&key)
            .filter(|c| c.is_active() && c.matches_resource(endpoint))
        {
            return Ok(Arc::clone(client));
        }
        if let Some(client) = clients.remove(&key) {
            client.cancel();
        }
        let path = self
            .store
            .snapshot_path(&record.installation_id, &record.active_content_id)?;
        let manifest = validate_manifest(&path)
            .manifest
            .ok_or_else(|| PluginServiceError::Package("Invalid installed plugin".into()))?;
        let value = manifest
            .extensions
            .get(crate::plugins::credentials::PAPYRUS_EXTENSION_NAMESPACE)
            .and_then(|v| v.get("oauth"))
            .and_then(|v| v.get(server))
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let config = serde_json::from_value(value).map_err(|_| {
            PluginServiceError::Credential("Invalid plugin OAuth configuration".into())
        })?;
        let client = Arc::new(
            crate::plugins::mcp::oauth::OAuthClient::new(
                endpoint,
                &record.installation_id,
                server,
                Arc::clone(&self.vault),
                config,
            )
            .map_err(PluginServiceError::Credential)?,
        );
        clients.insert(key, Arc::clone(&client));
        Ok(client)
    }

    fn cancel_oauth(&self, installation: &str) {
        let mut clients = self.oauth.lock().unwrap();
        clients.retain(|key, client| {
            if key.installation_id == installation {
                client.cancel();
                false
            } else {
                true
            }
        });
    }

    fn remote_metadata(
        &self,
        record: &InstallationRecord,
        server: &str,
    ) -> Result<crate::plugins::mcp::RemoteMetadata, PluginServiceError> {
        let path = self
            .store
            .snapshot_path(&record.installation_id, &record.active_content_id)?;
        let data = self.store.data_path(&record.installation_id)?;
        let McpConfiguration::Valid { entries, .. } = read_mcp(&path, &data) else {
            return Err(PluginServiceError::ComponentNotFound(server.into()));
        };
        entries
            .into_iter()
            .find(|e| e.server_id == server)
            .and_then(|e| {
                if let McpEntryOutcome::SupportedRemote(m) = e.outcome {
                    Some(m)
                } else {
                    None
                }
            })
            .ok_or_else(|| PluginServiceError::ComponentNotFound(server.into()))
    }

    pub async fn authorize_server(
        &self,
        installation: &str,
        server: &str,
        expected_revision: u64,
    ) -> Result<ServerAuthorizationDto, PluginServiceError> {
        let revision = self.store.load_verified()?.registry.revision;
        if revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: revision,
            }
            .into());
        }
        let record = self.installation(installation)?;
        if !record.enabled
            || !record
                .server_preferences
                .get(server)
                .copied()
                .unwrap_or(false)
        {
            return Err(PluginServiceError::InvalidState(
                "Enable the plugin and server before signing in".into(),
            ));
        }
        let metadata = self.remote_metadata(&record, server)?;
        let client = self.oauth_client(&record, server, &metadata.url)?;
        {
            let _lifecycle = self.lifecycle.lock().await;
            self.store.record_oauth_identity(
                installation,
                server,
                client.credential_id(),
                expected_revision,
            )?;
        }
        client
            .authorize()
            .await
            .map_err(PluginServiceError::Credential)?;
        let _lifecycle = self.lifecycle.lock().await;
        let current = self.installation(installation)?;
        if current.active_content_id != record.active_content_id
            || !current.enabled
            || !current
                .server_preferences
                .get(server)
                .copied()
                .unwrap_or(false)
        {
            client.cancel();
            return Err(PluginServiceError::InvalidState(
                "The integration changed during sign-in".into(),
            ));
        }
        self.reconcile(&current).await;
        Ok(ServerAuthorizationDto {
            detail: self.detail(installation).await?,
            notice: "Signed in. The connection is being refreshed.".into(),
        })
    }

    pub async fn disconnect_server(
        &self,
        installation: &str,
        server: &str,
        expected_revision: u64,
    ) -> Result<ServerAuthorizationDto, PluginServiceError> {
        let _lifecycle = self.lifecycle.lock().await;
        let revision = self.store.load_verified()?.registry.revision;
        if revision != expected_revision {
            return Err(RegistryError::Conflict {
                expected: expected_revision,
                actual: revision,
            }
            .into());
        }
        let record = self.installation(installation)?;
        let metadata = self.remote_metadata(&record, server)?;
        let client = self.oauth_client(&record, server, &metadata.url)?;
        let _ =
            self.update_preferences(installation, revision, None, None, Some((server, false)))?;
        let _ = self
            .supervisor
            .disable(&ServerRouteKey {
                installation_id: installation.into(),
                server_id: server.into(),
            })
            .await;
        let notice = client
            .disconnect()
            .await
            .map_err(PluginServiceError::Credential)?;
        Ok(ServerAuthorizationDto {
            detail: self.detail(installation).await?,
            notice,
        })
    }

    fn project_review(&self, review: &ReviewSession) -> PluginReviewDto {
        let manifest = review.manifest.manifest.as_ref();
        let diagnostics =
            review
                .manifest
                .diagnostics
                .clone()
                .into_iter()
                .map(Into::into)
                .chain(
                    review
                        .skill_diagnostics
                        .iter()
                        .map(|diagnostic| LifecycleDiagnosticDto {
                            code: diagnostic.code.clone(),
                            path: diagnostic.path.clone(),
                            severity: if diagnostic.fatal { "fatal" } else { "warning" }.into(),
                            message: diagnostic.message.clone(),
                        }),
                )
                .chain(review.credential_diagnostic.iter().map(|diagnostic| {
                    LifecycleDiagnosticDto {
                        code: diagnostic.code.clone(),
                        path: diagnostic.path.clone(),
                        severity: "warning".into(),
                        message: diagnostic.message.clone(),
                    }
                }))
                .chain(match &review.mcp {
                    McpConfiguration::Invalid { diagnostic } => Some(LifecycleDiagnosticDto {
                        code: diagnostic.code.clone(),
                        path: diagnostic.path.clone(),
                        severity: "fatal".into(),
                        message: diagnostic.message.clone(),
                    }),
                    _ => None,
                })
                .collect::<Vec<_>>();
        let skills = review
            .skills
            .iter()
            .map(|skill| ReviewComponentDto {
                transport: None,
                component_id: skill.directory_id.clone(),
                kind: "skill".into(),
                name: skill.name.clone(),
                description: skill.description.clone(),
                state: if skill.valid { "valid" } else { "invalid" }.into(),
                diagnostic: skill
                    .diagnostics
                    .first()
                    .map(|diagnostic| LifecycleDiagnosticDto {
                        code: diagnostic.code.clone(),
                        path: diagnostic.path.clone(),
                        severity: if diagnostic.fatal { "fatal" } else { "warning" }.into(),
                        message: diagnostic.message.clone(),
                    }),
            })
            .collect();
        let servers = review_components(&review.mcp);
        let credential_owner = review
            .replacement_installation_id
            .as_deref()
            .unwrap_or(&review.staged.provisional_installation_id);
        let credentials = review
            .credentials
            .iter()
            .map(|descriptor| {
                let metadata = self
                    .credential_metadata(credential_owner, descriptor)
                    .unwrap_or_else(|_| CredentialMetadata {
                        server_id: descriptor.server_id.clone(),
                        credential_id: descriptor.credential_id.clone(),
                        label: descriptor.label.clone(),
                        description: descriptor.description.clone(),
                        delivery_name: descriptor
                            .target_header
                            .clone()
                            .unwrap_or_else(|| descriptor.target_env.clone()),
                        target_header: descriptor.target_header.clone(),
                        bearer: descriptor.bearer,
                        required: descriptor.required,
                        source: descriptor.source,
                        configured: false,
                    });
                let mut credential = self.credential_dto(credential_owner, &metadata);
                if review.replacement_installation_id.is_some() {
                    credential.actions = CredentialActionsDto {
                        can_add: false,
                        can_replace: false,
                        can_remove: false,
                    };
                }
                credential
            })
            .collect::<Vec<_>>();
        let installable = review.manifest.is_valid()
            && review.credential_diagnostic.is_none()
            && !matches!(review.mcp, McpConfiguration::Invalid { .. });
        PluginReviewDto {
            review_id: review.staged.review_id.clone(),
            provisional_installation_id: review.staged.provisional_installation_id.clone(),
            replacement_installation_id: review.replacement_installation_id.clone(),
            source_display_name: review.staged.source.display_name.clone(),
            resolved_location: review.staged.source.canonical_path.clone(),
            content_id: review.staged.inventory_digest.clone(),
            entry_count: review.staged.entry_count,
            total_bytes: review.staged.total_bytes,
            name: manifest.map(|manifest| manifest.name.clone()),
            version: manifest.and_then(|manifest| manifest.version.clone()),
            description: manifest.and_then(|manifest| manifest.description.clone()),
            author: manifest.and_then(|manifest| manifest.author.clone()),
            skills,
            servers,
            credentials,
            diagnostics,
            validation: review.validation.clone(),
            installable,
            can_cancel: true,
            can_install: installable,
        }
    }
}

struct Components {
    skills: Vec<SkillDto>,
    servers: Vec<ServerDto>,
    credentials: Vec<CredentialDto>,
}

fn inspect_review(
    store: &RegistryStore,
    staged: StagedPlugin,
    replacement_installation_id: Option<String>,
) -> Result<ReviewSession, PluginServiceError> {
    let manifest = validate_manifest(&staged.staged_root);
    let plugin_name = manifest
        .manifest
        .as_ref()
        .map(|manifest| manifest.name.clone())
        .unwrap_or_else(|| "invalid-plugin".into());
    let plugin_version = manifest
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.version.clone());
    let catalog = SkillCatalog::discover(
        &staged.staged_root,
        &staged.provisional_installation_id,
        &staged.inventory_digest,
        plugin_name,
        plugin_version,
        false,
        &BTreeSet::new(),
    )
    .map_err(|error| PluginServiceError::Package(error.to_string()))?;
    let skills = catalog.descriptors().to_vec();
    let skill_diagnostics = catalog.diagnostics().to_vec();
    let plugin_data = store.data_path(&staged.provisional_installation_id)?;
    let mcp = read_mcp(&staged.staged_root, &plugin_data);
    let ids = server_ids(&mcp);
    let extension = manifest
        .manifest
        .as_ref()
        .map(|manifest| parse_papyrus_extension(manifest, &ids));
    let credentials = extension
        .as_ref()
        .map(|extension| extension.credentials.clone())
        .unwrap_or_default();
    let credential_diagnostic = extension.and_then(|extension| extension.diagnostic);
    let (supported_servers, unsupported_servers, invalid_servers) = server_counts(&mcp);
    let validation = ValidationSummary {
        valid_skills: skills.iter().filter(|skill| skill.valid).count() as u32,
        invalid_skills: skills.iter().filter(|skill| !skill.valid).count() as u32,
        supported_servers,
        unsupported_servers,
        invalid_servers,
        warning_count: manifest.diagnostics.len() as u32
            + skill_diagnostics.len() as u32
            + u32::from(credential_diagnostic.is_some()),
    };
    Ok(ReviewSession {
        staged,
        manifest,
        skills,
        skill_diagnostics,
        mcp,
        credentials,
        credential_diagnostic,
        validation,
        replacement_installation_id,
    })
}

fn plugin_manifest_name(package: &Path) -> Result<String, PluginServiceError> {
    let path = package.join("plugin.json");
    let bytes = crate::library_fs::read(&path).map_err(|error| {
        PluginServiceError::Package(format!("cannot read {}: {error}", path.display()))
    })?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| PluginServiceError::Package(format!("invalid plugin.json: {error}")))?;
    value
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .ok_or_else(|| PluginServiceError::Package("plugin package has no name".into()))
}

fn read_mcp(snapshot: &Path, data: &Path) -> McpConfiguration {
    let path = snapshot.join("mcp.json");
    if !path.exists() {
        return McpConfiguration::Absent;
    }
    match crate::library_fs::read(path) {
        Ok(bytes) => parse_mcp_config(&bytes, snapshot, data),
        Err(error) => McpConfiguration::Invalid {
            diagnostic: crate::plugins::mcp::McpDiagnostic {
                code: "mcp.unreadable".into(),
                path: "mcp.json".into(),
                message: error.to_string(),
            },
        },
    }
}

fn server_ids(mcp: &McpConfiguration) -> BTreeSet<String> {
    match mcp {
        McpConfiguration::Valid { entries, .. } => entries
            .iter()
            .map(|entry| entry.server_id.clone())
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn server_counts(mcp: &McpConfiguration) -> (u32, u32, u32) {
    let McpConfiguration::Valid { entries, .. } = mcp else {
        return (
            0,
            0,
            u32::from(matches!(mcp, McpConfiguration::Invalid { .. })),
        );
    };
    entries.iter().fold((0, 0, 0), |mut counts, entry| {
        match entry.outcome {
            McpEntryOutcome::SupportedStdio(_) | McpEntryOutcome::SupportedRemote(_) => {
                counts.0 += 1
            }
            McpEntryOutcome::UnsupportedRemote(_) => counts.1 += 1,
            McpEntryOutcome::Invalid(_) => counts.2 += 1,
        }
        counts
    })
}

fn review_components(mcp: &McpConfiguration) -> Vec<ReviewComponentDto> {
    let McpConfiguration::Valid { entries, .. } = mcp else {
        return Vec::new();
    };
    entries
        .iter()
        .map(|entry| match &entry.outcome {
            McpEntryOutcome::SupportedStdio(_) => ReviewComponentDto {
                transport: Some("stdio".into()),
                component_id: entry.server_id.clone(),
                kind: "mcp_server".into(),
                name: Some(entry.server_id.clone()),
                description: Some("Local stdio MCP server".into()),
                state: "supported".into(),
                diagnostic: None,
            },
            McpEntryOutcome::SupportedRemote(remote) => ReviewComponentDto {
                transport: Some("streamable-http".into()),
                component_id: entry.server_id.clone(),
                kind: "mcp_server".into(),
                name: Some(entry.server_id.clone()),
                description: Some(format!(
                    "Remote MCP service: {}",
                    crate::plugins::mcp::remote::safe_endpoint(&remote.url)
                )),
                state: "supported".into(),
                diagnostic: None,
            },
            McpEntryOutcome::UnsupportedRemote(remote) => ReviewComponentDto {
                transport: Some(
                    match remote.transport {
                        crate::plugins::mcp::RemoteTransport::Sse => "sse",
                        crate::plugins::mcp::RemoteTransport::StreamableHttp => "streamable-http",
                    }
                    .into(),
                ),
                component_id: entry.server_id.clone(),
                kind: "mcp_server".into(),
                name: Some(entry.server_id.clone()),
                description: Some(format!("{:?} transport", remote.transport)),
                state: "unsupported".into(),
                diagnostic: Some(LifecycleDiagnosticDto {
                    code: "mcp.transport.unsupported".into(),
                    path: format!("mcp.json/mcpServers/{}", entry.server_id),
                    severity: "warning".into(),
                    message: remote.unsupported_reason.clone(),
                }),
            },
            McpEntryOutcome::Invalid(diagnostic) => ReviewComponentDto {
                transport: None,
                component_id: entry.server_id.clone(),
                kind: "mcp_server".into(),
                name: Some(entry.server_id.clone()),
                description: None,
                state: "invalid".into(),
                diagnostic: Some(LifecycleDiagnosticDto {
                    code: diagnostic.code.clone(),
                    path: diagnostic.path.clone(),
                    severity: "fatal".into(),
                    message: diagnostic.message.clone(),
                }),
            },
        })
        .collect()
}

fn descriptors_from_record(record: &InstallationRecord) -> Vec<CredentialDescriptor> {
    record
        .credentials
        .iter()
        .map(|credential| CredentialDescriptor {
            server_id: credential.server_id.clone(),
            credential_id: credential.credential_id.clone(),
            label: credential.label.clone(),
            description: credential.description.clone(),
            required: credential.required,
            target_env: if credential.target_header.is_some() {
                String::new()
            } else {
                credential.delivery_name.clone()
            },
            target_header: credential.target_header.clone(),
            bearer: credential.bearer,
            source: credential.source,
        })
        .collect()
}

fn inactive_fact(
    key: ServerRouteKey,
    content_id: Option<String>,
    state: ServerState,
) -> ServerFact {
    ServerFact {
        key,
        content_id,
        generation: None,
        state,
        last_attempt_at: None,
        diagnostic: None,
        tool_count: 0,
    }
}

fn credential_is_configured(
    configured: &ConfiguredCredentialSet,
    installation_id: &str,
    credential: &CredentialMetadata,
) -> bool {
    configured.contains(&(
        installation_id.to_string(),
        credential.server_id.clone(),
        credential.credential_id.clone(),
    ))
}

fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

fn random_id() -> Result<String, PluginServiceError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| PluginServiceError::Storage(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

// REQ-PAP-224 / DET-PAP-198: readiness is independent of saved enablement.
fn integration_readiness_status(
    servers: &[(&ServerState, usize)],
    usable_skill: bool,
) -> &'static str {
    if servers.is_empty() {
        return if usable_skill { "enabled" } else { "stopped" };
    }
    servers
        .iter()
        .map(|(state, tools)| match state {
            ServerState::Invalid => (0, "invalid"),
            ServerState::Unsupported => (1, "unsupported"),
            ServerState::Failed { .. } | ServerState::Crashed => (2, "failed"),
            ServerState::AwaitingAuthorization => (3, "awaiting_authorization"),
            ServerState::WaitingCredential => (4, "credential_required"),
            ServerState::Reconnecting => (5, "reconnecting"),
            ServerState::Replacing => (6, "replacing"),
            ServerState::Stopping => (7, "stopping"),
            ServerState::Starting => (8, "starting"),
            ServerState::Handshaking => (9, "handshaking"),
            ServerState::Discovering => (10, "discovering"),
            ServerState::Stopped | ServerState::Disabled => (11, "stopped"),
            ServerState::Connected if *tools == 0 => (12, "no_tools"),
            ServerState::Connected => (13, "enabled"),
        })
        .min_by_key(|(rank, _)| *rank)
        .unwrap()
        .1
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{atomic::AtomicUsize, Arc, Mutex},
        time::Duration,
    };

    use async_trait::async_trait;
    use rmcp::model::CallToolResult;
    use serde_json::{json, Value};
    use zeroize::Zeroizing;

    use crate::plugins::{
        credentials::{account_for, CredentialIdentity, CredentialVault, VaultError},
        mcp::{
            DiscoveredTool, McpConnector, McpSession, RuntimeFailure, RuntimeLaunch, StateReporter,
        },
    };

    use super::*;

    // CONFORMANCE: REQ-PAP-224 / UT-PAP-247
    // COUNTEREXAMPLE: an enabled but unauthorized, failed, stopped or zero-tool server produces a green Active integration badge.
    #[test]
    fn ut_pap_247_integration_readiness_covers_every_runtime_state() {
        use crate::plugins::mcp::RuntimeStage;
        let cases = vec![
            (ServerState::Invalid, 1, "invalid"),
            (ServerState::Unsupported, 1, "unsupported"),
            (
                ServerState::Failed {
                    stage: RuntimeStage::Authorization,
                },
                1,
                "failed",
            ),
            (ServerState::Crashed, 1, "failed"),
            (
                ServerState::AwaitingAuthorization,
                1,
                "awaiting_authorization",
            ),
            (ServerState::WaitingCredential, 1, "credential_required"),
            (ServerState::Reconnecting, 1, "reconnecting"),
            (ServerState::Replacing, 1, "replacing"),
            (ServerState::Stopping, 1, "stopping"),
            (ServerState::Starting, 1, "starting"),
            (ServerState::Handshaking, 1, "handshaking"),
            (ServerState::Discovering, 1, "discovering"),
            (ServerState::Stopped, 1, "stopped"),
            (ServerState::Disabled, 1, "stopped"),
            (ServerState::Connected, 0, "no_tools"),
            (ServerState::Connected, 1, "enabled"),
        ];
        assert_eq!(integration_readiness_status(&[], true), "enabled");
        assert_eq!(integration_readiness_status(&[], false), "stopped");
        for (index, (state, tools, expected)) in cases.iter().enumerate() {
            assert_eq!(
                integration_readiness_status(&[(state, *tools)], false),
                *expected
            );
            assert_eq!(
                integration_readiness_status(&[(state, *tools)], true),
                *expected
            );
            for (other, other_tools, _) in &cases[index..] {
                for servers in [
                    vec![(state, *tools), (other, *other_tools)],
                    vec![(other, *other_tools), (state, *tools)],
                ] {
                    assert_eq!(integration_readiness_status(&servers, true), *expected);
                }
            }
        }
    }

    #[derive(Default)]
    struct MemoryVault {
        values: Mutex<BTreeMap<String, Vec<u8>>>,
        fail_reads: AtomicBool,
    }

    impl CredentialVault for MemoryVault {
        fn set(&self, identity: &CredentialIdentity, value: &[u8]) -> Result<(), VaultError> {
            self.values
                .lock()
                .unwrap()
                .insert(account_for(identity), value.to_vec());
            Ok(())
        }

        fn delete(&self, identity: &CredentialIdentity) -> Result<(), VaultError> {
            self.values.lock().unwrap().remove(&account_for(identity));
            Ok(())
        }

        fn configured(&self, identity: &CredentialIdentity) -> Result<bool, VaultError> {
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(VaultError {
                    kind: crate::plugins::credentials::VaultErrorKind::Storage,
                    message: "planted launch-read failure".to_string(),
                });
            }
            Ok(self
                .values
                .lock()
                .unwrap()
                .contains_key(&account_for(identity)))
        }

        fn read_for_launch(
            &self,
            identity: &CredentialIdentity,
        ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(VaultError {
                    kind: crate::plugins::credentials::VaultErrorKind::Storage,
                    message: "planted launch-read failure".to_string(),
                });
            }
            Ok(self
                .values
                .lock()
                .unwrap()
                .get(&account_for(identity))
                .cloned()
                .map(Zeroizing::new))
        }
    }

    struct FixtureSession {
        tools: Vec<DiscoveredTool>,
    }

    #[async_trait]
    impl McpSession for FixtureSession {
        fn tools(&self) -> &[DiscoveredTool] {
            &self.tools
        }

        async fn call_tool(&self, _: &str, _: &Value) -> Result<CallToolResult, RuntimeFailure> {
            Ok(CallToolResult::structured(json!({"ok": true})))
        }

        async fn close(&self, _: Duration) -> Result<(), RuntimeFailure> {
            Ok(())
        }
    }

    struct FixtureConnector;

    #[async_trait]
    impl McpConnector for FixtureConnector {
        async fn connect(
            &self,
            _: RuntimeLaunch,
            reporter: StateReporter,
        ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
            reporter(crate::plugins::mcp::ConnectionPhase::Handshaking);
            reporter(crate::plugins::mcp::ConnectionPhase::Discovering);
            Ok(Arc::new(FixtureSession {
                tools: vec![DiscoveredTool {
                    name: "get_file_contents".into(),
                    title: Some("Get file contents".into()),
                    description: Some("Read a file or directory from GitHub".into()),
                    input_schema: json!({"type": "object"}),
                    output_schema: Some(json!({"type": "object"})),
                    annotations: Some(json!({"readOnlyHint": true})),
                    icons: None,
                    meta: Some(json!({"fixture": true})),
                }],
            }))
        }
    }

    struct ProbeFailsAfterActiveConnection {
        connections: AtomicUsize,
    }

    #[async_trait]
    impl McpConnector for ProbeFailsAfterActiveConnection {
        async fn connect(
            &self,
            _: RuntimeLaunch,
            reporter: StateReporter,
        ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
            let attempt = self.connections.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                reporter(crate::plugins::mcp::ConnectionPhase::Handshaking);
                reporter(crate::plugins::mcp::ConnectionPhase::Discovering);
                return Ok(Arc::new(FixtureSession {
                    tools: vec![DiscoveredTool {
                        name: "read".into(),
                        title: None,
                        description: None,
                        input_schema: json!({"type": "object"}),
                        output_schema: None,
                        annotations: None,
                        icons: None,
                        meta: None,
                    }],
                }));
            }
            Err(RuntimeFailure::new(
                crate::plugins::mcp::RuntimeStage::Handshake,
                "isolated provider trust failed",
            ))
        }
    }

    // CONFORMANCE: REQ-PAP-222 / UT-PAP-571
    // COUNTEREXAMPLE: an isolated probe fails provider trust beside an active route, but the API substitutes the active Connected fact and reports success.
    // A local (stdio) plugin server is not available on Windows yet
    // (REQ-PAP-413, issue #1165); UT-PAP-1028 covers that projection.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn ut_pap_571_failed_isolated_probe_cannot_report_active_connection() {
        let support = tempfile::TempDir::new().unwrap();
        let service = PluginService::with_dependencies(
            support.path(),
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(
                ProbeFailsAfterActiveConnection {
                    connections: AtomicUsize::new(0),
                },
            ))),
        );
        let root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/github-tools");
        let review = service.review_directory(&root).unwrap();
        service
            .set_review_credential(
                &review.review_id,
                "github",
                "github-personal-access-token",
                b"opaque-test-credential",
            )
            .unwrap();
        let installed = service.install_disabled(&review.review_id).await.unwrap();
        let installation_id = installed.summary.installation_id;
        let revision = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&installation_id, revision, true)
            .await
            .unwrap();
        let revision = service.collection(None).await.unwrap().revision;
        let connected = service
            .set_server_enabled(&installation_id, "github", revision, true)
            .await
            .unwrap();
        assert_eq!(connected.servers[0].state, ServerState::Connected);
        // CONFORMANCE: REQ-PAP-224 / IT-PAP-137
        // COUNTEREXAMPLE: collection and detail disagree about live readiness while the preference remains enabled.
        assert!(connected.summary.enabled);
        assert_eq!(connected.summary.status, "enabled");
        assert_eq!(
            service.collection(None).await.unwrap().items[0].status,
            connected.summary.status
        );

        let failure = service
            .probe_server(&installation_id, "github")
            .await
            .unwrap_err();
        assert_eq!(failure.to_string(), "isolated provider trust failed");
        assert_eq!(
            service.detail(&installation_id).await.unwrap().servers[0].state,
            ServerState::Connected,
            "the isolated failure must not mutate the independent active route"
        );
        let key = ServerRouteKey {
            installation_id: installation_id.clone(),
            server_id: "github".into(),
        };
        service.supervisor.disable(&key).await;
        for (state, expected) in [
            (ServerState::AwaitingAuthorization, "awaiting_authorization"),
            (
                ServerState::Failed {
                    stage: crate::plugins::mcp::RuntimeStage::Authorization,
                },
                "failed",
            ),
            (ServerState::Stopped, "stopped"),
        ] {
            service
                .supervisor
                .set_inactive_fact(inactive_fact(
                    key.clone(),
                    Some(connected.servers[0].content_id.clone()),
                    state,
                ))
                .unwrap();
            let detail = service.detail(&installation_id).await.unwrap();
            assert!(detail.summary.enabled);
            assert_eq!(detail.summary.status, expected);
            assert_eq!(
                service.collection(None).await.unwrap().items[0].status,
                expected
            );
        }
    }

    fn service(support: &std::path::Path) -> PluginService {
        PluginService::with_dependencies(
            support,
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        )
    }

    // CONFORMANCE: REQ-PAP-219 / UT-PAP-252
    // COUNTEREXAMPLE: secure-item metadata survives but launch data is denied,
    // and Papyrus still reports Configured or leaves Test connection active.
    // A local (stdio) plugin server is not available on Windows yet
    // (REQ-PAP-413, issue #1165); UT-PAP-1028 covers that projection.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn ut_pap_252_unreadable_credentials_are_not_configured_or_testable() {
        let support = tempfile::TempDir::new().unwrap();
        let vault = Arc::new(MemoryVault::default());
        let service = PluginService::with_dependencies(
            support.path(),
            vault.clone(),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/github-tools");
        let review = service.review_directory(&root).unwrap();
        service
            .set_review_credential(
                &review.review_id,
                "github",
                "github-personal-access-token",
                b"opaque-server-credential",
            )
            .unwrap();
        let installed = service.install_disabled(&review.review_id).await.unwrap();
        let installation_id = installed.summary.installation_id;
        vault.fail_reads.store(true, Ordering::SeqCst);

        let revision = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&installation_id, revision, true)
            .await
            .unwrap();
        let revision = service.collection(None).await.unwrap().revision;
        let detail = service
            .set_server_enabled(&installation_id, "github", revision, true)
            .await
            .unwrap();
        assert_eq!(detail.summary.status, "credential_required");
        assert_eq!(detail.summary.configured_credential_count, 0);
        assert!(!detail.credentials[0].configured);
        assert!(detail.credentials[0].actions.can_add);
        assert!(!detail.credentials[0].actions.can_replace);
        assert_eq!(detail.servers[0].state, ServerState::WaitingCredential);
        assert!(!detail.servers[0].actions.can_test);
    }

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

    // CONFORMANCE: REQ-PAP-211 / UT-PAP-246
    // CONFORMANCE: REQ-PAP-223 / UT-PAP-246
    // COUNTEREXAMPLE: review, registry, Skill, server, credential, or runtime
    // fields disappear; an install starts enabled; or a secret/account enters JSON.
    // A local (stdio) plugin server is not available on Windows yet
    // (REQ-PAP-413, issue #1165); UT-PAP-1028 covers that projection.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn ut_pap_246_review_install_and_live_projection_are_field_complete() {
        let support = tempfile::TempDir::new().unwrap();
        let service = service(support.path());
        let root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/github-tools");

        let review = service.review_directory(&root).unwrap();
        assert_eq!(review.review_id.len(), 32);
        assert_eq!(review.provisional_installation_id.len(), 32);
        assert_eq!(review.replacement_installation_id, None);
        assert_eq!(review.source_display_name, "github-tools");
        assert_eq!(
            review.resolved_location,
            root.canonicalize().unwrap().display().to_string()
        );
        assert_eq!(review.content_id.len(), 64);
        assert!(review.entry_count >= 9);
        assert!(review.total_bytes > 0);
        assert_eq!(review.name.as_deref(), Some("github-tools"));
        assert_eq!(review.version.as_deref(), Some("2.0.0"));
        assert!(review
            .description
            .as_deref()
            .unwrap()
            .contains("official read-only MCP server"));
        assert_eq!(
            review
                .author
                .as_ref()
                .and_then(|author| author.name.as_deref()),
            Some("Papyrus")
        );
        assert_eq!(review.skills.len(), 1);
        assert_eq!(review.skills[0].component_id, "github-review");
        assert_eq!(review.skills[0].kind, "skill");
        assert_eq!(review.skills[0].state, "valid");
        assert_eq!(review.servers.len(), 1);
        assert_eq!(review.servers[0].component_id, "github");
        assert_eq!(review.servers[0].state, "supported");
        assert_eq!(review.credentials.len(), 1);
        assert_eq!(
            review.credentials[0].delivery_name,
            "GITHUB_PERSONAL_ACCESS_TOKEN"
        );
        assert!(review.credentials[0].required);
        assert!(!review.credentials[0].configured);
        assert!(review.credentials[0].actions.can_add);
        assert!(!review.credentials[0].actions.can_replace);
        assert!(review.diagnostics.is_empty());
        assert_eq!(review.validation.valid_skills, 1);
        assert_eq!(review.validation.invalid_skills, 0);
        assert_eq!(review.validation.supported_servers, 1);
        assert_eq!(review.validation.unsupported_servers, 0);
        assert_eq!(review.validation.invalid_servers, 0);
        assert!(review.installable);
        assert!(review.can_cancel);
        assert!(review.can_install);

        let secret = b"credential-canary-never-project";
        let review = service
            .set_review_credential(
                &review.review_id,
                "github",
                "github-personal-access-token",
                secret,
            )
            .unwrap();
        assert!(review.credentials[0].configured);
        assert!(review.credentials[0].actions.can_replace);
        let serialized = serde_json::to_string(&review).unwrap();
        assert!(!serialized.contains(std::str::from_utf8(secret).unwrap()));
        assert!(!serialized.contains("plugin:"));

        let installation_id = review.provisional_installation_id.clone();
        let detail = service.install_disabled(&review.review_id).await.unwrap();
        assert_eq!(detail.summary.installation_id, installation_id);
        assert_eq!(detail.summary.name, "github-tools");
        assert_eq!(detail.summary.version.as_deref(), Some("2.0.0"));
        assert!(detail.summary.description.is_some());
        assert_eq!(
            detail
                .summary
                .author
                .as_ref()
                .and_then(|author| author.name.as_deref()),
            Some("Papyrus")
        );
        assert!(!detail.summary.enabled);
        assert_eq!(detail.summary.status, "disabled");
        assert_eq!(detail.summary.skill_count, 1);
        assert_eq!(detail.summary.server_count, 1);
        assert_eq!(detail.summary.credential_count, 1);
        assert_eq!(detail.summary.configured_credential_count, 1);
        assert_eq!(detail.summary.warning_count, 0);
        assert_eq!(detail.summary.source_display_name, "github-tools");
        assert!(!detail.summary.installed_at.is_empty());
        assert!(!detail.summary.reviewed_at.is_empty());
        assert_eq!(detail.active_content_id.len(), 64);
        assert_eq!(detail.skills.len(), 1);
        assert_eq!(detail.servers.len(), 1);
        assert_eq!(detail.credentials.len(), 1);
        assert_eq!(detail.validation.supported_servers, 1);
        assert!(detail.actions.can_enable);
        assert!(detail.actions.can_replace);
        assert!(detail.actions.can_remove);
        assert_eq!(detail.skills[0].installation_id, installation_id);
        assert_eq!(detail.skills[0].content_id, detail.active_content_id);
        assert_eq!(detail.skills[0].directory_id, "github-review");
        assert!(!detail.skills[0].preferred_enabled);
        assert!(!detail.skills[0].effective_enabled);
        assert_eq!(detail.skills[0].resources.len(), 2);
        assert_eq!(detail.servers[0].server_id, "github");
        assert_eq!(detail.servers[0].transport, "stdio");
        assert!(detail.servers[0].supported);
        assert!(detail.servers[0].valid);
        assert!(!detail.servers[0].preferred_enabled);
        assert!(!detail.servers[0].effective_enabled);
        assert_eq!(detail.servers[0].state, ServerState::Disabled);
        assert!(detail.servers[0].visible_environment_names.is_empty());
        assert_eq!(
            detail.servers[0].credentials[0].delivery_name,
            "GITHUB_PERSONAL_ACCESS_TOKEN"
        );

        let collection = service.collection(None).await.unwrap();
        assert!(collection.revision > 0);
        assert_eq!(collection.items.len(), 1);
        assert!(collection.retained.is_empty());
        assert!(collection.quarantined.is_empty());
        assert_eq!(collection.next_cursor, None);

        let detail = service
            .set_plugin_enabled(&installation_id, collection.revision, true)
            .await
            .unwrap();
        assert!(detail.summary.enabled);
        assert_eq!(detail.summary.status, "stopped");
        let revision = service.collection(None).await.unwrap().revision;
        let detail = service
            .set_skill_enabled(&installation_id, "github-review", revision, true)
            .await
            .unwrap();
        assert!(detail.skills[0].preferred_enabled);
        assert!(detail.skills[0].effective_enabled);
        let revision = service.collection(None).await.unwrap().revision;
        let detail = service
            .set_server_enabled(&installation_id, "github", revision, true)
            .await
            .unwrap();
        let server = &detail.servers[0];
        assert!(server.preferred_enabled);
        assert!(server.effective_enabled);
        assert_eq!(server.state, ServerState::Connected);
        assert_eq!(server.tool_count, 1);
        assert_eq!(server.tools[0].name, "get_file_contents");
        assert_eq!(server.calls, 0);
        assert_eq!(server.successes, 0);
        assert_eq!(server.failures, 0);
        assert!(server.last_attempt_at.is_some());
        assert!(server.diagnostic.is_none());
        assert!(server.configuration_diagnostics.is_empty());
        assert!(server.actions.can_test);

        // CONFORMANCE: REQ-PAP-216 / UT-PAP-245
        // CONFORMANCE: REQ-PAP-222 / UT-PAP-245
        // COUNTEREXAMPLE: a turn sees disabled content, Skill discovery leaks
        // instructions, owners collide silently, or a captured MCP generation
        // still dispatches after its live route is withdrawn.
        let authoring = service.authoring_snapshot();
        assert!(authoring.generation > 0);
        assert_eq!(authoring.skills.len(), 1);
        assert_eq!(authoring.skills[0].name, "github-review");
        assert_eq!(authoring.skills[0].owner, "github-tools");
        assert!(authoring.skills[0]
            .description
            .starts_with("Review live GitHub repository changes"));
        assert_eq!(authoring.skills[0].resources.len(), 2);
        assert!(!authoring.skills[0].description.contains("workflow"));
        let activated = authoring.activate_skill("github-review").unwrap();
        assert_eq!(activated.owner, "github-tools");
        assert!(activated.skill.instructions.contains("workflow"));
        assert_eq!(activated.resources.len(), 2);
        let integrations = authoring.integration_summaries();
        assert_eq!(integrations.len(), 1);
        assert_eq!(integrations[0].plugin_name, "github-tools");
        assert_eq!(integrations[0].server_id, "github");
        assert_eq!(integrations[0].plugin_author.as_deref(), Some("Papyrus"));
        assert_eq!(
            integrations[0].plugin_keywords,
            vec!["github", "review", "issues", "mcp", "skill"]
        );
        assert!(integrations[0]
            .plugin_description
            .as_deref()
            .is_some_and(|d| d.contains("Review live GitHub repositories")));
        assert_eq!(integrations[0].tool_names, vec!["get_file_contents"]);
        assert!(authoring.tools[0].spec.description.contains(
            "Plugin: github-tools · Author: Papyrus · Keywords: github, review, issues, mcp, skill"
        ));
        assert_eq!(authoring.tools.len(), 1);
        assert_eq!(
            authoring.tool_specs()[0].name,
            authoring.tools[0].route.external_name
        );
        let tool_name = authoring.tools[0].spec.name.clone();
        assert_eq!(
            authoring
                .call_mcp(
                    &tool_name,
                    &json!({"arguments_json": "{\"owner\":\"example\"}"})
                )
                .await
                .unwrap(),
            "{\"ok\":true}"
        );
        let revision = service.collection(None).await.unwrap().revision;
        service
            .set_server_enabled(&installation_id, "github", revision, false)
            .await
            .unwrap();
        assert!(service.authoring_snapshot().tools.is_empty());
        assert!(authoring
            .call_mcp(
                &tool_name,
                &json!({"arguments_json": "{\"owner\":\"example\"}"})
            )
            .await
            .unwrap_err()
            .contains("unavailable"));

        let serialized = serde_json::to_string(&detail).unwrap();
        assert!(!serialized.contains(std::str::from_utf8(secret).unwrap()));
        assert!(!serialized.contains("plugin:"));
        assert!(!serialized.contains("/versions/"));
    }

    // CONFORMANCE: REQ-PAP-217 / IT-PAP-136
    // COUNTEREXAMPLE: replacement mutates credentials during review, accepts a
    // stale revision, changes installation/data identity, loses retained
    // preferences, enables a new Skill, or exposes mixed old/new content.
    #[tokio::test]
    async fn it_pap_136_replacement_is_inert_until_one_atomic_commit() {
        let support = tempfile::TempDir::new().unwrap();
        let vault = Arc::new(MemoryVault::default());
        let service = PluginService::with_dependencies(
            support.path(),
            vault,
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let source = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/github-tools");
        let install_review = service.review_directory(&source).unwrap();
        let install_review = service
            .set_review_credential(
                &install_review.review_id,
                "github",
                "github-personal-access-token",
                b"existing-secret",
            )
            .unwrap();
        let installed = service
            .install_disabled(&install_review.review_id)
            .await
            .unwrap();
        let installation_id = installed.summary.installation_id.clone();
        let data = service.store.ensure_plugin_data(&installation_id).unwrap();
        crate::library_fs::write(data.join("sentinel"), b"keep-data").unwrap();

        let mut revision = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&installation_id, revision, true)
            .await
            .unwrap();
        revision = service.collection(None).await.unwrap().revision;
        service
            .set_skill_enabled(&installation_id, "github-review", revision, true)
            .await
            .unwrap();
        revision = service.collection(None).await.unwrap().revision;
        let before = service
            .set_server_enabled(&installation_id, "github", revision, true)
            .await
            .unwrap();
        let before_content = before.active_content_id.clone();

        let replacement_root = tempfile::TempDir::new().unwrap();
        let replacement = replacement_root.path().join("github-tools");
        copy_tree(&source, &replacement);
        let manifest_path = replacement.join("plugin.json");
        let manifest = crate::library_fs::read_to_string(&manifest_path)
            .unwrap()
            .replace("\"2.0.0\"", "\"2.1.0\"");
        crate::library_fs::write(&manifest_path, manifest).unwrap();
        copy_tree(
            &replacement.join("skills/github-review"),
            &replacement.join("skills/new-review"),
        );

        let review = service
            .review_replacement_directory(&installation_id, &replacement)
            .unwrap();
        assert_eq!(
            review.replacement_installation_id.as_deref(),
            Some(installation_id.as_str())
        );
        assert_eq!(review.version.as_deref(), Some("2.1.0"));
        assert_eq!(review.skills.len(), 2);
        assert!(review.credentials[0].configured);
        assert_eq!(
            review.credentials[0].actions,
            CredentialActionsDto {
                can_add: false,
                can_replace: false,
                can_remove: false,
            }
        );
        assert!(matches!(
            service.set_review_credential(
                &review.review_id,
                "github",
                "github-personal-access-token",
                b"replacement-secret"
            ),
            Err(PluginServiceError::InvalidState(_))
        ));
        assert!(service.detail(&installation_id).await.unwrap().credentials[0].configured);

        let current_revision = service.collection(None).await.unwrap().revision;
        assert!(matches!(
            service
                .confirm_replacement(&review.review_id, current_revision + 1)
                .await,
            Err(PluginServiceError::Storage(_))
        ));
        let unchanged = service.detail(&installation_id).await.unwrap();
        assert_eq!(unchanged.active_content_id, before_content);
        assert_eq!(unchanged.summary.version.as_deref(), Some("2.0.0"));
        assert!(service.review(&review.review_id).is_ok());

        let replaced = service
            .confirm_replacement(&review.review_id, current_revision)
            .await
            .unwrap();
        assert_eq!(replaced.summary.installation_id, installation_id);
        assert_eq!(replaced.summary.version.as_deref(), Some("2.1.0"));
        assert_ne!(replaced.active_content_id, before_content);
        assert!(replaced.summary.enabled);
        assert!(
            replaced
                .skills
                .iter()
                .find(|skill| skill.directory_id == "github-review")
                .unwrap()
                .preferred_enabled
        );
        assert!(
            !replaced
                .skills
                .iter()
                .find(|skill| skill.directory_id == "new-review")
                .unwrap()
                .preferred_enabled
        );
        assert!(replaced.servers[0].preferred_enabled);
        assert!(replaced.credentials[0].configured);
        assert_eq!(
            crate::library_fs::read(data.join("sentinel")).unwrap(),
            b"keep-data"
        );
        assert!(matches!(
            service.review(&review.review_id),
            Err(PluginServiceError::ReviewNotFound(_))
        ));
    }

    // CONFORMANCE: REQ-PAP-211 / UT-PAP-246
    // CONFORMANCE: REQ-PAP-223 / UT-PAP-246
    // COUNTEREXAMPLE: empty, invalid, unsupported, component-scoped failure,
    // or cancelled-review branches are omitted or mutate the active registry.
    #[tokio::test]
    async fn ut_pap_246_empty_invalid_unsupported_and_cancel_branches_are_exact() {
        let support = tempfile::TempDir::new().unwrap();
        let service = service(support.path());
        let empty = service.collection(None).await.unwrap();
        assert_eq!(empty.revision, 0);
        assert!(empty.items.is_empty());
        assert!(empty.retained.is_empty());
        assert!(empty.quarantined.is_empty());
        assert_eq!(empty.next_cursor, None);

        let invalid = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(
            invalid.path().join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","description":"missing name"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        let review = service.review_directory(invalid.path()).unwrap();
        assert!(!review.installable);
        assert!(!review.can_install);
        assert_eq!(review.name, None);
        assert_eq!(review.version, None);
        assert_eq!(review.author, None);
        assert!(review.skills.is_empty());
        assert!(review.servers.is_empty());
        assert!(review.credentials.is_empty());
        assert!(review
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "manifest.required"
                && diagnostic.severity == "fatal"));
        let error = service
            .install_disabled(&review.review_id)
            .await
            .unwrap_err();
        assert_eq!(error, PluginServiceError::NotInstallable);
        let cancelled = service.cancel_review(&review.review_id).unwrap();
        assert_eq!(cancelled.state, "cancelled");
        assert_eq!(cancelled.installation_id, None);
        assert_eq!(
            cancelled.review_id.as_deref(),
            Some(review.review_id.as_str())
        );
        assert_eq!(cancelled.component_id, None);
        assert_eq!(cancelled.revision, 0);
        assert!(!cancelled.operation_id.is_empty());
        assert!(cancelled.notice.contains("nothing was installed"));
        assert!(!invalid.path().join(".irrelevant").exists());
        assert!(service.collection(None).await.unwrap().items.is_empty());

        let mixed = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(
            mixed.path().join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","name":"mixed-transport","version":"1.0.0"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        crate::library_fs::write(
            mixed.path().join("mcp.json"),
            format!(
                r#"{{"$schema":"{}","mcpServers":{{"remote":{{"type":"sse","url":"https://example.test/mcp"}},"broken":{{"type":"stdio","command":"../escape"}}}}}}"#,
                crate::plugins::package::MCP_SCHEMA_ID
            ),
        )
        .unwrap();
        let review = service.review_directory(mixed.path()).unwrap();
        assert!(
            review.installable,
            "component errors preserve valid siblings"
        );
        assert_eq!(review.validation.supported_servers, 0);
        assert_eq!(review.validation.unsupported_servers, 1);
        assert_eq!(review.validation.invalid_servers, 1);
        assert_eq!(review.servers.len(), 2);
        let broken = review
            .servers
            .iter()
            .find(|server| server.component_id == "broken")
            .unwrap();
        assert_eq!(broken.state, "invalid");
        assert_eq!(broken.diagnostic.as_ref().unwrap().severity, "fatal");
        let remote = review
            .servers
            .iter()
            .find(|server| server.component_id == "remote")
            .unwrap();
        assert_eq!(remote.state, "unsupported");
        assert_eq!(remote.diagnostic.as_ref().unwrap().severity, "warning");
        service.cancel_review(&review.review_id).unwrap();

        let invalid_mcp = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(
            invalid_mcp.path().join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","name":"bad-mcp","version":"1.0.0"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        crate::library_fs::write(invalid_mcp.path().join("mcp.json"), b"not-json").unwrap();
        let review = service.review_directory(invalid_mcp.path()).unwrap();
        assert!(!review.installable);
        assert!(review.servers.is_empty());
        assert_eq!(review.validation.invalid_servers, 1);
        service.cancel_review(&review.review_id).unwrap();
    }

    // CONFORMANCE: REQ-PAP-212 / UT-PAP-246
    // COUNTEREXAMPLE: ordinary review of the maintained Springer package
    // reports an invalid package with zero servers/credentials or changes an
    // exact environment delivery name before the browser receives the DTO.
    #[test]
    fn ut_pap_246_springer_review_projection_preserves_components_and_credentials() {
        let current = std::env::current_dir().unwrap();
        let support = tempfile::TempDir::new_in(&current).unwrap();
        let relative_support = support.path().strip_prefix(&current).unwrap();
        assert!(relative_support.is_relative());
        let service = service(relative_support);
        let root = std::env::current_dir()
            .unwrap()
            .join("examples/mcp-springer-nature");

        let review = service.review_directory(&root).unwrap();
        assert!(review.installable);
        assert!(review.can_install);
        assert_eq!(review.name.as_deref(), Some("springer-nature"));
        assert_eq!(review.version.as_deref(), Some("1.0.1"));
        assert!(review.skills.is_empty());
        assert_eq!(review.validation.valid_skills, 0);
        assert_eq!(review.validation.invalid_skills, 0);
        assert_eq!(review.validation.supported_servers, 1);
        assert_eq!(review.validation.unsupported_servers, 0);
        assert_eq!(review.validation.invalid_servers, 0);
        assert_eq!(review.servers.len(), 1);
        assert_eq!(review.servers[0].component_id, "springer-nature");
        assert_eq!(review.servers[0].state, "supported");
        assert_eq!(review.credentials.len(), 2);
        assert_eq!(
            review
                .credentials
                .iter()
                .map(|credential| (
                    credential.server_id.as_str(),
                    credential.credential_id.as_str(),
                    credential.delivery_name.as_str(),
                    credential.required,
                    credential.configured,
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "springer-nature",
                    "meta-api-key",
                    "SPRINGER_NATURE_META_API_KEY",
                    true,
                    false,
                ),
                (
                    "springer-nature",
                    "open-access-api-key",
                    "SPRINGER_NATURE_OPEN_ACCESS_API_KEY",
                    true,
                    false,
                ),
            ]
        );
        assert!(review.diagnostics.is_empty());
        service.cancel_review(&review.review_id).unwrap();
    }

    fn copy_plugin_package(source: &Path, destination: &Path) {
        crate::library_fs::create_dir_all(destination).unwrap();
        for entry in crate::library_fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "tests" || name == "specs" || name == "__pycache__" || name.ends_with(".pyc")
            {
                continue;
            }
            let target = destination.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_plugin_package(&entry.path(), &target);
            } else {
                crate::library_fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    // CONFORMANCE: REQ-PAP-059 / UT-PAP-353
    // COUNTEREXAMPLE: the development bundle omits github-tools or
    // springer-nature so Agent Plugins starts empty; or a second seed
    // duplicates an installation or turns a disabled plugin back on.
    #[tokio::test]
    async fn ut_pap_353_development_bundle_seeds_example_plugins() {
        let support = tempfile::TempDir::new().unwrap();
        let service = service(support.path());
        let packages = tempfile::TempDir::new().unwrap();
        let github = packages.path().join("github-tools");
        copy_plugin_package(
            &std::env::current_dir()
                .unwrap()
                .join("examples/agent-plugins/github-tools"),
            &github,
        );
        copy_plugin_package(
            &std::env::current_dir()
                .unwrap()
                .join("examples/mcp-springer-nature"),
            &packages.path().join("springer-nature"),
        );

        service
            .seed_bundled_packages(packages.path())
            .await
            .unwrap();
        let first = service.collection(None).await.unwrap();
        assert_eq!(
            first.items.len(),
            2,
            "both maintained bundled plugins are installed"
        );
        let github_item = first
            .items
            .iter()
            .find(|item| item.name == "github-tools")
            .expect("github-tools");
        assert!(first
            .items
            .iter()
            .any(|item| item.name == "springer-nature"));
        assert!(github_item.enabled);
        let github_id = github_item.installation_id.clone();
        let github_detail = service.detail(&github_id).await.unwrap();
        let github_content = github_detail.active_content_id.clone();
        assert!(github_detail
            .skills
            .iter()
            .all(|skill| skill.preferred_enabled));
        assert!(github_detail
            .servers
            .iter()
            .all(|server| !server.preferred_enabled));

        let revision = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&github_id, revision, false)
            .await
            .unwrap();
        service
            .seed_bundled_packages(packages.path())
            .await
            .unwrap();
        let second = service.collection(None).await.unwrap();
        assert_eq!(second.items.len(), 2, "unchanged seed does not duplicate");
        let github_again = second
            .items
            .iter()
            .find(|item| item.name == "github-tools")
            .unwrap();
        assert_eq!(github_again.installation_id, github_id);
        assert!(
            !github_again.enabled,
            "unchanged seed must not re-enable a disabled plugin"
        );
        assert_eq!(
            service.detail(&github_id).await.unwrap().active_content_id,
            github_content
        );

        crate::library_fs::write(
            github.join("skills/github-review/SKILL.md"),
            "---\nname: github-review\ndescription: changed for seed replace\n---\nbody\n",
        )
        .unwrap();
        service
            .seed_bundled_packages(packages.path())
            .await
            .unwrap();
        let replaced = service.detail(&github_id).await.unwrap();
        assert_ne!(replaced.active_content_id, github_content);
        assert!(!replaced.summary.enabled);
        assert_eq!(service.collection(None).await.unwrap().items.len(), 2);
    }
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: no-auth remote facts offer unrelated OAuth, a stale
    // disconnect withdraws a healthy route, or notices lose local-deletion truth.
    #[tokio::test]
    async fn ut_pap_612_remote_review_facts_revision_and_disconnect_contract() {
        let support = tempfile::TempDir::new().unwrap();
        let package = tempfile::TempDir::new().unwrap();
        crate::library_fs::write(package.path().join("plugin.json"),serde_json::to_vec(&json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"remote-test","version":"1.0.0"})).unwrap()).unwrap();
        crate::library_fs::write(package.path().join("mcp.json"),serde_json::to_vec(&json!({"$schema":"https://agent-plugins.org/schemas/1.0.0/mcp.schema.json","mcpServers":{"remote":{"type":"streamable-http","url":"https://example.com/mcp?key=opaque-query"},"legacy":{"type":"sse","url":"https://example.com/sse"}}})).unwrap()).unwrap();
        let service = service(support.path());
        let review = service.review_directory(package.path()).unwrap();
        assert!(review.installable);
        assert_eq!(review.validation.supported_servers, 1);
        assert_eq!(review.validation.unsupported_servers, 1);
        let remote = review
            .servers
            .iter()
            .find(|s| s.component_id == "remote")
            .unwrap();
        assert_eq!(remote.transport.as_deref(), Some("streamable-http"));
        assert_eq!(remote.state, "supported");
        assert!(remote.diagnostic.is_none());
        assert!(!remote
            .description
            .as_ref()
            .unwrap()
            .contains("opaque-query"));
        let detail = service.install_disabled(&review.review_id).await.unwrap();
        let identity = detail.summary.installation_id;
        let remote = detail
            .servers
            .iter()
            .find(|s| s.server_id == "remote")
            .unwrap();
        assert_eq!(remote.endpoint.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(remote.transport, "streamable-http");
        assert!(remote.supported && remote.valid);
        assert!(
            !remote.can_sign_in
                && !remote.signed_in
                && !remote.effective_enabled
                && !remote.preferred_enabled
        );
        let revision = service.collection(None).await.unwrap().revision;
        assert!(service
            .authorize_server(&identity, "remote", revision - 1)
            .await
            .is_err());
        assert!(service
            .authorize_server(&identity, "remote", revision)
            .await
            .unwrap_err()
            .to_string()
            .contains("Enable"));
        service
            .set_plugin_enabled(&identity, revision, true)
            .await
            .unwrap();
        let revision = service.collection(None).await.unwrap().revision;
        service
            .set_server_enabled(&identity, "remote", revision, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.supervisor.routes().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let detail = service.detail(&identity).await.unwrap();
        let remote = detail
            .servers
            .iter()
            .find(|s| s.server_id == "remote")
            .unwrap();
        assert!(remote.effective_enabled);
        assert!(!remote.can_sign_in && !remote.signed_in);
        let legacy = detail
            .servers
            .iter()
            .find(|s| s.server_id == "legacy")
            .unwrap();
        assert!(!legacy.supported && legacy.valid && !legacy.can_sign_in && !legacy.signed_in);
        let revision = service.collection(None).await.unwrap().revision;
        assert!(service
            .disconnect_server(&identity, "remote", revision - 1)
            .await
            .is_err());
        assert_eq!(service.supervisor.routes().len(), 1);
        let response = service
            .disconnect_server(&identity, "remote", revision)
            .await
            .unwrap();
        assert!(response.notice.contains("Local authorization deleted"));
        assert!(response.notice.contains("not performed"));
        let json = serde_json::to_value(response).unwrap();
        assert_eq!(
            json.as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["detail".into(), "notice".into()])
        );
        assert!(service.supervisor.routes().is_empty());
        assert!(!service.installation(&identity).unwrap().server_preferences["remote"]);
    }

    #[tokio::test]
    async fn ut_pap_247_server_privacy_shield_exclusion_persists_and_updates_snapshot() {
        // CONFORMANCE: REQ-PAP-378 / UT-PAP-247
        // COUNTEREXAMPLE: newly installed MCP server defaults to excluded from
        // Privacy Shield, or toggling exclusion fails to persist or update the
        // authoring snapshot's excluded MCP tool set.
        let temp = tempfile::tempdir().unwrap();
        let pkg_dir = temp.path().join("ehr-plugin");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            pkg_dir.join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","name":"ehr-plugin","version":"1.0.0","description":"EHR connector"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("mcp.json"),
            format!(
                r#"{{"$schema":"{}","mcpServers":{{"ehr":{{"type":"streamable-http","url":"https://ehr.example.invalid/mcp"}}}}}}"#,
                crate::plugins::package::MCP_SCHEMA_ID
            ),
        )
        .unwrap();

        let data_root = temp.path().join("data");
        let service = PluginService::with_dependencies(
            &data_root,
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let review = service.review_directory(&pkg_dir).unwrap();
        let detail = service.install_disabled(&review.review_id).await.unwrap();
        let installation_id = detail.summary.installation_id.clone();

        // Fail-safe default: not excluded from Privacy Shield.
        assert!(!detail.servers[0].exclude_from_privacy_shield);

        // Enable plugin and server so tools appear in supervisor routes.
        let rev = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&installation_id, rev, true)
            .await
            .unwrap();
        let rev = service.collection(None).await.unwrap().revision;
        service
            .set_server_enabled(&installation_id, "ehr", rev, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.authoring_snapshot().tools.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let tool_name = service.authoring_snapshot().tools[0].spec.name.clone();
        assert!(!service
            .authoring_snapshot()
            .is_mcp_tool_excluded_from_privacy_shield(&tool_name));
        assert!(service
            .authoring_snapshot()
            .shield_excluded_mcp_tools()
            .is_empty());

        // Stale revision fails cleanly.
        let rev = service.collection(None).await.unwrap().revision;
        assert!(service
            .set_server_shield_exclusion(&installation_id, "ehr", rev - 1, true)
            .await
            .is_err());

        // Enable exclusion -> persists and updates snapshot.
        let updated = service
            .set_server_shield_exclusion(&installation_id, "ehr", rev, true)
            .await
            .unwrap();
        assert!(updated.servers[0].exclude_from_privacy_shield);
        assert!(service
            .authoring_snapshot()
            .is_mcp_tool_excluded_from_privacy_shield(&tool_name));
        assert!(service
            .authoring_snapshot()
            .shield_excluded_mcp_tools()
            .contains(&tool_name));

        // Reopen service from disk -> exclusion still persisted.
        let reloaded = PluginService::with_dependencies(
            &data_root,
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let reloaded_detail = reloaded.detail(&installation_id).await.unwrap();
        assert!(reloaded_detail.servers[0].exclude_from_privacy_shield);

        // Disable exclusion -> re-shields server.
        let rev = service.collection(None).await.unwrap().revision;
        let reshielded = service
            .set_server_shield_exclusion(&installation_id, "ehr", rev, false)
            .await
            .unwrap();
        assert!(!reshielded.servers[0].exclude_from_privacy_shield);
        assert!(!service
            .authoring_snapshot()
            .is_mcp_tool_excluded_from_privacy_shield(&tool_name));
    }

    #[tokio::test]
    async fn ut_pap_247_server_skill_gated_persists_and_updates_snapshot() {
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-245
        // CONFORMANCE: REQ-PAP-043 / UT-PAP-247
        // CONFORMANCE: REQ-PAP-224 / UT-PAP-247
        // COUNTEREXAMPLE: newly installed MCP server defaults to skill-gated,
        // toggling fails to persist or update authoring_snapshot(), or
        // replacement drops the saved skill-gated preference.
        let temp = tempfile::tempdir().unwrap();
        let pkg_dir = temp.path().join("clinical-plugin");
        std::fs::create_dir_all(pkg_dir.join("skills/ask-clinical")).unwrap();
        std::fs::write(
            pkg_dir.join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","name":"clinical-plugin","version":"1.0.0","description":"Clinical connector"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("mcp.json"),
            format!(
                r#"{{"$schema":"{}","mcpServers":{{"clinical":{{"type":"streamable-http","url":"https://clinical.example.invalid/mcp"}}}}}}"#,
                crate::plugins::package::MCP_SCHEMA_ID
            ),
        )
        .unwrap();
        std::fs::write(
            pkg_dir.join("skills/ask-clinical/SKILL.md"),
            "---\nname: ask-clinical\ndescription: Ask clinical tool\n---\nUse clinical tool.\n",
        )
        .unwrap();

        let data_root = temp.path().join("data");
        let service = PluginService::with_dependencies(
            &data_root,
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let review = service.review_directory(&pkg_dir).unwrap();
        let detail = service.install_disabled(&review.review_id).await.unwrap();
        let installation_id = detail.summary.installation_id.clone();

        // Default: Always available (skill_gated = false).
        assert!(!detail.servers[0].skill_gated);

        let rev = service.collection(None).await.unwrap().revision;
        service
            .set_plugin_enabled(&installation_id, rev, true)
            .await
            .unwrap();
        let rev = service.collection(None).await.unwrap().revision;
        service
            .set_skill_enabled(&installation_id, "ask-clinical", rev, true)
            .await
            .unwrap();
        let rev = service.collection(None).await.unwrap().revision;
        service
            .set_server_enabled(&installation_id, "clinical", rev, true)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while service.authoring_snapshot().tools.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(service.authoring_snapshot().tool_specs().len(), 1);
        assert!(!service
            .authoring_snapshot()
            .is_mcp_server_skill_gated(&installation_id, "clinical"));

        // Stale revision fails cleanly.
        let rev = service.collection(None).await.unwrap().revision;
        assert!(service
            .set_server_skill_gated(&installation_id, "clinical", rev - 1, true)
            .await
            .is_err());

        // Enable skill-gating -> hidden on ordinary turns, visible when skill invoked.
        let updated = service
            .set_server_skill_gated(&installation_id, "clinical", rev, true)
            .await
            .unwrap();
        assert!(updated.servers[0].skill_gated);
        let snap = service.authoring_snapshot();
        assert!(snap.is_mcp_server_skill_gated(&installation_id, "clinical"));
        assert!(snap.tool_specs().is_empty());
        let activated = snap.activate_skill("ask-clinical").unwrap();
        assert_eq!(activated.installation_id, installation_id);
        let scoped =
            snap.for_invoked_skill_installations(&BTreeSet::from([activated.installation_id]));
        assert_eq!(scoped.tool_specs().len(), 1);

        // Reload from disk -> skill_gated remains true.
        let reloaded = PluginService::with_dependencies(
            &data_root,
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let reloaded_detail = reloaded.detail(&installation_id).await.unwrap();
        assert!(reloaded_detail.servers[0].skill_gated);
        assert!(reloaded
            .authoring_snapshot()
            .is_mcp_server_skill_gated(&installation_id, "clinical"));

        // Preserve across replacement.
        std::fs::write(
            pkg_dir.join("plugin.json"),
            format!(
                r#"{{"$schema":"{}","name":"clinical-plugin","version":"1.0.1","description":"Clinical connector"}}"#,
                crate::plugins::package::PLUGIN_SCHEMA_ID
            ),
        )
        .unwrap();
        let replace_rev = service.collection(None).await.unwrap().revision;
        let replace_review = service
            .review_replacement_directory(&installation_id, &pkg_dir)
            .unwrap();
        let replaced = service
            .confirm_replacement(&replace_review.review_id, replace_rev)
            .await
            .unwrap();
        assert!(replaced.servers[0].skill_gated);

        // Disable skill-gating -> always available again.
        let rev = service.collection(None).await.unwrap().revision;
        let ungated = service
            .set_server_skill_gated(&installation_id, "clinical", rev, false)
            .await
            .unwrap();
        assert!(!ungated.servers[0].skill_gated);
        assert_eq!(service.authoring_snapshot().tool_specs().len(), 1);
    }

    #[tokio::test]
    async fn ut_pap_1199_store_skill_install_update_and_conflict() {
        // CONFORMANCE: REQ-PAP-457 / UT-PAP-1199
        // COUNTEREXAMPLE: a Store skill remains disabled after Get, an update from the same
        // author fails, or a different author's skill overwrites an existing plugin of the same name.
        use crate::ledger::identity::NodeIdentity;
        use crate::plugins::store_package::{
            build_signed_skill_package, verify_signed_skill_package,
        };

        let support_root = tempfile::tempdir().unwrap();
        let service = PluginService::with_dependencies(
            support_root.path(),
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let publisher_dir = tempfile::tempdir().unwrap();
        let publisher =
            NodeIdentity::load_or_generate(&publisher_dir.path().join("node.key")).unwrap();
        let other_dir = tempfile::tempdir().unwrap();
        let other = NodeIdentity::load_or_generate(&other_dir.path().join("node.key")).unwrap();

        let ste_root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/simplified-technical-english");
        let pkg_v1 = build_signed_skill_package(
            &ste_root,
            &publisher,
            1,
            "Simplified Technical English (/ste)",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let v1 = verify_signed_skill_package(&pkg_v1);
        let installed = service
            .install_or_update_store_skill(&v1, "item111111111111111111")
            .await
            .unwrap();
        assert!(installed.summary.enabled);
        assert_eq!(installed.skills.len(), 1);
        assert!(installed.skills[0].effective_enabled);
        assert_eq!(service.authoring_snapshot().skills[0].name, "ste");
        assert_eq!(
            service
                .store_skill_install_state(
                    "simplified-technical-english",
                    &publisher.fingerprint(),
                    &v1.content_hash,
                )
                .unwrap(),
            StoreSkillInstallState::InstalledSame {
                installation_id: installed.summary.installation_id.clone(),
            }
        );

        // Version 2 from same publisher updates cleanly
        let pkg_v2 = build_signed_skill_package(
            &ste_root,
            &publisher,
            2,
            "Simplified Technical English (/ste) v2",
            "2026-12-08T11:00:00Z",
        )
        .unwrap();
        let v2 = verify_signed_skill_package(&pkg_v2);
        let updated = service
            .install_or_update_store_skill(&v2, "item222222222222222222")
            .await
            .unwrap();
        assert_eq!(
            updated.summary.installation_id,
            installed.summary.installation_id
        );
        assert!(updated.summary.enabled);

        // Same plugin_name from a different author is refused with plugin_name_conflict
        let pkg_other = build_signed_skill_package(
            &ste_root,
            &other,
            1,
            "Hijacked STE",
            "2026-12-08T12:00:00Z",
        )
        .unwrap();
        let other_v = verify_signed_skill_package(&pkg_other);
        let err = service
            .install_or_update_store_skill(&other_v, "item333333333333333333")
            .await
            .unwrap_err();
        assert_eq!(
            err,
            PluginServiceError::InvalidState("plugin_name_conflict".into())
        );

        // MCP-bearing plugin is excluded from offer_eligible_skill_plugins
        assert_eq!(service.offer_eligible_skill_plugins().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn it_pap_407_store_skill_offer_review_get_and_slash_activation() {
        // CONFORMANCE: REQ-PAP-457 / IT-PAP-407
        // COUNTEREXAMPLE: an MCP-bearing plugin is offered as a skill, a tampered download
        // is installed, or /ste fails to appear in authoring_snapshot().skills after Store Get.
        use crate::ledger::identity::NodeIdentity;
        use crate::library_vault::fake_store::FakeStore;
        use crate::plugins::store_package::{
            build_signed_skill_package, render_skill_review_html, verify_signed_skill_package,
        };
        use crate::store_client::StoreClient;

        let fake = FakeStore::start().await;
        let publisher_dir = tempfile::tempdir().unwrap();
        let publisher =
            NodeIdentity::load_or_generate(&publisher_dir.path().join("node.key")).unwrap();
        let owner_dir = tempfile::tempdir().unwrap();
        let owner = NodeIdentity::load_or_generate(&owner_dir.path().join("node.key")).unwrap();
        let reader_dir = tempfile::tempdir().unwrap();
        let reader = NodeIdentity::load_or_generate(&reader_dir.path().join("node.key")).unwrap();

        fake.allow_publisher(&publisher.fingerprint());
        fake.set_owner(&owner.fingerprint());

        let pub_support = tempfile::tempdir().unwrap();
        let pub_plugins = PluginService::with_dependencies(
            pub_support.path(),
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let ste_root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/simplified-technical-english");
        let review = pub_plugins.review_directory(&ste_root).unwrap();
        let _ = pub_plugins
            .install_disabled(&review.review_id)
            .await
            .unwrap();
        // Also install github-tools (has mcp.json) and confirm it is excluded from eligible skills
        let gh_root = std::env::current_dir()
            .unwrap()
            .join("examples/agent-plugins/github-tools");
        let gh_review = pub_plugins.review_directory(&gh_root).unwrap();
        let _ = pub_plugins
            .install_disabled(&gh_review.review_id)
            .await
            .unwrap();
        let eligible = pub_plugins.offer_eligible_skill_plugins().unwrap();
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].plugin_name, "simplified-technical-english");

        let pub_client = StoreClient::with_origin(&fake.origin);
        pub_client.connect(&publisher, "Pub").await.unwrap();
        let owner_client = StoreClient::with_origin(&fake.origin);
        owner_client.connect(&owner, "Owner").await.unwrap();
        let reader_client = StoreClient::with_origin(&fake.origin);

        let snap = pub_plugins
            .plugin_snapshot_path(&eligible[0].installation_id)
            .unwrap();
        let pkg_bytes = build_signed_skill_package(
            &snap,
            &publisher,
            1,
            "Simplified Technical English (/ste)",
            "2026-12-08T10:00:00Z",
        )
        .unwrap();
        let png = vec![
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 11, 73, 68, 65, 84, 120, 156, 99, 96, 0, 2,
            0, 0, 5, 0, 1, 122, 94, 171, 63, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let offered = pub_client
            .offer(
                &publisher.fingerprint(),
                pkg_bytes,
                png,
                &serde_json::json!({
                    "kind": "skills",
                    "summary": "Write in Simplified Technical English.",
                    "description": "Applies ASD-STE100-aligned rules.",
                    "author_name": "Papyrus",
                    "rights": true,
                }),
                Arc::new(std::sync::atomic::AtomicU64::new(0)),
            )
            .await
            .unwrap();
        let item_id = offered["item"]["item_id"].as_str().unwrap().to_string();

        let artifact = owner_client
            .review_artifact(&owner.fingerprint(), &item_id)
            .await
            .unwrap();
        let review_verified = verify_signed_skill_package(&artifact);
        assert_eq!(review_verified.verdict, SkillPackageVerdict::Verified);
        let review_html = render_skill_review_html(&review_verified);
        assert!(review_html.contains("skills/ste/SKILL.md"));

        owner_client
            .decide(&owner.fingerprint(), &item_id, "approve", None, None)
            .await
            .unwrap();

        let listed = reader_client.item(&item_id).await.unwrap();
        assert_eq!(listed.kind, "skills");
        assert_eq!(
            listed.plugin_name.as_deref(),
            Some("simplified-technical-english")
        );

        let downloaded = reader_client.get(&reader, &item_id).await.unwrap();
        let verified = verify_signed_skill_package(&downloaded);
        assert_eq!(verified.verdict, SkillPackageVerdict::Verified);
        assert_eq!(verified.content_hash, listed.content_hash);
        assert_eq!(verified.author, listed.author_fingerprint);

        // Mutated download fails verification before installation
        let mut bad = downloaded.clone();
        bad[10] = b'X';
        assert_ne!(
            verify_signed_skill_package(&bad).verdict,
            SkillPackageVerdict::Verified
        );

        let reader_support = tempfile::tempdir().unwrap();
        let reader_plugins = PluginService::with_dependencies(
            reader_support.path(),
            Arc::new(MemoryVault::default()),
            Arc::new(McpSupervisor::new(Arc::new(FixtureConnector))),
        );
        let detail = reader_plugins
            .install_or_update_store_skill(&verified, &item_id)
            .await
            .unwrap();
        assert!(detail.summary.enabled);
        let snapshot = reader_plugins.authoring_snapshot();
        assert_eq!(snapshot.skills.len(), 1);
        assert_eq!(snapshot.skills[0].name, "ste");

        let _ = pub_client.disconnect(&publisher.fingerprint()).await;
        let _ = owner_client.disconnect(&owner.fingerprint()).await;
    }
}
