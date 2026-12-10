//! Document package values, optimistic versioning, and repository failures.

use std::io;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::store::{hex, now_rfc3339};

/// Version-token envelope. Bumped only if the digest set or its meaning
/// changes; an older prefix then fails `decode` and is refused rather than
/// silently compared against a token that means something else.
const TOKEN_PREFIX: &str = "v1";

/// DET-PAP-067: one SHA-256 digest per *separately writable* part of a
/// document — the unit at which a write can actually clobber another.
///
/// Per field, not per document (DD-060). `update` re-reads the stored
/// document and substitutes only the fields it was given, so a title-only
/// write genuinely preserves a body someone else just rewrote. A
/// whole-document comparison would refuse that write even though it discards
/// nothing, and would fire every time a rename raced an assistant turn —
/// often enough that users would learn to dismiss it.
///
/// Derived on demand from stored state and never persisted: nothing can drift
/// out of agreement with it, and no `meta.json` migration is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionToken {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) design: String,
    pub(crate) archived: String,
}

/// A digest is exactly 64 lowercase hex characters. Anything else is not a
/// token this version produced, so it can never be treated as a match.
pub(crate) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl VersionToken {
    pub(crate) fn digest(value: &str) -> String {
        hex(&Sha256::digest(value.as_bytes()))
    }

    /// Derive from stored state. `archived` is digested through its literal
    /// `true`/`false` rendering so the two states differ.
    pub fn derive(meta: &DocumentMeta, body_html: &str) -> Self {
        VersionToken {
            title: Self::digest(&meta.title),
            body: Self::digest(body_html),
            design: Self::digest(&meta.design),
            archived: Self::digest(if meta.archived { "true" } else { "false" }),
        }
    }

    /// The opaque wire form. Clients must not parse, split, or construct it.
    pub fn encode(&self) -> String {
        format!(
            "{TOKEN_PREFIX}:{}:{}:{}:{}",
            self.title, self.body, self.design, self.archived
        )
    }

    /// Parse a client-supplied expectation. Returns `None` for anything that
    /// is not exactly a token this version produced — a malformed expectation
    /// must become a refusal, never an accidental pass.
    pub fn decode(raw: &str) -> Option<Self> {
        let parts: Vec<&str> = raw.split(':').collect();
        if parts.len() != 5 || parts[0] != TOKEN_PREFIX || !parts[1..].iter().all(|p| is_digest(p))
        {
            return None;
        }
        Some(VersionToken {
            title: parts[1].to_string(),
            body: parts[2].to_string(),
            design: parts[3].to_string(),
            archived: parts[4].to_string(),
        })
    }
}

/// Which digests an operation must compare — precisely the fields it writes.
#[derive(Debug, Clone, Copy)]
pub enum WriteFields {
    TitleBody { title: bool, body: bool },
    Design,
    Archived,
}

impl WriteFields {
    /// True when every field this operation writes is unchanged since
    /// `expected` was taken. Fields it does not write are ignored, so
    /// concurrent disjoint writes never obstruct one another.
    pub(crate) fn unchanged(&self, expected: &VersionToken, current: &VersionToken) -> bool {
        match self {
            WriteFields::TitleBody { title, body } => {
                (!title || expected.title == current.title)
                    && (!body || expected.body == current.body)
            }
            WriteFields::Design => expected.design == current.design,
            WriteFields::Archived => expected.archived == current.archived,
        }
    }
}

/// Lock placed on a cloned per-recipient document while waiting for a fill-and-return drop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocumentDropWait {
    pub drop_id: String,
    pub recipient_label: String,
    pub sent_at: String,
    pub edit_mode: String,
    pub expires_ms: u64,
}

/// Summary of the returned fill-and-return drop kept outside the document body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocumentDropReturn {
    pub drop_id: String,
    pub recipient_label: String,
    pub returned_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub entries_count: usize,
    #[serde(default)]
    pub dismissed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentMeta {
    /// Stable, globally-unique document id combined with the node identity
    /// (REQ-PAP-044): `<node8>-<rand>`. The primary key; never changes on rename.
    pub id: String,
    /// The full fingerprint of the node that authored this document — the
    /// authoritative identity binding (REQ-PAP-044, SREQ-PAP-007).
    pub node: String,
    pub title: String,
    pub design: String,
    pub created: String,
    pub modified: String,
    /// Archive-before-delete lifecycle (REQ-PAP-034). Legacy metadata files
    /// without the field load as active.
    #[serde(default)]
    pub archived: bool,
    /// Received originals are preserved read-only. Legacy/local packages are
    /// editable by default (REQ-PAP-077 / DET-PAP-047).
    #[serde(default)]
    pub immutable: bool,
    /// Durable ancestry for received originals and every clone. Presentation of
    /// the graph is deliberately deferred; the edges are not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pedigree: Option<DocumentPedigree>,
    /// REQ-PAP-393 / DET-PAP-393 (issue #1488): the signed hand-overs of this
    /// document's maintenance, oldest first. `node` is the last statement's
    /// target; the id prefix keeps naming the identity that created it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handovers: Vec<crate::handover::HandoverStatement>,
    /// REQ-PAP-077 / REQ-PAP-383 (issues #951, #1960): author-locked parts
    /// inherited by a clone (and any descendant clone). Empty on originals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherited_locks: Vec<crate::reader_access::InheritedLock>,
    /// REQ-PAP-453 (issue #2104): active waiting-for-fill-in lock on a cloned copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_drop: Option<DocumentDropWait>,
    /// REQ-PAP-453 (issue #2104): returned drop metadata surfaced outside document HTML.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returned_drop: Option<DocumentDropReturn>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PedigreeRoot {
    pub node: String,
    pub document_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    pub content_hash: String,
    /// REQ-PAP-394 (issue #1488): for a received version signed by a later
    /// maintainer, the identity that created the document line. `node` stays
    /// the signer of this exact version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

impl PedigreeRoot {
    /// The author whose document line this version belongs to.
    pub fn line_author(&self) -> &str {
        self.line.as_deref().unwrap_or(&self.node)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PedigreeParent {
    pub document_id: String,
    pub node: String,
    pub title: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocumentPedigree {
    pub schema: u32,
    pub relation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<PedigreeParent>,
    pub root: PedigreeRoot,
    pub recorded_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    #[serde(flatten)]
    pub meta: DocumentMeta,
    pub body_html: String,
    /// Exact signed bytes for immutable received packages. They render in the
    /// opaque-origin canvas and remain independently verifiable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_html: Option<String>,
}

/// One turn of the authoring dialog, stored in the document package
/// (DET-PAP-017, REQ-PAP-DM-002).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatTurn {
    pub role: String,
    pub text: String,
    pub timestamp: String,
    /// REQ-PAP-109 / DET-PAP-078: the stable code for a Papyrus-authored
    /// condition, stored beside the English `text` so the log still reads in
    /// the user's language when it is re-rendered from history. Additive and
    /// omitted when absent, so a history written before this field loads
    /// unchanged and re-serializes without inventing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    /// REQ-PAP-194 / DET-PAP-174: the non-sensitive concrete OpenAI route
    /// chosen for this assistant turn. Additive for legacy histories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<crate::llm::ModelRoute>,
    /// Provider-stated, honestly aggregated usage for this terminal assistant
    /// turn. Additive for legacy histories; `None` means Papyrus did not have
    /// complete measurements and therefore persisted no partial total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
    /// REQ-PAP-DM-002 / DET-PAP-017 (issue #934): whether the dialog turn this
    /// assistant reply ends changed the document. Additive: user turns,
    /// helper-composed notes and histories written before it carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    /// REQ-PAP-402 / DET-PAP-404 (issue #1597): `Some(true)` only on the
    /// failure turn of a temporary failure, so Try again survives a reload.
    /// Additive: every other turn and older histories carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// REQ-PAP-422 / DET-PAP-427 (issue #1702): the delivery plan this turn
    /// carried out, with each step's outcome, so the plan is shown again after
    /// reopening and Continue can resume it. Additive: every other turn and
    /// older histories carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<DeliveryPlan>,
    /// REQ-PAP-356 / DET-PAP-349 (issue #1933): structured library documents
    /// and folders presented by this Library assistant turn. Additive: every
    /// other turn and older histories carry `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_items: Option<LibraryPresentation>,
    /// REQ-PAP-458 / DET-PAP-481 (issue #2186): structured clarifying-question
    /// exchanges resolved during this turn, omitted when empty so legacy
    /// histories deserialize unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<QuestionExchange>,
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): server-derived target reference
    /// for an inline comment or style comment turn. Additive for legacy histories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_reference: Option<CommentReference>,
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): server-validated `@`-mentions
    /// attached to this user turn. Additive for legacy histories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<ChatTurnMention>,
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): activated `/`-command skill
    /// names invoked by this user turn. Additive for legacy histories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
}

impl ChatTurn {
    pub fn now(role: &str, text: &str) -> Self {
        ChatTurn {
            role: role.to_string(),
            text: text.to_string(),
            timestamp: now_rfc3339(),
            notice: None,
            route: None,
            usage: None,
            changed: None,
            retryable: None,
            plan: None,
            library_items: None,
            questions: Vec::new(),
            comment_reference: None,
            mentions: Vec::new(),
            skills: Vec::new(),
        }
    }

    /// REQ-PAP-460 / DET-PAP-484: project this turn's text for model-facing
    /// history recall without altering persisted `ChatTurn.text`.
    pub fn model_history_text(&self) -> String {
        match &self.comment_reference {
            Some(reference) if self.role == "user" => {
                let quote = reference.short_quote(120);
                if quote.is_empty() {
                    self.text.clone()
                } else {
                    format!("[Comment on \"{quote}\"]: {}", self.text)
                }
            }
            _ => self.text.clone(),
        }
    }

    /// A turn whose text Papyrus itself authored: the English stays as the
    /// durable record, the code is what a client localizes (DET-PAP-078).
    pub fn now_with_notice(role: &str, text: &str, notice: &str) -> Self {
        ChatTurn {
            notice: Some(notice.to_string()),
            ..ChatTurn::now(role, text)
        }
    }
}

/// REQ-PAP-402 / DET-PAP-404 (issue #1597): remove a failed attempt that a
/// retry replaces — the last two turns, exactly when they are a user turn and
/// the assistant failure with `failure_timestamp` that was marked temporary.
/// Anything else (a later turn, another failure, a permanent one) is kept.
pub(crate) fn drop_failed_attempt(history: &mut Vec<ChatTurn>, failure_timestamp: &str) -> bool {
    let [.., user, failure] = history.as_slice() else {
        return false;
    };
    let replaceable = user.role == "user"
        && failure.role == "assistant"
        && failure.timestamp == failure_timestamp
        && failure.retryable == Some(true);
    if replaceable {
        history.truncate(history.len() - 2);
    }
    replaceable
}

#[derive(Debug)]
pub enum StoreError {
    InvalidId,
    NotFound,
    Io(io::Error),
    Corrupt(String),
    /// Deletion attempted on an active document (REQ-PAP-034).
    NotArchived(String),
    Immutable(String),
    /// Editing or deletion attempted while awaiting an encrypted fill-and-return response.
    WaitingForDrop(String),
    LockedContent(String),
    HistoryUnavailable(String),
    /// DET-PAP-161: a structurally valid request cannot be applied to the
    /// authoritative JSON object. This is a caller-visible atomic refusal.
    InvalidState(String),
    /// REQ-PAP-176 / DET-PAP-161 (issue #1282): the state as stored would take
    /// the document past its maximum. `available` is the most state the
    /// document can hold beside its current rest.
    StateTooLarge {
        actual: usize,
        available: usize,
    },
    /// REQ-PAP-006 / DET-PAP-008 (issue #1282): the body a write would store
    /// is past the document maximum and larger than the body it replaces.
    DocumentTooLarge {
        actual: usize,
        limit: usize,
    },
    /// REQ-PAP-098: a write was refused because a field it writes changed
    /// since the caller last read the document. Carries the document's current
    /// token so the caller can recover without a second request.
    VersionMismatch {
        current: Box<VersionToken>,
    },
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::InvalidId => write!(f, "invalid document id"),
            StoreError::NotFound => write!(f, "document not found"),
            StoreError::Io(e) => write!(f, "i/o error: {e}"),
            StoreError::Corrupt(what) => write!(f, "corrupt document state: {what}"),
            StoreError::NotArchived(id) => write!(
                f,
                "document '{id}' is not archived — archive it before deleting"
            ),
            StoreError::Immutable(id) => {
                write!(f, "document '{id}' is immutable — clone it before editing")
            }
            StoreError::WaitingForDrop(_) => {
                write!(
                    f,
                    "This document is locked while waiting for a fill-in response. Revoke the fill-in link first."
                )
            }
            StoreError::LockedContent(reason) => write!(f, "{reason}"),
            StoreError::HistoryUnavailable(direction) => {
                write!(f, "no {direction} operation is available")
            }
            StoreError::InvalidState(reason) => write!(f, "invalid document state: {reason}"),
            StoreError::StateTooLarge { actual, available } => write!(
                f,
                "this document's saved state would be {actual} bytes; this document has room for {available}"
            ),
            StoreError::DocumentTooLarge { actual, limit } => write!(
                f,
                "this document would be {actual} bytes; a Papyrus document holds up to {limit}"
            ),
            // States the fact; it does not instruct. The editor performs the
            // recovery itself and asks its own question (DET-PAP-068), so an
            // instruction here would name a step the reader cannot find and
            // no longer needs.
            StoreError::VersionMismatch { .. } => {
                write!(f, "the document changed elsewhere since it was last read")
            }
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

/// REQ-PAP-422 / DET-PAP-427 (issue #1702): a turn's delivery plan as stored
/// with the conversation. Its rules live in `authoring::delivery_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    Pending,
    Working,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub title: String,
    /// Kept in the stored turn so Continue can brief the step again; left out
    /// of the live `plan` event, which shows titles only.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instruction: String,
    pub state: StepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The latest revision added or changed this step.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryPlan {
    /// The author's request the plan delivers; kept in the stored turn so a
    /// Continue briefs the remaining steps with it, left out of the event.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request: String,
    #[serde(default)]
    pub revision: u32,
    pub steps: Vec<PlanStep>,
}

/// REQ-PAP-356 / DET-PAP-349 (issue #1933): a server-resolved document or
/// folder item presented by a Library chat turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentedItemKind {
    Document,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresentedLibraryItem {
    pub kind: PresentedItemKind,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub immutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryPresentation {
    pub identity_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub items: Vec<PresentedLibraryItem>,
    #[serde(default = "default_show_in_library")]
    pub show_in_library: bool,
}

fn default_show_in_library() -> bool {
    true
}

/// REQ-PAP-458 / DET-PAP-481 (issue #2186): settled outcome of one
/// clarifying-question batch posed during a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionExchangeOutcome {
    Answered,
    Skipped,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsweredQuestion {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    #[serde(default)]
    pub skipped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionExchange {
    pub questions: Vec<AnsweredQuestion>,
    pub outcome: QuestionExchangeOutcome,
}

/// REQ-PAP-460 / DET-PAP-484 (issue #2202): server-derived plain-text reference
/// to the element or style preview/card targeted by an inline comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentReference {
    pub quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
}

/// REQ-PAP-460 / DET-PAP-484 (issue #2202): server-validated source mention
/// persisted on a user `ChatTurn`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurnMention {
    pub source_id: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
}

fn valid_comment_anchor(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn clip_normalized_quote(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || max_chars == 0 {
        return String::new();
    }
    let count = normalized.chars().count();
    if count <= max_chars {
        return normalized;
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = normalized.chars().take(keep).collect();
    format!("{prefix}…")
}

impl CommentReference {
    /// Extract a safe, bounded plain-text reference from a `comment_target`
    /// HTML fragment without retaining raw HTML, scripts, or embedded data URLs.
    pub fn from_target_html(target_html: &str) -> Option<Self> {
        use std::cell::RefCell;
        use std::rc::Rc;

        let trimmed = target_html.trim();
        if trimmed.is_empty() {
            return None;
        }

        let root_tag: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let anchor: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let fallback_attr: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let text_buf: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let skip_depth: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));

        let root_tag_el = Rc::clone(&root_tag);
        let anchor_el = Rc::clone(&anchor);
        let fallback_el = Rc::clone(&fallback_attr);
        let skip_el = Rc::clone(&skip_depth);
        let text_el = Rc::clone(&text_buf);

        let _ = lol_html::rewrite_str(
            trimmed,
            lol_html::RewriteStrSettings::new()
                .append_element_content_handler(lol_html::element!(
                    "*",
                    move |el: &mut lol_html::html_content::Element| {
                        let tag = el.tag_name().to_ascii_lowercase();
                        let mut root = root_tag_el.borrow_mut();
                        if root.is_none() {
                            *root = Some(tag.clone());
                            if let Some(a) = el.get_attribute("data-papyrus-anchor") {
                                let clean = a.trim();
                                if valid_comment_anchor(clean) {
                                    *anchor_el.borrow_mut() = Some(clean.to_string());
                                }
                            }
                        }
                        if fallback_el.borrow().is_none() {
                            for attr in ["alt", "aria-label", "title"] {
                                if let Some(val) = el.get_attribute(attr) {
                                    let norm = val.split_whitespace().collect::<Vec<_>>().join(" ");
                                    if !norm.is_empty() {
                                        *fallback_el.borrow_mut() = Some(norm);
                                        break;
                                    }
                                }
                            }
                        }
                        if matches!(tag.as_str(), "script" | "style" | "template" | "noscript") {
                            *skip_el.borrow_mut() += 1;
                            let skip_end = Rc::clone(&skip_el);
                            let _ = el.on_end_tag(Box::new(move |_| {
                                let mut depth = skip_end.borrow_mut();
                                *depth = depth.saturating_sub(1);
                                Ok(())
                            }));
                        }
                        Ok(())
                    }
                ))
                .append_element_content_handler(lol_html::text!("*", move |chunk| {
                    if *skip_depth.borrow() == 0 {
                        let s = chunk.as_str();
                        if !s.is_empty() {
                            let mut buf = text_el.borrow_mut();
                            buf.push_str(s);
                            if chunk.last_in_text_node() {
                                buf.push(' ');
                            }
                        }
                    }
                    Ok(())
                })),
        );

        let tag = root_tag.borrow().clone();
        let text = text_buf.borrow().clone();
        let mut quote = clip_normalized_quote(&text, 240);
        if quote.is_empty() {
            if let Some(attr) = fallback_attr.borrow().as_deref() {
                quote = clip_normalized_quote(attr, 240);
            }
        }
        if quote.is_empty() {
            quote = tag
                .as_deref()
                .map(|t| format!("[{t}]"))
                .unwrap_or_else(|| "[element]".to_string());
        }
        let anchor = anchor.borrow().clone();
        Some(CommentReference {
            quote,
            anchor,
            tag,
            style_id: None,
            style_label: None,
            destination: None,
        })
    }

    pub fn short_quote(&self, max_chars: usize) -> String {
        let cleaned = self.quote.replace('"', "'");
        clip_normalized_quote(&cleaned, max_chars)
    }
}
