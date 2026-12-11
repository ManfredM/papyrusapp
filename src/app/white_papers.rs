//! The bundled white paper set: table and folder seeding.
//!
//! REQ-PAP-403 / DET-PAP-405 (issue #1614, issue #2092, issue #2269): thirteen ordinary documents, seeded
//! once each into one top-level Library folder, upgraded in place, never
//! recreated. Seeding follows the tutorials (DET-PAP-401) with its own
//! markers, records and folder, and no group folders (DD-195).

use anyhow::Context;

use papyrus::library_folders::FolderIndex;
use papyrus::store::DocumentStore;

use super::state::{record_seed_hashes, seed_bundled_document};

/// The folder newly created white papers go into (DD-195).
pub(crate) const WHITE_PAPERS_FOLDER: &str = "White papers";
/// Records the id of that folder at the data-directory root, so a renamed
/// folder keeps receiving later white papers.
pub(crate) const WHITE_PAPERS_FOLDER_RECORD: &str = ".white-papers-folder";

/// The marker prefix every white paper carries; tutorials carry `tutorial-`,
/// so neither set is ever read as the other.
const MARKER_PREFIX: &str = "data-papyrus-bundled-guide=\"white-paper-";

pub(crate) struct WhitePaper {
    pub slug: &'static str,
    pub title: &'static str,
    pub version: u32,
    pub html: &'static str,
}

// Each source is a literal include, so the gate's embedded-input list names
// every file (UT-PAP-453).
macro_rules! white_paper {
    ($slug:literal, $title:literal, $html:expr) => {
        white_paper!($slug, $title, $html, 1)
    };
    ($slug:literal, $title:literal, $html:expr, $version:literal) => {
        WhitePaper {
            slug: $slug,
            title: $title,
            version: $version,
            html: $html,
        }
    };
}

/// In the reading order of REQ-PAP-403. The stored document is the source
/// unchanged: diagrams are inline SVG and there are no pictures to embed.
pub(crate) static WHITE_PAPERS: [WhitePaper; 13] = [
    white_paper!(
        "local-first",
        "Local-first by design",
        include_str!("../../docs/white-papers/local-first.html")
    ),
    white_paper!(
        "document-format",
        "The Papyrus document format",
        include_str!("../../docs/white-papers/document-format.html")
    ),
    white_paper!(
        "provenance",
        "Versions, provenance and proof",
        include_str!("../../docs/white-papers/provenance.html"),
        2
    ),
    white_paper!(
        "privacy",
        "Privacy and data protection in the EU, Switzerland and Asia",
        include_str!("../../docs/white-papers/privacy.html")
    ),
    white_paper!(
        "security",
        "Security architecture and threat model",
        include_str!("../../docs/white-papers/security.html"),
        2
    ),
    white_paper!(
        "post-quantum-cryptography",
        "Post-quantum cryptography and crypto-agility",
        include_str!("../../docs/white-papers/post-quantum-cryptography.html")
    ),
    white_paper!(
        "post-quantum-explained",
        "Post-quantum encryption explained in plain language",
        include_str!("../../docs/white-papers/post-quantum-explained.html")
    ),
    white_paper!(
        "ai-you-control",
        "AI you control",
        include_str!("../../docs/white-papers/ai-you-control.html")
    ),
    white_paper!(
        "model-comparison",
        "Choosing a model: local and cloud comparison",
        include_str!("../../docs/white-papers/model-comparison.html")
    ),
    white_paper!(
        "peer-to-peer",
        "Peer-to-peer sharing without a cloud",
        include_str!("../../docs/white-papers/peer-to-peer.html"),
        2
    ),
    white_paper!(
        "vault",
        "The Papyrus Vault",
        include_str!("../../docs/white-papers/vault.html"),
        3
    ),
    white_paper!(
        "design-systems",
        "Design systems for documents",
        include_str!("../../docs/white-papers/design-systems.html")
    ),
    white_paper!(
        "built-and-verified",
        "How Papyrus is built and verified",
        include_str!("../../docs/white-papers/built-and-verified.html")
    ),
];

impl WhitePaper {
    pub(crate) fn marker_for(&self, version: u32) -> String {
        format!("{MARKER_PREFIX}{}-v{version}\"", self.slug)
    }

    pub(crate) fn seed_for(&self, version: u32) -> String {
        format!(".white-paper-{}-v{version}-seeded", self.slug)
    }
}

/// The recorded folder while it exists, else a top-level folder of that
/// name, else a new one; the choice is recorded (DET-PAP-405).
fn white_paper_folder(folders: &FolderIndex, data_dir: &std::path::Path) -> anyhow::Result<String> {
    let record = data_dir.join(WHITE_PAPERS_FOLDER_RECORD);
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
        .child_named(None, WHITE_PAPERS_FOLDER)
        .map_err(|error| anyhow::anyhow!("{error}"))?
    {
        Some(folder) => folder,
        None => folders
            .create(None, WHITE_PAPERS_FOLDER)
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    };
    papyrus::library_fs::write(&record, &folder.id)
        .with_context(|| format!("cannot mark {}", record.display()))?;
    Ok(folder.id)
}

/// One pass over the library's mutable documents, made only when a white
/// paper is not recorded on this computer: the white papers it already holds
/// (another computer sharing the library added them), by slug, with the
/// document and the version its marker names. Received copies are skipped
/// before they are read.
fn white_papers_in_library(
    store: &DocumentStore,
    wanted: &[&WhitePaper],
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
        let Some(start) = body.find(MARKER_PREFIX) else {
            continue;
        };
        let marker = &body[start + MARKER_PREFIX.len()..];
        let Some(end) = marker.find('"') else {
            continue;
        };
        let Some((slug, version)) = marker[..end].rsplit_once("-v") else {
            continue;
        };
        let (Some(paper), Ok(version)) = (
            wanted.iter().find(|paper| paper.slug == slug),
            version.parse::<u32>(),
        ) else {
            continue;
        };
        found.entry(paper.slug).or_insert((meta.id, version));
    }
    Ok(found)
}

/// Development and debug builds only: `PAPYRUS_TEST_WITHOUT_WHITE_PAPERS=1`
/// starts a library as a release before the white papers left it, so system
/// scenarios keep the library they were written for. Release builds ignore it.
fn left_out_for_tests() -> bool {
    #[cfg(any(debug_assertions, feature = "development-build"))]
    {
        std::env::var("PAPYRUS_TEST_WITHOUT_WHITE_PAPERS").is_ok_and(|value| value == "1")
    }
    #[cfg(not(any(debug_assertions, feature = "development-build")))]
    {
        false
    }
}

pub(crate) fn seed_white_papers(
    store: &DocumentStore,
    folders: &FolderIndex,
    data_dir: &std::path::Path,
    plain_css: &str,
    papers: &[WhitePaper],
) -> anyhow::Result<()> {
    if left_out_for_tests() {
        return Ok(());
    }
    let unrecorded: Vec<&WhitePaper> = papers
        .iter()
        .filter(|paper| !data_dir.join(paper.seed_for(paper.version)).exists())
        .collect();
    // The common start: every white paper is recorded, nothing to read.
    if unrecorded.is_empty() {
        return Ok(());
    }
    let present = white_papers_in_library(store, &unrecorded)?;
    let mut folder: Option<String> = None;
    for paper in unrecorded {
        let seed = paper.seed_for(paper.version);
        if let Some((id, version)) = present.get(paper.slug) {
            if *version != paper.version {
                store
                    .update(id, None, Some(paper.html), plain_css, None)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
            }
            record_seed_hashes(store, data_dir, &seed, id)?;
            papyrus::library_fs::write(data_dir.join(&seed), id)
                .with_context(|| format!("cannot mark the white paper {}", paper.title))?;
            continue;
        }
        let previous_markers: Vec<String> = (1..paper.version)
            .rev()
            .map(|version| paper.marker_for(version))
            .collect();
        let previous_seeds: Vec<String> = (1..paper.version)
            .rev()
            .map(|version| paper.seed_for(version))
            .collect();
        let previous_markers: Vec<&str> = previous_markers.iter().map(String::as_str).collect();
        let previous_seeds: Vec<&str> = previous_seeds.iter().map(String::as_str).collect();
        let created = seed_bundled_document(
            store,
            data_dir,
            plain_css,
            &seed,
            paper.title,
            paper.html,
            &paper.marker_for(paper.version),
            &previous_markers,
            &previous_seeds,
            false,
        )
        .with_context(|| format!("cannot seed the white paper {}", paper.title))?;
        if let Some(id) = created {
            let target = match &folder {
                Some(target) => target.clone(),
                None => {
                    let target = white_paper_folder(folders, data_dir)?;
                    folder = Some(target.clone());
                    target
                }
            };
            folders
                .assign(&id, Some(&target))
                .map_err(|error| anyhow::anyhow!("{error}"))
                .with_context(|| format!("cannot file the white paper {}", paper.title))?;
        }
    }
    Ok(())
}
