//! REQ-PAP-363..365 (issue #1092): the ambient listening workspace.
pub(crate) mod audio;
pub(crate) mod feedback;
pub(crate) mod fragment;
pub(crate) mod registry;
pub(crate) mod render;
pub(crate) mod revision;
pub(crate) mod session;
pub(crate) mod settings;

/// The workspace exists exactly where REQ-PAP-351 listening is admitted:
/// development-classified builds (Papyrus Dev and debug builds, REQ-PAP-096)
/// until its qualification passes. Shipping release builds never offer it.
pub(crate) fn admitted() -> bool {
    // Issue #1257 (owner decision 2026-10-25): listening ships in release builds.
    true
}
