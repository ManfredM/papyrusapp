//! What's new after an update (REQ-PAP-391, SYS-PAP-225, issue #1531).
//!
//! DET-PAP-389 / DD-189: the version last used lives in one data-directory
//! root file shared by every identity; its absence means 0.17.0.
//! DET-PAP-390 / DD-190: the owner-approved release inputs in
//! `website/releases/` are embedded by `build.rs` and parsed here.

use serde::Serialize;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::library_fs as fs;

pub const MARKER_FILE: &str = ".whats-new";
/// Owner decision of 12 November 2026: the first release after 0.17.0 is
/// the first to show What's new; nothing up to 0.17.0 is ever shown.
pub const FLOOR: Version = Version(0, 17, 0);

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/whats_new_releases.rs"));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// `X.Y.Z` with three decimal numbers; anything else is not a version.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split('.');
        let mut number = || -> Option<u64> {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = Version(number()?, number()?, number()?);
        parts.next().is_none().then_some(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// One release's notes, as the dialog shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Release {
    pub version: String,
    pub published: String,
    pub headline: String,
    pub paragraphs: Vec<String>,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub fixed: Vec<String>,
}

impl Release {
    fn parsed_version(&self) -> Version {
        Version::parse(&self.version).unwrap_or(Version(0, 0, 0))
    }
}

/// Parse one release's `X.Y.Z.txt` and `X.Y.Z.json` (DET-PAP-390).
pub fn parse_release(version: &str, text: &str, json: &str) -> Result<Release, String> {
    if Version::parse(version).is_none() {
        return Err(format!("{version} is not a version"));
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in normalized.split('\n') {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(current.join(" "));
                current.clear();
            }
        } else {
            current.push(line.trim());
        }
    }
    if !current.is_empty() {
        blocks.push(current.join(" "));
    }
    if blocks.is_empty() {
        return Err(format!("{version}.txt is empty"));
    }
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|error| format!("{version}.json: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| format!("{version}.json is not an object"))?;
    if object.get("version").and_then(|v| v.as_str()) != Some(version) {
        return Err(format!("{version}.json names another version"));
    }
    let published = object
        .get("published")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("{version}.json has no published date"))?
        .to_string();
    let list = |key: &str| -> Result<Vec<String>, String> {
        match object.get(key) {
            None | Some(serde_json::Value::Null) => Ok(Vec::new()),
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("{version}.json: {key} holds a non-string"))
                })
                .collect(),
            Some(_) => Err(format!("{version}.json: {key} is not a list")),
        }
    };
    let headline = blocks.remove(0);
    Ok(Release {
        version: version.to_string(),
        published,
        headline,
        paragraphs: blocks,
        added: list("added")?,
        changed: list("changed")?,
        fixed: list("fixed")?,
    })
}

fn parse_all<'a>(entries: impl IntoIterator<Item = (String, String, String)> + 'a) -> Vec<Release> {
    let mut releases: Vec<Release> = entries
        .into_iter()
        .filter_map(
            |(version, text, json)| match parse_release(&version, &text, &json) {
                Ok(release) => Some(release),
                Err(reason) => {
                    eprintln!("What's new: release notes {version} left out: {reason}");
                    None
                }
            },
        )
        .collect();
    releases.sort_by_key(|release| std::cmp::Reverse(release.parsed_version()));
    releases
}

/// The release inputs embedded at build time, newest first.
pub fn bundled_releases() -> Vec<Release> {
    parse_all(
        bundled::BUNDLED
            .iter()
            .map(|(v, t, j)| (v.to_string(), t.to_string(), j.to_string())),
    )
}

/// Release inputs read from a directory of `X.Y.Z.txt`/`.json` pairs.
pub fn releases_in(directory: &Path) -> Vec<Release> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(version) = name.strip_suffix(".txt") else {
            continue;
        };
        if Version::parse(version).is_none() {
            continue;
        }
        let (Ok(text), Ok(json)) = (
            std::fs::read_to_string(entry.path()),
            std::fs::read_to_string(directory.join(format!("{version}.json"))),
        ) else {
            continue;
        };
        found.push((version.to_string(), text, json));
    }
    parse_all(found)
}

#[cfg(any(test, debug_assertions, feature = "development-build"))]
fn test_override(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

#[cfg(not(any(test, debug_assertions, feature = "development-build")))]
fn test_override(_name: &str) -> Option<String> {
    None
}

/// The `X.Y.Z` of a package version, without a pre-release (`-…`) or build
/// (`+…`) suffix (issue #1767: the update rehearsal builds
/// `0.0.1-rehearsal.1`). Release inputs stay strict `X.Y.Z`.
fn package_version(text: &str) -> Option<Version> {
    let core = text.trim();
    let core = core.split(['-', '+']).next().unwrap_or(core);
    Version::parse(core)
}

/// The running version; `PAPYRUS_TEST_WHATS_NEW_VERSION` replaces it in
/// test and development builds only (DET-PAP-389).
pub fn running_version() -> Version {
    test_override("PAPYRUS_TEST_WHATS_NEW_VERSION")
        .and_then(|value| Version::parse(&value))
        .or_else(|| package_version(env!("CARGO_PKG_VERSION")))
        .expect("the package version starts with X.Y.Z")
}

/// The releases this binary knows; `PAPYRUS_TEST_WHATS_NEW_RELEASES` names a
/// replacement directory in test and development builds only.
pub fn known_releases() -> Vec<Release> {
    match test_override("PAPYRUS_TEST_WHATS_NEW_RELEASES") {
        Some(directory) => releases_in(&PathBuf::from(directory)),
        None => bundled_releases(),
    }
}

pub fn marker_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MARKER_FILE)
}

/// A new data directory records its own version, so it shows nothing.
/// An existing marker is left alone.
pub fn write_baseline_if_absent(data_dir: &Path, version: Version) -> std::io::Result<()> {
    use std::io::Write;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker_path(data_dir))
    {
        Ok(mut file) => file.write_all(version.to_string().as_bytes()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// The version last used here: the marker, else 0.17.0, never below 0.17.0.
pub fn last_used(data_dir: &Path) -> Version {
    fs::read_to_string(marker_path(data_dir))
        .ok()
        .and_then(|body| Version::parse(&body))
        .map_or(FLOOR, |stored| stored.max(FLOOR))
}

/// Record that the notes up to `running` were seen; never lowers the marker.
pub fn mark_seen(data_dir: &Path, running: Version) -> std::io::Result<()> {
    let stored = fs::read_to_string(marker_path(data_dir))
        .ok()
        .and_then(|body| Version::parse(&body));
    let value = stored.map_or(running, |stored| stored.max(running));
    fs::write(marker_path(data_dir), value.to_string())
}

/// Releases with `after < version <= running`, newest first.
pub fn select(releases: &[Release], after: Version, running: Version) -> Vec<Release> {
    releases
        .iter()
        .filter(|release| {
            let version = release.parsed_version();
            version.cmp(&after) == Ordering::Greater && version <= running
        })
        .cloned()
        .collect()
}

#[derive(Debug, Serialize)]
pub struct WhatsNew {
    pub version: String,
    pub pending: Vec<Release>,
    pub releases: Vec<Release>,
}

/// What `GET /api/whats-new` answers for this data directory.
pub fn state(data_dir: &Path) -> WhatsNew {
    let running = running_version();
    let known = known_releases();
    WhatsNew {
        version: running.to_string(),
        pending: select(&known, last_used(data_dir), running),
        releases: select(&known, FLOOR, running),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> Release {
        Release {
            version: version.to_string(),
            published: "2026-11-20".to_string(),
            headline: format!("Headline {version}"),
            paragraphs: vec![],
            added: vec![],
            changed: vec![],
            fixed: vec![],
        }
    }

    fn known() -> Vec<Release> {
        let mut all: Vec<Release> = ["0.16.9", "0.17.0", "0.17.1", "0.17.2", "0.17.3"]
            .into_iter()
            .map(release)
            .collect();
        all.reverse();
        all
    }

    fn versions(releases: &[Release]) -> Vec<&str> {
        releases.iter().map(|r| r.version.as_str()).collect()
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-1089
    // COUNTEREXAMPLE: a pre-release package version such as the update
    // rehearsal's 0.0.1-rehearsal.1 stops the server at startup, or a
    // suffix turns a malformed version into a valid one.
    #[test]
    fn ut_pap_1089_a_pre_release_package_version_is_its_x_y_z() {
        for (text, expected) in [
            ("0.0.1-rehearsal.1", Version(0, 0, 1)),
            ("0.0.2-rehearsal.1", Version(0, 0, 2)),
            ("0.20.0", Version(0, 20, 0)),
            ("1.2.3+build.7", Version(1, 2, 3)),
            ("1.2.3-rc.1+build.7", Version(1, 2, 3)),
            (" 0.20.0\n", Version(0, 20, 0)),
        ] {
            assert_eq!(package_version(text), Some(expected), "{text}");
        }
        for text in [
            "",
            "-rehearsal",
            "0.1-rehearsal.1",
            "0.0.1.4-rc",
            "v0.0.1-rc",
            "0..1-rc",
        ] {
            assert_eq!(package_version(text), None, "{text}");
        }
        // Release inputs stay strict.
        assert_eq!(Version::parse("0.0.1-rehearsal.1"), None);
        // The running version of this build is its package version.
        assert_eq!(
            Some(running_version()),
            test_override("PAPYRUS_TEST_WHATS_NEW_VERSION")
                .and_then(|value| Version::parse(&value))
                .or_else(|| package_version(env!("CARGO_PKG_VERSION")))
        );
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-932
    // COUNTEREXAMPLE: 0.17.10 sorts before 0.17.9, or "0.17.1-beta" counts as a version.
    #[test]
    fn ut_pap_932_versions_compare_numerically() {
        assert!(v("0.17.10") > v("0.17.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        for text in ["0.17", "v0.17.1", "0.17.1-beta", "0.17.1.2", "", "0..1"] {
            assert_eq!(Version::parse(text), None, "{text}");
        }
        assert_eq!(v(" 0.17.1\n").to_string(), "0.17.1");
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-932
    // COUNTEREXAMPLE: a new installation shows release notes, or an existing
    // identity index without a marker is treated as new and shows nothing.
    async fn open_registry(data_dir: &Path) {
        drop(
            crate::identities::IdentityRegistry::start(
                data_dir,
                crate::identities::Transport::Disabled,
            )
            .await
            .expect("registry starts"),
        );
    }

    #[tokio::test]
    async fn ut_pap_932_new_installation_records_its_version_and_older_ones_do_not() {
        let fresh = tempfile::tempdir().unwrap();
        open_registry(fresh.path()).await;
        let running = running_version();
        assert_eq!(
            std::fs::read_to_string(marker_path(fresh.path())).unwrap(),
            running.to_string()
        );
        assert!(select(&known(), last_used(fresh.path()), running).is_empty());

        // The same directory opened again keeps its marker.
        mark_seen(fresh.path(), Version(9, 9, 9)).unwrap();
        open_registry(fresh.path()).await;
        assert_eq!(last_used(fresh.path()), Version(9, 9, 9));

        // An existing installation from before the marker existed.
        std::fs::remove_file(marker_path(fresh.path())).unwrap();
        open_registry(fresh.path()).await;
        assert!(!marker_path(fresh.path()).exists());
        assert_eq!(last_used(fresh.path()), FLOOR);
        assert_eq!(
            versions(&select(&known(), last_used(fresh.path()), v("0.17.2"))),
            ["0.17.2", "0.17.1"]
        );
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-932
    // COUNTEREXAMPLE: a skipped version is missing, 0.17.0 or older is shown,
    // a start without an update shows something, or closing lowers the marker.
    #[test]
    fn ut_pap_932_selection_and_seen() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::fs::write(marker_path(data), "0.17.1").unwrap();
        assert_eq!(
            versions(&select(&known(), last_used(data), v("0.17.3"))),
            ["0.17.3", "0.17.2"]
        );
        std::fs::write(marker_path(data), "0.17.3\n").unwrap();
        assert!(select(&known(), last_used(data), v("0.17.3")).is_empty());
        for body in ["0.16.0", "not a version"] {
            std::fs::write(marker_path(data), body).unwrap();
            assert_eq!(last_used(data), FLOOR, "{body}");
            assert_eq!(
                versions(&select(&known(), last_used(data), v("0.17.1"))),
                ["0.17.1"]
            );
        }
        std::fs::write(marker_path(data), "0.17.3").unwrap();
        assert_eq!(
            versions(&select(&known(), FLOOR, v("0.17.2"))),
            ["0.17.2", "0.17.1"]
        );

        std::fs::write(marker_path(data), "0.17.1").unwrap();
        mark_seen(data, v("0.17.3")).unwrap();
        assert_eq!(
            std::fs::read_to_string(marker_path(data)).unwrap(),
            "0.17.3"
        );
        mark_seen(data, v("0.17.2")).unwrap();
        assert_eq!(
            std::fs::read_to_string(marker_path(data)).unwrap(),
            "0.17.3"
        );
        std::fs::remove_file(marker_path(data)).unwrap();
        mark_seen(data, v("0.17.2")).unwrap();
        assert_eq!(last_used(data), v("0.17.2"));

        // The baseline never replaces an existing marker.
        write_baseline_if_absent(data, v("0.18.0")).unwrap();
        assert_eq!(last_used(data), v("0.17.2"));
    }

    fn repository_releases() -> Vec<(String, String, String)> {
        // DD-094: resolved from the working directory, never a compile-time path.
        let directory = std::env::current_dir().unwrap().join("website/releases");
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&directory).expect("website/releases") {
            let name = entry.unwrap().file_name().to_string_lossy().to_string();
            if let Some(version) = name.strip_suffix(".txt") {
                let json = directory.join(format!("{version}.json"));
                if Version::parse(version).is_some() && json.exists() {
                    found.push((
                        version.to_string(),
                        std::fs::read_to_string(directory.join(&name)).unwrap(),
                        std::fs::read_to_string(json).unwrap(),
                    ));
                }
            }
        }
        assert!(found.len() > 10, "release inputs found: {}", found.len());
        found
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-933
    // COUNTEREXAMPLE: a published release input fails to parse, or a paragraph
    // or list item is lost.
    #[test]
    fn ut_pap_933_every_release_input_parses() {
        for (version, text, json) in repository_releases() {
            let release = parse_release(&version, &text, &json)
                .unwrap_or_else(|error| panic!("{version}: {error}"));
            let blocks: Vec<String> = text
                .split("\n\n")
                .map(|block| {
                    block
                        .split('\n')
                        .map(str::trim)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .map(|block| block.trim().to_string())
                .filter(|block| !block.is_empty())
                .collect();
            assert_eq!(release.headline, blocks[0], "{version}");
            assert_eq!(release.paragraphs, blocks[1..], "{version}");
            let value: serde_json::Value = serde_json::from_str(&json).unwrap();
            for (key, list) in [
                ("added", &release.added),
                ("changed", &release.changed),
                ("fixed", &release.fixed),
            ] {
                let expected: Vec<String> = value[key]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .map(|i| i.as_str().unwrap().to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                assert_eq!(list, &expected, "{version} {key}");
            }
            assert!(!release.headline.is_empty() && !release.published.is_empty());
        }
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-933
    // COUNTEREXAMPLE: Windows line endings or a wrapped paragraph change the
    // paragraphs, or a broken input is accepted.
    #[test]
    fn ut_pap_933_parsing_rules_and_refusals() {
        let json = r#"{"version":"0.17.1","published":"2026-11-20","added":["A"],"fixed":[]}"#;
        let clean = parse_release(
            "0.17.1",
            "Head line.\n\nFirst para.\n\nSecond para.\n",
            json,
        )
        .unwrap();
        let messy = parse_release(
            "0.17.1",
            "Head\r\nline.\r\n\r\n\r\n  First para. \r\n \r\nSecond\r\npara.",
            json,
        )
        .unwrap();
        assert_eq!(clean, messy);
        assert_eq!(clean.headline, "Head line.");
        assert_eq!(clean.paragraphs, ["First para.", "Second para."]);
        assert_eq!(clean.added, ["A"]);
        assert!(clean.changed.is_empty() && clean.fixed.is_empty());

        assert!(parse_release("0.17.1", " \n\n ", json).is_err());
        assert!(parse_release("0.17.2", "Text", json).is_err());
        assert!(parse_release(
            "0.17.1",
            "Text",
            r#"{"version":"0.17.1","published":"x","added":[1]}"#
        )
        .is_err());
        assert!(parse_release("0.17.1", "Text", r#"{"version":"0.17.1"}"#).is_err());
    }

    // CONFORMANCE: REQ-PAP-391 / UT-PAP-933
    // COUNTEREXAMPLE: 0.17.0 or older is bundled, or a bundled text differs
    // from the repository's release input.
    #[test]
    fn ut_pap_933_only_releases_after_the_floor_are_bundled_unchanged() {
        let repository = repository_releases();
        let expected: Vec<&(String, String, String)> = repository
            .iter()
            .filter(|(version, _, _)| Version::parse(version).unwrap() > FLOOR)
            .collect();
        assert_eq!(bundled::BUNDLED.len(), expected.len());
        for (version, text, json) in bundled::BUNDLED {
            assert!(v(version) > FLOOR, "{version}");
            let source = repository.iter().find(|(v, _, _)| v == version).unwrap();
            assert_eq!((*text, *json), (source.1.as_str(), source.2.as_str()));
        }
    }
}
