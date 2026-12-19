//! REQ-PAP-335 / DET-PAP-331: persistent, extensible owner tool controls.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SearchScope {
    Active,
    All,
}
impl SearchScope {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::All => "all",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct LibrarySearchSettings {
    pub enabled: bool,
    pub default_scope: SearchScope,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IllustrationProvider {
    #[default]
    Gemini,
    Local,
}

impl IllustrationProvider {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::Local => "local",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct IllustrationSettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub provider: IllustrationProvider,
}

impl IllustrationSettings {
    /// REQ-PAP-439 / DET-PAP-454: `None` enables Google Gemini automatically
    /// when `provider == Gemini` and a Gemini key is configured, and enables
    /// `Local` whenever `provider == Local`; `Some(false)` always disables;
    /// `Some(true)` uses the configured provider.
    pub(crate) fn effective_provider(
        &self,
        gemini_key_configured: bool,
    ) -> Option<IllustrationProvider> {
        match self.enabled {
            Some(false) => None,
            None => match self.provider {
                IllustrationProvider::Local => Some(IllustrationProvider::Local),
                IllustrationProvider::Gemini => {
                    gemini_key_configured.then_some(IllustrationProvider::Gemini)
                }
            },
            Some(true) => Some(self.provider),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloudUploadSettings {
    #[serde(default = "default_true")]
    pub auto_approve: bool,
}

impl Default for CloudUploadSettings {
    fn default() -> Self {
        Self { auto_approve: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolSettings {
    pub library_search: LibrarySearchSettings,
    #[serde(default)]
    pub illustrations: IllustrationSettings,
    #[serde(default)]
    pub cloud_uploads: CloudUploadSettings,
}
impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            library_search: LibrarySearchSettings {
                enabled: true,
                default_scope: SearchScope::Active,
            },
            illustrations: IllustrationSettings::default(),
            cloud_uploads: CloudUploadSettings::default(),
        }
    }
}
pub(crate) struct ToolSettingsStore {
    path: PathBuf,
    value: Mutex<Result<ToolSettings, String>>,
}
impl ToolSettingsStore {
    pub(crate) fn open(root: &Path) -> Self {
        let path = root.join("tools.json");
        let value = match crate::library_fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                "Tool settings are invalid; repair tools.json before using library tools".into()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ToolSettings::default()),
            Err(e) => Err(format!("Cannot read tool settings: {e}")),
        };
        Self {
            path,
            value: Mutex::new(value),
        }
    }
    pub(crate) fn get(&self) -> Result<ToolSettings, String> {
        self.value.lock().expect("tool settings").clone()
    }
    pub(crate) fn put(&self, candidate: ToolSettings) -> Result<ToolSettings, String> {
        let mut value = self.value.lock().expect("tool settings");
        let bytes = serde_json::to_vec_pretty(&candidate).map_err(|e| e.to_string())?;
        crate::identities::atomic_write_owner_only(&self.path, &bytes)
            .map_err(|e| e.to_string())?;
        *value = Ok(candidate.clone());
        Ok(candidate)
    }

    /// REQ-PAP-084 / REQ-PAP-335: external upload auto-approval defaults on,
    /// and fails closed (`false`) whenever `tools.json` cannot be read or parsed.
    pub(crate) fn auto_approve_cloud_uploads(&self) -> bool {
        self.get()
            .map(|settings| settings.cloud_uploads.auto_approve)
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_606_settings_defaults_persistence_and_refusals() {
        // CONFORMANCE: REQ-PAP-335 / UT-PAP-606
        // COUNTEREXAMPLE: reopening enables a disabled tool, widens scope, or a failed save changes live policy.
        let root = tempfile::tempdir().unwrap();
        let store = ToolSettingsStore::open(root.path());
        let default = store.get().unwrap();
        assert!(default.library_search.enabled);
        assert_eq!(default.library_search.default_scope, SearchScope::Active);
        for enabled in [false, true] {
            for scope in [SearchScope::Active, SearchScope::All] {
                let candidate = ToolSettings {
                    library_search: LibrarySearchSettings {
                        enabled,
                        default_scope: scope,
                    },
                    ..Default::default()
                };
                let saved = store.put(candidate).unwrap();
                assert_eq!(saved.library_search.enabled, enabled);
                assert_eq!(saved.library_search.default_scope, scope);
                let encoded = serde_json::to_value(&saved).unwrap();
                assert_eq!(encoded["library_search"]["enabled"], enabled);
                assert_eq!(encoded["library_search"]["default_scope"], scope.as_str());
                let reopened = ToolSettingsStore::open(root.path()).get().unwrap();
                assert_eq!(reopened.library_search.enabled, enabled);
                assert_eq!(reopened.library_search.default_scope, scope);
            }
        }
        for invalid in [
            r#"{}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"foreign"}}"#,
            r#"{"library_search":{"enabled":"false","default_scope":"active"}}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"active","extra":1}}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"extra":1}"#,
        ] {
            assert!(
                serde_json::from_str::<ToolSettings>(invalid).is_err(),
                "{invalid}"
            );
        }
        crate::library_fs::write(root.path().join("tools.json"), "broken").unwrap();
        assert!(ToolSettingsStore::open(root.path()).get().is_err());
        crate::library_fs::remove_file(root.path().join("tools.json")).unwrap();
        crate::library_fs::create_dir(root.path().join("tools.json")).unwrap();
        let before = store.get().unwrap();
        assert!(store.put(ToolSettings::default()).is_err());
        assert_eq!(store.get().unwrap(), before);
    }

    #[test]
    fn ut_pap_1125_illustration_settings_defaults_persistence_and_refusals() {
        // CONFORMANCE: REQ-PAP-439 / UT-PAP-1125
        // COUNTEREXAMPLE: enabled: None enables illustrations without a Gemini key,
        // overrides Some(false) when a Gemini key exists, drops illustrations on
        // legacy tools.json or reopen, or admits unknown JSON fields.
        let root = tempfile::tempdir().unwrap();
        let store = ToolSettingsStore::open(root.path());
        let default = store.get().unwrap();
        assert_eq!(default.illustrations.enabled, None);
        assert_eq!(default.illustrations.provider, IllustrationProvider::Gemini);
        assert_eq!(
            default.illustrations.effective_provider(true),
            Some(IllustrationProvider::Gemini)
        );
        assert_eq!(default.illustrations.effective_provider(false), None);

        let local_default = IllustrationSettings {
            enabled: None,
            provider: IllustrationProvider::Local,
        };
        assert_eq!(
            local_default.effective_provider(true),
            Some(IllustrationProvider::Local)
        );
        assert_eq!(
            local_default.effective_provider(false),
            Some(IllustrationProvider::Local)
        );

        for enabled in [None, Some(false), Some(true)] {
            for provider in [IllustrationProvider::Gemini, IllustrationProvider::Local] {
                let candidate = ToolSettings {
                    illustrations: IllustrationSettings { enabled, provider },
                    ..ToolSettings::default()
                };
                let saved = store.put(candidate).unwrap();
                assert_eq!(saved.illustrations.enabled, enabled);
                assert_eq!(saved.illustrations.provider, provider);
                let expected_with_key = match enabled {
                    Some(false) => None,
                    None => Some(provider),
                    Some(true) => Some(provider),
                };
                let expected_without_key = match (enabled, provider) {
                    (Some(false), _) => None,
                    (None, IllustrationProvider::Local) => Some(IllustrationProvider::Local),
                    (None, IllustrationProvider::Gemini) => None,
                    (Some(true), provider) => Some(provider),
                };
                assert_eq!(
                    saved.illustrations.effective_provider(true),
                    expected_with_key
                );
                assert_eq!(
                    saved.illustrations.effective_provider(false),
                    expected_without_key
                );
                let encoded = serde_json::to_value(&saved).unwrap();
                assert_eq!(encoded["illustrations"]["provider"], provider.as_str());
                let reopened = ToolSettingsStore::open(root.path()).get().unwrap();
                assert_eq!(reopened.illustrations, saved.illustrations);
            }
        }

        // Legacy tools.json carrying only library_search migrates cleanly.
        crate::library_fs::write(
            root.path().join("tools.json"),
            r#"{"library_search":{"enabled":false,"default_scope":"all"}}"#,
        )
        .unwrap();
        let migrated = ToolSettingsStore::open(root.path()).get().unwrap();
        assert!(!migrated.library_search.enabled);
        assert_eq!(migrated.library_search.default_scope, SearchScope::All);
        assert_eq!(migrated.illustrations, IllustrationSettings::default());

        for invalid in [
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"illustrations":{"enabled":true,"provider":"openai"}}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"illustrations":{"enabled":"true","provider":"gemini"}}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"illustrations":{"enabled":true,"provider":"gemini","extra":1}}"#,
        ] {
            assert!(
                serde_json::from_str::<ToolSettings>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn ut_pap_1132_local_provider_without_toggling_enabled() {
        // CONFORMANCE: REQ-PAP-439 / UT-PAP-1132
        // COUNTEREXAMPLE: enabled: None with provider: Local falls back to Some(Gemini)
        // when a Gemini key is configured or disables illustrations when no Gemini key exists.
        let local_unset = IllustrationSettings {
            enabled: None,
            provider: IllustrationProvider::Local,
        };
        assert_eq!(
            local_unset.effective_provider(true),
            Some(IllustrationProvider::Local),
            "provider: local with enabled: None must use Local even when a Gemini key exists"
        );
        assert_eq!(
            local_unset.effective_provider(false),
            Some(IllustrationProvider::Local),
            "provider: local with enabled: None must stay active without a Gemini key"
        );
        assert_eq!(
            IllustrationSettings {
                enabled: Some(false),
                provider: IllustrationProvider::Local,
            }
            .effective_provider(true),
            None
        );
        assert_eq!(
            IllustrationSettings {
                enabled: None,
                provider: IllustrationProvider::Gemini,
            }
            .effective_provider(true),
            Some(IllustrationProvider::Gemini)
        );
        assert_eq!(
            IllustrationSettings {
                enabled: None,
                provider: IllustrationProvider::Gemini,
            }
            .effective_provider(false),
            None
        );
    }

    #[test]
    fn ut_pap_606_cloud_upload_settings_defaults_migration_and_fail_closed() {
        // CONFORMANCE: REQ-PAP-335 / UT-PAP-606
        // COUNTEREXAMPLE: cloud_uploads defaults to false, legacy tools.json drops auto_approve,
        // corrupt tools.json fails open (true), or invalid payloads are accepted.
        let root = tempfile::tempdir().unwrap();
        let store = ToolSettingsStore::open(root.path());
        let initial = store.get().unwrap();
        assert!(initial.cloud_uploads.auto_approve);
        assert!(store.auto_approve_cloud_uploads());

        for auto_approve in [false, true] {
            let candidate = ToolSettings {
                cloud_uploads: CloudUploadSettings { auto_approve },
                ..ToolSettings::default()
            };
            let saved = store.put(candidate).unwrap();
            assert_eq!(saved.cloud_uploads.auto_approve, auto_approve);
            let encoded = serde_json::to_value(&saved).unwrap();
            assert_eq!(encoded["cloud_uploads"]["auto_approve"], auto_approve);
            let reopened = ToolSettingsStore::open(root.path());
            assert_eq!(
                reopened.get().unwrap().cloud_uploads.auto_approve,
                auto_approve
            );
            assert_eq!(reopened.auto_approve_cloud_uploads(), auto_approve);
        }

        // Legacy tools.json without cloud_uploads defaults auto_approve to true.
        crate::library_fs::write(
            root.path().join("tools.json"),
            r#"{"library_search":{"enabled":true,"default_scope":"active"}}"#,
        )
        .unwrap();
        let migrated = ToolSettingsStore::open(root.path());
        assert!(migrated.get().unwrap().cloud_uploads.auto_approve);
        assert!(migrated.auto_approve_cloud_uploads());

        for invalid in [
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"cloud_uploads":{"auto_approve":"yes"}}"#,
            r#"{"library_search":{"enabled":true,"default_scope":"active"},"cloud_uploads":{"auto_approve":true,"extra":1}}"#,
        ] {
            assert!(
                serde_json::from_str::<ToolSettings>(invalid).is_err(),
                "{invalid}"
            );
        }

        // Corrupt tools.json fails closed: auto_approve_cloud_uploads() returns false.
        crate::library_fs::write(root.path().join("tools.json"), b"{corrupt").unwrap();
        let corrupt = ToolSettingsStore::open(root.path());
        assert!(corrupt.get().is_err());
        assert!(!corrupt.auto_approve_cloud_uploads());
    }
}
