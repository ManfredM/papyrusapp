//! Document store (SYS-PAP-003): document model and id validation
//! (DET-PAP-025), file-system CRUD with standalone-HTML persistence
//! (DET-PAP-006).
//!
//! Layout (REQ-PAP-044, DD-025): one package directory per document,
//! `<root>/<id>/` with `document.html` (self-contained artifact, DD-003),
//! `meta.json` (metadata, REQ-PAP-DM-001) and `chat.json` (dialog history).
//! The `id` is `<node8>-<rand>`, combined with the node identity.
pub use crate::document_store::artifacts::{
    safe_download_stem, write_download_artifact, write_mail_attachment, write_maintained_export,
    MaintainedWrite, MaintainedWriteError,
};
pub use crate::document_store::history::*;
#[cfg(test)]
use crate::document_store::model::is_digest;
pub use crate::document_store::model::{
    AnsweredQuestion, ChatTurn, ChatTurnMention, CommentReference, DeliveryPlan, Document,
    DocumentMeta, DocumentPedigree, LibraryPresentation, PedigreeParent, PedigreeRoot, PlanStep,
    PresentedItemKind, PresentedLibraryItem, QuestionExchange, QuestionExchangeOutcome, StepState,
    StoreError, VersionToken, WriteFields,
};
pub use crate::document_store::render::{
    is_self_styled, read_document_at, read_document_metadata_at,
};
pub use crate::document_store::repository::DocumentStore;
pub use crate::document_store::usage::{
    CodeModeNestedCall, CodeModeRunRecord, ToolCallObservation,
};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
/// REQ-PAP-006 / DET-PAP-008 (issues #337, #1282): the largest document body
/// Papyrus stores, whichever write produces it. Owned by persistence, which
/// may not depend on the API or the peer transport; `http::state` re-exports
/// it and asserts it equals the bound a peer enforces on an artifact.
pub const MAX_DOCUMENT_BYTES: usize = 64 * 1024 * 1024;
pub const BODY_OPEN: &str = "<body data-papyrus-body>";
pub(crate) const BODY_CLOSE: &str = "</body>";

/// DET-PAP-025: `^[a-z0-9-]{1,64}$` — the only bytes that may ever reach
/// a file path. Everything else (traversal, separators, unicode) is rejected.
/// Document ids (`<node8>-<rand>`) and derived slugs share this charset.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Retained alias — the id/slug charset is identical (DET-PAP-025).
pub fn valid_slug(s: &str) -> bool {
    valid_id(s)
}

/// Lowercase hex of the given bytes (no external hex dependency).
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Issue #1443 / REQ-PAP-356 / REQ-PAP-369: the one rule a conversation's
/// rename obeys — trimmed, non-empty, one line, at most 200 characters.
pub fn chat_title(value: &str) -> Result<String, &'static str> {
    let title = value.trim();
    if title.is_empty() {
        Err("the title is empty")
    } else if title.contains(['\n', '\r']) {
        Err("a title is one line")
    } else if title.chars().count() > 200 {
        Err("the title is longer than 200 characters")
    } else {
        Ok(title.to_string())
    }
}

/// DET-PAP-005: deterministic slug derivation; total (falls back to
/// "untitled" when the title has no usable characters).
pub fn slug_from_title(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true; // suppress leading dashes
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 64 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "untitled".to_string()
    } else {
        slug
    }
}

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("RFC3339 formatting of the current time cannot fail")
}

/// Compare two RFC3339 timestamps chronologically. `now_rfc3339` formats with
/// the `time` crate, which trims trailing subsecond zeros, so a raw string
/// compare can invert order within a second (`...00.5Z` vs `...00.512Z`). Parse
/// to instants instead; a value that does not parse — which `now_rfc3339` never
/// emits — sorts as the earliest so it can never masquerade as the most recent.
pub fn rfc3339_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (
        OffsetDateTime::parse(a, &Rfc3339).ok(),
        OffsetDateTime::parse(b, &Rfc3339).ok(),
    ) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

#[cfg(test)]
#[path = "document_store/tests.rs"]
mod tests;
