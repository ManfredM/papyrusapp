use std::{collections::BTreeSet, path::PathBuf};

use super::{
    credentials::parse_papyrus_extension,
    mcp::{parse_mcp_config, McpConfiguration, McpEntryOutcome},
    package::validate_manifest,
    skills::{SkillCatalog, SkillResourceKind},
};

fn example(relative: &str) -> PathBuf {
    std::env::current_dir().unwrap().join(relative)
}

fn validate_package(relative: &str) -> (super::package::PluginManifest, McpConfiguration) {
    let root = example(relative);
    let manifest = validate_manifest(&root);
    assert!(
        manifest.is_valid(),
        "{relative}: {:?}",
        manifest.diagnostics
    );
    let manifest = manifest.manifest.unwrap();
    let mcp_bytes = crate::library_fs::read(root.join("mcp.json")).unwrap();
    let mcp = parse_mcp_config(&mcp_bytes, &root, &root.join(".test-plugin-data"));
    assert!(
        matches!(mcp, McpConfiguration::Valid { .. }),
        "{relative}: {mcp:?}"
    );
    (manifest, mcp)
}

fn supported_entry(configuration: &McpConfiguration) -> (&str, &super::mcp::LaunchTemplate) {
    let McpConfiguration::Valid { entries, .. } = configuration else {
        unreachable!("validated example configuration")
    };
    assert_eq!(entries.len(), 1);
    let McpEntryOutcome::SupportedStdio(template) = &entries[0].outcome else {
        panic!("example stdio entry was not supported")
    };
    (&entries[0].server_id, template)
}

/// CONFORMANCE: REQ-PAP-226 / UT-PAP-248
/// COUNTEREXAMPLE: an example needs rewritten core files, exposes a secret,
/// changes the owned server tool boundary, or uses a host/legacy launch path.
#[test]
fn ut_pap_248_examples_use_the_canonical_validator_and_exact_launch_metadata() {
    let (github_manifest, github_mcp) = validate_package("examples/agent-plugins/github-tools");
    let (github_server, github) = supported_entry(&github_mcp);
    assert_eq!(github_server, "github");
    assert_eq!(github.command, "github-mcp-server");
    assert_eq!(
        github.args,
        [
            "stdio",
            "--read-only",
            "--toolsets=repos,issues,pull_requests,actions"
        ]
    );
    assert_eq!(github.cwd, example("examples/agent-plugins/github-tools"));
    assert!(github.env.is_empty());
    let github_credentials = parse_papyrus_extension(
        &github_manifest,
        &BTreeSet::from([github_server.to_string()]),
    );
    assert!(github_credentials.is_valid());
    assert_eq!(github_credentials.credentials.len(), 1);
    assert_eq!(
        github_credentials.credentials[0].target_env,
        "GITHUB_PERSONAL_ACCESS_TOKEN"
    );
    assert!(github_credentials.credentials[0].required);

    // CONFORMANCE: REQ-PAP-226 / UT-PAP-248
    // COUNTEREXAMPLE: a retired Patients entry point or registration remains installable.
    for retired in [
        "plugin.json",
        "mcp.json",
        "server.mjs",
        "server.py",
        "patients.seed.json",
    ] {
        assert!(
            !example("examples/mcp-patients").join(retired).exists(),
            "retired {retired}"
        );
    }

    let (springer_manifest, springer_mcp) = validate_package("examples/mcp-springer-nature");
    let springer_root = example("examples/mcp-springer-nature");
    let (springer_server, springer) = supported_entry(&springer_mcp);
    assert_eq!(springer_manifest.version.as_deref(), Some("1.0.1"));
    assert_eq!(springer_server, "springer-nature");
    assert_eq!(springer.command, "uv");
    // Compared as paths: the root's own separators differ on Windows (issue #1169).
    assert_eq!(
        springer.args[..5],
        ["run", "--with", "mcp", "--with", "truststore"].map(String::from)
    );
    assert_eq!(springer.args.len(), 6);
    assert_eq!(
        std::path::Path::new(&springer.args[5]),
        springer_root.join("server.py")
    );
    assert_eq!(springer.cwd, springer_root);
    assert!(springer.env.is_empty());
    let springer_credentials = parse_papyrus_extension(
        &springer_manifest,
        &BTreeSet::from([springer_server.to_string()]),
    );
    assert!(springer_credentials.is_valid());
    assert_eq!(
        springer_credentials
            .credentials
            .iter()
            .map(|credential| (
                &credential.credential_id[..],
                &credential.target_env[..],
                credential.required
            ))
            .collect::<Vec<_>>(),
        [
            ("meta-api-key", "SPRINGER_NATURE_META_API_KEY", true),
            (
                "open-access-api-key",
                "SPRINGER_NATURE_OPEN_ACCESS_API_KEY",
                true
            )
        ]
    );
}

/// CONFORMANCE: REQ-PAP-226 / UT-PAP-253
/// COUNTEREXAMPLE: Papyrus presents a fictional repository fixture as GitHub,
/// launches a write-capable wrapper, or teaches tool names the official server
/// does not advertise.
#[test]
fn ut_pap_253_github_package_is_official_read_only_and_fixture_free() {
    let root = example("examples/agent-plugins/github-tools");
    let (manifest, mcp) = validate_package("examples/agent-plugins/github-tools");
    let (_, launch) = supported_entry(&mcp);
    assert_eq!(manifest.version.as_deref(), Some("2.0.0"));
    assert_eq!(launch.command, "github-mcp-server");
    assert_eq!(
        launch.args,
        [
            "stdio",
            "--read-only",
            "--toolsets=repos,issues,pull_requests,actions"
        ]
    );
    assert!(!root.join("server.mjs").exists());
    assert!(!root.join("fixtures").exists());

    let readme = crate::library_fs::read_to_string(root.join("README.md")).unwrap();
    let skill =
        crate::library_fs::read_to_string(root.join("skills/github-review/SKILL.md")).unwrap();
    assert!(readme.contains("github.com/github/github-mcp-server"));
    assert!(readme.contains("v1.8.0"));
    assert!(readme.contains("fine-grained personal access token"));
    for tool in [
        "get_file_contents",
        "issue_read",
        "pull_request_read",
        "actions_get",
    ] {
        assert!(
            skill.contains(tool),
            "missing official tool guidance: {tool}"
        );
    }
    for obsolete in [
        "repository_overview",
        "list_recent_commits",
        "GITHUB_API_KEY",
        "fixture-secret",
    ] {
        assert!(!readme.contains(obsolete));
        assert!(!skill.contains(obsolete));
    }
}

/// CONFORMANCE: REQ-PAP-226 / UT-PAP-248
/// COUNTEREXAMPLE: GitHub Skill discovery reads its body eagerly, loses one
/// passive reference, publishes disabled content, or cannot activate exactly.
#[test]
fn ut_pap_248_github_skill_is_progressive_contained_and_field_complete() {
    let root = example("examples/agent-plugins/github-tools");
    let catalog = SkillCatalog::discover(
        &root,
        "github-installation",
        "github-content",
        "github-tools",
        Some("2.0.0".to_string()),
        true,
        &BTreeSet::from(["github-review".to_string()]),
    )
    .unwrap();
    assert!(catalog.diagnostics().is_empty());
    assert_eq!(catalog.descriptors().len(), 1);
    let skill = &catalog.descriptors()[0];
    assert_eq!(skill.directory_id, "github-review");
    assert_eq!(skill.name.as_deref(), Some("github-review"));
    assert_eq!(skill.plugin_name, "github-tools");
    assert_eq!(skill.plugin_version.as_deref(), Some("2.0.0"));
    assert!(skill.valid && skill.preferred_enabled && skill.effective_enabled);
    assert_eq!(
        skill
            .resources
            .iter()
            .map(|resource| (&resource.relative_path[..], resource.kind))
            .collect::<Vec<_>>(),
        [
            ("references/issue-triage.md", SkillResourceKind::Reference),
            (
                "references/review-checklist.md",
                SkillResourceKind::Reference
            )
        ]
    );
    assert!(!skill.preview.contains("Use the official repository tools"));
    let activated = catalog.activate(&skill.route, "github-content").unwrap();
    assert!(activated
        .instructions
        .contains("Use the official repository tools"));
    assert!(catalog
        .read_resource(&skill.route, "references/review-checklist.md")
        .unwrap()
        .starts_with(b"# Review checklist"));
}

/// CONFORMANCE: REQ-PAP-226 / UT-PAP-248
/// COUNTEREXAMPLE: sh-clinical prototype plugin fails canonical manifest, MCP,
/// optional-credential, or /ask-springer Skill discovery validation.
#[test]
fn ut_pap_248_sh_clinical_prototype_validates_and_discovers_skill() {
    let root = example("examples/agent-plugins/sh-clinical");
    let (manifest, mcp) = validate_package("examples/agent-plugins/sh-clinical");
    assert_eq!(manifest.name, "sh-clinical");
    assert_eq!(manifest.version.as_deref(), Some("0.1.0"));
    let (server_id, launch) = supported_entry(&mcp);
    assert_eq!(server_id, "sh-clinical");
    assert_eq!(launch.command, "uv");
    assert_eq!(
        launch.args[..5],
        ["run", "--with", "mcp", "--with", "truststore"].map(String::from)
    );
    assert_eq!(
        std::path::Path::new(&launch.args[5]),
        root.join("server.py")
    );
    assert_eq!(launch.cwd, root);

    let credentials = parse_papyrus_extension(&manifest, &BTreeSet::from([server_id.to_string()]));
    assert!(credentials.is_valid());
    assert_eq!(
        credentials
            .credentials
            .iter()
            .map(|c| (&c.credential_id[..], &c.target_env[..], c.required))
            .collect::<Vec<_>>(),
        [
            ("sh-api-base-url", "SH_API_BASE_URL", false),
            ("sh-api-key", "SH_API_KEY", false),
            ("sh-user-ref", "SH_USER_REF", false),
        ]
    );

    let catalog = SkillCatalog::discover(
        &root,
        "sh-installation",
        "sh-content",
        "sh-clinical",
        Some("0.1.0".to_string()),
        true,
        &BTreeSet::from(["ask-springer".to_string()]),
    )
    .unwrap();
    assert!(catalog.diagnostics().is_empty());
    assert_eq!(catalog.descriptors().len(), 1);
    let skill = &catalog.descriptors()[0];
    assert_eq!(skill.name.as_deref(), Some("ask-springer"));
    assert!(skill.valid && skill.preferred_enabled && skill.effective_enabled);
    let activated = catalog.activate(&skill.route, "sh-content").unwrap();
    assert!(activated.instructions.contains("ask_clinical_question"));
}
