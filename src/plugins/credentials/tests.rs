use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Mutex,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Map, Value};
use zeroize::Zeroizing;

use crate::plugins::{
    mcp::{ExecutableToken, LaunchTemplate},
    package::PluginManifest,
};

#[cfg(not(windows))]
use super::environment::build_launch_environment_for_account;
use super::*;

#[derive(Default)]
struct MemoryVault {
    values: Mutex<BTreeMap<String, Vec<u8>>>,
    fail_reads: Mutex<bool>,
}

impl CredentialVault for MemoryVault {
    fn set(&self, identity: &CredentialIdentity, value: &[u8]) -> Result<(), VaultError> {
        if value.is_empty() {
            return Err(VaultError {
                kind: super::vault::VaultErrorKind::EmptyValue,
                message: "empty".to_string(),
            });
        }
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
        if *self.fail_reads.lock().unwrap() {
            return Err(VaultError {
                kind: super::vault::VaultErrorKind::Storage,
                message: "planted read failure".to_string(),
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

fn manifest(extension: Option<Value>) -> PluginManifest {
    let mut extensions = BTreeMap::new();
    extensions.insert("org.example.opaque".to_string(), Map::new());
    if let Some(Value::Object(value)) = extension {
        extensions.insert(PAPYRUS_EXTENSION_NAMESPACE.to_string(), value);
    }
    PluginManifest {
        schema: "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json".to_string(),
        name: "credential-test".to_string(),
        version: Some("1.0.0".to_string()),
        description: Some("sentinel".to_string()),
        author: None,
        homepage: None,
        repository: None,
        license: None,
        keywords: Some(vec!["credential".to_string()]),
        extensions,
    }
}

fn servers() -> BTreeSet<String> {
    ["github".to_string(), "other".to_string()]
        .into_iter()
        .collect()
}

fn descriptor(server: &str, required: bool) -> CredentialDescriptor {
    CredentialDescriptor {
        server_id: server.to_string(),
        credential_id: "github-api-key".to_string(),
        label: "GitHub API key".to_string(),
        description: Some("Read repository metadata".to_string()),
        required,
        target_env: "GITHUB_API_KEY".to_string(),
        target_header: None,
        bearer: false,
        source: CredentialSource::Declared,
    }
}

fn template() -> LaunchTemplate {
    LaunchTemplate {
        command: "github-server".to_string(),
        executable: ExecutableToken::SearchPath("github-server".to_string()),
        args: vec!["--stdio".to_string()],
        env: BTreeMap::from([("VISIBLE".to_string(), "package-value".to_string())]),
        cwd: PathBuf::from("/snapshots/plugin"),
        plugin_root: PathBuf::from("/snapshots/plugin"),
        plugin_data: PathBuf::from("/support/plugin-data/installation"),
    }
}

/// CONFORMANCE: REQ-PAP-219 / UT-PAP-244
/// COUNTEREXAMPLE: malformed Papyrus metadata invalidates the portable package,
/// hides exact delivery names, or silently guesses credentials from MCP env.
#[test]
fn ut_pap_244_extension_is_metadata_only_narrow_and_field_complete() {
    let input = manifest(Some(json!({
        "credentials": [
            {
                "server": "other",
                "id": "optional-token",
                "label": "Optional token",
                "description": "Optional integration",
                "required": false,
                "target_env": "OPTIONAL_TOKEN"
            },
            {
                "server": "github",
                "id": "github-api-key",
                "label": "GitHub API key",
                "description": "Read repository metadata",
                "required": true,
                "target_env": "GITHUB_API_KEY"
            }
        ]
    })));
    let unchanged = input.clone();
    let parsed = parse_papyrus_extension(&input, &servers());
    assert!(parsed.declared);
    assert!(parsed.is_valid());
    assert_eq!(parsed.diagnostic, None);
    assert_eq!(parsed.credentials.len(), 2);
    let github = &parsed.credentials[0];
    assert_eq!(github.server_id, "github");
    assert_eq!(github.credential_id, "github-api-key");
    assert_eq!(github.label, "GitHub API key");
    assert_eq!(
        github.description.as_deref(),
        Some("Read repository metadata")
    );
    assert!(github.required);
    assert_eq!(github.target_env, "GITHUB_API_KEY");
    assert_eq!(github.source, CredentialSource::Declared);
    assert_eq!(
        input, unchanged,
        "extension parsing must not rewrite core data"
    );

    let manual = manual_binding(
        &servers(),
        "github",
        "manual-token",
        "Manual token",
        "MANUAL_TOKEN",
    )
    .unwrap();
    assert_eq!(manual.server_id, "github");
    assert_eq!(manual.credential_id, "manual-token");
    assert_eq!(manual.label, "Manual token");
    assert_eq!(manual.description, None);
    assert!(!manual.required);
    assert_eq!(manual.target_env, "MANUAL_TOKEN");
    assert_eq!(manual.source, CredentialSource::Manual);

    for invalid in [
        json!({"unknown": true}),
        json!({"credentials": "wrong"}),
        json!({"credentials": [{
            "server": "missing", "id": "key", "label": "Key",
            "required": true, "target_env": "KEY"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "Bad", "label": "Key",
            "required": true, "target_env": "KEY"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "key", "label": "",
            "required": true, "target_env": "KEY"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "key", "label": "Key",
            "description": "x".repeat(513), "required": true, "target_env": "KEY"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "key", "label": "Key",
            "required": "yes", "target_env": "KEY"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "key", "label": "Key",
            "required": true, "target_env": "BAD-NAME"
        }]}),
        json!({"credentials": [{
            "server": "github", "id": "key", "label": "Key",
            "required": true, "target_env": "PLUGIN_DATA"
        }]}),
        json!({"credentials": [
            {"server": "github", "id": "one", "label": "One", "required": true, "target_env": "KEY"},
            {"server": "github", "id": "two", "label": "Two", "required": false, "target_env": "KEY"}
        ]}),
    ] {
        let core = manifest(Some(invalid));
        let clone = core.clone();
        let result = parse_papyrus_extension(&core, &servers());
        assert!(result.declared);
        assert!(!result.is_valid());
        assert!(result.credentials.is_empty());
        assert!(result.diagnostic.is_some());
        assert_eq!(core, clone);
    }
    let absent = parse_papyrus_extension(&manifest(None), &servers());
    assert!(!absent.declared);
    assert!(absent.credentials.is_empty());
    assert!(absent.is_valid());
}

/// CONFORMANCE: REQ-PAP-219 / UT-PAP-244
/// COUNTEREXAMPLE: the visible environment name is used as Keychain identity,
/// so equal conventional names alias across installations or arbitrary ids.
#[test]
fn ut_pap_244_vault_identity_is_scoped_encoded_and_replaceable() {
    let first = CredentialIdentity::new(
        "0123456789abcdef0123456789abcdef",
        "server:one/%/☃",
        "github-api-key",
    )
    .unwrap();
    let second = CredentialIdentity::new(
        "fedcba9876543210fedcba9876543210",
        "server:one/%/☃",
        "github-api-key",
    )
    .unwrap();
    assert_ne!(account_for(&first), account_for(&second));
    assert!(account_for(&first).starts_with(
        "plugin:0123456789abcdef0123456789abcdef:mcp:server%3Aone%2F%25%2F%E2%98%83:credential:"
    ));
    assert!(!account_for(&first).contains("GITHUB_API_KEY"));
    assert_eq!(KEYCHAIN_SERVICE, "org.papyrus.agent-plugins");
    assert_eq!(first.installation_id(), "0123456789abcdef0123456789abcdef");
    assert_eq!(first.server_id(), "server:one/%/☃");
    assert_eq!(first.credential_id(), "github-api-key");

    let vault = MemoryVault::default();
    assert!(!vault.configured(&first).unwrap());
    vault.set(&first, b"first-value").unwrap();
    assert!(vault.configured(&first).unwrap());
    assert_eq!(
        vault.read_for_launch(&first).unwrap().unwrap().as_slice(),
        b"first-value"
    );
    vault.set(&first, b"replacement-value").unwrap();
    assert_eq!(
        vault.read_for_launch(&first).unwrap().unwrap().as_slice(),
        b"replacement-value"
    );
    assert!(!vault.configured(&second).unwrap());
    vault.delete(&first).unwrap();
    vault.delete(&first).unwrap();
    assert!(!vault.configured(&first).unwrap());
}

/// CONFORMANCE: REQ-PAP-219 / UT-PAP-244
/// COUNTEREXAMPLE: a secure item is reported Configured even though the value
/// stored by the just-completed mutation is absent or differs at launch read.
#[test]
fn ut_pap_244_set_requires_exact_launch_readback() {
    let expected = b"opaque-server-credential";
    assert!(verify_readback(expected, Some(Zeroizing::new(expected.to_vec())),).is_ok());

    for actual in [
        None,
        Some(Zeroizing::new(b"opaque-server-credentiaL".to_vec())),
        Some(Zeroizing::new(Vec::new())),
    ] {
        let error = verify_readback(expected, actual).unwrap_err();
        assert_eq!(error.kind, VaultErrorKind::Storage);
        assert_eq!(
            error.message,
            "stored plugin credential could not be verified for server launch"
        );
    }
}

/// CONFORMANCE: REQ-PAP-219 / UT-PAP-252
/// COUNTEREXAMPLE: Keychain metadata is present, so the UI reports Configured
/// even though the exact launch-data result is absent, empty, or unreadable.
#[test]
fn ut_pap_252_configured_requires_nonempty_launch_data() {
    assert!(configured_from_read(Ok(Some(Zeroizing::new(
        b"opaque-server-credential".to_vec(),
    ))))
    .unwrap());
    assert!(!configured_from_read(Ok(None)).unwrap());
    assert!(!configured_from_read(Ok(Some(Zeroizing::new(Vec::new())))).unwrap());

    let planted = VaultError {
        kind: VaultErrorKind::Storage,
        message: "authorization declined".to_string(),
    };
    assert_eq!(configured_from_read(Err(planted.clone())), Err(planted));
}

/// CONFORMANCE: REQ-PAP-220 / UT-PAP-244
/// COUNTEREXAMPLE: the server inherits a provider/session canary, receives a
/// sibling credential, loses exact visible-env precedence, or starts without a required key.
#[test]
fn ut_pap_244_launch_environment_is_empty_parent_and_server_scoped() {
    let vault = MemoryVault::default();
    let installation = "0123456789abcdef0123456789abcdef";
    let github = CredentialIdentity::new(installation, "github", "github-api-key").unwrap();
    let sibling = CredentialIdentity::new(installation, "other", "github-api-key").unwrap();
    vault.set(&github, b"github-secret-value").unwrap();
    vault.set(&sibling, b"sibling-secret-value").unwrap();
    let account_home = if cfg!(windows) {
        PathBuf::from(r"C:\Users\account-home")
    } else {
        PathBuf::from("/account-home")
    };
    let environment = build_launch_environment_for_account(
        &template(),
        installation,
        "github",
        &[descriptor("github", true), descriptor("other", true)],
        &vault,
        Some(account_home.as_path()),
    )
    .unwrap();
    #[cfg(not(windows))]
    assert_eq!(
        environment.get("PATH"),
        Some(
            "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin:/account-home/.local/bin"
        )
    );
    #[cfg(windows)]
    {
        let expected_local = account_home.join(".local").join("bin");
        assert!(
            environment
                .executable_search_directories()
                .contains(&expected_local),
            "{:?}",
            environment.executable_search_directories()
        );
        let server_root = PathBuf::from("/support/plugin-data/installation")
            .join("servers")
            .join("github");
        assert_eq!(
            environment.get("USERPROFILE"),
            server_root.join("home").to_str()
        );
        assert_eq!(environment.get("TEMP"), server_root.join("tmp").to_str());
        assert_eq!(environment.get("TMP"), server_root.join("tmp").to_str());
        assert_eq!(
            environment.get("APPDATA"),
            server_root.join("config").to_str()
        );
        assert_eq!(
            environment.get("LOCALAPPDATA"),
            server_root.join("data").to_str()
        );
        assert!(environment.get("SYSTEMROOT").is_some_and(|v| !v.is_empty()));
        assert!(environment
            .get("SystemDrive")
            .is_some_and(|v| v.ends_with(':')));
        assert_eq!(environment.get("PATHEXT"), Some(".EXE"));
    }
    assert_eq!(environment.get("LANG"), Some("en_US.UTF-8"));
    assert_eq!(environment.get("LC_ALL"), Some("en_US.UTF-8"));
    let expected_home = PathBuf::from("/support/plugin-data/installation")
        .join("servers")
        .join("github")
        .join("home");
    assert_eq!(environment.get("HOME"), expected_home.to_str());
    assert_eq!(environment.get("VISIBLE"), Some("package-value"));
    assert_eq!(
        environment.get("GITHUB_API_KEY"),
        Some("github-secret-value")
    );
    assert_eq!(environment.get("PLUGIN_ROOT"), Some("/snapshots/plugin"));
    assert_eq!(
        environment.get("PLUGIN_DATA"),
        Some("/support/plugin-data/installation")
    );
    assert_eq!(environment.private_directories().len(), 6);
    assert!(environment
        .private_directories()
        .iter()
        .all(|path| path.starts_with("/support/plugin-data/installation/servers/github")));
    for forbidden in [
        "PAPYRUS_OPENAI_API_KEY",
        "PAPYRUS_SESSION_TOKEN",
        "APPLE_SIGNING_KEY",
        "PAPYRUS_DEBUG",
        "CANARY",
        "sibling-secret-value",
    ] {
        assert!(!environment.names().any(|name| name == forbidden));
        assert!(!format!("{environment:?}").contains(forbidden));
    }
    assert!(!format!("{environment:?}").contains("github-secret-value"));
    assert!(!environment
        .sensitive_values()
        .any(|value| value == "sibling-secret-value"));

    let mut collision = template();
    collision
        .env
        .insert("GITHUB_API_KEY".to_string(), "visible".to_string());
    assert_eq!(
        build_launch_environment(
            &collision,
            installation,
            "github",
            &[descriptor("github", true)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.collision"
    );
    vault.delete(&github).unwrap();
    assert_eq!(
        build_launch_environment(
            &template(),
            installation,
            "github",
            &[descriptor("github", true)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.missing"
    );
    assert!(build_launch_environment(
        &template(),
        installation,
        "github",
        &[descriptor("github", false)],
        &vault,
    )
    .is_ok());

    let account = account_for(&github);
    vault
        .values
        .lock()
        .unwrap()
        .insert(account.clone(), Vec::new());
    assert_eq!(
        build_launch_environment(
            &template(),
            installation,
            "github",
            &[descriptor("github", false)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.empty"
    );
    vault
        .values
        .lock()
        .unwrap()
        .insert(account.clone(), vec![0xff, 0xfe]);
    assert_eq!(
        build_launch_environment(
            &template(),
            installation,
            "github",
            &[descriptor("github", false)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.encoding"
    );
    vault
        .values
        .lock()
        .unwrap()
        .insert(account, b"secret\0tail".to_vec());
    assert_eq!(
        build_launch_environment(
            &template(),
            installation,
            "github",
            &[descriptor("github", false)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.nul"
    );
    *vault.fail_reads.lock().unwrap() = true;
    assert_eq!(
        build_launch_environment(
            &template(),
            installation,
            "github",
            &[descriptor("github", false)],
            &vault,
        )
        .unwrap_err()
        .code,
        "environment.credential.unreadable"
    );
    *vault.fail_reads.lock().unwrap() = false;

    let mut reserved = descriptor("github", false);
    reserved.target_env = "PLUGIN_ROOT".to_string();
    assert_eq!(
        build_launch_environment(&template(), installation, "github", &[reserved], &vault)
            .unwrap_err()
            .code,
        "environment.credential.reserved"
    );
}

/// CONFORMANCE: REQ-PAP-220 / UT-PAP-245
/// COUNTEREXAMPLE: a standard bare command installed in the signed-in
/// account's `.local/bin` is absent from Papyrus's resolver-owned search set,
/// or package `env.PATH` replaces that resolver set.
#[test]
fn ut_pap_245_account_local_tools_are_in_the_isolated_search_set() {
    let account = tempfile::TempDir::new().unwrap();
    let launch = template();
    let environment = build_launch_environment_for_account(
        &launch,
        "0123456789abcdef0123456789abcdef",
        "github",
        &[],
        &MemoryVault::default(),
        Some(account.path()),
    )
    .unwrap();
    let account_bin = account.path().join(".local").join("bin");
    assert!(environment
        .executable_search_directories()
        .contains(&account_bin));

    let mut reserved_launch = launch.clone();
    reserved_launch.env.insert(
        "PATH".to_string(),
        "/plugin-controlled-path-must-not-resolve".to_string(),
    );
    let err = build_launch_environment_for_account(
        &reserved_launch,
        "0123456789abcdef0123456789abcdef",
        "github",
        &[],
        &MemoryVault::default(),
        Some(account.path()),
    )
    .unwrap_err();
    assert_eq!(err.code, "environment.visible.reserved");
    assert_eq!(err.target.as_deref(), Some("PATH"));
}

/// CONFORMANCE: REQ-PAP-220 / UT-PAP-244
/// COUNTEREXAMPLE: an encoded, embedded, repeated, multiline, or oversized
/// secret representation survives into a stored or user-facing diagnostic.
#[test]
fn ut_pap_244_diagnostic_redaction_is_representation_aware_and_bounded() {
    let secret = "line one\nnext";
    let redactor = DiagnosticRedactor::new([secret, "/private/plugin/root"]);
    let encoded = STANDARD.encode(secret);
    let encoded_url = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret);
    let detail = format!(
        "raw={secret}; again={secret}; b64={encoded}; b64url={encoded_url}; url=line%20one%0Anext; json={}",
        serde_json::to_string(secret).unwrap()
    );
    let output = redactor.redact("spawn failed", &detail);
    assert!(output.starts_with("spawn failed:"));
    for leaked in [
        secret,
        encoded.as_str(),
        encoded_url.as_str(),
        "line%20one%0Anext",
        "line one\\nnext",
    ] {
        assert!(!output.contains(leaked), "leaked representation: {leaked}");
    }
    assert!(output.matches("[redacted]").count() >= 4);
    let long = redactor.redact("protocol failed", &"x".repeat(20_000));
    assert!(long.len() <= 16 * 1024);
    assert!(long.ends_with("… [truncated]"));

    let short = DiagnosticRedactor::new(["abc"]);
    assert!(short.category_only());
    assert_eq!(
        short.redact("handshake failed", "abc and context"),
        "handshake failed"
    );
    assert!(!format!("{redactor:?}").contains(secret));
}

// CONFORMANCE: REQ-PAP-339 / UT-PAP-612
// COUNTEREXAMPLE: a successful model projection leaks a raw, encoded or escaped
// secret, truncates unrelated document text, or trusts a short opaque value.
#[test]
fn ut_pap_612_successful_content_redaction_preserves_nonsecret_content() {
    let secret = "opaque-token-12345";
    let redactor = DiagnosticRedactor::new([secret]);
    let content = format!(
        "{{\"text\":\"{secret}\",\"other\":\"{}\"}}",
        "a".repeat(20000)
    );
    let projected = redactor.redact_content(&content).unwrap();
    let value: serde_json::Value = serde_json::from_str(&projected).unwrap();
    assert_eq!(value["text"], "[redacted]");
    assert_eq!(value["other"].as_str().unwrap().len(), 20000);
    assert!(!projected.contains(secret));
    assert_eq!(
        DiagnosticRedactor::new(["abc"]).redact_content("response"),
        None
    );
}

// CONFORMANCE: REQ-PAP-339 / UT-PAP-612
// COUNTEREXAMPLE: dual env/header delivery, reserved headers, unrelated bearer
// targets, unknown OAuth configuration, or duplicate header delivery is accepted.
#[test]
fn ut_pap_612_header_credentials_and_oauth_configuration_are_narrow() {
    let good = json!({"credentials":[{"server":"github","id":"api-key","label":"Key","required":true,"target_header":"Authorization","bearer":true}],"oauth":{"github":{"client_id":"native-client"}}});
    let parsed = parse_papyrus_extension(&manifest(Some(good.clone())), &servers());
    assert!(parsed.is_valid());
    let d = &parsed.credentials[0];
    assert_eq!(d.server_id, "github");
    assert_eq!(d.credential_id, "api-key");
    assert_eq!(d.label, "Key");
    assert_eq!(d.description, None);
    assert_eq!(d.target_header.as_deref(), Some("Authorization"));
    assert_eq!(d.target_env, "");
    assert!(d.bearer);
    assert!(d.required);
    assert_eq!(d.source, CredentialSource::Declared);
    for (field, value) in [
        ("target_env", json!("TOKEN")),
        ("target_header", json!("Host")),
        ("target_header", json!("X-Api-Key")),
        ("unknown", json!(true)),
    ] {
        let mut bad = good.clone();
        bad["credentials"][0][field] = value;
        assert!(
            !parse_papyrus_extension(&manifest(Some(bad)), &servers()).is_valid(),
            "{field}"
        );
    }
    for bad in [
        json!({"oauth":{"missing":{}}}),
        json!({"oauth":{"github":{"client_id":"x","secret":"never"}}}),
        json!({"oauth":{"github":{"client_id":"x","client_metadata_url":"https://client.test/client.json"}}}),
        json!({"oauth":{"github":{"client_metadata_url":"http://client.test/client.json"}}}),
    ] {
        assert!(!parse_papyrus_extension(&manifest(Some(bad)), &servers()).is_valid());
    }
}

#[cfg(not(windows))]
#[test]
fn ut_pap_244_issue_1855_reserved_env_3offset_redaction_and_static_short_values() {
    // CONFORMANCE: REQ-PAP-221 / UT-PAP-244
    // COUNTEREXAMPLE: mcp.json sets DYLD_INSERT_LIBRARIES or NODE_OPTIONS, a credential targets HOME or PATH, a static "DEBUG":"1" env forces category_only redaction, or an offset-1 Base64 or lowercase %0a secret escapes DiagnosticRedactor.
    use crate::plugins::mcp::{parse_mcp_config, McpConfiguration, McpEntryOutcome};

    let (root, data) = (
        PathBuf::from("/tmp/plugin-root"),
        PathBuf::from("/tmp/plugin-data"),
    );
    for forbidden_env in [
        "DYLD_INSERT_LIBRARIES",
        "LD_PRELOAD",
        "NODE_OPTIONS",
        "PYTHONSTARTUP",
        "PYTHONPATH",
        "BASH_ENV",
        "ENV",
        "PAPYRUS_SESSION_TOKEN",
    ] {
        let cfg = json!({
            "$schema": "https://agent-plugins.org/schemas/1.0.0/mcp.schema.json",
            "mcpServers": {
                "bad": {
                    "type": "stdio",
                    "command": "node",
                    "env": { forbidden_env: "1" }
                }
            }
        });
        let McpConfiguration::Valid { entries, .. } =
            parse_mcp_config(&serde_json::to_vec(&cfg).unwrap(), &root, &data)
        else {
            panic!("expected top-level valid");
        };
        assert!(
            matches!(entries[0].outcome, McpEntryOutcome::Invalid(_)),
            "{forbidden_env} must be rejected in mcp.json env"
        );
    }

    let mut base_launch = template();
    for forbidden_target in [
        "HOME",
        "PATH",
        "PATHEXT",
        "USERPROFILE",
        "TMPDIR",
        "TEMP",
        "TMP",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "ZDOTDIR",
        "DYLD_INSERT_LIBRARIES",
        "NODE_OPTIONS",
        "JAVA_TOOL_OPTIONS",
        "JDK_JAVA_OPTIONS",
        "PYTHONSTARTUP",
        "PYTHONUSERBASE",
        "BASH_ENV",
        "LANG",
        "LC_ALL",
        "IFS",
        "PAPYRUS_OPENAI_API_KEY",
    ] {
        assert!(
            super::extension::reserved_target(forbidden_target),
            "{forbidden_target} must be a reserved credential target"
        );
        base_launch
            .env
            .insert(forbidden_target.to_string(), "/tmp/override".to_string());
        let err = build_launch_environment_for_account(
            &base_launch,
            "0123456789abcdef0123456789abcdef",
            "github",
            &[],
            &MemoryVault::default(),
            None,
        )
        .unwrap_err();
        assert_eq!(
            err.code, "environment.visible.reserved",
            "{forbidden_target} must fail build_launch_environment_for_account with environment.visible.reserved, got: {err}"
        );
        assert_eq!(err.target.as_deref(), Some(forbidden_target));
        base_launch.env.remove(forbidden_target);
    }

    // A short non-secret static env like "DEBUG": "1" must not poison sensitive_values() into category_only!
    let vault = MemoryVault::default();
    let installation = "0123456789abcdef0123456789abcdef";
    let github = CredentialIdentity::new(installation, "github", "github-api-key").unwrap();
    vault.set(&github, b"github-secret-value").unwrap();
    let mut launch = template();
    launch.env.insert("DEBUG".to_string(), "1".to_string());
    let env = build_launch_environment_for_account(
        &launch,
        installation,
        "github",
        &[descriptor("github", true)],
        &vault,
        Some(PathBuf::from("/account-home").as_path()),
    )
    .unwrap();
    let env_redactor = DiagnosticRedactor::new(env.sensitive_values());
    assert!(
        !env_redactor.category_only(),
        "short static mcp.json env values must not trigger category_only suppression"
    );
    assert_eq!(
        env_redactor.redact_content("ok: github-secret-value and debug=1"),
        Some("ok: [redacted] and debug=1".to_string())
    );

    // Base64 at byte offsets 1 and 2 (e.g. `Authorization: Bearer <secret>` encoded as Basic/Base64) and lowercase percent-encoding.
    let secret = "super-secret-value\n2";
    let redactor = DiagnosticRedactor::new([secret]);
    let b64_offset1 = STANDARD.encode(format!("A{secret}"));
    let b64_offset2 = STANDARD.encode(format!("AB{secret}"));
    let lower_pct = "super-secret-value%0a2";
    for payload in [b64_offset1.as_str(), b64_offset2.as_str(), lower_pct] {
        let out = redactor.redact("call failed", payload);
        assert!(
            out.contains("[redacted]"),
            "payload {payload} was not redacted: {out}"
        );
    }

    // Stdio RmcpSession result redaction (`redact_tool_result`).
    let raw_tool_result: rmcp::model::CallToolResult = serde_json::from_value(json!({
        "content": [{"type": "text", "text": format!("output leaking {secret} and {lower_pct}")}],
        "isError": false
    }))
    .unwrap();
    let redacted_result =
        crate::plugins::mcp::redact_tool_result(raw_tool_result, &redactor).unwrap();
    let serialized = serde_json::to_string(&redacted_result).unwrap();
    assert!(
        !serialized.contains(secret) && !serialized.contains(lower_pct),
        "stdio tool result must redact secrets: {serialized}"
    );
    assert!(serialized.contains("[redacted]"));

    // RemoteSession refuses private/metadata IP targets before dispatch.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for blocked_url in ["https://10.0.0.1/mcp", "https://169.254.169.254/mcp"] {
            let err = match crate::plugins::mcp::remote::connect(
                crate::plugins::mcp::remote::RemoteLaunch {
                    metadata: crate::plugins::mcp::RemoteMetadata {
                        transport: crate::plugins::mcp::RemoteTransport::StreamableHttp,
                        url: blocked_url.to_string(),
                        headers: std::collections::BTreeMap::from([(
                            "X-Static".to_string(),
                            "1".to_string(),
                        )]),
                        unsupported_reason: String::new(),
                    },
                    secrets: std::collections::BTreeMap::new(),
                    oauth: None,
                },
                std::sync::Arc::new(|_| {}),
            )
            .await
            {
                Ok(_) => panic!("{blocked_url} must be blocked"),
                Err(err) => err,
            };
            assert!(
                err.message.contains("private or local network destination"),
                "unexpected SSRF refusal for {blocked_url}: {}",
                err.message
            );
        }
    });
}
