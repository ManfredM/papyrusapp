use std::{collections::BTreeSet, path::Path};

use super::*;
use crate::plugins::package::limits::MAX_SKILL_RESOURCE_BYTES;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        crate::library_fs::create_dir_all(parent).unwrap();
    }
    crate::library_fs::write(path, bytes).unwrap();
}

fn skill(name: &str, extra: &str, body: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: Use {name} for exact conformance tests.\n{extra}---\n{body}"
    )
}

fn discover(root: &Path, enabled: &[&str], plugin_enabled: bool) -> SkillCatalog {
    SkillCatalog::discover(
        root,
        "installation-a",
        "content-a",
        "plugin-a",
        Some("1.2.3".into()),
        plugin_enabled,
        &enabled.iter().map(|name| (*name).to_string()).collect(),
    )
    .unwrap()
}

// CONFORMANCE: REQ-PAP-042 / UT-PAP-240
// COUNTEREXAMPLE: Discovery reads invalid instruction bytes, loses an optional
// frontmatter/resource field, grants allowed-tools, or hides a valid sibling.
#[test]
fn ut_pap_240_discovery_is_frontmatter_only_and_field_complete() {
    let temp = tempfile::TempDir::new().unwrap();
    let manifest = temp.path().join("skills/review/SKILL.md");
    let mut bytes = b"---\nname: review\ndescription: Review exact fields.\nlicense: Apache-2.0\ncompatibility: Requires offline fixtures\nmetadata:\n  author: example\n  version: \"1\"\nallowed-tools: Bash(git:*) Read\nforeign:\n  nested: true\n---\n"
        .to_vec();
    bytes.push(0xff); // invalid UTF-8 body must not be read during discovery
    write(&manifest, bytes);
    write(
        &temp.path().join("skills/review/scripts/run.sh"),
        b"must remain passive",
    );
    write(
        &temp.path().join("skills/review/references/guide.md"),
        b"guide",
    );
    write(
        &temp.path().join("skills/review/assets/template.txt"),
        b"template",
    );
    write(&temp.path().join("skills/review/other.dat"), b"other");
    write(
        &temp.path().join("skills/good/SKILL.md"),
        skill("good", "", "Follow the good instructions.\n"),
    );
    write(
        &temp.path().join("skills/broken/SKILL.md"),
        b"---\nname: broken\n---\nbody",
    );

    let catalog = discover(temp.path(), &["review", "good", "broken"], true);
    assert_eq!(catalog.descriptors().len(), 3);
    let review = catalog
        .descriptors()
        .iter()
        .find(|descriptor| descriptor.directory_id == "review")
        .unwrap();
    assert_eq!(
        review.route,
        SkillRoute {
            installation_id: "installation-a".into(),
            content_id: "content-a".into(),
            directory_id: "review".into(),
        }
    );
    assert_eq!(review.plugin_name, "plugin-a");
    assert_eq!(review.plugin_version.as_deref(), Some("1.2.3"));
    assert_eq!(review.name.as_deref(), Some("review"));
    assert_eq!(review.description.as_deref(), Some("Review exact fields."));
    assert_eq!(review.license.as_deref(), Some("Apache-2.0"));
    assert_eq!(
        review.compatibility.as_deref(),
        Some("Requires offline fixtures")
    );
    assert_eq!(review.metadata["author"], "example");
    assert_eq!(review.metadata["version"], "1");
    assert_eq!(review.allowed_tools.as_deref(), Some("Bash(git:*) Read"));
    assert_eq!(review.unknown_fields, ["foreign"]);
    assert!(review.valid && review.preferred_enabled && review.effective_enabled);
    assert_eq!(review.preview, "Review exact fields.");
    assert_eq!(
        review.resources,
        [
            SkillResourceDescriptor {
                relative_path: "assets/template.txt".into(),
                kind: SkillResourceKind::Asset,
                bytes: 8,
            },
            SkillResourceDescriptor {
                relative_path: "other.dat".into(),
                kind: SkillResourceKind::Other,
                bytes: 5,
            },
            SkillResourceDescriptor {
                relative_path: "references/guide.md".into(),
                kind: SkillResourceKind::Reference,
                bytes: 5,
            },
            SkillResourceDescriptor {
                relative_path: "scripts/run.sh".into(),
                kind: SkillResourceKind::Script,
                bytes: 19,
            },
        ]
    );
    assert_eq!(review.diagnostics.len(), 1);
    assert_eq!(
        review.diagnostics[0].code,
        "skill.frontmatter.unknown_field"
    );
    assert!(!review.diagnostics[0].fatal);
    assert_eq!(
        catalog.activate(&review.route, "content-a"),
        Err(SkillReadError::InvalidUtf8),
        "activation is the first full-body read"
    );

    let broken = catalog
        .descriptors()
        .iter()
        .find(|descriptor| descriptor.directory_id == "broken")
        .unwrap();
    assert!(!broken.valid);
    assert!(!broken.effective_enabled);
    assert!(broken
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "skill.frontmatter.required"));
    assert_eq!(
        catalog.visible().len(),
        2,
        "invalid sibling alone is hidden"
    );
}

// CONFORMANCE: REQ-PAP-042 / UT-PAP-240
// COUNTEREXAMPLE: A malformed name/type/length is published, nested discovery
// occurs, stable ordering changes, or parent/child disablement is ignored.
#[test]
fn ut_pap_240_validation_order_and_enablement_are_exact() {
    let temp = tempfile::TempDir::new().unwrap();
    write(
        &temp.path().join("skills/z-last/SKILL.md"),
        skill("z-last", "", "z"),
    );
    write(
        &temp.path().join("skills/a-first/SKILL.md"),
        skill("a-first", "", "a"),
    );
    write(
        &temp.path().join("skills/mismatch/SKILL.md"),
        skill("different", "", "bad"),
    );
    write(
        &temp.path().join("skills/upper/SKILL.md"),
        skill("Upper", "", "bad"),
    );
    write(
        &temp.path().join("skills/double/SKILL.md"),
        skill("double--name", "", "bad"),
    );
    write(
        &temp.path().join("skills/empty-description/SKILL.md"),
        b"---\nname: empty-description\ndescription: \"\"\n---\nbody",
    );
    write(
        &temp.path().join("skills/bad-metadata/SKILL.md"),
        b"---\nname: bad-metadata\ndescription: valid\nmetadata:\n  version: 1\n---\nbody",
    );
    write(
        &temp.path().join("skills/bad-compatibility/SKILL.md"),
        format!(
            "---\nname: bad-compatibility\ndescription: valid\ncompatibility: {}\n---\nbody",
            "x".repeat(501)
        ),
    );
    write(
        &temp.path().join("skills/container/nested/SKILL.md"),
        skill("nested", "", "must not be discovered"),
    );
    crate::library_fs::create_dir_all(temp.path().join("skills/no-manifest")).unwrap();

    let catalog = discover(temp.path(), &["z-last", "a-first"], true);
    assert_eq!(
        catalog
            .descriptors()
            .iter()
            .map(|descriptor| descriptor.directory_id.as_str())
            .collect::<Vec<_>>(),
        [
            "a-first",
            "bad-compatibility",
            "bad-metadata",
            "double",
            "empty-description",
            "mismatch",
            "upper",
            "z-last"
        ]
    );
    assert_eq!(catalog.visible().len(), 2);
    assert_eq!(
        catalog.resolve_visible_name("a-first"),
        Ok(catalog.descriptors()[0].route.clone())
    );
    assert_eq!(
        catalog.resolve_visible_name("nested"),
        Err(SkillLookupError::Unknown("nested".into()))
    );

    let parent_off = discover(temp.path(), &["z-last", "a-first"], false);
    assert!(parent_off.visible().is_empty());
    assert!(parent_off
        .descriptors()
        .iter()
        .filter(|descriptor| descriptor.valid)
        .all(|descriptor| !descriptor.effective_enabled));

    let absent = tempfile::TempDir::new().unwrap();
    let absent_catalog = discover(absent.path(), &[], true);
    assert!(absent_catalog.descriptors().is_empty());
    assert!(absent_catalog.diagnostics().is_empty());

    let wrong_kind = tempfile::TempDir::new().unwrap();
    write(&wrong_kind.path().join("skills"), b"not a directory");
    assert!(matches!(
        SkillCatalog::discover(
            wrong_kind.path(),
            "i",
            "c",
            "p",
            None,
            true,
            &BTreeSet::new()
        ),
        Err(SkillCatalogError::SkillsLocation(_))
    ));
}

// CONFORMANCE: REQ-PAP-042 / UT-PAP-240
// COUNTEREXAMPLE: Instructions load for a disabled/stale route, a traversal or
// escaping link reads bytes, an oversized resource loads, or a script runs.
#[test]
fn ut_pap_240_activation_and_resources_are_contained_and_passive() {
    let temp = tempfile::TempDir::new().unwrap();
    write(
        &temp.path().join("skills/useful/SKILL.md"),
        skill("useful", "", "First instruction.\nSecond instruction.\n"),
    );
    write(
        &temp.path().join("skills/useful/references/data.txt"),
        b"reference bytes",
    );
    write(
        &temp.path().join("skills/useful/scripts/no-run.sh"),
        b"touch should-not-exist",
    );
    let huge = temp.path().join("skills/useful/assets/huge.bin");
    if let Some(parent) = huge.parent() {
        crate::library_fs::create_dir_all(parent).unwrap();
    }
    crate::library_fs::File::create(&huge)
        .unwrap()
        .set_len(MAX_SKILL_RESOURCE_BYTES + 1)
        .unwrap();

    let catalog = discover(temp.path(), &["useful"], true);
    let descriptor = &catalog.descriptors()[0];
    let activated = catalog.activate(&descriptor.route, "content-a").unwrap();
    assert_eq!(activated.route, descriptor.route);
    assert_eq!(activated.name, "useful");
    assert_eq!(
        activated.instructions,
        "First instruction.\nSecond instruction.\n"
    );
    assert_eq!(
        catalog
            .read_resource(&descriptor.route, "references/data.txt")
            .unwrap(),
        b"reference bytes"
    );
    assert_eq!(
        catalog.activate(&descriptor.route, "old-content"),
        Err(SkillReadError::StaleGeneration)
    );
    assert_eq!(
        catalog.read_resource(&descriptor.route, "../SKILL.md"),
        Err(SkillReadError::Escapes)
    );
    assert_eq!(
        catalog.read_resource(&descriptor.route, "SKILL.md"),
        Err(SkillReadError::Unknown)
    );
    assert_eq!(
        catalog.read_resource(&descriptor.route, "assets/huge.bin"),
        Err(SkillReadError::TooLarge {
            bytes: MAX_SKILL_RESOURCE_BYTES + 1,
            maximum: MAX_SKILL_RESOURCE_BYTES,
        })
    );
    assert!(!temp.path().join("should-not-exist").exists());

    let disabled = discover(temp.path(), &[], true);
    let disabled_route = &disabled.descriptors()[0].route;
    assert_eq!(
        disabled.activate(disabled_route, "content-a"),
        Err(SkillReadError::Disabled)
    );
    assert_eq!(
        disabled.read_resource(disabled_route, "references/data.txt"),
        Err(SkillReadError::Disabled)
    );
}

#[cfg(unix)]
#[test]
fn ut_pap_240_resource_links_never_escape_or_loop() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::TempDir::new().unwrap();
    write(
        &temp.path().join("skills/linked/SKILL.md"),
        skill("linked", "", "body"),
    );
    write(
        &temp.path().join("skills/linked/assets/source.txt"),
        b"contained",
    );
    symlink(
        "source.txt",
        temp.path().join("skills/linked/assets/alias.txt"),
    )
    .unwrap();
    symlink("..", temp.path().join("skills/linked/assets/loop")).unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    symlink(
        outside.path(),
        temp.path().join("skills/linked/assets/outside.txt"),
    )
    .unwrap();

    let catalog = discover(temp.path(), &["linked"], true);
    let descriptor = &catalog.descriptors()[0];
    assert!(descriptor
        .resources
        .iter()
        .any(|resource| resource.relative_path == "assets/alias.txt"));
    assert!(!descriptor
        .resources
        .iter()
        .any(|resource| resource.relative_path == "assets/outside.txt"));
    assert_eq!(
        catalog
            .read_resource(&descriptor.route, "assets/alias.txt")
            .unwrap(),
        b"contained"
    );
    assert_eq!(
        catalog.read_resource(&descriptor.route, "assets/outside.txt"),
        Err(SkillReadError::Unknown)
    );
}
