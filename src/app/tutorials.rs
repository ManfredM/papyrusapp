//! The bundled tutorial set: table, rendering and folder seeding.
//!
//! REQ-PAP-401 / DET-PAP-401 (issue #1587): thirty ordinary documents, seeded
//! once each into one Library folder, upgraded in place, never recreated.
//! Inside that folder they are sorted into six folders from first steps to
//! advanced (issue #1602).

use anyhow::Context;

use papyrus::library_folders::FolderIndex;
use papyrus::store::DocumentStore;

use super::state::{base64_encode, record_seed_hashes, seed_bundled_document};

/// The folder newly created tutorials go into (DD-194).
pub(crate) const TUTORIALS_FOLDER: &str = "Tutorials";
/// Records the id of that folder at the data-directory root, so a renamed
/// folder keeps receiving later tutorials.
pub(crate) const TUTORIALS_FOLDER_RECORD: &str = ".tutorials-folder";

/// The folders inside the tutorials folder, from first steps to advanced
/// (issue #1602). Folders sort by name, so each name starts with its number.
pub(crate) const TUTORIAL_GROUPS: [&str; 6] = [
    "1 First steps",
    "2 More in a document",
    "3 Styles and settings",
    "4 Your library",
    "5 Sharing and review",
    "6 Advanced",
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tutorial {
    /// The folder inside the tutorials folder it is created in.
    pub group: &'static str,
    pub slug: &'static str,
    pub title: &'static str,
    pub version: u32,
    pub html: &'static str,
}

// Each source is a literal include, so the gate's embedded-input list names
// every file (UT-PAP-453).
macro_rules! tutorial {
    // The group is a position in TUTORIAL_GROUPS, so every folder name is
    // written once.
    ($group:literal, $slug:literal, $title:literal, $html:expr) => {
        Tutorial {
            group: TUTORIAL_GROUPS[$group],
            slug: $slug,
            title: $title,
            version: 1,
            html: $html,
        }
    };
}

/// In the reading order of REQ-PAP-401.
pub(crate) static TUTORIALS: [Tutorial; 30] = [
    tutorial!(
        0,
        "first-document",
        "Your first document",
        include_str!("../../docs/tutorials/first-document.html")
    ),
    tutorial!(
        0,
        "three-ways-to-change",
        "Change a document three ways",
        include_str!("../../docs/tutorials/three-ways-to-change.html")
    ),
    tutorial!(
        0,
        "choose-a-model",
        "Choose a model knowingly",
        include_str!("../../docs/tutorials/choose-a-model.html")
    ),
    tutorial!(
        1,
        "files-and-folders",
        "Give the chat your files and folders",
        include_str!("../../docs/tutorials/files-and-folders.html")
    ),
    tutorial!(
        1,
        "build-on-a-document",
        "Build on another of your documents",
        include_str!("../../docs/tutorials/build-on-a-document.html")
    ),
    tutorial!(
        1,
        "pictures",
        "Pictures in your document",
        include_str!("../../docs/tutorials/pictures.html")
    ),
    tutorial!(
        1,
        "web-search",
        "Let the assistant look things up on the web",
        include_str!("../../docs/tutorials/web-search.html")
    ),
    tutorial!(
        1,
        "dictation",
        "Speak instead of typing",
        include_str!("../../docs/tutorials/dictation.html")
    ),
    tutorial!(
        1,
        "listening",
        "Listen to a conversation and keep it",
        include_str!("../../docs/tutorials/listening.html")
    ),
    tutorial!(
        1,
        "documents-that-calculate",
        "Documents that calculate",
        include_str!("../../docs/tutorials/documents-that-calculate.html")
    ),
    tutorial!(
        2,
        "choose-a-style",
        "Give a document a style",
        include_str!("../../docs/tutorials/choose-a-style.html")
    ),
    tutorial!(
        2,
        "create-a-style",
        "Create your own style through conversation",
        include_str!("../../docs/tutorials/create-a-style.html")
    ),
    tutorial!(
        2,
        "import-html",
        "Bring in an HTML file and keep its look",
        include_str!("../../docs/tutorials/import-html.html")
    ),
    tutorial!(
        2,
        "make-papyrus-yours",
        "Make Papyrus yours",
        include_str!("../../docs/tutorials/make-papyrus-yours.html")
    ),
    tutorial!(
        3,
        "organise-library",
        "Organise a growing library",
        include_str!("../../docs/tutorials/organise-library.html")
    ),
    tutorial!(
        3,
        "find-a-document",
        "Find a document without remembering where it is",
        include_str!("../../docs/tutorials/find-a-document.html")
    ),
    tutorial!(
        3,
        "library-report",
        "Ask the Library chat for a report",
        include_str!("../../docs/tutorials/library-report.html")
    ),
    tutorial!(
        3,
        "references",
        "See how your documents connect",
        include_str!("../../docs/tutorials/references.html")
    ),
    tutorial!(
        3,
        "folder-copy",
        "Keep a folder copy up to date by itself",
        include_str!("../../docs/tutorials/folder-copy.html")
    ),
    tutorial!(
        4,
        "send-a-document",
        "Send a document and see where it went",
        include_str!("../../docs/tutorials/send-a-document.html")
    ),
    tutorial!(
        4,
        "recipient-view",
        "Decide what recipients can fill in",
        include_str!("../../docs/tutorials/recipient-view.html")
    ),
    tutorial!(
        4,
        "a-document-arrives",
        "A document arrives",
        include_str!("../../docs/tutorials/a-document-arrives.html")
    ),
    tutorial!(
        4,
        "review-comments",
        "Collect review comments and act on them",
        include_str!("../../docs/tutorials/review-comments.html")
    ),
    tutorial!(
        4,
        "versions",
        "Versions and signed copies",
        include_str!("../../docs/tutorials/versions.html")
    ),
    tutorial!(
        4,
        "email-and-print",
        "Email and print",
        include_str!("../../docs/tutorials/email-and-print.html")
    ),
    tutorial!(
        5,
        "identities",
        "Work with more than one identity",
        include_str!("../../docs/tutorials/identities.html")
    ),
    tutorial!(
        5,
        "who-may-send",
        "Who may send to you",
        include_str!("../../docs/tutorials/who-may-send.html")
    ),
    tutorial!(
        5,
        "vault",
        "Back up to the Papyrus Vault",
        include_str!("../../docs/tutorials/vault.html")
    ),
    tutorial!(
        5,
        "move-computer",
        "Move to another computer",
        include_str!("../../docs/tutorials/move-computer.html")
    ),
    tutorial!(
        5,
        "updates",
        "Updates and What's new",
        include_str!("../../docs/tutorials/updates.html")
    ),
];

/// REQ-PAP-435 / DET-PAP-449 (issue #1703): tutorials whose feature Windows
/// does not offer yet are not seeded there.
pub(crate) const LEFT_OUT_ON_WINDOWS: [&str; 2] = ["dictation", "listening"];

/// REQ-PAP-435 / DET-PAP-449 (issue #1703): Windows editions, each replacing
/// the tutorial whose slug it carries before `-windows`, with its own marker.
pub(crate) static WINDOWS_EDITIONS: [Tutorial; 3] = [
    tutorial!(
        0,
        "choose-a-model-windows",
        "Choose a model knowingly",
        include_str!("../../docs/tutorials/choose-a-model-windows.html")
    ),
    tutorial!(
        5,
        "move-computer-windows",
        "Move to another computer",
        include_str!("../../docs/tutorials/move-computer-windows.html")
    ),
    tutorial!(
        5,
        "updates-windows",
        "Updates and What's new",
        include_str!("../../docs/tutorials/updates-windows.html")
    ),
];

/// The tutorials this platform seeds, in the reading order of REQ-PAP-401.
pub(crate) fn platform_tutorials(windows: bool) -> Vec<Tutorial> {
    TUTORIALS
        .iter()
        .filter(|tutorial| !(windows && LEFT_OUT_ON_WINDOWS.contains(&tutorial.slug)))
        .map(|tutorial| {
            if !windows {
                return *tutorial;
            }
            WINDOWS_EDITIONS
                .iter()
                .find(|edition| edition.slug.strip_suffix("-windows") == Some(tutorial.slug))
                .copied()
                .unwrap_or(*tutorial)
        })
        .collect()
}

include!("tutorial_images.rs");

impl Tutorial {
    pub(crate) fn marker_for(&self, version: u32) -> String {
        format!(
            "data-papyrus-bundled-guide=\"tutorial-{}-v{version}\"",
            self.slug
        )
    }

    pub(crate) fn seed_for(&self, version: u32) -> String {
        format!(".tutorial-{}-v{version}-seeded", self.slug)
    }
}

/// Every `{{IMG:<name>}}` becomes that picture as a WebP data URL, so the
/// stored document renders with no network (REQ-PAP-401).
pub(crate) fn render_tutorial(tutorial: &Tutorial) -> String {
    let mut body = tutorial.html.to_string();
    for (name, bytes) in IMAGES {
        let placeholder = format!("{{{{IMG:{name}}}}}");
        if body.contains(&placeholder) {
            body = body.replace(
                &placeholder,
                &format!("data:image/webp;base64,{}", base64_encode(bytes)),
            );
        }
    }
    body
}

/// The recorded folder while it exists, else a top-level folder of that
/// name, else a new one; the choice is recorded (DET-PAP-401).
fn tutorial_folder(folders: &FolderIndex, data_dir: &std::path::Path) -> anyhow::Result<String> {
    let record = data_dir.join(TUTORIALS_FOLDER_RECORD);
    if let Ok(bytes) = papyrus::library_fs::read(&record) {
        let id = String::from_utf8_lossy(&bytes).trim().to_string();
        if !id.is_empty()
            && folders
                .folder(&id)
                .map_err(|error| anyhow::anyhow!("{error}"))?
                .is_some()
        {
            return Ok(id);
        }
    }
    let folder = match folders
        .child_named(None, TUTORIALS_FOLDER)
        .map_err(|error| anyhow::anyhow!("{error}"))?
    {
        Some(folder) => folder,
        None => folders
            .create(None, TUTORIALS_FOLDER)
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    };
    papyrus::library_fs::write(&record, &folder.id)
        .with_context(|| format!("cannot mark {}", record.display()))?;
    Ok(folder.id)
}

/// The folder named `group` inside the tutorials folder, created when it is
/// missing (DET-PAP-401, issue #1602). Where the person moved the tutorials
/// folder so deep that it can hold no folder, the tutorials folder itself.
fn group_folder(folders: &FolderIndex, parent: &str, group: &str) -> anyhow::Result<String> {
    if let Some(folder) = folders
        .child_named(Some(parent), group)
        .map_err(|error| anyhow::anyhow!("{error}"))?
    {
        return Ok(folder.id);
    }
    let depth = folders
        .depth(Some(parent))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    if depth >= papyrus::library_folders::MAX_FOLDER_DEPTH {
        return Ok(parent.to_string());
    }
    Ok(folders
        .create(Some(parent), group)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .id)
}

/// One pass over the library's mutable documents, made only when a tutorial
/// is not recorded on this Mac: the tutorials it already holds, by slug, with
/// the document and the version its marker names (DET-PAP-401). Received
/// copies are skipped before they are read, like for the guides.
fn tutorials_in_library(
    store: &DocumentStore,
    wanted: &[&Tutorial],
) -> anyhow::Result<std::collections::HashMap<&'static str, (String, u32)>> {
    let mut found = std::collections::HashMap::new();
    for meta in store.list().map_err(|error| anyhow::anyhow!("{error}"))? {
        if meta.immutable {
            continue;
        }
        let body = store
            .read(&meta.id)
            .map_err(|error| anyhow::anyhow!("{error}"))?
            .body_html;
        let Some(start) = body.find("data-papyrus-bundled-guide=\"tutorial-") else {
            continue;
        };
        let marker = &body[start + "data-papyrus-bundled-guide=\"tutorial-".len()..];
        let Some(end) = marker.find('"') else {
            continue;
        };
        let Some((slug, version)) = marker[..end].rsplit_once("-v") else {
            continue;
        };
        let (Some(tutorial), Ok(version)) = (
            wanted.iter().find(|tutorial| tutorial.slug == slug),
            version.parse::<u32>(),
        ) else {
            continue;
        };
        found.entry(tutorial.slug).or_insert((meta.id, version));
    }
    Ok(found)
}

/// Development and debug builds only: `PAPYRUS_TEST_WITHOUT_TUTORIALS=1`
/// starts a library as a release before the tutorials left it, so system
/// scenarios keep the library they were written for and an update from such
/// a release can be reproduced. Release builds ignore it.
fn left_out_for_tests() -> bool {
    #[cfg(any(debug_assertions, feature = "development-build"))]
    {
        std::env::var("PAPYRUS_TEST_WITHOUT_TUTORIALS").is_ok_and(|value| value == "1")
    }
    #[cfg(not(any(debug_assertions, feature = "development-build")))]
    {
        false
    }
}

pub(crate) fn seed_tutorials(
    store: &DocumentStore,
    folders: &FolderIndex,
    data_dir: &std::path::Path,
    plain_css: &str,
    tutorials: &[Tutorial],
) -> anyhow::Result<()> {
    if left_out_for_tests() {
        return Ok(());
    }
    let unrecorded: Vec<&Tutorial> = tutorials
        .iter()
        .filter(|tutorial| !data_dir.join(tutorial.seed_for(tutorial.version)).exists())
        .collect();
    // The common start: every tutorial is recorded, nothing to render or read.
    if unrecorded.is_empty() {
        return Ok(());
    }
    let present = tutorials_in_library(store, &unrecorded)?;
    let mut folder: Option<String> = None;
    let mut groups: std::collections::HashMap<&'static str, String> =
        std::collections::HashMap::new();
    for tutorial in unrecorded {
        let seed = tutorial.seed_for(tutorial.version);
        // Another Mac sharing this library already added it (its records stay
        // on that Mac): record that copy, refreshed when it is older.
        if let Some((id, version)) = present.get(tutorial.slug) {
            if *version != tutorial.version {
                store
                    .update(id, None, Some(&render_tutorial(tutorial)), plain_css, None)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
            }
            record_seed_hashes(store, data_dir, &seed, id)?;
            papyrus::library_fs::write(data_dir.join(&seed), id)
                .with_context(|| format!("cannot mark the tutorial {}", tutorial.title))?;
            continue;
        }
        let previous_markers: Vec<String> = (1..tutorial.version)
            .rev()
            .map(|version| tutorial.marker_for(version))
            .collect();
        let previous_seeds: Vec<String> = (1..tutorial.version)
            .rev()
            .map(|version| tutorial.seed_for(version))
            .collect();
        let previous_markers: Vec<&str> = previous_markers.iter().map(String::as_str).collect();
        let previous_seeds: Vec<&str> = previous_seeds.iter().map(String::as_str).collect();
        let created = seed_bundled_document(
            store,
            data_dir,
            plain_css,
            &seed,
            tutorial.title,
            &render_tutorial(tutorial),
            &tutorial.marker_for(tutorial.version),
            &previous_markers,
            &previous_seeds,
            false,
        )
        .with_context(|| format!("cannot seed the tutorial {}", tutorial.title))?;
        if let Some(id) = created {
            let parent = match &folder {
                Some(parent) => parent.clone(),
                None => {
                    let parent = tutorial_folder(folders, data_dir)?;
                    folder = Some(parent.clone());
                    parent
                }
            };
            let target = match groups.get(tutorial.group) {
                Some(target) => target.clone(),
                None => {
                    let target = group_folder(folders, &parent, tutorial.group)?;
                    groups.insert(tutorial.group, target.clone());
                    target
                }
            };
            folders
                .assign(&id, Some(&target))
                .map_err(|error| anyhow::anyhow!("{error}"))
                .with_context(|| format!("cannot file the tutorial {}", tutorial.title))?;
        }
    }
    Ok(())
}
