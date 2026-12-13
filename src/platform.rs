//! Installed-platform facts and Windows paths (DET-PAP-236, DET-PAP-238, DET-PAP-240).

use std::path::{Path, PathBuf};

pub use papyrus_core::capabilities::{
    classify_setting_path, secure_store_name_for, vault_excluded_setting, CapabilityManifest,
    CapabilityStatus, PlatformKind, SettingBucket, LOCAL_MODELS_UNAVAILABLE,
    PROTECTED_STORAGE_UNAVAILABLE,
};

pub const fn current() -> PlatformKind {
    if cfg!(target_os = "macos") {
        PlatformKind::Macos
    } else if cfg!(target_os = "windows") {
        PlatformKind::Windows
    } else {
        PlatformKind::Other
    }
}

/// The name of the store that holds provider and plugin secrets.
pub const fn secure_store_name() -> &'static str {
    secure_store_name_for(current())
}

/// Stage 1 of Windows offers no local speech (REQ-PAP-256).
pub const fn dictation_available() -> bool {
    !cfg!(target_os = "windows")
}

/// The first Windows release defers the protected library (REQ-PAP-413,
/// issue #1164).
pub const fn protected_storage_available() -> bool {
    !cfg!(target_os = "windows")
}

/// Local plugin servers run under platform confinement (Seatbelt on macOS,
/// AppContainer + Job object on Windows, issue #1165); platforms without
/// confinement keep local plugin servers unavailable (REQ-PAP-413).
pub const fn local_plugin_servers_available() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

/// Stage 1 of Windows offers company models only (REQ-PAP-255).
pub const fn local_models_supported() -> bool {
    !cfg!(target_os = "windows")
}

/// REQ-PAP-255: whether a configured entry is listed at all. Where local
/// models are unsupported, a local-provider entry is not listed, so neither
/// the model picker nor Settings shows it.
pub fn listed_on_platform(provider: &str, local_models_supported: bool) -> bool {
    local_models_supported
        || !crate::config::serving_origin_for(
            provider,
            crate::native_engine::NativeEngineKind::LlamaCpp,
        )
        .is_some_and(|origin| origin.local)
}

fn is_company_entry(value: &serde_yaml::Value) -> bool {
    value
        .get("provider")
        .and_then(serde_yaml::Value::as_str)
        .and_then(|provider| {
            crate::config::serving_origin_for(
                provider,
                crate::native_engine::NativeEngineKind::LlamaCpp,
            )
        })
        .is_some_and(|origin| !origin.local)
}

/// DET-PAP-239: the Windows view of the one shipped `papyrus.yaml` — company
/// models only, Google Gemini as the default, dictation off, and the
/// complete `llm.shipped` ledger plus the replaced local default, so every
/// installed local entry is retired.
pub fn company_models_only_config(text: &str) -> anyhow::Result<String> {
    use serde_yaml::Value;

    let mut root: Value = serde_yaml::from_str(text)?;
    let llm = root
        .get_mut("llm")
        .and_then(Value::as_mapping_mut)
        .ok_or_else(|| anyhow::anyhow!("the configuration has no llm section"))?;
    let mut alternatives: Vec<Value> = llm
        .get("alternatives")
        .and_then(Value::as_sequence)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| is_company_entry(entry))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let primary = Value::Mapping(llm.clone());
    if !is_company_entry(&primary) {
        if alternatives.is_empty() {
            anyhow::bail!("the configuration offers no company model for Windows");
        }
        // Owner decision 2026-10-22: Google Gemini is the Windows default.
        let preferred = alternatives
            .iter()
            .position(|entry| entry.get("provider").and_then(Value::as_str) == Some("gemini"))
            .unwrap_or(0);
        let replacement = alternatives.remove(preferred);
        // The replaced local default was shipped too: naming it in the
        // ledger lets reconciliation retire it from an installed profile.
        let mut shipped = llm
            .get("shipped")
            .cloned()
            .unwrap_or(Value::Sequence(Vec::new()));
        if let (Some(rows), Some(provider), Some(model)) = (
            shipped.as_sequence_mut(),
            llm.get("provider").cloned(),
            llm.get("model").cloned(),
        ) {
            let mut row = serde_yaml::Mapping::new();
            row.insert(Value::from("provider"), provider);
            row.insert(Value::from("model"), model);
            if !rows.contains(&Value::Mapping(row.clone())) {
                rows.push(Value::Mapping(row));
            }
        }
        let keep = [(Value::from("shipped"), shipped)];
        llm.clear();
        for (name, value) in replacement.as_mapping().into_iter().flatten() {
            llm.insert(name.clone(), value.clone());
        }
        for (name, value) in keep {
            llm.insert(name, value);
        }
    }
    llm.insert(Value::from("alternatives"), Value::Sequence(alternatives));
    let dictation = root
        .as_mapping_mut()
        .expect("the configuration root is a mapping")
        .entry(Value::from("dictation"))
        .or_insert_with(|| Value::Mapping(Default::default()));
    dictation
        .as_mapping_mut()
        .ok_or_else(|| anyhow::anyhow!("the dictation section is not a mapping"))?
        .insert(Value::from("enabled"), Value::Bool(false));
    Ok(serde_yaml::to_string(&root)?)
}

/// REQ-PAP-254: a relative path inside an attached folder that Windows would
/// read as a drive, device, stream, reserved name or wildcard is refused.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn valid_windows_relative_path(relative: &str) -> bool {
    if relative.starts_with(['\\', '/']) || relative.contains(':') {
        return false;
    }
    relative.split(['\\', '/']).all(|component| {
        if component.is_empty() || component == "." || component == ".." {
            return false;
        }
        if component.ends_with([' ', '.']) {
            return false;
        }
        if component
            .chars()
            .any(|character| matches!(character, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return false;
        }
        let base = component
            .split('.')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL");
        let numbered = base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && matches!(base.as_bytes()[3], b'1'..=b'9');
        !reserved && !numbered
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsPaths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub profiles: PathBuf,
    pub plugins: PathBuf,
    pub logs: PathBuf,
    pub webview2: PathBuf,
    pub runtime: PathBuf,
    pub update_handoff: PathBuf,
}

impl WindowsPaths {
    pub fn below(local_app_data: &Path) -> Self {
        let root = local_app_data.join("Papyrus");
        Self {
            config: root.join("config"),
            profiles: root.join("profiles"),
            plugins: root.join("plugins"),
            logs: root.join("logs"),
            webview2: root.join("WebView2"),
            runtime: root.join("runtime"),
            update_handoff: root.join("update-handoff"),
            root,
        }
    }

    pub fn children(&self) -> [&Path; 7] {
        [
            &self.config,
            &self.profiles,
            &self.plugins,
            &self.logs,
            &self.webview2,
            &self.runtime,
            &self.update_handoff,
        ]
    }
}

/// Resolve `%LOCALAPPDATA%\Papyrus` through the Known Folder API, not the
/// environment, so a launch with a changed environment cannot move the profile.
#[cfg(target_os = "windows")]
pub fn windows_paths() -> anyhow::Result<WindowsPaths> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath};

    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: on success the API returns one NUL-terminated CoTaskMem string;
    // it is copied and freed before returning, and freed on failure too.
    let result =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, std::ptr::null_mut(), &mut raw) };
    let text = if result >= 0 && !raw.is_null() {
        let length = (0..)
            .take_while(|&index| unsafe { *raw.add(index) } != 0)
            .count();
        // SAFETY: `length` code units before the terminator were just read.
        let units = unsafe { std::slice::from_raw_parts(raw, length) };
        Some(String::from_utf16(units))
    } else {
        None
    };
    unsafe { CoTaskMemFree(raw as *const core::ffi::c_void) };
    let local = match text {
        Some(Ok(text)) => PathBuf::from(text),
        Some(Err(_)) => anyhow::bail!("the Windows Local AppData folder name is not valid text"),
        None => anyhow::bail!(
            "the Windows Local AppData folder is unavailable (HRESULT {result:#010x})"
        ),
    };
    Ok(WindowsPaths::below(&local))
}

/// DET-PAP-236: whether this process runs from an installed MSIX package.
#[cfg(target_os = "windows")]
pub fn running_from_windows_package() -> bool {
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;

    let mut length = 0u32;
    // SAFETY: the documented sizing call accepts a null destination.
    let result = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    result == ERROR_INSUFFICIENT_BUFFER
}

/// DET-PAP-235: the event the Windows host sets when its window closes.
pub const SHUTDOWN_EVENT_VARIABLE: &str = "PAPYRUS_SHUTDOWN_EVENT";

pub fn shutdown_event_name() -> Option<String> {
    std::env::var(SHUTDOWN_EVENT_VARIABLE)
        .ok()
        .filter(|name| !name.is_empty())
}

/// Block until the named event is set. Returns `false` at once when no such
/// event exists, so a server started without the host waits for Ctrl-C only.
#[cfg(target_os = "windows")]
pub fn wait_shutdown_event(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenEventW, WaitForSingleObject, INFINITE};
    const SYNCHRONIZE: u32 = 0x0010_0000;

    if name.contains('\0') {
        return false;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; the handle is
    // closed after the wait.
    unsafe {
        let handle = OpenEventW(SYNCHRONIZE, 0, wide.as_ptr());
        if handle.is_null() {
            return false;
        }
        let waited = WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
        waited == WAIT_OBJECT_0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    fn unique_suffix() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!("{}-{nanos}", std::process::id())
    }

    /// CONFORMANCE: REQ-PAP-252 / UT-PAP-372
    /// COUNTEREXAMPLE: two documented Local AppData children resolve to the
    /// same directory, or a plain test executable is treated as the packaged
    /// app and seeds the runner's profile.
    #[test]
    fn ut_pap_372_windows_paths_and_package_detection() {
        let local = Path::new(r"C:\Users\Ada\AppData\Local");
        let paths = WindowsPaths::below(local);
        assert_eq!(paths.root, local.join("Papyrus"));
        let names: Vec<_> = paths
            .children()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "config",
                "profiles",
                "plugins",
                "logs",
                "WebView2",
                "runtime",
                "update-handoff"
            ]
        );
        let unique: std::collections::HashSet<_> = paths.children().into_iter().collect();
        assert_eq!(unique.len(), 7);
        assert!(paths
            .children()
            .iter()
            .all(|path| path.parent() == Some(paths.root.as_path())));

        #[cfg(target_os = "windows")]
        {
            let resolved = windows_paths().expect("the runner has a Local AppData folder");
            let expected =
                std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is set on the runner");
            assert_eq!(
                resolved.root.to_string_lossy().to_lowercase(),
                Path::new(&expected)
                    .join("Papyrus")
                    .to_string_lossy()
                    .to_lowercase()
            );
            assert!(
                !running_from_windows_package(),
                "cargo test is not an MSIX package"
            );
        }
    }

    /// CONFORMANCE: REQ-PAP-256 / UT-PAP-378
    /// COUNTEREXAMPLE: the Windows build reports dictation as available and
    /// shows a microphone button that can never work.
    #[test]
    fn ut_pap_378_platform_and_speech_projection_is_exact() {
        assert_eq!(PlatformKind::Macos.as_str(), "macos");
        assert_eq!(PlatformKind::Windows.as_str(), "windows");
        assert_eq!(PlatformKind::Other.as_str(), "other");
        let (expected_kind, expected_store) = if cfg!(target_os = "macos") {
            (PlatformKind::Macos, "keychain")
        } else if cfg!(target_os = "windows") {
            (PlatformKind::Windows, "windows-credential-manager")
        } else {
            (PlatformKind::Other, "unavailable")
        };
        assert_eq!(current(), expected_kind);
        assert_eq!(secure_store_name(), expected_store);
        assert_eq!(dictation_available(), !cfg!(target_os = "windows"));
    }

    /// CONFORMANCE: REQ-PAP-254 / UT-PAP-374
    /// COUNTEREXAMPLE: a chat tool writes `notes.txt:hidden` and creates an
    /// invisible alternate data stream in the author's folder.
    #[test]
    fn ut_pap_374_windows_path_aliases_are_refused() {
        for accepted in [
            "notes.txt",
            "Résumé/notes 1.md",
            "folder/file.name.txt",
            "console.txt",
            "COM10.log",
        ] {
            assert!(
                valid_windows_relative_path(accepted),
                "ordinary child refused: {accepted}"
            );
        }
        for refused in [
            r"C:relative.txt",
            r"C:\absolute.txt",
            r"\\server\share",
            r"\\?\C:\device",
            "/rooted",
            "notes.txt:secret",
            "CON",
            "aux.txt",
            "COM1.log",
            "lpt9",
            "folder/nul.md",
            "folder/..",
            "./notes",
            "a//b",
            "trailing.",
            "trailing ",
            "wild*card",
            "question?mark",
            "pipe|name",
            "<angle>",
            "\"quote\"",
        ] {
            assert!(
                !valid_windows_relative_path(refused),
                "Windows alias accepted: {refused}"
            );
        }
    }

    /// CONFORMANCE: REQ-PAP-251 / UT-PAP-371
    /// COUNTEREXAMPLE: closing the Papyrus window sets the event but the
    /// server keeps running until the Job Object kills it, so peers are never
    /// drained.
    #[test]
    fn ut_pap_371_shutdown_event_reaches_the_server() {
        let previous = std::env::var_os(SHUTDOWN_EVENT_VARIABLE);
        // This test alone reads or writes the variable.
        std::env::remove_var(SHUTDOWN_EVENT_VARIABLE);
        assert_eq!(shutdown_event_name(), None);
        std::env::set_var(SHUTDOWN_EVENT_VARIABLE, "");
        assert_eq!(shutdown_event_name(), None);
        std::env::set_var(SHUTDOWN_EVENT_VARIABLE, r"Local\Example");
        assert_eq!(shutdown_event_name().as_deref(), Some(r"Local\Example"));
        match previous {
            Some(value) => std::env::set_var(SHUTDOWN_EVENT_VARIABLE, value),
            None => std::env::remove_var(SHUTDOWN_EVENT_VARIABLE),
        }

        #[cfg(target_os = "windows")]
        {
            use std::sync::mpsc;
            use std::time::Duration;
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

            let name = format!(r"Local\PapyrusTest-{}", unique_suffix());
            let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            // SAFETY: a manual-reset, initially unset, named event.
            let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
            assert!(!event.is_null());
            let (sender, receiver) = mpsc::channel();
            let waiting = name.clone();
            let thread =
                std::thread::spawn(move || sender.send(wait_shutdown_event(&waiting)).unwrap());
            assert!(
                receiver.recv_timeout(Duration::from_millis(300)).is_err(),
                "the server stopped before the host asked it to"
            );
            unsafe { SetEvent(event) };
            assert_eq!(receiver.recv_timeout(Duration::from_secs(5)), Ok(true));
            thread.join().unwrap();
            unsafe { CloseHandle(event) };

            assert!(!wait_shutdown_event(&format!(
                r"Local\PapyrusAbsent-{}",
                unique_suffix()
            )));
        }
    }

    /// CONFORMANCE: REQ-PAP-441 / UT-PAP-1135
    /// COUNTEREXAMPLE: `Web` advertises `local_models` or `local_illustrations`
    /// as available, `secret_store` does not match the host, an unavailable
    /// capability omits `reason`, or `selection.json` / `.local-model-selection.json`
    /// / `sources.json` / `speech-downloads.json` is not marked `DeviceLocal`
    /// (`vault_excluded_setting == false`).
    #[test]
    fn ut_pap_1135_capability_manifest_and_settings_buckets() {
        let mac = CapabilityManifest::for_host(PlatformKind::Macos, true, true, true);
        assert_eq!(mac.host_kind, "macos");
        assert_eq!(mac.secret_store, "keychain");
        assert!(mac.local_models.available && mac.local_models.reason.is_none());
        assert!(mac.local_illustrations.available);
        assert!(mac.dictation.available);
        assert!(mac.ambient_listening.available);
        assert!(mac.privacy_shield.available);
        assert!(mac.protected_storage.available);
        assert!(mac.local_plugins.available);
        assert!(mac.native_folders.available);
        assert!(mac.updates.available);
        assert!(!mac.cors_relay.available);
        assert!(mac
            .cors_relay
            .reason
            .as_deref()
            .is_some_and(|r| !r.is_empty()));

        let win = CapabilityManifest::for_host(PlatformKind::Windows, false, false, false);
        assert_eq!(win.host_kind, "windows");
        assert_eq!(win.secret_store, "windows-credential-manager");
        assert!(!win.local_models.available);
        assert!(!win.local_illustrations.available);
        assert!(!win.dictation.available);
        assert!(!win.ambient_listening.available);
        assert!(!win.privacy_shield.available);
        assert!(!win.protected_storage.available);
        assert!(!win.local_plugins.available);
        assert!(win.native_folders.available);
        assert!(win.updates.available);
        assert!(!win.cors_relay.available);

        let web = CapabilityManifest::for_host(PlatformKind::Web, true, true, true);
        assert_eq!(web.host_kind, "web");
        assert_eq!(web.secret_store, "browser-subtle-crypto");
        assert!(!web.local_models.available);
        assert!(!web.local_illustrations.available);
        assert!(!web.dictation.available);
        assert!(!web.ambient_listening.available);
        assert!(!web.privacy_shield.available);
        assert!(!web.protected_storage.available);
        assert!(!web.local_plugins.available);
        assert!(!web.native_folders.available);
        assert!(!web.updates.available);
        assert!(web.cors_relay.available && web.cors_relay.reason.is_none());

        let other = CapabilityManifest::for_host(PlatformKind::Other, false, true, false);
        assert_eq!(other.host_kind, "other");
        assert_eq!(other.secret_store, "unavailable");
        assert!(!other.local_models.available);
        assert!(other.privacy_shield.available);

        for manifest in [&mac, &win, &web, &other] {
            for status in [
                &manifest.local_models,
                &manifest.local_illustrations,
                &manifest.dictation,
                &manifest.ambient_listening,
                &manifest.privacy_shield,
                &manifest.protected_storage,
                &manifest.local_plugins,
                &manifest.native_folders,
                &manifest.updates,
                &manifest.cors_relay,
            ] {
                if status.available {
                    assert_eq!(status.reason, None);
                } else {
                    assert!(
                        status
                            .reason
                            .as_deref()
                            .is_some_and(|r| !r.trim().is_empty()),
                        "unavailable capability must explain why"
                    );
                }
            }
        }

        for device_local in [
            "selection.json",
            ".local-model-selection.json",
            "sources.json",
            "source-access.json",
            "source-symlink-consents.json",
            "speech-downloads.json",
            "speech-downloads/snapshots/v1.json",
            "models/gemma4.gguf",
            "identities/profiles/alice/selection.json",
            r"identities\profiles\alice\.local-model-selection.json",
        ] {
            assert_eq!(
                classify_setting_path(device_local),
                SettingBucket::DeviceLocal,
                "{device_local}"
            );
            assert!(vault_excluded_setting(device_local), "{device_local}");
        }

        for gated in [
            "tools.json",
            "identities/profiles/alice/privacy-shield/choices.json",
            "identities/profiles/alice/privacy-shield/tables/abc.json",
            "plugin-registry.json",
        ] {
            assert_eq!(
                classify_setting_path(gated),
                SettingBucket::CapabilityGated,
                "{gated}"
            );
            assert!(!vault_excluded_setting(gated), "{gated}");
        }

        for portable in [
            "ui-preferences.json",
            "identities/profiles/alice/library-folders.json",
            "authors.json",
            "consent.json",
            "peers.json",
            "style-workspaces/default/owner.json",
        ] {
            assert_eq!(
                classify_setting_path(portable),
                SettingBucket::LibraryPortable,
                "{portable}"
            );
            assert!(!vault_excluded_setting(portable), "{portable}");
        }
    }
}
