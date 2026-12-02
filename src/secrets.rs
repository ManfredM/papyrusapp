//! Secret resolution and macOS Keychain storage for configured provider keys.

#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "ch.manfredm.papyrus.llm-provider-keys";

static AUTOMATION_ENVIRONMENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
static TEST_KEYCHAIN_FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// REQ-PAP-064 / DET-PAP-038: explicit process arguments, never an ambient
/// environment variable, select the release-capable automated-test boundary.
pub fn initialize_automation(arguments: &[String]) {
    AUTOMATION_ENVIRONMENT.get_or_init(|| {
        arguments
            .iter()
            .any(|arg| arg == "--test-provider-environment")
    });
    TEST_KEYCHAIN_FLAG.get_or_init(|| {
        arguments
            .iter()
            .any(|arg| arg == "--test-keychain" || arg == "--test-provider-environment")
    });
}

fn automation_environment_enabled() -> bool {
    AUTOMATION_ENVIRONMENT.get().copied().unwrap_or(false)
}

/// REQ-PAP-064 / DET-PAP-038 (issue #1845): helper-executable and Privacy
/// Shield pin environment overrides are admitted only in compile-time
/// test/debug/development builds or under explicit `--test-provider-environment`.
pub fn test_overrides_permitted() -> bool {
    cfg!(any(test, debug_assertions, feature = "development-build"))
        || automation_environment_enabled()
}

/// REQ-PAP-064 / DET-PAP-038 (issue #1845): `PAPYRUS_TEST_KEYCHAIN` is admitted
/// only when `test_overrides_permitted()` holds or explicit `--test-keychain`
/// was passed on `argv`.
pub fn test_keychain_permitted() -> bool {
    test_overrides_permitted() || TEST_KEYCHAIN_FLAG.get().copied().unwrap_or(false)
}

pub fn credentials_mutable() -> bool {
    !automation_environment_enabled()
}

/// REQ-PAP-064: reject before provider cleanup as well as persistence.
pub fn require_mutable_credentials() -> Result<(), String> {
    if credentials_mutable() {
        Ok(())
    } else {
        Err("Provider credentials are read-only in environment-only test mode".into())
    }
}

fn synthetic_test_account(name: &str) -> bool {
    name.starts_with("PAPYRUS_TEST_")
        || name
            .strip_prefix("PAPYRUS_ST")
            .and_then(|tail| tail.split_once('_'))
            .is_some_and(|(number, _)| {
                !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
            })
}

fn automation_environment_secret(name: &str) -> Option<Option<String>> {
    automation_environment_enabled().then(|| {
        let allowed = PROVIDER_KEYS.iter().any(|(_, account)| *account == name)
            || name == ANTHROPIC_WORKSPACE_ACCOUNT
            || synthetic_test_account(name);
        if allowed {
            normalized(std::env::var(name).ok())
        } else {
            None
        }
    })
}

/// Test mode reports its source honestly without reading or exposing Keychain.
pub fn credential_metadata(name: &str) -> (&'static str, bool, bool) {
    if let Some(value) = automation_environment_secret(name) {
        return if value.is_some() {
            ("environment", true, false)
        } else {
            ("missing", false, false)
        };
    }
    metadata_source(keychain_configured(name))
}

pub const PROVIDER_KEYS: [(&str, &str); 7] = [
    ("openai", "PAPYRUS_OPENAI_API_KEY"),
    ("anthropic", "PAPYRUS_ANTHROPIC_API_KEY"),
    ("xai", "PAPYRUS_XAI_API_KEY"),
    ("gemini", "PAPYRUS_GEMINI_API_KEY"),
    ("ollama-cloud", "PAPYRUS_OLLAMA_API_KEY"),
    ("moonshot", "PAPYRUS_MOONSHOT_API_KEY"),
    ("deepseek", "PAPYRUS_DEEPSEEK_API_KEY"),
];

pub const ANTHROPIC_WORKSPACE_ACCOUNT: &str = "PAPYRUS_ANTHROPIC_WORKSPACE_ID";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnthropicConfiguration {
    pub api_key: Option<String>,
    pub workspace_id: Option<String>,
}

pub fn account(provider: &str) -> Option<&'static str> {
    PROVIDER_KEYS
        .iter()
        .find_map(|(name, account)| (*name == provider).then_some(*account))
}

fn normalized(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn resolve_secret(keychain: Option<String>) -> Option<String> {
    normalized(keychain)
}

#[cfg(debug_assertions)]
fn development_environment_secret_with(
    name: &str,
    enabled: bool,
    reader: impl FnOnce(&str) -> Option<String>,
) -> Option<Option<String>> {
    let allowlisted = PROVIDER_KEYS.iter().any(|(_, account)| *account == name);
    (enabled && allowlisted).then(|| normalized(reader(name)))
}

#[cfg(debug_assertions)]
fn development_environment_secret(name: &str) -> Option<Option<String>> {
    let enabled = std::env::var("PAPYRUS_DEVELOPMENT_ENV_SECRETS")
        .ok()
        .as_deref()
        == Some("1");
    development_environment_secret_with(name, enabled, |variable| std::env::var(variable).ok())
}

#[cfg(debug_assertions)]
fn system_test_secret(name: &str) -> Option<String> {
    let guarded = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER")
        .ok()
        .as_deref()
        == Some("1");
    let test_account = name.starts_with("PAPYRUS_TEST_")
        || (name.starts_with("PAPYRUS_ST")
            && name
                .strip_prefix("PAPYRUS_ST")
                .and_then(|tail| tail.split_once('_'))
                .is_some_and(|(number, _)| {
                    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                }));
    (guarded && test_account)
        .then(|| std::env::var(name).ok())
        .flatten()
        .and_then(|value| normalized(Some(value)))
}

pub fn metadata_source(stored: bool) -> (&'static str, bool, bool) {
    if stored {
        // REQ-PAP-253: `keychain` on macOS, `windows-credential-manager` on
        // Windows. Spelled here, not through crate::platform, because the
        // UT-PAP-044 probe compiles this file on its own; UT-PAP-373 holds
        // it equal to platform::secure_store_name().
        let store = if cfg!(target_os = "windows") {
            "windows-credential-manager"
        } else if cfg!(target_os = "macos") {
            "keychain"
        } else {
            "unavailable"
        };
        (store, true, true)
    } else {
        ("missing", false, false)
    }
}

pub fn get(name: &str) -> Option<String> {
    if let Some(value) = automation_environment_secret(name) {
        return value;
    }
    // System-test-only deterministic secret-reader seam. Release builds do not
    // compile this branch; ordinary debug launches do not activate it; and it
    // accepts only synthetic PAPYRUS_TEST_/PAPYRUS_ST<n>_ accounts. Provider
    // behavior remains Keychain-only in every application build and is covered
    // separately by the real Provider Credentials system journey.
    #[cfg(debug_assertions)]
    if let Some(value) = system_test_secret(name) {
        return Some(value);
    }
    // REQ-PAP-064 / DET-PAP-038: the source-tree development launcher is
    // environment-only for the five provider accounts. In particular, a
    // missing export returns missing here and must never fall through to the
    // login Keychain (which would make unattended acceptance tests prompt).
    #[cfg(debug_assertions)]
    if let Some(value) = development_environment_secret(name) {
        return value;
    }
    #[cfg(target_os = "macos")]
    {
        let keychain = crate::macos_keychain::get_generic_password(KEYCHAIN_SERVICE, name)
            .ok()
            .flatten();
        resolve_secret(keychain)
    }
    #[cfg(target_os = "windows")]
    {
        let stored = crate::windows_credentials::read("provider", name)
            .ok()
            .flatten()
            .and_then(|value| String::from_utf8(value.to_vec()).ok());
        resolve_secret(stored)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = name;
        resolve_secret(None)
    }
}

pub fn keychain_configured(name: &str) -> bool {
    if automation_environment_enabled() {
        return false;
    }
    #[cfg(debug_assertions)]
    if development_environment_secret(name).is_some() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos_keychain::get_generic_password(KEYCHAIN_SERVICE, name)
            .ok()
            .flatten()
            .is_some()
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::read("provider", name)
            .ok()
            .flatten()
            .is_some()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = name;
        false
    }
}

pub fn valid_anthropic_workspace_id(value: &str) -> bool {
    let value = value.trim();
    let suffix = value.strip_prefix("wrkspc_").unwrap_or_default();
    (8..=128).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub fn anthropic_configuration() -> AnthropicConfiguration {
    AnthropicConfiguration {
        api_key: get("PAPYRUS_ANTHROPIC_API_KEY"),
        workspace_id: get(ANTHROPIC_WORKSPACE_ACCOUNT),
    }
}

fn restore_named(account: &str, value: Option<&str>) -> Result<(), String> {
    match value {
        Some(value) => set_named(account, value),
        None => delete_named(account),
    }
}

pub fn set_anthropic_configuration(
    api_key: Option<&str>,
    workspace_id: Option<&str>,
) -> Result<(), String> {
    if api_key.is_none() && workspace_id.is_none() {
        return Err("Anthropic configuration has no changes".into());
    }
    let workspace_id = workspace_id.map(str::trim);
    if workspace_id.is_some_and(|value| !value.is_empty() && !valid_anthropic_workspace_id(value)) {
        return Err(
            "Anthropic workspace ID must start with wrkspc_ and contain only letters and numbers"
                .into(),
        );
    }
    let previous = anthropic_configuration();
    let mutation = (|| {
        if let Some(value) = api_key {
            set_named("PAPYRUS_ANTHROPIC_API_KEY", value)?;
        }
        if let Some(value) = workspace_id {
            if value.is_empty() {
                delete_named(ANTHROPIC_WORKSPACE_ACCOUNT)?;
            } else {
                set_named(ANTHROPIC_WORKSPACE_ACCOUNT, value)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = mutation {
        let restored_key = restore_named("PAPYRUS_ANTHROPIC_API_KEY", previous.api_key.as_deref());
        let restored_workspace = restore_named(
            ANTHROPIC_WORKSPACE_ACCOUNT,
            previous.workspace_id.as_deref(),
        );
        if restored_key.is_err() || restored_workspace.is_err() {
            return Err(format!(
                "{error}; previous Anthropic configuration could not be fully restored"
            ));
        }
        return Err(error);
    }
    Ok(())
}

pub fn delete_anthropic_configuration() -> Result<(), String> {
    let previous = anthropic_configuration();
    let mutation = (|| {
        delete_named("PAPYRUS_ANTHROPIC_API_KEY")?;
        delete_named(ANTHROPIC_WORKSPACE_ACCOUNT)?;
        Ok(())
    })();
    if let Err(error) = mutation {
        let _ = restore_named("PAPYRUS_ANTHROPIC_API_KEY", previous.api_key.as_deref());
        let _ = restore_named(
            ANTHROPIC_WORKSPACE_ACCOUNT,
            previous.workspace_id.as_deref(),
        );
        return Err(error);
    }
    Ok(())
}

pub fn set(provider: &str, value: &str) -> Result<(), String> {
    let account = account(provider).ok_or_else(|| "unknown provider key".to_string())?;
    set_named(account, value)
}

/// Store one declared MCP environment secret under its exact variable name
/// (REQ-PAP-211). This remains separate from the provider allow-list while
/// sharing the same Keychain service and environment-first resolution path.
pub fn set_named(account: &str, value: &str) -> Result<(), String> {
    require_mutable_credentials()?;
    if !valid_account(account) {
        return Err("invalid MCP secret variable name".into());
    }
    let value = value.trim();
    if value.is_empty() {
        return Err("API key must not be empty".into());
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos_keychain::set_generic_password(KEYCHAIN_SERVICE, account, value.as_bytes())
            .map_err(|error| format!("cannot save API key in macOS Keychain: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::write("provider", account, value.as_bytes())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (account, value);
        Err("provider-key storage is unavailable on this platform".into())
    }
}

pub fn delete(provider: &str) -> Result<(), String> {
    let account = account(provider).ok_or_else(|| "unknown provider key".to_string())?;
    delete_named(account)
}

pub fn delete_named(account: &str) -> Result<(), String> {
    require_mutable_credentials()?;
    if !valid_account(account) {
        return Err("invalid MCP secret variable name".into());
    }
    #[cfg(target_os = "macos")]
    {
        if !keychain_configured(account) {
            return Ok(());
        }
        crate::macos_keychain::delete_generic_password(KEYCHAIN_SERVICE, account)
            .map_err(|error| format!("cannot remove API key from macOS Keychain: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::delete("provider", account)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = account;
        Err("provider-key storage is unavailable on this platform".into())
    }
}

/// Issue #1461 / SYS-PAP-218 / DD-180: named items of this computer's secret
/// store for the Papyrus Store's device token and the Vault key. The Keychain
/// on macOS today; the operating system's credential store on each later
/// platform behind these same functions. Values never leave through any API.
pub const STORE_SERVICE: &str = "Papyrus Store";
pub const VAULT_SERVICE: &str = "Papyrus Vault";

fn item_service(service: &str) -> Result<&'static str, String> {
    match service {
        STORE_SERVICE => Ok(STORE_SERVICE),
        VAULT_SERVICE => Ok(VAULT_SERVICE),
        _ => Err("unknown secret-store service".into()),
    }
}

pub fn set_item(service: &str, account: &str, value: &str) -> Result<(), String> {
    let service = item_service(service)?;
    if account.is_empty() || value.is_empty() {
        return Err("a secret-store item needs an account and a value".into());
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos_keychain::set_generic_password(service, account, value.as_bytes())
            .map_err(|error| format!("cannot save to this computer's secret store: {error}"))
    }
    // REQ-PAP-253 (issue #1169): Credential Manager on Windows.
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::write(windows_scope(service), account, value.as_bytes())
            .map_err(|error| format!("cannot save to this computer's secret store: {error}"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (service, account, value);
        Err("this computer's secret store is not supported yet".into())
    }
}

pub fn get_item(service: &str, account: &str) -> Result<Option<String>, String> {
    let service = item_service(service)?;
    #[cfg(target_os = "macos")]
    {
        crate::macos_keychain::get_generic_password(service, account)
            .map_err(|error| format!("cannot read this computer's secret store: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::read(windows_scope(service), account)
            .map_err(|error| format!("cannot read this computer's secret store: {error}"))?
            .map(|bytes| {
                String::from_utf8(bytes.to_vec()).map_err(|_| {
                    "this computer's secret store holds an unreadable item".to_string()
                })
            })
            .transpose()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (service, account);
        Err("this computer's secret store is not supported yet".into())
    }
}

pub fn delete_item(service: &str, account: &str) -> Result<(), String> {
    let service = item_service(service)?;
    #[cfg(target_os = "macos")]
    {
        crate::macos_keychain::delete_generic_password(service, account)
            .map_err(|error| format!("cannot remove from this computer's secret store: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_credentials::delete(windows_scope(service), account)
            .map_err(|error| format!("cannot remove from this computer's secret store: {error}"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (service, account);
        Err("this computer's secret store is not supported yet".into())
    }
}

/// The Credential Manager scope of a Papyrus Store or Vault item (REQ-PAP-253).
#[cfg(target_os = "windows")]
fn windows_scope(service: &str) -> &'static str {
    if service == VAULT_SERVICE {
        "vault"
    } else {
        "store"
    }
}

fn valid_account(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_'))
        && bytes.all(|byte| matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_044_provider_secret_allowlist_resolution_and_metadata() {
        // CONFORMANCE: REQ-PAP-064 / UT-PAP-044
        // COUNTEREXAMPLE: guarded development lookup falls through to the
        // login Keychain when an exported provider value is blank or absent.
        assert_eq!(PROVIDER_KEYS.len(), 7);
        for (provider, variable) in PROVIDER_KEYS {
            assert_eq!(account(provider), Some(variable));
            assert!(variable.starts_with("PAPYRUS_"));
            assert!(variable.ends_with("_API_KEY"));
        }
        assert_eq!(account(""), None);
        assert_eq!(account("unknown"), None);
        assert_eq!(
            account("XAI"),
            None,
            "the allow-list is exact and case-sensitive"
        );

        assert_eq!(
            resolve_secret(Some(" keychain ".into())),
            Some("keychain".into())
        );
        assert_eq!(resolve_secret(Some("  ".into())), None);
        assert_eq!(normalized(Some("  secret  ".into())), Some("secret".into()));
        assert_eq!(normalized(Some("\n\t".into())), None);

        let store = if cfg!(target_os = "windows") {
            "windows-credential-manager"
        } else {
            "keychain"
        };
        assert_eq!(metadata_source(true), (store, true, true));
        assert_eq!(metadata_source(false), ("missing", false, false));

        #[cfg(debug_assertions)]
        {
            let mut reads = 0;
            assert_eq!(
                development_environment_secret_with("PAPYRUS_XAI_API_KEY", true, |_| {
                    reads += 1;
                    Some("  zsh-secret  ".into())
                },),
                Some(Some("zsh-secret".into()))
            );
            assert_eq!(reads, 1);
            assert_eq!(
                development_environment_secret_with("PAPYRUS_XAI_API_KEY", true, |_| None,),
                Some(None),
                "guarded absence is terminal and cannot request Keychain"
            );
            assert_eq!(
                development_environment_secret_with("PAPYRUS_XAI_API_KEY", true, |_| Some(
                    "  ".into()
                ),),
                Some(None),
                "guarded blank values are missing without Keychain fallback"
            );
            assert_eq!(
                development_environment_secret_with("NOT_ALLOWLISTED", true, |_| Some(
                    "secret".into()
                ),),
                None
            );
            assert_eq!(
                development_environment_secret_with("PAPYRUS_XAI_API_KEY", false, |_| Some(
                    "secret".into()
                ),),
                None,
                "unguarded launches retain production Keychain semantics"
            );
            let launcher = include_str!("../scripts/build-macos-dev.sh");
            let controller = include_str!("../scripts/dev-instance.py");
            // CONFORMANCE: REQ-PAP-064 / UT-PAP-044
            // COUNTEREXAMPLE: the controller drops explicit development credentials on launch.
            assert!(controller.contains("\"PAPYRUS_DEVELOPMENT_ENV_SECRETS\": \"1\""));
            assert!(controller.contains("scripts/with-test-provider-env.sh"));
            assert!(controller.contains("start_new_session=True"));
            // CONFORMANCE: REQ-PAP-064 / UT-PAP-044
            // COUNTEREXAMPLE: the development marker exists only on the host,
            // so a server child activated through LaunchServices reads Keychain.
            assert!(launcher.contains("<key>PapyrusDevelopmentEnvironmentSecrets</key>"));
            assert!(launcher.contains("<true/>"));
            let host = include_str!("../packaging/macos/PapyrusApp.swift");
            assert!(host.contains("PapyrusDevelopmentEnvironmentSecrets"));
            assert!(host.contains("environment[\"PAPYRUS_DEVELOPMENT_ENV_SECRETS\"] = \"1\""));
        }

        assert_eq!(set("unknown", "secret"), Err("unknown provider key".into()));
        assert_eq!(delete("unknown"), Err("unknown provider key".into()));
        assert_eq!(set("xai", "  "), Err("API key must not be empty".into()));
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            assert!(set("xai", "secret")
                .unwrap_err()
                .contains("unavailable on this platform"));
            assert!(delete("xai")
                .unwrap_err()
                .contains("unavailable on this platform"));
        }
    }

    /// CONFORMANCE: REQ-PAP-191 / UT-PAP-219
    /// COUNTEREXAMPLE: OpenAI key material is not allow-listed under its exact
    /// environment account, so the dialog cannot securely save or resolve it.
    #[test]
    fn ut_pap_219_openai_secret_account_is_exact() {
        assert_eq!(account("openai"), Some("PAPYRUS_OPENAI_API_KEY"));
        assert_eq!(account("OpenAI"), None);
    }

    /// CONFORMANCE: REQ-PAP-262 / UT-PAP-382
    /// COUNTEREXAMPLE: Anthropic key material is absent, aliased to another
    /// provider, or accepted under a case-insensitive account name.
    #[test]
    fn ut_pap_382_anthropic_registration_is_exact() {
        // CONFORMANCE: REQ-PAP-262 / UT-PAP-382
        // COUNTEREXAMPLE: Workspace configuration is aliased to the secret key,
        // accepts an arbitrary identifier, or is silently provider-generic.
        assert_eq!(account("anthropic"), Some("PAPYRUS_ANTHROPIC_API_KEY"));
        assert_eq!(account("Anthropic"), None);
        assert_ne!(account("anthropic"), account("openai"));
        assert_eq!(
            ANTHROPIC_WORKSPACE_ACCOUNT,
            "PAPYRUS_ANTHROPIC_WORKSPACE_ID"
        );
        assert!(valid_anthropic_workspace_id(
            "wrkspc_01JwQvzr7rXLA5AGx3HKfFUJ"
        ));
        assert!(!valid_anthropic_workspace_id(
            "workspace_01JwQvzr7rXLA5AGx3HKfFUJ"
        ));
        assert!(!valid_anthropic_workspace_id("wrkspc_short"));
        assert!(!valid_anthropic_workspace_id(
            "wrkspc_01JwQvzr7rXLA5AGx3HKfFUJ-"
        ));
    }
}
