//! Private review overlays and signed exact-version review envelopes
//! (REQ-PAP-078, DET-PAP-048).

use crate::library_fs as fs;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use getrandom::fill as random_fill;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ledger::identity::NodeIdentity;
use crate::ledger::proof::{self, Verdict};
use crate::store::{valid_id, DocumentMeta};

pub const REVIEW_ALPN: &[u8] = b"papyrus/review/1";
pub const REVIEW_PROTOCOL: &str = "papyrus/review/1";
pub const REVIEW_SCHEMA: u8 = 1;
pub const MAX_REVIEW_BYTES: usize = 1024 * 1024;
const MAX_COMMENTS_PER_SOURCE: usize = 100;
const MAX_COMMENTS_PER_ENVELOPE: usize = 64;
const MAX_CONTEXT_BYTES: usize = 4096;
const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Debug)]
pub enum ReviewError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "review storage error: {error}"),
            Self::Json(error) => write!(f, "review data error: {error}"),
            Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ReviewError {}
impl From<std::io::Error> for ReviewError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<serde_json::Error> for ReviewError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReviewSource {
    pub author: String,
    pub document_id: String,
    pub version: u64,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewTarget {
    /// DET-PAP-139: the durable passage anchor (`tools::ANCHOR_ATTR`) of the
    /// element commented on. Resolution is a lookup of this and nothing else.
    ///
    /// Defaulted rather than required (issue #362): a store written before this
    /// design holds `selector`/`digest` instead, and requiring the field made
    /// one such row answer 500 for every request, permanently. The superseded
    /// `selector` is deliberately *not* aliased into it — that was a positional
    /// path and this is a durable handle, so the resolver would be handed a
    /// value that can never match. An absent anchor is already meaningful:
    /// REQ-PAP-156 resolves it to *passage removed*, which is the honest
    /// reading of a comment written against the older descriptor.
    #[serde(default)]
    pub anchor: String,
    /// SHA-256 of the passage's *normalized text* when the comment was written
    /// (DD-105). It answers only "do the words still say this", which is what
    /// separates `revised` from `unchanged`; it is never a condition of
    /// finding the passage. The superseded design digested the element's
    /// serialized markup, which a live DOM rewrites without a word changing.
    ///
    /// Defaulted for the same reason as `anchor`, and the old `digest` is not
    /// aliased into it for a sharper one: that digest was taken over serialized
    /// markup, so setting it against a normalized-text digest would answer
    /// *unchanged* or *revised* on evidence that means neither.
    #[serde(default)]
    pub content_digest: String,
    pub context: String,
}

/// DD-105: collapse every whitespace run to one space and trim, so that
/// re-indenting, re-tagging, or restyling a passage is not reported as a
/// revision while a changed word is.
pub fn normalize_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDeliveryState {
    Private,
    Sending,
    Delivered,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalReviewComment {
    pub id: String,
    pub document_id: String,
    pub source: ReviewSource,
    pub target: ReviewTarget,
    pub text: String,
    pub created_at: String,
    pub state: ReviewDeliveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope_id: Option<String>,
    /// Issue #1010: the client's id for the save that created this comment, so
    /// a repeated delivery of that save returns this comment instead of a copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvelopeComment {
    pub comment_id: String,
    pub target: ReviewTarget,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewEnvelopePayload {
    pub schema: u8,
    pub protocol: String,
    pub envelope_id: String,
    pub recipient: String,
    pub source: ReviewSource,
    pub commenter: String,
    pub endpoint: String,
    pub comments: Vec<EnvelopeComment>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedReviewEnvelope {
    pub payload: ReviewEnvelopePayload,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedReview {
    pub envelope: SignedReviewEnvelope,
    pub payload_hash: String,
    pub received_at: String,
}

/// DET-PAP-179: workflow state is deliberately outside the signed envelope.
/// Absence from the sidecar means unresolved.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceivedCommentDecisionState {
    Addressed,
    Acknowledged,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedCommentDecision {
    pub envelope_id: String,
    pub comment_id: String,
    pub state: ReceivedCommentDecisionState,
    pub decided_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewActionScope {
    pub envelope_id: String,
    pub comment_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AffectedReviewComment {
    pub envelope_id: String,
    pub comment_id: String,
    pub commenter: String,
    pub text: String,
    pub context: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewActionProposal {
    pub token: String,
    pub source_document_id: String,
    pub scope: ReviewActionScope,
    pub before_token: String,
    pub before_body: String,
    pub before_design: String,
    pub proposed_body: String,
    pub proposed_design: Option<String>,
    pub affected: Vec<AffectedReviewComment>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewActionProposalDraft {
    pub source_document_id: String,
    pub scope: ReviewActionScope,
    pub before_token: String,
    pub before_body: String,
    pub before_design: String,
    pub proposed_body: String,
    pub proposed_design: Option<String>,
    pub affected: Vec<AffectedReviewComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewActionJournal {
    pub source_document_id: String,
    pub scope: ReviewActionScope,
    pub before_body: String,
    pub before_design: String,
    pub after_body: String,
    pub after_design: String,
}

#[derive(Clone)]
pub struct ReviewStore {
    data_root: PathBuf,
    root: PathBuf,
    lock: Arc<Mutex<()>>,
    action_lock: Arc<Mutex<()>>,
}

type ReviewLocks = (Arc<Mutex<()>>, Arc<Mutex<()>>);
type WeakReviewLocks = (Weak<Mutex<()>>, Weak<Mutex<()>>);

// REQ-PAP-090 / DET-PAP-060: retained owner services and recreated transport
// must serialize the same files, including when their root spelling differs.
fn locks_for_review_root(root: PathBuf) -> ReviewLocks {
    static ROOTS: OnceLock<Mutex<BTreeMap<PathBuf, WeakReviewLocks>>> = OnceLock::new();
    let mut roots = ROOTS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .expect("review lock registry poisoned");
    roots
        .retain(|_, (mutation, actions)| mutation.strong_count() > 0 || actions.strong_count() > 0);
    if let Some((mutation, actions)) = roots.get(&root) {
        if let (Some(mutation), Some(actions)) = (mutation.upgrade(), actions.upgrade()) {
            return (mutation, actions);
        }
    }
    let locks = (Arc::new(Mutex::new(())), Arc::new(Mutex::new(())));
    roots.insert(root, (Arc::downgrade(&locks.0), Arc::downgrade(&locks.1)));
    locks
}

impl ReviewStore {
    pub fn new(data_root: &Path) -> Result<Self, ReviewError> {
        let root = data_root.join("reviews");
        fs::create_dir_all(&root)?;
        let (lock, action_lock) = locks_for_review_root(fs::canonicalize(&root)?);
        Ok(Self {
            data_root: data_root.to_path_buf(),
            root,
            lock,
            action_lock,
        })
    }

    fn local_path(&self) -> PathBuf {
        self.root.join("local.json")
    }

    fn received_path(&self) -> PathBuf {
        self.root.join("received.json")
    }

    fn rejected_path(&self) -> PathBuf {
        self.root.join("rejected.json")
    }

    fn decisions_path(&self) -> PathBuf {
        self.root.join("received-decisions.json")
    }

    fn proposals_path(&self) -> PathBuf {
        self.root.join("review-action-proposals.json")
    }

    fn journal_path(&self) -> PathBuf {
        self.root.join("review-action-journal.json")
    }

    pub fn create_local(
        &self,
        document_id: &str,
        source: ReviewSource,
        anchor: &str,
        target_text: &str,
        context: &str,
        text: &str,
    ) -> Result<LocalReviewComment, ReviewError> {
        self.create_local_once(
            document_id,
            source,
            anchor,
            target_text,
            context,
            text,
            None,
        )
        .map(|(comment, _)| comment)
    }

    /// REQ-PAP-078 / DET-PAP-048 (issue #1010): create a local comment at most
    /// once per client `request_id`. A repeat of the same request returns the
    /// stored comment with `false`; reusing the id for a different comment is
    /// refused. Without a request id every call creates a new comment.
    #[allow(clippy::too_many_arguments)]
    pub fn create_local_once(
        &self,
        document_id: &str,
        source: ReviewSource,
        anchor: &str,
        target_text: &str,
        context: &str,
        text: &str,
        request_id: Option<&str>,
    ) -> Result<(LocalReviewComment, bool), ReviewError> {
        if let Some(request_id) = request_id {
            validate_request_id(request_id)?;
        }
        validate_source(&source)?;
        if !valid_id(document_id) {
            return Err(ReviewError::Invalid("invalid review document id".into()));
        }
        let anchor = anchor.trim();
        let context = context.trim();
        let text = text.trim();
        if !crate::tools::valid_anchor(anchor) {
            return Err(ReviewError::Invalid(
                "target anchor must be 16 lowercase hex characters".into(),
            ));
        }
        validate_bounded("target context", context, 1, MAX_CONTEXT_BYTES)?;
        validate_bounded("comment", text, 1, MAX_TEXT_BYTES)?;
        validate_bounded("target text", target_text, 0, MAX_TEXT_BYTES * 2)?;
        let target = ReviewTarget {
            anchor: anchor.to_string(),
            content_digest: sha256_hex(normalize_text(target_text).as_bytes()),
            context: context.to_string(),
        };
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        if let Some(request_id) = request_id {
            if let Some(prior) = comments
                .iter()
                .find(|comment| comment.request_id.as_deref() == Some(request_id))
            {
                if prior.document_id != document_id
                    || prior.source != source
                    || prior.target != target
                    || prior.text != text
                {
                    return Err(ReviewError::Invalid(
                        "this request id was already used for a different review comment".into(),
                    ));
                }
                return Ok((prior.clone(), false));
            }
        }
        if comments
            .iter()
            .filter(|comment| comment.source == source)
            .count()
            >= MAX_COMMENTS_PER_SOURCE
        {
            return Err(ReviewError::Invalid(
                "a received version may have at most 100 review comments".into(),
            ));
        }
        let comment = LocalReviewComment {
            id: random_id()?,
            document_id: document_id.to_string(),
            source,
            target,
            text: text.to_string(),
            created_at: crate::store::now_rfc3339(),
            state: ReviewDeliveryState::Private,
            envelope_id: None,
            request_id: request_id.map(str::to_string),
        };
        comments.push(comment.clone());
        write_json_atomic(&self.local_path(), &comments)?;
        Ok((comment, true))
    }

    pub fn list_local(
        &self,
        source: &ReviewSource,
    ) -> Result<Vec<LocalReviewComment>, ReviewError> {
        validate_source(source)?;
        Ok(
            read_rows_or_default::<LocalReviewComment>(&self.local_path())?
                .into_iter()
                .filter(|comment| &comment.source == source)
                .collect(),
        )
    }

    /// Change only the text of a comment that has not been delivered. The
    /// signed target identity remains stable across edits (DET-PAP-048).
    pub fn update_local_text(
        &self,
        source: &ReviewSource,
        id: &str,
        text: &str,
    ) -> Result<LocalReviewComment, ReviewError> {
        validate_source(source)?;
        validate_hex_id("comment id", id, 32)?;
        let text = text.trim();
        validate_bounded("comment", text, 1, MAX_TEXT_BYTES)?;
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        let comment = comments
            .iter_mut()
            .find(|comment| &comment.source == source && comment.id == id)
            .ok_or_else(|| {
                ReviewError::Invalid("review comment does not exist for this source".into())
            })?;
        if !matches!(
            comment.state,
            ReviewDeliveryState::Private | ReviewDeliveryState::Failed
        ) {
            return Err(ReviewError::Invalid(
                "only private or failed comments can be changed".into(),
            ));
        }
        comment.text = text.to_string();
        let updated = comment.clone();
        write_json_atomic(&self.local_path(), &comments)?;
        Ok(updated)
    }

    /// Remove one local overlay. A delivered envelope held by another node is
    /// intentionally outside this store and cannot be recalled.
    pub fn delete_local(
        &self,
        source: &ReviewSource,
        id: &str,
    ) -> Result<LocalReviewComment, ReviewError> {
        validate_source(source)?;
        validate_hex_id("comment id", id, 32)?;
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        let index = comments
            .iter()
            .position(|comment| &comment.source == source && comment.id == id)
            .ok_or_else(|| {
                ReviewError::Invalid("review comment does not exist for this source".into())
            })?;
        if comments[index].state == ReviewDeliveryState::Sending {
            return Err(ReviewError::Invalid(
                "a comment cannot be deleted while it is sending".into(),
            ));
        }
        let deleted = comments.remove(index);
        write_json_atomic(&self.local_path(), &comments)?;
        Ok(deleted)
    }

    pub fn selected(
        &self,
        source: &ReviewSource,
        ids: &[String],
    ) -> Result<Vec<LocalReviewComment>, ReviewError> {
        validate_selected_ids(ids)?;
        let wanted = ids.iter().cloned().collect::<BTreeSet<_>>();
        let selected = self
            .list_local(source)?
            .into_iter()
            .filter(|comment| wanted.contains(&comment.id))
            .collect::<Vec<_>>();
        if selected.len() != wanted.len() {
            return Err(ReviewError::Invalid(
                "one or more selected review comments do not exist for this source".into(),
            ));
        }
        if selected.iter().any(|comment| {
            !matches!(
                comment.state,
                ReviewDeliveryState::Private | ReviewDeliveryState::Failed
            )
        }) {
            return Err(ReviewError::Invalid(
                "only private or failed comments can be shared".into(),
            ));
        }
        Ok(selected)
    }

    /// Atomically reserve one retryable selection for a single outbound
    /// envelope. Concurrent share requests cannot both observe `private` and
    /// send the same comment independently.
    pub fn claim_for_sending(
        &self,
        source: &ReviewSource,
        ids: &[String],
    ) -> Result<Vec<LocalReviewComment>, ReviewError> {
        validate_source(source)?;
        validate_selected_ids(ids)?;
        let wanted = ids.iter().cloned().collect::<BTreeSet<_>>();
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        let selected = comments
            .iter()
            .filter(|comment| &comment.source == source && wanted.contains(&comment.id))
            .collect::<Vec<_>>();
        if selected.len() != wanted.len() {
            return Err(ReviewError::Invalid(
                "one or more selected review comments do not exist for this source".into(),
            ));
        }
        if selected.iter().any(|comment| {
            !matches!(
                comment.state,
                ReviewDeliveryState::Private | ReviewDeliveryState::Failed
            )
        }) {
            return Err(ReviewError::Invalid(
                "only private or failed comments can be shared".into(),
            ));
        }
        for comment in comments
            .iter_mut()
            .filter(|comment| &comment.source == source && wanted.contains(&comment.id))
        {
            comment.state = ReviewDeliveryState::Sending;
            comment.envelope_id = None;
        }
        write_json_atomic(&self.local_path(), &comments)?;
        Ok(comments
            .into_iter()
            .filter(|comment| &comment.source == source && wanted.contains(&comment.id))
            .collect())
    }

    /// Atomically reserve every eligible comment for one whole-review send.
    pub fn claim_all_for_sending(
        &self,
        source: &ReviewSource,
    ) -> Result<Vec<LocalReviewComment>, ReviewError> {
        validate_source(source)?;
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        let eligible_ids = comments
            .iter()
            .filter(|comment| {
                &comment.source == source
                    && matches!(
                        comment.state,
                        ReviewDeliveryState::Private | ReviewDeliveryState::Failed
                    )
            })
            .map(|comment| comment.id.clone())
            .collect::<BTreeSet<_>>();
        if eligible_ids.is_empty() || eligible_ids.len() > MAX_COMMENTS_PER_ENVELOPE {
            return Err(ReviewError::Invalid(
                "share requires 1 to 64 private or failed review comments".into(),
            ));
        }
        for comment in comments
            .iter_mut()
            .filter(|comment| &comment.source == source && eligible_ids.contains(&comment.id))
        {
            comment.state = ReviewDeliveryState::Sending;
            comment.envelope_id = None;
        }
        write_json_atomic(&self.local_path(), &comments)?;
        Ok(comments
            .into_iter()
            .filter(|comment| &comment.source == source && eligible_ids.contains(&comment.id))
            .collect())
    }

    pub fn set_state(
        &self,
        source: &ReviewSource,
        ids: &[String],
        state: ReviewDeliveryState,
        envelope_id: Option<&str>,
    ) -> Result<Vec<LocalReviewComment>, ReviewError> {
        validate_source(source)?;
        validate_selected_ids(ids)?;
        if let Some(id) = envelope_id {
            validate_hex_id("envelope id", id, 32)?;
        }
        let wanted = ids.iter().cloned().collect::<BTreeSet<_>>();
        let _guard = self.guard()?;
        let mut comments = read_json_or_default::<Vec<LocalReviewComment>>(&self.local_path())?;
        let mut changed = 0usize;
        for comment in comments
            .iter_mut()
            .filter(|comment| &comment.source == source && wanted.contains(&comment.id))
        {
            comment.state = state.clone();
            comment.envelope_id = envelope_id.map(str::to_string);
            changed += 1;
        }
        if changed != wanted.len() {
            return Err(ReviewError::Invalid(
                "review state update did not match every selected comment".into(),
            ));
        }
        write_json_atomic(&self.local_path(), &comments)?;
        Ok(comments
            .into_iter()
            .filter(|comment| &comment.source == source)
            .collect())
    }

    pub fn accept_received(
        &self,
        encoded: &[u8],
        remote_identity: &str,
        local_identity: &str,
    ) -> Result<ReceivedReview, ReviewError> {
        // REQ-PAP-143 / DET-PAP-115: the review channel consults the same
        // per-profile blocklist as the artifact channel. Admission consent is
        // enforced before dispatch; this inner guard keeps blocking first even
        // when the store is exercised directly.
        let peers = crate::p2p::PeerStore::new(self.data_root.clone())
            .map_err(|error| ReviewError::Invalid(error.to_string()))?;
        if peers.is_blocked(remote_identity) {
            return Err(ReviewError::Invalid(crate::p2p::BLOCKED_MSG.into()));
        }
        if encoded.len() > MAX_REVIEW_BYTES {
            return Err(ReviewError::Invalid(
                "review envelope exceeds the 1 MiB limit".into(),
            ));
        }
        let envelope: SignedReviewEnvelope = serde_json::from_slice(encoded)?;
        verify_envelope(&envelope)?;
        if envelope.payload.commenter != remote_identity
            || envelope.payload.endpoint != remote_identity
        {
            return Err(ReviewError::Invalid(
                "review signer does not match the authenticated connection".into(),
            ));
        }
        if envelope.payload.recipient != local_identity {
            return Err(ReviewError::Invalid(
                "review is addressed to a different identity".into(),
            ));
        }
        self.require_exact_source(&envelope.payload.source)?;
        let payload_hash = sha256_hex(&canonical_payload(&envelope.payload)?);
        // Receipt changes the unresolved set inspected by an Address action.
        // Serialize it with decisions and the scoped document coordinator so
        // the conflict set cannot change between inspection and commit.
        let _action_guard = self.action_guard()?;
        let _guard = self.guard()?;
        let mut received = read_json_or_default::<Vec<ReceivedReview>>(&self.received_path())?;
        if let Some(existing) = received.iter().find(|item| {
            item.envelope.payload.commenter == envelope.payload.commenter
                && item.envelope.payload.envelope_id == envelope.payload.envelope_id
        }) {
            if existing.payload_hash != payload_hash {
                return Err(ReviewError::Invalid(
                    "review envelope id was reused with different content".into(),
                ));
            }
            return Ok(existing.clone());
        }
        let item = ReceivedReview {
            envelope,
            payload_hash,
            received_at: crate::store::now_rfc3339(),
        };
        received.push(item.clone());
        write_json_atomic(&self.received_path(), &received)?;
        Ok(item)
    }

    /// Accept a Store decline review unless the publisher already discarded it
    /// locally via `reject_received` (issue #1852, DET-PAP-422).
    pub fn accept_store_received(
        &self,
        encoded: &[u8],
        remote_identity: &str,
        local_identity: &str,
    ) -> Result<bool, ReviewError> {
        if encoded.len() <= MAX_REVIEW_BYTES {
            if let Ok(envelope) = serde_json::from_slice::<SignedReviewEnvelope>(encoded) {
                verify_envelope(&envelope)?;
                if envelope.payload.commenter != remote_identity
                    || envelope.payload.endpoint != remote_identity
                {
                    return Err(ReviewError::Invalid(
                        "review signer does not match the authenticated connection".into(),
                    ));
                }
                if envelope.payload.recipient != local_identity {
                    return Err(ReviewError::Invalid(
                        "review is addressed to a different identity".into(),
                    ));
                }
                let _guard = self.guard()?;
                let rejected = read_json_or_default::<BTreeSet<String>>(&self.rejected_path())?;
                if rejected.contains(&envelope.payload.envelope_id) {
                    return Ok(false);
                }
            }
        }
        self.accept_received(encoded, remote_identity, local_identity)?;
        Ok(true)
    }

    pub fn list_received(&self) -> Result<Vec<ReceivedReview>, ReviewError> {
        read_rows_or_default(&self.received_path())
    }

    pub fn received(&self, envelope_id: &str) -> Result<ReceivedReview, ReviewError> {
        validate_hex_id("envelope id", envelope_id, 32)?;
        self.list_received()?
            .into_iter()
            .find(|item| item.envelope.payload.envelope_id == envelope_id)
            .ok_or_else(|| ReviewError::Invalid("received review not found".into()))
    }

    /// Permanently discard one pending received review and all receiver-local
    /// state scoped to it. Signed document bytes and the sender's copy are not
    /// part of this store and are intentionally untouched.
    pub fn reject_received(&self, envelope_id: &str) -> Result<ReceivedReview, ReviewError> {
        validate_hex_id("envelope id", envelope_id, 32)?;
        let _action_guard = self.action_guard()?;
        let _guard = self.guard()?;
        if self.journal_path().exists() {
            return Err(ReviewError::Invalid(
                "a review action is still being recovered".into(),
            ));
        }

        let mut received = read_json_or_default::<Vec<ReceivedReview>>(&self.received_path())?;
        let index = received
            .iter()
            .position(|item| item.envelope.payload.envelope_id == envelope_id)
            .ok_or_else(|| ReviewError::Invalid("received review not found".into()))?;
        let rejected = received.remove(index);

        let mut decisions =
            read_json_or_default::<Vec<ReceivedCommentDecision>>(&self.decisions_path())?;
        decisions.retain(|decision| decision.envelope_id != envelope_id);
        let mut proposals =
            read_json_or_default::<Vec<ReviewActionProposal>>(&self.proposals_path())?;
        proposals.retain(|proposal| proposal.scope.envelope_id != envelope_id);

        // Auxiliary state is committed first. A crash can therefore leave only
        // less local workflow state, never a dangling decision/proposal for a
        // review whose signed envelope has already disappeared.
        write_json_atomic(&self.proposals_path(), &proposals)?;
        write_json_atomic(&self.decisions_path(), &decisions)?;
        let mut rejected_ids = read_json_or_default::<BTreeSet<String>>(&self.rejected_path())?;
        rejected_ids.insert(envelope_id.to_string());
        write_json_atomic(&self.rejected_path(), &rejected_ids)?;
        write_json_atomic(&self.received_path(), &received)?;
        Ok(rejected)
    }

    pub fn decisions_for(
        &self,
        envelope_id: &str,
    ) -> Result<Vec<ReceivedCommentDecision>, ReviewError> {
        validate_hex_id("envelope id", envelope_id, 32)?;
        Ok(
            read_rows_or_default::<ReceivedCommentDecision>(&self.decisions_path())?
                .into_iter()
                .filter(|decision| decision.envelope_id == envelope_id)
                .collect(),
        )
    }

    pub fn unresolved_count(&self) -> Result<usize, ReviewError> {
        let decisions = read_rows_or_default::<ReceivedCommentDecision>(&self.decisions_path())?
            .into_iter()
            .map(|item| ((item.envelope_id, item.comment_id), item.state))
            .collect::<BTreeMap<_, _>>();
        Ok(self
            .list_received()?
            .iter()
            .flat_map(|review| {
                let envelope_id = review.envelope.payload.envelope_id.clone();
                review
                    .envelope
                    .payload
                    .comments
                    .iter()
                    .map(move |comment| (envelope_id.clone(), comment.comment_id.clone()))
            })
            .filter(|key| !decisions.contains_key(key))
            .count())
    }

    pub fn decision(
        &self,
        scope: &ReviewActionScope,
    ) -> Result<Option<ReceivedCommentDecisionState>, ReviewError> {
        self.require_received_comment(scope)?;
        Ok(
            read_rows_or_default::<ReceivedCommentDecision>(&self.decisions_path())?
                .into_iter()
                .find(|item| {
                    item.envelope_id == scope.envelope_id && item.comment_id == scope.comment_id
                })
                .map(|item| item.state),
        )
    }

    /// The authenticated UI may acknowledge or reopen. Addressed is reserved
    /// for the document commit coordinator.
    pub fn set_user_decision(
        &self,
        scope: &ReviewActionScope,
        state: Option<ReceivedCommentDecisionState>,
    ) -> Result<(), ReviewError> {
        let _action_guard = self.action_guard()?;
        self.set_user_decision_guarded(scope, state)
    }

    pub(crate) fn set_user_decision_guarded(
        &self,
        scope: &ReviewActionScope,
        state: Option<ReceivedCommentDecisionState>,
    ) -> Result<(), ReviewError> {
        if matches!(state, Some(ReceivedCommentDecisionState::Addressed)) {
            return Err(ReviewError::Invalid(
                "addressed is produced only by a completed document action".into(),
            ));
        }
        self.set_decision(scope, state)
    }

    pub fn mark_addressed(&self, scope: &ReviewActionScope) -> Result<(), ReviewError> {
        let _action_guard = self.action_guard()?;
        self.mark_addressed_guarded(scope)
    }

    pub(crate) fn mark_addressed_guarded(
        &self,
        scope: &ReviewActionScope,
    ) -> Result<(), ReviewError> {
        self.set_decision(scope, Some(ReceivedCommentDecisionState::Addressed))
    }

    fn set_decision(
        &self,
        scope: &ReviewActionScope,
        state: Option<ReceivedCommentDecisionState>,
    ) -> Result<(), ReviewError> {
        self.require_received_comment(scope)?;
        let _guard = self.guard()?;
        let path = self.decisions_path();
        let mut decisions = read_json_or_default::<Vec<ReceivedCommentDecision>>(&path)?;
        decisions.retain(|item| {
            item.envelope_id != scope.envelope_id || item.comment_id != scope.comment_id
        });
        if let Some(state) = state {
            decisions.push(ReceivedCommentDecision {
                envelope_id: scope.envelope_id.clone(),
                comment_id: scope.comment_id.clone(),
                state,
                decided_at: crate::store::now_rfc3339(),
            });
        }
        write_json_atomic(&path, &decisions)
    }

    pub fn affected_unresolved(
        &self,
        source_document_id: &str,
        active: &ReviewActionScope,
        current_body: &str,
        proposed_body: &str,
    ) -> Result<Vec<AffectedReviewComment>, ReviewError> {
        let active_review = self.received(&active.envelope_id)?;
        if active_review.envelope.payload.source.document_id != source_document_id
            || self.decision(active)?.is_some()
        {
            return Err(ReviewError::Invalid(
                "the received comment is not an unresolved comment for this document".into(),
            ));
        }
        let current = crate::tools::anchors(current_body)
            .into_iter()
            .collect::<BTreeSet<_>>();
        let projected = crate::tools::anchor_preserving(current_body, proposed_body);
        let proposed = crate::tools::anchors(&projected)
            .into_iter()
            .collect::<BTreeSet<_>>();
        let decisions = read_rows_or_default::<ReceivedCommentDecision>(&self.decisions_path())?
            .into_iter()
            .map(|item| ((item.envelope_id, item.comment_id), item.state))
            .collect::<BTreeMap<_, _>>();
        let mut affected = Vec::new();
        for review in self.list_received()? {
            if review.envelope.payload.source.document_id != source_document_id {
                continue;
            }
            let envelope_id = &review.envelope.payload.envelope_id;
            for comment in &review.envelope.payload.comments {
                if envelope_id == &active.envelope_id && comment.comment_id == active.comment_id {
                    continue;
                }
                if decisions.contains_key(&(envelope_id.clone(), comment.comment_id.clone())) {
                    continue;
                }
                if current.contains(&comment.target.anchor)
                    && !proposed.contains(&comment.target.anchor)
                {
                    affected.push(AffectedReviewComment {
                        envelope_id: envelope_id.clone(),
                        comment_id: comment.comment_id.clone(),
                        commenter: review.envelope.payload.commenter.clone(),
                        text: comment.text.clone(),
                        context: comment.target.context.clone(),
                    });
                }
            }
        }
        Ok(affected)
    }

    pub fn stage_proposal(
        &self,
        draft: ReviewActionProposalDraft,
    ) -> Result<ReviewActionProposal, ReviewError> {
        if draft.affected.is_empty() {
            return Err(ReviewError::Invalid(
                "a conflict proposal needs an affected comment".into(),
            ));
        }
        let proposal = ReviewActionProposal {
            token: random_id()?,
            source_document_id: draft.source_document_id,
            scope: draft.scope,
            before_token: draft.before_token,
            before_body: draft.before_body,
            before_design: draft.before_design,
            proposed_body: draft.proposed_body,
            proposed_design: draft.proposed_design,
            affected: draft.affected,
            created_at: crate::store::now_rfc3339(),
        };
        let _guard = self.guard()?;
        let path = self.proposals_path();
        let mut proposals = read_json_or_default::<Vec<ReviewActionProposal>>(&path)?;
        proposals.retain(|item| item.scope != proposal.scope);
        proposals.push(proposal.clone());
        if proposals.len() > 32 {
            let remove = proposals.len() - 32;
            proposals.drain(..remove);
        }
        write_json_atomic(&path, &proposals)?;
        Ok(proposal)
    }

    pub fn proposal(&self, token: &str) -> Result<ReviewActionProposal, ReviewError> {
        validate_hex_id("review action token", token, 32)?;
        read_rows_or_default::<ReviewActionProposal>(&self.proposals_path())?
            .into_iter()
            .find(|proposal| proposal.token == token)
            .ok_or_else(|| {
                ReviewError::Invalid("review action proposal is missing or expired".into())
            })
    }

    pub fn remove_proposal(&self, token: &str) -> Result<(), ReviewError> {
        validate_hex_id("review action token", token, 32)?;
        let _guard = self.guard()?;
        let path = self.proposals_path();
        let mut proposals = read_json_or_default::<Vec<ReviewActionProposal>>(&path)?;
        let original = proposals.len();
        proposals.retain(|proposal| proposal.token != token);
        if proposals.len() == original {
            return Err(ReviewError::Invalid(
                "review action proposal is missing or expired".into(),
            ));
        }
        write_json_atomic(&path, &proposals)
    }

    pub fn begin_journal(&self, journal: &ReviewActionJournal) -> Result<(), ReviewError> {
        let _guard = self.guard()?;
        if self.journal_path().exists() {
            return Err(ReviewError::Invalid(
                "another review action is still being recovered".into(),
            ));
        }
        write_json_atomic(&self.journal_path(), journal)
    }

    pub fn journal(&self) -> Result<Option<ReviewActionJournal>, ReviewError> {
        if !self.journal_path().exists() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&fs::read(
            self.journal_path(),
        )?)?))
    }

    pub fn clear_journal(&self) -> Result<(), ReviewError> {
        let _guard = self.guard()?;
        match fs::remove_file(self.journal_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    fn require_received_comment(
        &self,
        scope: &ReviewActionScope,
    ) -> Result<EnvelopeComment, ReviewError> {
        validate_hex_id("envelope id", &scope.envelope_id, 32)?;
        validate_hex_id("comment id", &scope.comment_id, 32)?;
        self.received(&scope.envelope_id)?
            .envelope
            .payload
            .comments
            .into_iter()
            .find(|comment| comment.comment_id == scope.comment_id)
            .ok_or_else(|| ReviewError::Invalid("received review comment not found".into()))
    }

    pub fn exact_source_html(&self, source: &ReviewSource) -> Result<String, ReviewError> {
        self.require_exact_source(source)
    }

    fn require_exact_source(&self, source: &ReviewSource) -> Result<String, ReviewError> {
        validate_source(source)?;
        let package = self.data_root.join("documents").join(&source.document_id);
        // Issue #1236: published artifacts are named by their ledger index,
        // while a review names the document version the reader saw. They are
        // equal only for an author's first publication, so the named file is
        // a fast path and every other publication of this document is
        // matched by its verified tuple.
        let published = package.join("published");
        let named = published.join(format!("{}.html", source.version));
        if named.is_file() {
            let bytes = fs::read(&named)?;
            if require_artifact_tuple(&bytes, source).is_ok() {
                return String::from_utf8(bytes)
                    .map_err(|_| ReviewError::Invalid("review source is not UTF-8".into()));
            }
        }
        if published.is_dir() {
            for entry in fs::read_dir(&published)? {
                let path = entry?.path();
                if path == named || path.extension().and_then(|ext| ext.to_str()) != Some("html") {
                    continue;
                }
                let bytes = fs::read(&path)?;
                if require_artifact_tuple(&bytes, source).is_ok() {
                    return String::from_utf8(bytes)
                        .map_err(|_| ReviewError::Invalid("review source is not UTF-8".into()));
                }
            }
        }
        // A recipient can receive a review only for an authored version, but
        // accepting an immutable package here keeps restart/migration behavior
        // deterministic and is useful to verification fixtures.
        for entry in fs::read_dir(self.data_root.join("documents"))? {
            let dir = entry?.path();
            let meta_path = dir.join("meta.json");
            if !meta_path.is_file() {
                continue;
            }
            let meta: DocumentMeta = serde_json::from_slice(&fs::read(meta_path)?)?;
            let matches = meta.immutable
                && meta.pedigree.as_ref().is_some_and(|pedigree| {
                    pedigree.root.node == source.author
                        && pedigree.root.document_id == source.document_id
                        && pedigree.root.version == Some(source.version)
                        && pedigree.root.content_hash == source.content_hash
                });
            if matches {
                let bytes = fs::read(dir.join("received.html"))?;
                require_artifact_tuple(&bytes, source)?;
                return String::from_utf8(bytes)
                    .map_err(|_| ReviewError::Invalid("review source is not UTF-8".into()));
            }
        }
        Err(ReviewError::Invalid(
            "the exact reviewed source version is not available".into(),
        ))
    }

    fn guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, ReviewError> {
        self.lock
            .lock()
            .map_err(|_| ReviewError::Invalid("review store lock poisoned".into()))
    }

    pub(crate) fn action_guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, ReviewError> {
        self.action_lock
            .lock()
            .map_err(|_| ReviewError::Invalid("review action lock poisoned".into()))
    }
}

impl SignedReviewEnvelope {
    pub fn sign(
        payload: ReviewEnvelopePayload,
        identity: &NodeIdentity,
    ) -> Result<Self, ReviewError> {
        validate_payload(&payload)?;
        if payload.commenter != identity.fingerprint() || payload.endpoint != identity.fingerprint()
        {
            return Err(ReviewError::Invalid(
                "review commenter/endpoint must match the signing identity".into(),
            ));
        }
        let signature = hex_encode(&identity.sign(&canonical_payload(&payload)?).to_bytes());
        Ok(Self { payload, signature })
    }

    pub fn encode(&self) -> Result<Vec<u8>, ReviewError> {
        verify_envelope(self)?;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_REVIEW_BYTES {
            return Err(ReviewError::Invalid(
                "review envelope exceeds the 1 MiB limit".into(),
            ));
        }
        Ok(bytes)
    }
}

pub fn verify_envelope(envelope: &SignedReviewEnvelope) -> Result<(), ReviewError> {
    validate_payload(&envelope.payload)?;
    let public = hex_decode_fixed::<32>(&envelope.payload.commenter, "commenter fingerprint")?;
    let signature = hex_decode_fixed::<64>(&envelope.signature, "review signature")?;
    let key = VerifyingKey::from_bytes(&public)
        .map_err(|_| ReviewError::Invalid("review commenter key is invalid".into()))?;
    key.verify(
        &canonical_payload(&envelope.payload)?,
        &Signature::from_bytes(&signature),
    )
    .map_err(|_| ReviewError::Invalid("review signature is invalid".into()))
}

pub fn source_from_meta(meta: &DocumentMeta) -> Result<ReviewSource, ReviewError> {
    if !meta.immutable {
        return Err(ReviewError::Invalid(
            "review comments require an immutable received document".into(),
        ));
    }
    let root = &meta
        .pedigree
        .as_ref()
        .ok_or_else(|| ReviewError::Invalid("received document has no signed pedigree".into()))?
        .root;
    let version = root
        .version
        .ok_or_else(|| ReviewError::Invalid("received document has no signed version".into()))?;
    let source = ReviewSource {
        author: root.node.clone(),
        document_id: root.document_id.clone(),
        version,
        content_hash: root.content_hash.clone(),
    };
    validate_source(&source)?;
    Ok(source)
}

pub fn new_envelope_payload(
    source: ReviewSource,
    recipient: String,
    commenter: String,
    endpoint: String,
    comments: &[LocalReviewComment],
) -> Result<ReviewEnvelopePayload, ReviewError> {
    let payload = ReviewEnvelopePayload {
        schema: REVIEW_SCHEMA,
        protocol: REVIEW_PROTOCOL.to_string(),
        envelope_id: random_id()?,
        recipient,
        source,
        commenter,
        endpoint,
        comments: comments
            .iter()
            .map(|comment| EnvelopeComment {
                comment_id: comment.id.clone(),
                target: comment.target.clone(),
                text: comment.text.clone(),
            })
            .collect(),
        created_at: crate::store::now_rfc3339(),
    };
    validate_payload(&payload)?;
    Ok(payload)
}

fn validate_payload(payload: &ReviewEnvelopePayload) -> Result<(), ReviewError> {
    if payload.schema != REVIEW_SCHEMA || payload.protocol != REVIEW_PROTOCOL {
        return Err(ReviewError::Invalid(
            "unsupported review envelope version".into(),
        ));
    }
    validate_hex_id("envelope id", &payload.envelope_id, 32)?;
    validate_fingerprint("recipient", &payload.recipient)?;
    validate_fingerprint("commenter", &payload.commenter)?;
    validate_fingerprint("endpoint", &payload.endpoint)?;
    if payload.commenter != payload.endpoint {
        return Err(ReviewError::Invalid(
            "review endpoint does not match commenter identity".into(),
        ));
    }
    validate_source(&payload.source)?;
    if payload.source.author != payload.recipient {
        return Err(ReviewError::Invalid(
            "review recipient does not match source author".into(),
        ));
    }
    if payload.comments.is_empty() || payload.comments.len() > MAX_COMMENTS_PER_ENVELOPE {
        return Err(ReviewError::Invalid(
            "a review envelope must contain 1 to 64 comments".into(),
        ));
    }
    let mut ids = BTreeSet::new();
    for comment in &payload.comments {
        validate_hex_id("comment id", &comment.comment_id, 32)?;
        if !ids.insert(&comment.comment_id) {
            return Err(ReviewError::Invalid(
                "review envelope contains a duplicate comment id".into(),
            ));
        }
        validate_target(&comment.target)?;
        validate_bounded("comment", &comment.text, 1, MAX_TEXT_BYTES)?;
    }
    validate_bounded("creation time", &payload.created_at, 1, 128)?;
    Ok(())
}

fn validate_target(target: &ReviewTarget) -> Result<(), ReviewError> {
    // DET-PAP-139: format-checked here and again on receipt of an envelope, so
    // a descriptor that could never resolve is refused at the boundary rather
    // than stored and puzzled over later.
    if !crate::tools::valid_anchor(&target.anchor) {
        return Err(ReviewError::Invalid(
            "target anchor must be 16 lowercase hex characters".into(),
        ));
    }
    validate_hex_id("target content digest", &target.content_digest, 64)?;
    validate_bounded("target context", &target.context, 1, MAX_CONTEXT_BYTES)
}

fn validate_source(source: &ReviewSource) -> Result<(), ReviewError> {
    validate_fingerprint("source author", &source.author)?;
    if !valid_id(&source.document_id) {
        return Err(ReviewError::Invalid("invalid source document id".into()));
    }
    validate_hex_id("source content hash", &source.content_hash, 64)
}

fn validate_selected_ids(ids: &[String]) -> Result<(), ReviewError> {
    if ids.is_empty() || ids.len() > MAX_COMMENTS_PER_ENVELOPE {
        return Err(ReviewError::Invalid(
            "select 1 to 64 review comments".into(),
        ));
    }
    let mut unique = BTreeSet::new();
    for id in ids {
        validate_hex_id("comment id", id, 32)?;
        if !unique.insert(id) {
            return Err(ReviewError::Invalid(
                "selected review comments contain a duplicate id".into(),
            ));
        }
    }
    Ok(())
}

fn require_artifact_tuple(bytes: &[u8], source: &ReviewSource) -> Result<(), ReviewError> {
    let presented = proof::verify_presented(bytes);
    if presented.verdict != Verdict::Verified {
        return Err(ReviewError::Invalid(
            "review source artifact is no longer verified".into(),
        ));
    }
    let entry = presented.entry.expect("verified proof has an entry");
    // Issue #1236: the review names the document version, not the ledger index.
    if entry.author != source.author
        || entry.document_id != source.document_id
        || entry.display_version() != source.version
        || entry.content_hash != source.content_hash
    {
        return Err(ReviewError::Invalid(
            "review source tuple does not match the held artifact".into(),
        ));
    }
    Ok(())
}

fn canonical_payload(payload: &ReviewEnvelopePayload) -> Result<Vec<u8>, ReviewError> {
    let mut bytes = b"papyrus-review-envelope-v1\0".to_vec();
    bytes.extend_from_slice(&serde_json::to_vec(payload)?);
    Ok(bytes)
}

fn random_id() -> Result<String, ReviewError> {
    let mut bytes = [0u8; 16];
    random_fill(&mut bytes)
        .map_err(|error| ReviewError::Invalid(format!("random id generation failed: {error}")))?;
    Ok(hex_encode(&bytes))
}

fn validate_bounded(
    label: &str,
    value: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), ReviewError> {
    if value.len() < minimum || value.len() > maximum {
        Err(ReviewError::Invalid(format!(
            "{label} must be between {minimum} and {maximum} UTF-8 bytes"
        )))
    } else {
        Ok(())
    }
}

fn validate_fingerprint(label: &str, value: &str) -> Result<(), ReviewError> {
    validate_hex_id(label, value, 64)
}

fn validate_hex_id(label: &str, value: &str, length: usize) -> Result<(), ReviewError> {
    if value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(ReviewError::Invalid(format!(
            "{label} must be {length} lowercase hexadecimal characters"
        )))
    }
}

/// Issue #1010: a client save id, such as `crypto.randomUUID()`.
fn validate_request_id(value: &str) -> Result<(), ReviewError> {
    if (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) || byte == b'-')
    {
        Ok(())
    } else {
        Err(ReviewError::Invalid(
            "request id must be 1 to 64 lowercase hexadecimal characters or hyphens".into(),
        ))
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(encoded, "{byte:02x}").expect("hex encoding cannot fail");
    }
    encoded
}

fn hex_decode_fixed<const N: usize>(value: &str, label: &str) -> Result<[u8; N], ReviewError> {
    validate_hex_id(label, value, N * 2)?;
    let mut bytes = [0u8; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|_| ReviewError::Invalid(format!("{label} is invalid")))?;
    }
    Ok(bytes)
}

fn read_json_or_default<T>(path: &Path) -> Result<T, ReviewError>
where
    T: serde::de::DeserializeOwned + Default,
{
    if !path.exists() {
        return Ok(T::default());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// DET-PAP-139 (issue #362): read a stored collection row by row so that one
/// unreadable row costs that row and nothing else.
///
/// This is for the **listing** paths only. Every read-modify-write path keeps
/// `read_json_or_default`, because a write built on a tolerant read would drop
/// the skipped row from the file on the next save — turning a fault that costs
/// one comment's display into one that destroys it. Degrade on read, refuse on
/// write.
fn read_rows_or_default<T>(path: &Path) -> Result<Vec<T>, ReviewError>
where
    T: serde::de::DeserializeOwned,
{
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(path)?;
    // The outer array must still parse; a file that is not a list of things is
    // not a collection with a bad row in it, and guessing at that is worse than
    // saying so.
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&bytes)?;
    let mut kept = Vec::with_capacity(rows.len());
    for (index, row) in rows.into_iter().enumerate() {
        match serde_json::from_value::<T>(row) {
            Ok(value) => kept.push(value),
            Err(error) => eprintln!(
                "papyrus: {} row {index} could not be read and was skipped: {error}",
                path.display()
            ),
        }
    }
    Ok(kept)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), ReviewError> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec_pretty(value)?)?;
    fs::rename(temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn ut_pap_055_owner_review_handles_share_locks_across_transport_recreation() {
        // CONFORMANCE: REQ-PAP-090 / UT-PAP-055
        // COUNTEREXAMPLE: retained document reviews and a recreated peer transport
        // mutate the same owner files under different locks and lose updates.
        let owner = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let retained = super::ReviewStore::new(owner.path()).unwrap();
        let transport = super::ReviewStore::new(&owner.path().join(".")).unwrap();
        let independent = super::ReviewStore::new(other.path()).unwrap();
        let _mutation = retained.lock.lock().unwrap();
        let _action = retained.action_lock.lock().unwrap();
        assert!(transport.lock.try_lock().is_err());
        assert!(transport.action_lock.try_lock().is_err());
        assert!(independent.lock.try_lock().is_ok());
        assert!(independent.action_lock.try_lock().is_ok());
    }

    use super::*;
    use tempfile::TempDir;

    fn source(identity: &NodeIdentity) -> ReviewSource {
        ReviewSource {
            author: identity.fingerprint(),
            document_id: "01234567-source".into(),
            version: 4,
            content_hash: "a".repeat(64),
        }
    }

    fn received_fixture(
        store: &ReviewStore,
        author: &NodeIdentity,
        reviewer: &NodeIdentity,
    ) -> ReceivedReview {
        let payload = ReviewEnvelopePayload {
            schema: REVIEW_SCHEMA,
            protocol: REVIEW_PROTOCOL.into(),
            envelope_id: "e".repeat(32),
            recipient: author.fingerprint(),
            source: source(author),
            commenter: reviewer.fingerprint(),
            endpoint: reviewer.fingerprint(),
            comments: vec![
                EnvelopeComment {
                    comment_id: "1".repeat(32),
                    target: ReviewTarget {
                        anchor: "1111111111111111".into(),
                        content_digest: "a".repeat(64),
                        context: "First passage".into(),
                    },
                    text: "Clarify the first passage".into(),
                },
                EnvelopeComment {
                    comment_id: "2".repeat(32),
                    target: ReviewTarget {
                        anchor: "2222222222222222".into(),
                        content_digest: "b".repeat(64),
                        context: "Second passage".into(),
                    },
                    text: "Keep the second passage".into(),
                },
            ],
            created_at: crate::store::now_rfc3339(),
        };
        let envelope = SignedReviewEnvelope::sign(payload, reviewer).unwrap();
        let item = ReceivedReview {
            payload_hash: sha256_hex(&canonical_payload(&envelope.payload).unwrap()),
            envelope,
            received_at: crate::store::now_rfc3339(),
        };
        write_json_atomic(&store.received_path(), &vec![item.clone()]).unwrap();
        item
    }

    /// CONFORMANCE: REQ-PAP-199 / UT-PAP-226
    /// COUNTEREXAMPLE: a decision rewrites signed evidence, fails to survive a Identifier renumbering must preserve this executable evidence mapping.
    /// restart, or leaves a resolved comment in the unresolved badge count.
    #[test]
    fn ut_pap_226_received_review_decisions_preserve_evidence_and_count_unresolved() {
        let directory = TempDir::new().unwrap();
        let author_dir = TempDir::new().unwrap();
        let reviewer_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let reviewer =
            NodeIdentity::load_or_generate(&reviewer_dir.path().join("node.key")).unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();
        let review = received_fixture(&store, &author, &reviewer);
        let evidence_before = fs::read(store.received_path()).unwrap();
        let first = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: review.envelope.payload.comments[0].comment_id.clone(),
        };
        assert_eq!(store.unresolved_count().unwrap(), 2);
        store
            .set_user_decision(&first, Some(ReceivedCommentDecisionState::Acknowledged))
            .unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 1);
        assert_eq!(
            store.decision(&first).unwrap(),
            Some(ReceivedCommentDecisionState::Acknowledged)
        );
        store.set_user_decision(&first, None).unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 2);
        store.mark_addressed(&first).unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 1);
        assert!(store
            .set_user_decision(&first, Some(ReceivedCommentDecisionState::Addressed))
            .is_err());
        let restarted = ReviewStore::new(directory.path()).unwrap();
        assert_eq!(
            restarted.decision(&first).unwrap(),
            Some(ReceivedCommentDecisionState::Addressed)
        );
        assert_eq!(fs::read(store.received_path()).unwrap(), evidence_before);

        let second = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: review.envelope.payload.comments[1].comment_id.clone(),
        };
        store
            .set_user_decision(&second, Some(ReceivedCommentDecisionState::Acknowledged))
            .unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 0);
        let unknown = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: "f".repeat(32),
        };
        assert!(store
            .set_user_decision(&unknown, Some(ReceivedCommentDecisionState::Acknowledged))
            .is_err());
        assert_eq!(store.unresolved_count().unwrap(), 0);

        let mut payload = review.envelope.payload.clone();
        payload.envelope_id = "a".repeat(32);
        let additional = SignedReviewEnvelope::sign(payload, &reviewer).unwrap();
        let additional = ReceivedReview {
            payload_hash: sha256_hex(&canonical_payload(&additional.payload).unwrap()),
            envelope: additional,
            received_at: crate::store::now_rfc3339(),
        };
        let mut received = store.list_received().unwrap();
        received.push(additional);
        write_json_atomic(&store.received_path(), &received).unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 2);
        store.set_user_decision(&first, None).unwrap();
        assert_eq!(store.unresolved_count().unwrap(), 3);
    }

    /// CONFORMANCE: REQ-PAP-229 / UT-PAP-436
    /// COUNTEREXAMPLE: rejecting one pending review leaves its receiver-local
    /// decision/proposal behind, removes a sibling, or mutates while a review
    /// recovery journal is active.
    #[test]
    fn ut_pap_263_reject_received_removes_only_scoped_receiver_state() {
        let directory = TempDir::new().unwrap();
        let author_dir = TempDir::new().unwrap();
        let reviewer_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let reviewer =
            NodeIdentity::load_or_generate(&reviewer_dir.path().join("node.key")).unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();
        let review = received_fixture(&store, &author, &reviewer);
        let scope = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: review.envelope.payload.comments[0].comment_id.clone(),
        };
        store
            .set_user_decision(&scope, Some(ReceivedCommentDecisionState::Acknowledged))
            .unwrap();
        let proposal = store
            .stage_proposal(ReviewActionProposalDraft {
                source_document_id: review.envelope.payload.source.document_id.clone(),
                scope: scope.clone(),
                before_token: "before-token".into(),
                before_body: "<p>before</p>".into(),
                before_design: "plain".into(),
                proposed_body: "<p>after</p>".into(),
                proposed_design: Some("plain".into()),
                affected: vec![AffectedReviewComment {
                    envelope_id: scope.envelope_id.clone(),
                    comment_id: review.envelope.payload.comments[1].comment_id.clone(),
                    commenter: review.envelope.payload.commenter.clone(),
                    text: "Keep the second passage".into(),
                    context: "Second passage".into(),
                }],
            })
            .unwrap();

        fs::write(store.journal_path(), b"occupied").unwrap();
        assert!(store.reject_received(&scope.envelope_id).is_err());
        assert_eq!(store.list_received().unwrap().len(), 1);
        assert_eq!(store.decisions_for(&scope.envelope_id).unwrap().len(), 1);
        assert!(store.proposal(&proposal.token).is_ok());
        fs::remove_file(store.journal_path()).unwrap();

        let rejected = store.reject_received(&scope.envelope_id).unwrap();
        assert_eq!(rejected.envelope.payload.envelope_id, scope.envelope_id);
        assert!(store.list_received().unwrap().is_empty());
        assert!(store.decisions_for(&scope.envelope_id).unwrap().is_empty());
        assert!(store.proposal(&proposal.token).is_err());
        assert!(store.reject_received(&scope.envelope_id).is_err());
        assert!(store.list_received().unwrap().is_empty());
    }

    /// CONFORMANCE: REQ-PAP-201 / UT-PAP-227
    /// COUNTEREXAMPLE: conflict staging mutates a decision, omits an affected
    /// unresolved anchor, permits a concurrent decision to change that set,
    /// or fails to retain the exact proposed document.
    #[test]
    fn ut_pap_227_review_action_conflicts_are_staged_and_recover_atomically() {
        let directory = TempDir::new().unwrap();
        let author_dir = TempDir::new().unwrap();
        let reviewer_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let reviewer =
            NodeIdentity::load_or_generate(&reviewer_dir.path().join("node.key")).unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();
        let review = received_fixture(&store, &author, &reviewer);
        let active = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: review.envelope.payload.comments[0].comment_id.clone(),
        };
        let current = "<p data-papyrus-anchor=\"1111111111111111\">First</p><p data-papyrus-anchor=\"2222222222222222\">Second</p>";
        let proposed = "<p data-papyrus-anchor=\"1111111111111111\">Clearer first</p>";
        let affected = store
            .affected_unresolved("01234567-source", &active, current, proposed)
            .unwrap();
        assert_eq!(affected.len(), 1);
        assert_eq!(affected[0].comment_id, "2".repeat(32));
        assert_eq!(affected[0].context, "Second passage");
        let second = ReviewActionScope {
            envelope_id: review.envelope.payload.envelope_id.clone(),
            comment_id: review.envelope.payload.comments[1].comment_id.clone(),
        };
        store
            .set_user_decision(&second, Some(ReceivedCommentDecisionState::Acknowledged))
            .unwrap();
        assert!(store
            .affected_unresolved("01234567-source", &active, current, proposed)
            .unwrap()
            .is_empty());
        store.set_user_decision(&second, None).unwrap();
        assert_eq!(store.decision(&active).unwrap(), None);
        assert!(store
            .stage_proposal(ReviewActionProposalDraft {
                source_document_id: "01234567-source".into(),
                scope: active.clone(),
                before_token: "opaque-before".into(),
                before_body: current.into(),
                before_design: "Paper".into(),
                proposed_body: proposed.into(),
                proposed_design: None,
                affected: Vec::new(),
            })
            .is_err());
        let proposal = store
            .stage_proposal(ReviewActionProposalDraft {
                source_document_id: "01234567-source".into(),
                scope: active.clone(),
                before_token: "opaque-before".into(),
                before_body: current.into(),
                before_design: "Paper".into(),
                proposed_body: proposed.into(),
                proposed_design: None,
                affected: affected.clone(),
            })
            .unwrap();
        assert_eq!(
            store.proposal(&proposal.token).unwrap().proposed_body,
            proposed
        );
        assert_eq!(store.unresolved_count().unwrap(), 2);

        let action_guard = store.action_guard().unwrap();
        let concurrent_store = store.clone();
        let concurrent_scope = second.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            concurrent_store
                .set_user_decision(
                    &concurrent_scope,
                    Some(ReceivedCommentDecisionState::Acknowledged),
                )
                .unwrap();
            done_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(matches!(
            done_rx.recv_timeout(std::time::Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        drop(action_guard);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        handle.join().unwrap();
        store.set_user_decision(&second, None).unwrap();

        let journal = ReviewActionJournal {
            source_document_id: "01234567-source".into(),
            scope: active,
            before_body: current.into(),
            before_design: "Paper".into(),
            after_body: proposed.into(),
            after_design: "Paper".into(),
        };
        store.begin_journal(&journal).unwrap();
        assert_eq!(store.journal().unwrap(), Some(journal));
        store.clear_journal().unwrap();
        assert!(store.journal().unwrap().is_none());
    }

    /// UT-PAP-175 (traces to DET-PAP-139): the stored and transmitted shape is
    /// the anchor and a text digest — and the removed fields are gone, not
    /// merely unused.
    #[test]
    fn ut_pap_175_the_target_is_an_anchor_and_a_text_digest() {
        let directory = TempDir::new().unwrap();
        let author_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();
        let src = source(&author);

        let comment = store
            .create_local(
                "01234567-received",
                src.clone(),
                "0123456789abcdef",
                "  Review   me  ",
                "Review me",
                "Please clarify.",
            )
            .unwrap();
        assert_eq!(comment.target.anchor, "0123456789abcdef");
        assert_eq!(
            comment.target.content_digest,
            sha256_hex(normalize_text("Review me").as_bytes()),
            "the digest is taken over normalized text, not the raw capture"
        );
        assert_eq!(comment.target.context, "Review me");

        // The superseded fields are gone from the serialized shape, so nothing
        // can quietly go on resolving by position or by serialized markup.
        let json = serde_json::to_string(&comment.target).unwrap();
        assert!(!json.contains("selector"), "no positional selector: {json}");
        assert!(
            !json.contains("target_html"),
            "no serialized markup: {json}"
        );
        assert!(
            json.contains("content_digest"),
            "and the new shape is present"
        );

        // Refused at the boundary — on capture, and again on receipt.
        for bad in [
            "",
            "0123456789ABCDEF",
            "0123456789abcde",
            "0123456789abcdefg",
            "zzzzzzzzzzzzzzzz",
        ] {
            assert!(
                store
                    .create_local("01234567-received", src.clone(), bad, "x", "x", "x")
                    .is_err(),
                "malformed anchor must be refused: {bad:?}"
            );
            assert!(
                validate_target(&ReviewTarget {
                    anchor: bad.to_string(),
                    content_digest: "a".repeat(64),
                    context: "x".into(),
                })
                .is_err(),
                "and refused again on receipt: {bad:?}"
            );
        }
        assert!(
            validate_target(&ReviewTarget {
                anchor: "0123456789abcdef".into(),
                content_digest: "nothex".into(),
                context: "x".into(),
            })
            .is_err(),
            "a malformed digest is refused too"
        );
    }

    /// UT-PAP-176 (traces to DET-PAP-139, DD-105): the digest must answer "did
    /// the words change", not "did the markup change" — it is the only thing
    /// separating `unchanged` from `revised`.
    #[test]
    fn ut_pap_176_normalization_tracks_the_words_and_nothing_else() {
        let digest = |text: &str| sha256_hex(normalize_text(text).as_bytes());
        let base = digest("The quick brown fox");
        for same in [
            "The quick brown fox",
            "  The quick brown fox  ",
            "The   quick\n\tbrown   fox",
            "\nThe quick brown fox\n",
        ] {
            assert_eq!(digest(same), base, "whitespace is not a revision: {same:?}");
        }
        for different in [
            "The quick brown dog",
            "The quick brown fox jumps",
            "The brown fox",
            "the quick brown fox",
        ] {
            assert_ne!(digest(different), base, "a changed word is: {different:?}");
        }
        // Multibyte text normalizes over UTF-8, not UTF-16 code units.
        assert_eq!(digest("Ünïcode  –  好"), digest("Ünïcode – 好"));
        assert_ne!(digest("Ünïcode – 好"), digest("Unicode – 好"));
    }

    /// UT-PAP-692 (DET-PAP-048, issue #1010): one comment per save request.
    #[test]
    fn ut_pap_692_one_comment_per_save_request() {
        // CONFORMANCE: REQ-PAP-078 / UT-PAP-692
        // COUNTEREXAMPLE: a repeated save request mints a second id and the
        // source lists two identical comments.
        let directory = TempDir::new().unwrap();
        let author_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let review_source = source(&author);
        let store = ReviewStore::new(directory.path()).unwrap();
        let request = "3f2b8c1e-5a4d-4e6f-9b7a-0c1d2e3f4a5b";
        let save = |store: &ReviewStore, request: Option<&str>, text: &str| {
            store.create_local_once(
                "01234567-received",
                review_source.clone(),
                "1111111111111111",
                "Exact target",
                "Exact target",
                text,
                request,
            )
        };

        let (first, created) = save(&store, Some(request), "Please clarify this.").unwrap();
        assert!(created);
        assert_eq!(first.request_id.as_deref(), Some(request));
        let (again, created) = save(&store, Some(request), "  Please clarify this.  ").unwrap();
        assert!(!created, "a repeated save request is not a new comment");
        assert_eq!(again, first, "the stored comment is returned unchanged");
        assert_eq!(
            store.list_local(&review_source).unwrap(),
            vec![first.clone()]
        );

        // The request id is persisted: a store reopened over the same data
        // still recognises the repeat.
        let reopened = ReviewStore::new(directory.path()).unwrap();
        let (after_reopen, created) =
            save(&reopened, Some(request), "Please clarify this.").unwrap();
        assert!(!created);
        assert_eq!(after_reopen, first);
        assert_eq!(reopened.list_local(&review_source).unwrap().len(), 1);

        // The same request id for a different comment is refused, unwritten.
        let conflict = save(&store, Some(request), "Something else entirely.").unwrap_err();
        assert!(conflict.to_string().contains("already used"), "{conflict}");
        for bad in ["", "NOT-HEX", &"a".repeat(65)] {
            assert!(
                save(&store, Some(bad), "Please clarify this.").is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(
            store.list_local(&review_source).unwrap(),
            vec![first.clone()]
        );

        // A different request id is a different save, even with the same words.
        let (second, created) = save(
            &store,
            Some("0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"),
            "Please clarify this.",
        )
        .unwrap();
        assert!(created);
        assert_ne!(second.id, first.id);
        // Without a request id each call still creates its own comment.
        let (third, created) = save(&store, None, "Please clarify this.").unwrap();
        assert!(created);
        assert_eq!(third.request_id, None);
        assert_eq!(store.list_local(&review_source).unwrap().len(), 3);
    }

    /// UT-PAP-055 (DET-PAP-048): every payload field is signed and bounded.
    #[test]
    fn ut_pap_055_signatures_bounds_and_local_state() {
        let directory = TempDir::new().unwrap();
        let reviewer = NodeIdentity::load_or_generate(&directory.path().join("node.key")).unwrap();
        let author_dir = TempDir::new().unwrap();
        let author = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();
        let review_source = source(&author);
        let comment = store
            .create_local(
                "01234567-received",
                review_source.clone(),
                "1111111111111111",
                "Exact target",
                "Exact target",
                "Please clarify this.",
            )
            .unwrap();
        let second = store
            .create_local(
                "01234567-received",
                review_source.clone(),
                "2222222222222222",
                "Second target",
                "Second target",
                "Move this proof point earlier.",
            )
            .unwrap();
        assert_eq!(comment.state, ReviewDeliveryState::Private);
        let ordered = store.list_local(&review_source).unwrap();
        assert_eq!(
            ordered.iter().map(|item| &item.id).collect::<Vec<_>>(),
            vec![&comment.id, &second.id]
        );
        let updated = store
            .update_local_text(&review_source, &comment.id, "Please make this clearer.")
            .unwrap();
        assert_eq!(updated.id, comment.id);
        assert_eq!(updated.target, comment.target);
        assert_eq!(updated.created_at, comment.created_at);
        assert_eq!(updated.text, "Please make this clearer.");
        let deleted = store.delete_local(&review_source, &second.id).unwrap();
        assert_eq!(deleted, second);
        let second = store
            .create_local(
                "01234567-received",
                review_source.clone(),
                "2222222222222222",
                "Second target",
                "Second target",
                "Move this proof point earlier.",
            )
            .unwrap();
        let selected = store.claim_all_for_sending(&review_source).unwrap();
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].id, comment.id);
        assert_eq!(selected[1].id, second.id);
        let payload = new_envelope_payload(
            review_source.clone(),
            author.fingerprint(),
            reviewer.fingerprint(),
            reviewer.fingerprint(),
            &selected,
        )
        .unwrap();
        let envelope = SignedReviewEnvelope::sign(payload, &reviewer).unwrap();
        verify_envelope(&envelope).unwrap();
        let mut changed = envelope.clone();
        changed.payload.comments[0].text.push('!');
        assert!(verify_envelope(&changed).is_err());

        assert!(store
            .update_local_text(&review_source, &comment.id, "too late")
            .is_err());
        assert!(store.delete_local(&review_source, &comment.id).is_err());
        let failed = store
            .set_state(
                &review_source,
                &[comment.id.clone(), second.id.clone()],
                ReviewDeliveryState::Failed,
                None,
            )
            .unwrap();
        assert_eq!(failed[0].text, updated.text);
        assert_eq!(failed[0].target, comment.target);
        let sending = store.claim_all_for_sending(&review_source).unwrap();
        assert_eq!(sending.len(), 2);
        store
            .set_state(
                &review_source,
                &[comment.id.clone(), second.id.clone()],
                ReviewDeliveryState::Delivered,
                Some(&"b".repeat(32)),
            )
            .unwrap();
        assert!(store
            .update_local_text(&review_source, &comment.id, "too late")
            .is_err());
        assert_eq!(
            store
                .delete_local(&review_source, &second.id)
                .unwrap()
                .state,
            ReviewDeliveryState::Delivered
        );
        // DET-PAP-139: a descriptor that could never resolve is refused at the
        // boundary. The anchor is a fixed 16 lowercase hex, so anything else —
        // too long, uppercase, non-hex — is rejected before anything is stored.
        for bad in [
            "x".repeat(17),
            "X".repeat(16),
            "g".repeat(16),
            String::new(),
        ] {
            assert!(
                store
                    .create_local(
                        "01234567-received",
                        review_source.clone(),
                        &bad,
                        "x",
                        "x",
                        "x"
                    )
                    .is_err(),
                "malformed anchor must be refused: {bad:?}"
            );
        }

        // Issue #219: the target-context bound is measured in UTF-8 BYTES, not
        // characters. A multibyte snippet at the exact 4 KiB byte boundary is
        // accepted; one code point over (still well under 4096 *characters*, as
        // the old client's char slice measured) is rejected. This is the server
        // contract the client's byte-aware capture now respects.
        let bounds_source = source(&author);
        let at_limit = "ü".repeat(MAX_CONTEXT_BYTES / 2); // 'ü' = 2 UTF-8 bytes → exactly 4096
        assert_eq!(at_limit.len(), MAX_CONTEXT_BYTES);
        assert!(store
            .create_local(
                "01234567-received",
                bounds_source.clone(),
                "3333333333333333",
                "ü",
                &at_limit,
                "Context exactly at the byte boundary.",
            )
            .is_ok());
        let over_limit = "ü".repeat(MAX_CONTEXT_BYTES / 2 + 1); // 4098 bytes, only 2049 chars
        assert!(over_limit.chars().count() <= MAX_CONTEXT_BYTES);
        assert!(over_limit.len() > MAX_CONTEXT_BYTES);
        assert!(store
            .create_local(
                "01234567-received",
                bounds_source.clone(),
                "4444444444444444",
                "ü",
                &over_limit,
                "Context one code point over the byte budget.",
            )
            .is_err());
        // An empty context (the text-less-target case the client now avoids
        // with a non-empty fallback) is rejected by the store's minimum of 1.
        assert!(store
            .create_local(
                "01234567-received",
                bounds_source,
                "5555555555555555",
                "",
                "",
                "Empty context must be refused.",
            )
            .is_err());
    }

    /// UT-PAP-175 (issue #362): a review stored before DET-PAP-139 renamed the
    /// target's fields stays readable, and reads as the honest thing it is.
    ///
    /// PR #314 shipped in v0.3.0 with `selector`/`digest` renamed to
    /// `anchor`/`content_digest` and no way to read what was already on disk,
    /// so one pre-#314 row made `GET /api/reviews` answer 500 for every
    /// request, permanently — and took the microphone and the sharing badges
    /// with it, because they shared a poll (issue #363).
    #[test]
    fn ut_pap_175_a_pre_anchor_stored_target_reads_as_a_removed_passage() {
        // The exact shape found on disk in the reported instance.
        let stored = serde_json::json!({
            "selector": "body > div:nth-child(3) > p:nth-child(2)",
            "digest": "b".repeat(64),
            "context": "The passage the commenter was looking at.",
        });

        let target: ReviewTarget =
            serde_json::from_value(stored).expect("a pre-#314 target must still be readable");

        // No anchor: REQ-PAP-156 resolves that to *passage removed*, which is
        // the truthful reading of a comment written against the old descriptor.
        assert_eq!(target.anchor, "");
        // The superseded positional selector must not have been carried across:
        // it is a path, not a durable handle, and the resolver would be looking
        // up something that cannot match anything.
        assert!(!target.anchor.contains("nth-child"));
        // Nor the old digest, which was taken over serialized markup: set
        // against a normalized-text digest it would answer *unchanged* or
        // *revised* on evidence that means neither.
        assert_eq!(target.content_digest, "");
        // What both shapes share is exactly what the removed state must show.
        assert_eq!(target.context, "The passage the commenter was looking at.");
    }

    /// UT-PAP-175 (issue #362): listing degrades per row, and writing refuses.
    #[test]
    fn ut_pap_175_one_unreadable_row_costs_only_that_row() {
        let directory = TempDir::new().unwrap();
        let store = ReviewStore::new(directory.path()).unwrap();

        // Two rows: one that cannot be deserialized at any version, and one
        // ordinary readable one after it — so a reader that gives up on the
        // first would also lose the second.
        let good = serde_json::json!({
            "envelope": {
                "payload": {
                    "schema": REVIEW_SCHEMA,
                    "protocol": REVIEW_PROTOCOL,
                    "envelope_id": "e".repeat(32),
                    "recipient": "f".repeat(64),
                    "source": {
                        "author": "a".repeat(64),
                        "document_id": "01234567-source",
                        "version": 4,
                        "content_hash": "b".repeat(64),
                    },
                    "commenter": "a".repeat(64),
                    "endpoint": "node://example",
                    "comments": [],
                    "created_at": "2026-07-28T16:20:00Z",
                },
                "signature": "d".repeat(128),
            },
            "payload_hash": "c".repeat(64),
            "received_at": "2026-07-28T16:20:00Z",
        });
        let rows = serde_json::json!([{ "not": "a review at all" }, good]);
        crate::library_fs::write(
            store.received_path(),
            serde_json::to_vec_pretty(&rows).unwrap(),
        )
        .unwrap();

        let listed = store
            .list_received()
            .expect("one unreadable row must not make the collection unreadable");
        assert_eq!(listed.len(), 1, "the readable row is still returned");
        assert_eq!(listed[0].payload_hash, "c".repeat(64));
    }
}
