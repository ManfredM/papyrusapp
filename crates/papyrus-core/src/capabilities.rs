//! Portable host capability manifest and three-bucket settings classification
//! (REQ-PAP-441, REQ-PAP-442, DET-PAP-457).

/// REQ-PAP-413: the fact every refused protected-storage action carries.
pub const PROTECTED_STORAGE_UNAVAILABLE: &str = "Protected storage isn't available on Windows yet.";

/// The reason a local-provider entry carries where local models are absent.
pub const LOCAL_MODELS_UNAVAILABLE: &str =
    "Models that run on this computer are not available on Windows yet.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformKind {
    Macos,
    Windows,
    Web,
    Other,
}

impl PlatformKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Web => "web",
            Self::Other => "other",
        }
    }
}

/// The name of the store that holds provider and plugin secrets for a host kind.
pub const fn secure_store_name_for(kind: PlatformKind) -> &'static str {
    match kind {
        PlatformKind::Macos => "keychain",
        PlatformKind::Windows => "windows-credential-manager",
        PlatformKind::Web => "browser-subtle-crypto",
        PlatformKind::Other => "unavailable",
    }
}

/// REQ-PAP-441 / DET-PAP-457 (issue #1936): runtime availability and optional
/// plain-language reason for one host capability.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityStatus {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CapabilityStatus {
    pub fn available() -> Self {
        Self {
            available: true,
            reason: None,
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            reason: Some(reason.into()),
        }
    }
}

/// REQ-PAP-441 / DET-PAP-457 (issue #1936): runtime host capability manifest
/// returned at `GET /api/capabilities` and inside `GET /api/node`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityManifest {
    pub host_kind: String,
    pub secret_store: String,
    pub local_models: CapabilityStatus,
    pub local_illustrations: CapabilityStatus,
    pub dictation: CapabilityStatus,
    pub ambient_listening: CapabilityStatus,
    pub privacy_shield: CapabilityStatus,
    pub protected_storage: CapabilityStatus,
    pub local_plugins: CapabilityStatus,
    pub native_folders: CapabilityStatus,
    pub updates: CapabilityStatus,
    pub cors_relay: CapabilityStatus,
}

impl CapabilityManifest {
    pub fn for_host(
        kind: PlatformKind,
        ambient_admitted: bool,
        privacy_shield_available: bool,
        local_illustrations_available: bool,
    ) -> Self {
        let host_kind = kind.as_str().to_string();
        let secret_store = secure_store_name_for(kind).to_string();
        match kind {
            PlatformKind::Macos => Self {
                host_kind,
                secret_store,
                local_models: CapabilityStatus::available(),
                local_illustrations: if local_illustrations_available {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Local image generation is not available in this build.",
                    )
                },
                dictation: CapabilityStatus::available(),
                ambient_listening: if ambient_admitted {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable("Ambient listening is disabled on this host.")
                },
                privacy_shield: if privacy_shield_available {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Privacy Shield is not configured on this host.",
                    )
                },
                protected_storage: CapabilityStatus::available(),
                local_plugins: CapabilityStatus::available(),
                native_folders: CapabilityStatus::available(),
                updates: CapabilityStatus::available(),
                cors_relay: CapabilityStatus::unavailable("Not needed on desktop."),
            },
            PlatformKind::Windows => Self {
                host_kind,
                secret_store,
                local_models: CapabilityStatus::unavailable(LOCAL_MODELS_UNAVAILABLE),
                local_illustrations: CapabilityStatus::unavailable(
                    "Local image generation is not available on Windows yet.",
                ),
                dictation: CapabilityStatus::unavailable(
                    "Dictation is not available on Windows yet.",
                ),
                ambient_listening: CapabilityStatus::unavailable(
                    "Ambient listening is not available on Windows yet.",
                ),
                privacy_shield: if privacy_shield_available {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Privacy Shield is not available on Windows yet.",
                    )
                },
                protected_storage: CapabilityStatus::unavailable(PROTECTED_STORAGE_UNAVAILABLE),
                local_plugins: CapabilityStatus::unavailable(
                    "Local plugin servers are not available on Windows yet.",
                ),
                native_folders: CapabilityStatus::available(),
                updates: CapabilityStatus::available(),
                cors_relay: CapabilityStatus::unavailable("Not needed on desktop."),
            },
            PlatformKind::Web => Self {
                host_kind,
                secret_store,
                local_models: CapabilityStatus::unavailable(
                    "Local models are not available in Papyrus Web yet.",
                ),
                local_illustrations: CapabilityStatus::unavailable(
                    "Local image generation is not available in Papyrus Web yet.",
                ),
                dictation: CapabilityStatus::unavailable(
                    "Local dictation is not available in Papyrus Web yet.",
                ),
                ambient_listening: CapabilityStatus::unavailable(
                    "Ambient listening is not available in Papyrus Web yet.",
                ),
                privacy_shield: CapabilityStatus::unavailable(
                    "Privacy Shield is not available in Papyrus Web yet.",
                ),
                protected_storage: CapabilityStatus::unavailable(
                    "Protected iCloud storage is desktop-only; Papyrus Web syncs through your Vault.",
                ),
                local_plugins: CapabilityStatus::unavailable(
                    "Local stdio plugin servers cannot run inside a browser.",
                ),
                native_folders: CapabilityStatus::unavailable(
                    "Watched local folders are not available in this browser host.",
                ),
                updates: CapabilityStatus::unavailable(
                    "Papyrus Web updates automatically when loaded.",
                ),
                cors_relay: CapabilityStatus::available(),
            },
            PlatformKind::Other => Self {
                host_kind,
                secret_store,
                local_models: CapabilityStatus::unavailable(
                    "Local models are not available on this host.",
                ),
                local_illustrations: if local_illustrations_available {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Local image generation is not available on this host.",
                    )
                },
                dictation: CapabilityStatus::unavailable(
                    "Dictation is not available on this host.",
                ),
                ambient_listening: if ambient_admitted {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Ambient listening is not available on this host.",
                    )
                },
                privacy_shield: if privacy_shield_available {
                    CapabilityStatus::available()
                } else {
                    CapabilityStatus::unavailable(
                        "Privacy Shield is not available on this host.",
                    )
                },
                protected_storage: CapabilityStatus::unavailable(
                    "Protected storage is not available on this host.",
                ),
                local_plugins: CapabilityStatus::unavailable(
                    "Local plugin servers are not available on this host.",
                ),
                native_folders: CapabilityStatus::unavailable(
                    "Native folder selection is not available on this host.",
                ),
                updates: CapabilityStatus::unavailable(
                    "Automatic app updates are not available on this host.",
                ),
                cors_relay: CapabilityStatus::unavailable("Not configured on this host."),
            },
        }
    }
}

/// REQ-PAP-441 / DET-PAP-457 (issue #1936): three-bucket classification for
/// settings and configuration files synced across macOS, Windows, and Web.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingBucket {
    LibraryPortable,
    DeviceLocal,
    CapabilityGated,
}

fn normalized_setting_subpath(relative: &str) -> String {
    let normalized = relative.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    if let Some(rest) = trimmed.strip_prefix("identities/profiles/") {
        if let Some((_, tail)) = rest.split_once('/') {
            return tail.to_string();
        }
    } else if let Some(rest) = trimmed.strip_prefix("identities/retired/") {
        if let Some((_, tail)) = rest.split_once('/') {
            return tail.to_string();
        }
    }
    trimmed.to_string()
}

pub fn classify_setting_path(relative: &str) -> SettingBucket {
    let sub = normalized_setting_subpath(relative);
    if matches!(
        sub.as_str(),
        "selection.json"
            | ".local-model-selection.json"
            | "sources.json"
            | "source-access.json"
            | "source-symlink-consents.json"
            | "speech-downloads.json"
    ) || sub.starts_with("speech-downloads/")
        || sub.starts_with("models/")
    {
        return SettingBucket::DeviceLocal;
    }
    if matches!(
        sub.as_str(),
        "tools.json" | "privacy-shield/choices.json" | "plugin-registry.json"
    ) || sub.starts_with("privacy-shield/tables/")
    {
        return SettingBucket::CapabilityGated;
    }
    SettingBucket::LibraryPortable
}

/// Returns `true` when `relative` holds device-local configuration that Vault
/// sync must exclude so one host never overwrites another host's setup.
pub fn vault_excluded_setting(relative: &str) -> bool {
    classify_setting_path(relative) == SettingBucket::DeviceLocal
}
