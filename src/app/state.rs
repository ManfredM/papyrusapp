//! Bundled onboarding guide state, rendering, and idempotent seeding.

use anyhow::Context;

use papyrus::designs::DesignCatalog;
use papyrus::store::DocumentStore;

pub(crate) const LLM_PROVIDER_GUIDE: &str = include_str!("../../docs/llm-provider-setup.html");
/// REQ-PAP-435 / DET-PAP-449 (issue #1703): the provider guide seeded on Windows.
pub(crate) const LLM_PROVIDER_GUIDE_WINDOWS: &str =
    include_str!("../../docs/llm-provider-setup-windows.html");
pub(crate) const LLM_PROVIDER_GUIDE_WINDOWS_MARKER: &str =
    "data-papyrus-bundled-guide=\"llm-provider-setup-windows-v1\"";
pub(crate) const LLM_PROVIDER_GUIDE_WINDOWS_SEED: &str = ".llm-provider-guide-windows-v1-seeded";
pub(crate) const PEER_INVITATION_GUIDE: &str = include_str!("../../docs/invite-a-peer.html");
pub(crate) const MODEL_PREPARATION_PNG: &[u8] =
    include_bytes!("../../docs/guide-images/model-preparation-dialog.png");
pub(crate) const PROVIDER_KEYS_PNG: &[u8] =
    include_bytes!("../../docs/guide-images/provider-keys-dialog.png");
pub(crate) const INVITE_HANDOFF_PNG: &[u8] =
    include_bytes!("../../docs/guide-images/invite-handoff-dialog.png");
pub(crate) const INVITE_REDEEM_PNG: &[u8] =
    include_bytes!("../../docs/guide-images/invitation-redeem-dialog.png");
pub(crate) const PEOPLE_TAB_PNG: &[u8] =
    include_bytes!("../../docs/guide-images/people-tab-dialog.png");
pub(crate) const LLM_PROVIDER_GUIDE_MARKER: &str =
    "data-papyrus-bundled-guide=\"llm-provider-setup-v11\"";
/// v11 finds keys on the Settings API keys page from the workspace rail and
/// shows that page (issue #1228). v10 adds provider visibility and the live Ollama Cloud catalogue.
/// v9 adds DeepSeek as the seventh company. v8 adds Anthropic to the guide
/// and refreshes the six-provider screenshot. v7 refreshes both release
/// screenshots and explains that Stop dismisses the window without cancelling
/// preparation. v6 is the end-user rewrite (issue #567): no yaml, GitHub, or
/// developer commands. v5 recaptured the API credentials dialog (issue #565).
/// v4 stated the measured memory numbers; v3 understated them; v2 predates
/// Moonshot. All upgrade in place rather than leave the reader looking at
/// a settings file Papyrus no longer asks them to edit.
pub(crate) const LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS: [&str; 9] = [
    "data-papyrus-bundled-guide=\"llm-provider-setup-v10\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v9\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v8\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v7\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v6\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v5\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v4\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v3\"",
    "data-papyrus-bundled-guide=\"llm-provider-setup-v2\"",
];
pub(crate) const PEER_INVITATION_GUIDE_MARKER: &str =
    "data-papyrus-bundled-guide=\"peer-invitation-v6\"";
/// v6 finds People on the workspace rail instead of the header (issue #1228).
/// v5 refreshes the three release screenshots. v3 still showed the retired
/// Peer-to-peer window, two-choice Accept, and
/// "Use an invitation I was given" (issue #565). v2 told the truth but not
/// all of it: it never said that an invitation opens one direction only, so
/// a reader who followed it exactly still met the wall this guide exists to
/// prevent (issue #261). v1 described saving an identity from a signed
/// document as enough to send. All are upgraded in place rather than left
/// telling the user something untrue.
pub(crate) const PEER_INVITATION_GUIDE_PREVIOUS_MARKERS: [&str; 4] = [
    "data-papyrus-bundled-guide=\"peer-invitation-v5\"",
    "data-papyrus-bundled-guide=\"peer-invitation-v4\"",
    "data-papyrus-bundled-guide=\"peer-invitation-v3\"",
    "data-papyrus-bundled-guide=\"peer-invitation-v2\"",
];
pub(crate) const LLM_PROVIDER_GUIDE_SEED: &str = ".llm-provider-guide-v9-seeded";
pub(crate) const LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS: [&str; 6] = [
    ".llm-provider-guide-v8-seeded",
    ".llm-provider-guide-v7-seeded",
    ".llm-provider-guide-v6-seeded",
    ".llm-provider-guide-v5-seeded",
    ".llm-provider-guide-v4-seeded",
    ".llm-provider-guide-v3-seeded",
];
pub(crate) const PEER_INVITATION_GUIDE_SEED: &str = ".peer-invitation-v5-seeded";
pub(crate) const PEER_INVITATION_GUIDE_PREVIOUS_SEEDS: [&str; 3] = [
    ".peer-invitation-v4-seeded",
    ".peer-invitation-v3-seeded",
    ".peer-invitation-v2-seeded",
];

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[(a >> 2) as usize] as char);
        encoded.push(ALPHABET[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[(((b & 0x0f) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(c & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

/// The guide shows the People, invitation, and Accept invite dialogs, captured
/// from the running chrome (issue #565), so a reader recognises the screen in
/// front of them. Inlined as data URIs so the document renders with no network.
pub(crate) fn render_peer_invitation_guide() -> String {
    PEER_INVITATION_GUIDE
        .replace(
            "{{PEOPLE_TAB_PNG}}",
            &format!("data:image/png;base64,{}", base64_encode(PEOPLE_TAB_PNG)),
        )
        .replace(
            "{{INVITE_HANDOFF_PNG}}",
            &format!(
                "data:image/png;base64,{}",
                base64_encode(INVITE_HANDOFF_PNG)
            ),
        )
        .replace(
            "{{INVITE_REDEEM_PNG}}",
            &format!("data:image/png;base64,{}", base64_encode(INVITE_REDEEM_PNG)),
        )
}

pub(crate) fn render_llm_provider_guide() -> String {
    LLM_PROVIDER_GUIDE
        .replace(
            "{{MODEL_PREPARATION_PNG}}",
            &format!(
                "data:image/png;base64,{}",
                base64_encode(MODEL_PREPARATION_PNG)
            ),
        )
        .replace(
            "{{PROVIDER_KEYS_PNG}}",
            &format!("data:image/png;base64,{}", base64_encode(PROVIDER_KEYS_PNG)),
        )
}

/// REQ-PAP-435 / DET-PAP-449: company models only, so only the keys picture.
pub(crate) fn render_llm_provider_guide_windows() -> String {
    LLM_PROVIDER_GUIDE_WINDOWS.replace(
        "{{PROVIDER_KEYS_PNG}}",
        &format!("data:image/png;base64,{}", base64_encode(PROVIDER_KEYS_PNG)),
    )
}

// Seeding is one explicit idempotency boundary; keeping the marker migration
// inputs visible avoids hiding file-system side effects in a configuration bag.
#[allow(clippy::too_many_arguments)]
pub(crate) fn seed_bundled_document(
    store: &DocumentStore,
    data_dir: &std::path::Path,
    plain_css: &str,
    seed_file: &str,
    title: &str,
    body: &str,
    current_marker: &str,
    previous_markers: &[&str],
    previous_seeds: &[&str],
    adopt_unrecorded: bool,
) -> anyhow::Result<Option<String>> {
    let seeded = data_dir.join(seed_file);
    if seeded.exists() {
        return Ok(None);
    }

    // REQ-PAP-062: a release that already recorded this guide names that one
    // document. Do not list the library to discover it.
    for name in previous_seeds {
        let previous = data_dir.join(name);
        if !previous.exists() {
            continue;
        }
        let prior = papyrus::library_fs::read(&previous)
            .with_context(|| format!("cannot read {}", previous.display()))?;
        let prior_id = String::from_utf8_lossy(&prior).trim().to_string();
        if let Ok(document) = store.read(&prior_id) {
            if !document.meta.immutable
                && (document.body_html.contains(current_marker)
                    || previous_markers
                        .iter()
                        .any(|marker| document.body_html.contains(marker)))
            {
                store
                    .update(&prior_id, None, Some(body), plain_css, None)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                record_seed_hashes(store, data_dir, seed_file, &prior_id)?;
            }
        }
        papyrus::library_fs::write(&seeded, &prior)
            .with_context(|| format!("cannot mark {}", seeded.display()))?;
        return Ok(None);
    }

    // DET-PAP-401: a tutorial has no release that seeded it without a record,
    // so only the guides search the library for an unrecorded copy.
    if adopt_unrecorded {
        for meta in store.list().map_err(|error| anyhow::anyhow!("{error}"))? {
            // REQ-PAP-062 / DET-PAP-036: a signed guide received back through any
            // delivery path legitimately carries the bundled marker, but remains
            // an exact immutable artifact rather than a migration target.
            if meta.immutable {
                continue;
            }
            let document = store
                .read(&meta.id)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            if document.body_html.contains(current_marker)
                || previous_markers
                    .iter()
                    .any(|marker| document.body_html.contains(marker))
            {
                store
                    .update(&meta.id, None, Some(body), plain_css, None)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                record_seed_hashes(store, data_dir, seed_file, &meta.id)?;
                papyrus::library_fs::write(&seeded, &meta.id)
                    .with_context(|| format!("cannot mark {}", seeded.display()))?;
                return Ok(None);
            }
        }
    }

    let meta = store
        .create(title, "plain", plain_css)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    store
        .update(&meta.id, None, Some(body), plain_css, None)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    record_seed_hashes(store, data_dir, seed_file, &meta.id)?;
    papyrus::library_fs::write(&seeded, &meta.id)
        .with_context(|| format!("cannot mark {}", seeded.display()))?;
    // DET-PAP-401: only a newly created document is placed in a folder.
    Ok(Some(meta.id))
}

/// Issue #1309 / DET-PAP-364: beside the seed record (which keeps naming the
/// document, REQ-PAP-062), `<record>.sha256` keeps the SHA-256 of every file
/// Papyrus seeded, so an unchanged guide does not make a library count as
/// having content.
pub(crate) fn record_seed_hashes(
    store: &DocumentStore,
    data_dir: &std::path::Path,
    seed_file: &str,
    id: &str,
) -> anyhow::Result<()> {
    let record = papyrus::protected_library::seed_record(id, &store.package_dir(id))
        .with_context(|| format!("cannot record the seeded document {id}"))?;
    let path = data_dir.join(format!("{seed_file}.sha256"));
    papyrus::library_fs::write(&path, record)
        .with_context(|| format!("cannot mark {}", path.display()))
}

pub(crate) fn seed_bundled_documents(
    store: &DocumentStore,
    folders: &papyrus::library_folders::FolderIndex,
    designs: &DesignCatalog,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let plain_css = designs
        .css("plain")
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let windows = cfg!(target_os = "windows");
    if windows {
        // REQ-PAP-435 / DET-PAP-449 (issue #1703).
        seed_bundled_document(
            store,
            data_dir,
            plain_css,
            LLM_PROVIDER_GUIDE_WINDOWS_SEED,
            "Configure AI providers",
            &render_llm_provider_guide_windows(),
            LLM_PROVIDER_GUIDE_WINDOWS_MARKER,
            &[],
            &[],
            true,
        )?;
    } else {
        seed_bundled_document(
            store,
            data_dir,
            plain_css,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &render_llm_provider_guide(),
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS,
            true,
        )?;
    }
    seed_bundled_document(
        store,
        data_dir,
        plain_css,
        PEER_INVITATION_GUIDE_SEED,
        "Connect with a peer",
        &render_peer_invitation_guide(),
        PEER_INVITATION_GUIDE_MARKER,
        &PEER_INVITATION_GUIDE_PREVIOUS_MARKERS,
        &PEER_INVITATION_GUIDE_PREVIOUS_SEEDS,
        true,
    )?;
    super::tutorials::seed_tutorials(
        store,
        folders,
        data_dir,
        plain_css,
        &super::tutorials::platform_tutorials(windows),
    )?;
    // REQ-PAP-403 / DET-PAP-405 (issue #1614): after the tutorials.
    super::white_papers::seed_white_papers(
        store,
        folders,
        data_dir,
        plain_css,
        &super::white_papers::WHITE_PAPERS,
    )
}
