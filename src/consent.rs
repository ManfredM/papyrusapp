//! Who may send to me (DET-PAP-118, DET-PAP-120, DET-PAP-122).
//!
//! `PeerStore` answers "whom may I send to". This module answers the opposite,
//! and the two are deliberately not merged: conflating them is the defect this
//! exists to fix (SREQ-PAP-072, DD-089). Holding a signed document proves who
//! wrote it; it has never been, and must not be, permission to deliver back.
//!
//! Reachability itself cannot be revoked — the iroh endpoint id *is* the
//! signing fingerprint, published in every artifact (DD-087) — so every
//! guarantee here is won at admission, and `admit()` is the single decision
//! the accept loop consults.

use crate::library_fs as fs;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use getrandom::fill as random_fill;
use papyrus_proof::{
    hex_decode, verify_pq_payload, ProofSuite, ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES,
};
use serde::{Deserialize, Serialize};
use time::{format_description::well_known::Rfc3339, Duration, OffsetDateTime};

use crate::ledger::identity::NodeIdentity;

/// Default invitation lifetime. Long enough to reach someone by email and be
/// acted on; short enough that a forgotten invitation closes itself.
pub const DEFAULT_INVITATION_TTL_DAYS: i64 = 7;
/// An encoded invitation is rejected above this size *before* any parse.
pub const MAX_INVITATION_BYTES: usize = 16384;
/// Bounds on the one field an unknown party controls (DET-PAP-122).
pub const MAX_NOTE_CHARS: usize = 280;
/// A full queue refuses; it never evicts, so a flood of fresh identities
/// cannot displace a genuine pending request.
pub const MAX_PENDING_REQUESTS: usize = 32;

const INVITATION_VERSION: u8 = 3;
const INVITATION_DOMAIN_V3: &[u8] = b"papyrus-invitation-v3\0";
const INVITATION_PQ_CONTEXT: &[u8] = b"papyrus-invitation-v3";
const INVITATION_ALG_V3: &str = "ed25519+ml-dsa-65";

#[derive(Debug)]
pub enum ConsentError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl std::fmt::Display for ConsentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "connection storage error: {e}"),
            Self::Json(e) => write!(f, "connection data error: {e}"),
            Self::Invalid(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ConsentError {}
impl From<std::io::Error> for ConsentError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<serde_json::Error> for ConsentError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

/// The gate's verdict. Deliberately not `bool`: the accept loop matches this
/// exhaustively with no catch-all admitting arm, so a variant added later is a
/// compile error rather than a silently admitted case (DET-PAP-119).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Blocked,
    Consented,
    Unknown,
}

/// How consent was granted. Provenance for the UI — never an input to the
/// decision, which turns only on the record's presence.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConsentOrigin {
    Invitation {
        id: String,
    },
    Request,
    Migrated,
    /// Granted by *this* profile when it redeemed the other identity's
    /// invitation and chose to open the return direction in the same act
    /// (DET-PAP-128). Distinct from `Invitation`, which records an invitation
    /// this profile *issued*: the two arise from opposite roles in the same
    /// exchange, and the connection surface has to be able to say which.
    Reciprocal {
        invitation_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConsentRecord {
    pub granted_at: String,
    pub origin: ConsentOrigin,
    /// DET-PAP-212: receive-off on this person. Default false so older files
    /// stay admitted. `admit()` treats a suspended record as not consented.
    #[serde(default)]
    pub receive_suspended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InvitationState {
    Unused,
    Used {
        by: String,
        at: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        receipt_recorded: bool,
    },
    Withdrawn {
        at: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InvitationRecord {
    pub issued_at: String,
    pub expires_at: String,
    #[serde(flatten)]
    pub state: InvitationState,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingRequest {
    pub endpoint: String,
    pub note: String,
    pub first_seen: String,
    pub last_seen: String,
}

/// The signed payload a redeemer presents. Every field is covered by the
/// signature; the whole struct is serialized canonically for signing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InvitationPayload {
    pub version: u8,
    pub invitation_id: String,
    pub issuer: String,
    pub endpoint: String,
    /// Dialable paths from the issuer's endpoint at issue time (`relay:` and
    /// `ip:` forms). Redemption uses these instead of an address lookup
    /// (DET-PAP-211, issue #524).
    pub paths: Vec<String>,
    pub issued_at: String,
    pub expires_at: String,
    /// What the issuer calls this identity, offered so the recipient has
    /// something better than a 64-character fingerprint to name them by.
    ///
    /// It is **a suggestion, not a claim**: being signature-covered
    /// authenticates only that this key says it calls itself that — exactly
    /// the pseudonymous status a signature already carries — so it prefills an
    /// editable field and is never presented as verified. Bounded and treated
    /// as untrusted text wherever it is shown.
    #[serde(default)]
    pub display_name: String,
}

/// Bound on the suggested name. Same limit the peer registry already applies
/// to a device-local label, so a suggestion can never exceed what the field
/// receiving it accepts.
pub const MAX_SUGGESTED_NAME_CHARS: usize = 80;

/// Keep only a suggestion that is safe to prefill; anything else degrades to
/// no suggestion rather than failing the connection.
pub fn usable_suggested_name(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_SUGGESTED_NAME_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return String::new();
    }
    trimmed.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedInvitation {
    pub payload: InvitationPayload,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_signature: Option<String>,
}

impl SignedInvitation {
    /// The user-facing form: one compact line that survives email, chat, and a
    /// clipboard round trip.
    pub fn encode(&self) -> Result<String, ConsentError> {
        Ok(base64url_encode(&serde_json::to_vec(self)?))
    }

    pub fn decode(encoded: &str) -> Result<Self, ConsentError> {
        let trimmed = encoded.trim();
        // Bound before parsing: this is reachable by an uninvited party.
        if trimmed.len() > MAX_INVITATION_BYTES {
            return Err(ConsentError::Invalid("invitation is too large".into()));
        }
        let bytes = base64url_decode(trimmed)
            .ok_or_else(|| ConsentError::Invalid("invitation is not readable".into()))?;
        if bytes.len() > MAX_INVITATION_BYTES {
            return Err(ConsentError::Invalid("invitation is too large".into()));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// One connection as the API presents it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionView {
    pub identity: String,
    pub granted_at: String,
    pub origin: ConsentOrigin,
    pub receive_suspended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InvitationView {
    pub invitation_id: String,
    pub issued_at: String,
    pub expires_at: String,
    #[serde(flatten)]
    pub state: InvitationState,
    /// Derived, not stored: an unused invitation past its expiry is spent.
    pub expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestView {
    pub identity: String,
    pub endpoint: String,
    pub note: String,
    pub first_seen: String,
    pub last_seen: String,
}

#[derive(Clone)]
pub struct ConsentStore {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ConsentStore {
    /// Construct over a profile root and run the one-time migration.
    pub fn new(root: PathBuf) -> Result<Self, ConsentError> {
        fs::create_dir_all(&root)?;
        let store = Self {
            root,
            lock: Arc::new(Mutex::new(())),
        };
        store.ensure_migrated()?;
        Ok(store)
    }

    /// Construct a read-only handle over a profile root without creating or
    /// migrating files on disk (DET-PAP-395).
    pub fn open_readonly(root: PathBuf) -> Self {
        Self {
            root,
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn consent_path(&self) -> PathBuf {
        self.root.join("consent.json")
    }
    fn invitations_path(&self) -> PathBuf {
        self.root.join("invitations.json")
    }
    fn requests_path(&self) -> PathBuf {
        self.root.join("requests.json")
    }

    fn guard(&self) -> Result<std::sync::MutexGuard<'_, ()>, ConsentError> {
        self.lock
            .lock()
            .map_err(|_| ConsentError::Invalid("connection store lock poisoned".into()))
    }

    // ---- the gate ------------------------------------------------------

    /// The single decision the accept loop consults (DET-PAP-119).
    ///
    /// Pure read: it never allocates a record, never creates a file, never
    /// touches a timestamp. A malformed fingerprint returns `Unknown` rather
    /// than an error, so no failure mode is distinguishable through a
    /// different code path.
    pub fn admit(&self, fingerprint: &str) -> Result<Admission, ConsentError> {
        // Blocking lives in the peer registry (REQ-PAP-143) and is consulted by
        // the gate *before* this, so there is exactly one blocklist. This
        // answers only "has this identity been let in".
        let consent = read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?;
        if fingerprint.len() != 64 {
            return Ok(Admission::Unknown);
        }
        let key = fingerprint.to_ascii_lowercase();
        match consent.get(key.as_str()) {
            Some(record) if !record.receive_suspended => Ok(Admission::Consented),
            _ => Ok(Admission::Unknown),
        }
    }

    // ---- consent lifecycle ---------------------------------------------

    pub fn grant(&self, fingerprint: &str, origin: ConsentOrigin) -> Result<(), ConsentError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        self.grant_locked(fingerprint, origin)
    }

    fn grant_locked(&self, fingerprint: &str, origin: ConsentOrigin) -> Result<(), ConsentError> {
        let mut consent = read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?;
        consent.insert(
            fingerprint.to_string(),
            ConsentRecord {
                granted_at: crate::store::now_rfc3339(),
                origin,
                receive_suspended: false,
            },
        );
        write_json_atomic(&self.consent_path(), &consent)
    }

    /// Forward-only. Received documents, reviews, and share history are
    /// untouched, and the peer entry survives so the user can still send.
    pub fn revoke(&self, fingerprint: &str) -> Result<(), ConsentError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        let mut consent = read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?;
        if consent.remove(fingerprint).is_some() {
            write_json_atomic(&self.consent_path(), &consent)?;
        }
        // Issue #1856 / REQ-PAP-150: permanently retire any unconsumed Accepted
        // receipt eligibility for invitations redeemed by this identity so a
        // revoked, forgotten, or blocked peer cannot resurrect its peer entry.
        let mut invitations =
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?;
        let mut invitations_changed = false;
        for record in invitations.values_mut() {
            if let InvitationState::Used {
                by,
                receipt_recorded,
                ..
            } = &mut record.state
            {
                if by.eq_ignore_ascii_case(fingerprint) && !*receipt_recorded {
                    *receipt_recorded = true;
                    invitations_changed = true;
                }
            }
        }
        if invitations_changed {
            write_json_atomic(&self.invitations_path(), &invitations)?;
        }
        Ok(())
    }

    /// DET-PAP-212: pause or resume inbound admission for one consented person.
    pub fn set_receive_suspended(
        &self,
        fingerprint: &str,
        suspended: bool,
    ) -> Result<(), ConsentError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        let mut consent = read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?;
        let record = consent
            .get_mut(fingerprint)
            .ok_or_else(|| ConsentError::Invalid("no consent record to suspend".into()))?;
        record.receive_suspended = suspended;
        write_json_atomic(&self.consent_path(), &consent)
    }

    // ---- invitations ----------------------------------------------------

    /// Issue an invitation. The record is written *before* the token is
    /// returned, so a token can never verify against an issuer that has no
    /// record of it.
    pub fn issue_invitation(
        &self,
        identity: &NodeIdentity,
        endpoint: &str,
        ttl_days: i64,
        display_name: &str,
        paths: &[String],
    ) -> Result<SignedInvitation, ConsentError> {
        if ttl_days <= 0 {
            return Err(ConsentError::Invalid(
                "invitation lifetime must be at least one day".into(),
            ));
        }
        let now = OffsetDateTime::now_utc();
        let expires = now
            .checked_add(Duration::days(ttl_days))
            .ok_or_else(|| ConsentError::Invalid("invitation lifetime is out of range".into()))?;
        let payload = InvitationPayload {
            version: INVITATION_VERSION,
            invitation_id: random_id()?,
            issuer: identity.fingerprint(),
            endpoint: endpoint.to_string(),
            paths: paths.to_vec(),
            issued_at: format_rfc3339(now)?,
            expires_at: format_rfc3339(expires)?,
            display_name: usable_suggested_name(display_name),
        };
        let alg = INVITATION_ALG_V3.to_string();
        let pq_public_key = identity.ml_dsa_65_public_key_hex();
        let canonical = canonical_invitation_v3(&payload, &alg, &pq_public_key)?;
        let signature = hex_encode(&identity.sign(&canonical).to_bytes());
        let (_, pq_signature) = identity
            .sign_pq(ProofSuite::HybridMlDsa65, &canonical, INVITATION_PQ_CONTEXT)
            .map_err(|error| ConsentError::Invalid(error.to_string()))?;

        let _guard = self.guard()?;
        let mut invitations =
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?;
        invitations.insert(
            payload.invitation_id.clone(),
            InvitationRecord {
                issued_at: payload.issued_at.clone(),
                expires_at: payload.expires_at.clone(),
                state: InvitationState::Unused,
            },
        );
        write_json_atomic(&self.invitations_path(), &invitations)?;
        drop(_guard);

        Ok(SignedInvitation {
            payload,
            signature,
            alg: Some(alg),
            pq_public_key: Some(pq_public_key),
            pq_signature: Some(pq_signature),
        })
    }

    /// Withdraw an unused invitation.
    ///
    /// A *used* invitation is an explicit error rather than a silent no-op: a
    /// silent success would let the user believe they had revoked access, and
    /// silently revoking would make one control quietly do another's job.
    pub fn withdraw_invitation(&self, invitation_id: &str) -> Result<(), ConsentError> {
        let _guard = self.guard()?;
        let mut invitations =
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?;
        let record = invitations
            .get_mut(invitation_id)
            .ok_or_else(|| ConsentError::Invalid("unknown invitation".into()))?;
        match &record.state {
            InvitationState::Withdrawn { .. } => Ok(()),
            InvitationState::Used { .. } => Err(ConsentError::Invalid(
                "this invitation has already been used; withdrawing it cannot take back \
                 the connection it created — disconnect that person instead"
                    .into(),
            )),
            InvitationState::Unused => {
                record.state = InvitationState::Withdrawn {
                    at: crate::store::now_rfc3339(),
                };
                write_json_atomic(&self.invitations_path(), &invitations)
            }
        }
    }

    /// Redeem an invitation presented by `remote_fingerprint`.
    ///
    /// Every check and the resulting grant happen under one guard, so this is
    /// a compare-and-set: simultaneous redemptions of one id resolve with
    /// exactly one winner.
    ///
    /// Takes the local fingerprint rather than the identity: verification
    /// needs only the public key, so no key material reaches the accept path.
    /// `blocked` is supplied by the caller, which owns the one blocklist
    /// (REQ-PAP-143). It is a parameter rather than an assumption so this
    /// still refuses a blocked redeemer when called directly — the store does
    /// not rely on its caller having gated.
    pub fn redeem_invitation(
        &self,
        local_fingerprint: &str,
        token: &SignedInvitation,
        remote_fingerprint: &str,
        blocked: bool,
    ) -> Result<(), ConsentError> {
        if blocked {
            return Err(ConsentError::Invalid("invitation cannot be used".into()));
        }
        if token.payload.version != INVITATION_VERSION {
            return Err(ConsentError::Invalid("unsupported invitation".into()));
        }
        // Signed by *this* profile: a token from anyone else is invalid, not
        // merely unknown.
        if token.payload.issuer != local_fingerprint {
            return Err(ConsentError::Invalid(
                "invitation was not issued here".into(),
            ));
        }
        verify_invitation(token)?;
        validate_fingerprint(remote_fingerprint)?;

        let _guard = self.guard()?;

        let mut invitations =
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?;
        let record = invitations
            .get_mut(&token.payload.invitation_id)
            .ok_or_else(|| ConsentError::Invalid("invitation cannot be used".into()))?;
        if !matches!(record.state, InvitationState::Unused) {
            return Err(ConsentError::Invalid("invitation cannot be used".into()));
        }
        if crate::store::rfc3339_cmp(&record.expires_at, &crate::store::now_rfc3339())
            != std::cmp::Ordering::Greater
        {
            return Err(ConsentError::Invalid("invitation cannot be used".into()));
        }
        record.state = InvitationState::Used {
            by: remote_fingerprint.to_string(),
            at: crate::store::now_rfc3339(),
            receipt_recorded: false,
        };
        write_json_atomic(&self.invitations_path(), &invitations)?;

        self.grant_locked(
            remote_fingerprint,
            ConsentOrigin::Invitation {
                id: token.payload.invitation_id.clone(),
            },
        )
    }

    /// Consume at most one `ConnectRequest::Accepted` receipt for a redeemed
    /// invitation while inbound consent for `remote_fingerprint` remains active
    /// (REQ-PAP-150 / DET-PAP-211, issue #1856).
    pub fn consume_accepted_receipt(
        &self,
        invitation_id: &str,
        remote_fingerprint: &str,
    ) -> Result<bool, ConsentError> {
        if validate_fingerprint(remote_fingerprint).is_err() {
            return Ok(false);
        }
        let _guard = self.guard()?;
        let consent = read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?;
        if !consent.contains_key(remote_fingerprint) {
            return Ok(false);
        }
        let mut invitations =
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?;
        let Some(record) = invitations.get_mut(invitation_id) else {
            return Ok(false);
        };
        match &mut record.state {
            InvitationState::Used {
                by,
                receipt_recorded,
                ..
            } if by.eq_ignore_ascii_case(remote_fingerprint) && !*receipt_recorded => {
                *receipt_recorded = true;
                write_json_atomic(&self.invitations_path(), &invitations)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    // ---- connection requests -------------------------------------------

    /// Queue a knock. Keyed by fingerprint, so "one pending per identity" is a
    /// property of the structure rather than a check that could be forgotten.
    /// `blocked` as in [`ConsentStore::redeem_invitation`].
    pub fn submit_request(
        &self,
        fingerprint: &str,
        endpoint: &str,
        note: &str,
        blocked: bool,
    ) -> Result<(), ConsentError> {
        if blocked {
            return Err(ConsentError::Invalid("request cannot be accepted".into()));
        }
        validate_fingerprint(fingerprint)?;
        validate_fingerprint(endpoint)?;
        let note = validate_note(note)?;

        let _guard = self.guard()?;
        // The store does not rely on its caller having gated.
        if read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?.contains_key(fingerprint)
        {
            return Err(ConsentError::Invalid("request cannot be accepted".into()));
        }

        let mut requests = read_json_map_lowercase::<PendingRequest>(&self.requests_path())?;
        let now = crate::store::now_rfc3339();
        match requests.get_mut(fingerprint) {
            // Replace in place: a repeat knock never grows the queue.
            Some(existing) => {
                existing.endpoint = endpoint.to_string();
                existing.note = note;
                existing.last_seen = now;
            }
            None => {
                // Refuse without evicting, so a flood of fresh identities
                // cannot displace a genuine pending request.
                if requests.len() >= MAX_PENDING_REQUESTS {
                    return Err(ConsentError::Invalid("request cannot be accepted".into()));
                }
                requests.insert(
                    fingerprint.to_string(),
                    PendingRequest {
                        endpoint: endpoint.to_string(),
                        note,
                        first_seen: now.clone(),
                        last_seen: now,
                    },
                );
            }
        }
        write_json_atomic(&self.requests_path(), &requests)
    }

    pub fn approve_request(&self, fingerprint: &str) -> Result<(), ConsentError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        let mut requests = read_json_map_lowercase::<PendingRequest>(&self.requests_path())?;
        if requests.remove(fingerprint).is_none() {
            return Err(ConsentError::Invalid("no such pending request".into()));
        }
        write_json_atomic(&self.requests_path(), &requests)?;
        self.grant_locked(fingerprint, ConsentOrigin::Request)
    }

    /// Removes the request and grants nothing. The requester is not told;
    /// they learn only the ordinary refusal on any later attempt, which is
    /// why decline sits beside block in the UI.
    pub fn decline_request(&self, fingerprint: &str) -> Result<(), ConsentError> {
        validate_fingerprint(fingerprint)?;
        let _guard = self.guard()?;
        let mut requests = read_json_map_lowercase::<PendingRequest>(&self.requests_path())?;
        if requests.remove(fingerprint).is_none() {
            return Err(ConsentError::Invalid("no such pending request".into()));
        }
        write_json_atomic(&self.requests_path(), &requests)
    }

    // ---- reads for the API ---------------------------------------------

    pub fn list_consent(&self) -> Result<Vec<ConnectionView>, ConsentError> {
        Ok(
            read_json_map_lowercase::<ConsentRecord>(&self.consent_path())?
                .into_iter()
                .map(|(identity, record)| ConnectionView {
                    identity,
                    granted_at: record.granted_at,
                    origin: record.origin,
                    receive_suspended: record.receive_suspended,
                })
                .collect(),
        )
    }

    pub fn list_invitations(&self) -> Result<Vec<InvitationView>, ConsentError> {
        let now = crate::store::now_rfc3339();
        Ok(
            read_json_or_default::<BTreeMap<String, InvitationRecord>>(&self.invitations_path())?
                .into_iter()
                .map(|(invitation_id, record)| InvitationView {
                    invitation_id,
                    expired: matches!(record.state, InvitationState::Unused)
                        && crate::store::rfc3339_cmp(&record.expires_at, &now)
                            != std::cmp::Ordering::Greater,
                    issued_at: record.issued_at,
                    expires_at: record.expires_at,
                    state: record.state,
                })
                .collect(),
        )
    }

    pub fn list_requests(&self) -> Result<Vec<RequestView>, ConsentError> {
        Ok(
            read_json_map_lowercase::<PendingRequest>(&self.requests_path())?
                .into_iter()
                .map(|(identity, record)| RequestView {
                    identity,
                    endpoint: record.endpoint.to_ascii_lowercase(),
                    note: record.note,
                    first_seen: record.first_seen,
                    last_seen: record.last_seen,
                })
                .collect(),
        )
    }

    // ---- migration -------------------------------------------------------

    /// Derive inbound consent from the existing peer registry, once per
    /// profile (DD-089).
    ///
    /// A non-empty label is durable evidence of a deliberate choice: *Add peer
    /// from document* requires a name. An empty label can only have come from
    /// the auto-upsert on receipt that this work removes — that is, from the
    /// unsolicited delivery being stopped — so treating it as consent would
    /// migrate the defect forward. `peers.json` is never modified, so every
    /// saved peer stays a valid outbound destination.
    ///
    /// Gated by the file's existence, not by re-derivation, so a user's later
    /// revocation is never undone by a subsequent start.
    fn ensure_migrated(&self) -> Result<(), ConsentError> {
        let _guard = self.guard()?;
        if self.consent_path().exists() {
            return Ok(());
        }
        let peers = read_json_or_default::<BTreeMap<String, serde_json::Value>>(
            &self.root.join("peers.json"),
        )?;
        let now = crate::store::now_rfc3339();
        let mut consent: BTreeMap<String, ConsentRecord> = BTreeMap::new();
        for (identity, peer) in peers {
            let named = peer
                .get("label")
                .and_then(|value| value.as_str())
                .map(|label| !label.trim().is_empty())
                .unwrap_or(false);
            if named {
                consent.insert(
                    identity,
                    ConsentRecord {
                        granted_at: now.clone(),
                        origin: ConsentOrigin::Migrated,
                        receive_suspended: false,
                    },
                );
            }
        }
        // Written even when empty: the file's existence is the marker.
        write_json_atomic(&self.consent_path(), &consent)
    }
}

/// Block an identity, completely (REQ-PAP-143 + REQ-PAP-147).
///
/// One blocklist lives in the peer registry, but blocking has to mean more
/// than an entry there: it must also end any consent to receive and discard a
/// pending request, or unblocking would silently hand the old relationship
/// back — and unblocking is not a reinstatement. Keeping the whole operation
/// in one function is what stops a caller from applying half of it; the
/// authenticated route and the tests both go through here.
pub fn block_identity(
    peers: &crate::p2p::PeerStore,
    consent: &ConsentStore,
    fingerprint: &str,
    label: &str,
) -> Result<crate::p2p::BlockedIdentity, ConsentError> {
    let blocked = peers
        .block(fingerprint, label)
        .map_err(|error| ConsentError::Invalid(error.to_string()))?;
    consent.revoke(fingerprint)?;
    // Absent is the normal case; only a real failure matters.
    match consent.decline_request(fingerprint) {
        Ok(()) => {}
        Err(ConsentError::Invalid(_)) => {}
        Err(error) => return Err(error),
    }
    Ok(blocked)
}

/// Remove the block and nothing else — the identity becomes a stranger again.
pub fn unblock_identity(
    peers: &crate::p2p::PeerStore,
    fingerprint: &str,
) -> Result<(), ConsentError> {
    peers
        .unblock(fingerprint)
        .map_err(|error| ConsentError::Invalid(error.to_string()))
}

/// Forget a saved person and both current exchange directions without adding
/// a permanent block (REQ-PAP-229 / DET-PAP-203).
///
/// Revocation comes first so a later peer-registry write failure remains
/// visible and fail-closed instead of hiding an identity that can still send.
/// Existing Inbox/review/share history is deliberately outside this operation.
pub fn forget_person(
    peers: &crate::p2p::PeerStore,
    consent: &ConsentStore,
    fingerprint: &str,
) -> Result<(), ConsentError> {
    validate_fingerprint(fingerprint)?;
    consent.revoke(fingerprint)?;
    match consent.decline_request(fingerprint) {
        Ok(()) => {}
        Err(ConsentError::Invalid(_)) => {}
        Err(error) => return Err(error),
    }
    peers
        .forget_peer(fingerprint)
        .map_err(|error| ConsentError::Invalid(error.to_string()))
}

/// Verify an invitation's signature against the issuer named in its payload.
pub fn verify_invitation(token: &SignedInvitation) -> Result<(), ConsentError> {
    let public = hex_decode_fixed::<32>(&token.payload.issuer)
        .ok_or_else(|| ConsentError::Invalid("invitation issuer is invalid".into()))?;
    let signature = hex_decode_fixed::<64>(&token.signature)
        .ok_or_else(|| ConsentError::Invalid("invitation signature is invalid".into()))?;
    let key = VerifyingKey::from_bytes(&public)
        .map_err(|_| ConsentError::Invalid("invitation issuer key is invalid".into()))?;
    match token.payload.version {
        INVITATION_VERSION => {
            if token.alg.as_deref() != Some(INVITATION_ALG_V3) {
                return Err(ConsentError::Invalid("unsupported invitation".into()));
            }
            let (Some(pq_pk_hex), Some(pq_sig_hex)) = (
                token.pq_public_key.as_deref(),
                token.pq_signature.as_deref(),
            ) else {
                return Err(ConsentError::Invalid(
                    "invitation signature is invalid".into(),
                ));
            };
            let pq_pk = hex_decode(pq_pk_hex)
                .map_err(|_| ConsentError::Invalid("invitation issuer key is invalid".into()))?;
            let pq_sig = hex_decode(pq_sig_hex)
                .map_err(|_| ConsentError::Invalid("invitation signature is invalid".into()))?;
            if pq_pk.len() != ML_DSA_65_PK_BYTES || pq_sig.len() != ML_DSA_65_SIG_BYTES {
                return Err(ConsentError::Invalid(
                    "invitation signature is invalid".into(),
                ));
            }
            let canonical = canonical_invitation_v3(&token.payload, INVITATION_ALG_V3, pq_pk_hex)?;
            key.verify(&canonical, &Signature::from_bytes(&signature))
                .map_err(|_| ConsentError::Invalid("invitation signature is invalid".into()))?;
            if !verify_pq_payload(
                ProofSuite::HybridMlDsa65,
                &pq_pk,
                &canonical,
                INVITATION_PQ_CONTEXT,
                &pq_sig,
            ) {
                return Err(ConsentError::Invalid(
                    "invitation signature is invalid".into(),
                ));
            }
            Ok(())
        }
        _ => Err(ConsentError::Invalid("unsupported invitation".into())),
    }
}

fn canonical_invitation_v3(
    payload: &InvitationPayload,
    alg: &str,
    pq_public_key: &str,
) -> Result<Vec<u8>, ConsentError> {
    let mut bytes = INVITATION_DOMAIN_V3.to_vec();
    bytes.extend_from_slice(&serde_json::to_vec(&(payload, alg, pq_public_key))?);
    Ok(bytes)
}

fn validate_note(note: &str) -> Result<String, ConsentError> {
    let trimmed = note.trim();
    if trimmed.chars().count() > MAX_NOTE_CHARS {
        return Err(ConsentError::Invalid("note is too long".into()));
    }
    // Control characters other than ordinary whitespace have no place in a
    // note; the value is stored as received otherwise and never interpreted.
    if trimmed
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(ConsentError::Invalid(
            "note contains invalid characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_fingerprint(value: &str) -> Result<(), ConsentError> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(ConsentError::Invalid(
            "identity fingerprint must be lowercase 64-hex".into(),
        ))
    }
}

fn format_rfc3339(value: OffsetDateTime) -> Result<String, ConsentError> {
    value
        .format(&Rfc3339)
        .map_err(|_| ConsentError::Invalid("time formatting failed".into()))
}

fn random_id() -> Result<String, ConsentError> {
    let mut bytes = [0u8; 16];
    random_fill(&mut bytes)
        .map_err(|error| ConsentError::Invalid(format!("random id generation failed: {error}")))?;
    Ok(hex_encode(&bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("hex write cannot fail");
    }
    out
}

fn hex_decode_fixed<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(value.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

const BASE64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        let take = chunk.len() + 1;
        for i in 0..take {
            out.push(BASE64URL[((n >> (18 - 6 * i)) & 0x3f) as usize] as char);
        }
    }
    out
}

fn base64url_decode(value: &str) -> Option<Vec<u8>> {
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(value.len() * 3 / 4);
    for c in value.bytes() {
        let index = BASE64URL.iter().position(|b| *b == c)? as u32;
        acc = (acc << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn read_json_or_default<T>(path: &Path) -> Result<T, ConsentError>
where
    T: serde::de::DeserializeOwned + Default,
{
    match fs::read(path) {
        Ok(bytes) if bytes.is_empty() => Ok(T::default()),
        // A corrupt file is an error, never an empty default: silently reading
        // a damaged blocklist as "no records" would fail open.
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(ConsentError::Io(e)),
    }
}

fn read_json_map_lowercase<V>(path: &Path) -> Result<BTreeMap<String, V>, ConsentError>
where
    V: serde::de::DeserializeOwned,
{
    let raw = read_json_or_default::<BTreeMap<String, V>>(path)?;
    let mut normalized = BTreeMap::new();
    for (key, value) in raw {
        normalized.insert(key.to_ascii_lowercase(), value);
    }
    Ok(normalized)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), ConsentError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    crate::private_fs::write_owner_only_atomic(path, &bytes).map_err(ConsentError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn fp(byte: u8) -> String {
        hex_encode(&[byte; 32])
    }

    fn store(dir: &TempDir) -> ConsentStore {
        ConsentStore::new(dir.path().to_path_buf()).unwrap()
    }

    /// Blocking lives in the peer registry (REQ-PAP-143) — one blocklist,
    /// consulted by the gate before consent. These tests reach it through a
    /// `PeerStore` over the same profile root, exactly as the gate does.
    fn peers(dir: &TempDir) -> crate::p2p::PeerStore {
        crate::p2p::PeerStore::new(dir.path().to_path_buf()).unwrap()
    }

    /// What the gate decides, composing the two stores in its fixed order.
    fn gate(peers: &crate::p2p::PeerStore, store: &ConsentStore, fp: &str) -> Admission {
        if peers.is_blocked(fp) {
            Admission::Blocked
        } else {
            store.admit(fp).unwrap_or(Admission::Unknown)
        }
    }

    /// The key lives in its own directory: `load_or_generate` treats a
    /// directory holding other Papyrus state as established, and would refuse
    /// to create a key beside the consent files.
    fn identity(dir: &TempDir) -> NodeIdentity {
        let keys = dir.path().join("keys");
        fs::create_dir_all(&keys).unwrap();
        NodeIdentity::load_or_generate(&keys.join("node.key")).unwrap()
    }

    /// UT-PAP-440 (traces to REQ-PAP-229 / DET-PAP-203)
    #[test]
    fn ut_pap_267_remove_from_people_forgets_both_directions_without_blocking_or_history_loss() {
        // CONFORMANCE: REQ-PAP-229 / UT-PAP-440
        // COUNTEREXAMPLE: a wired Remove from People action only revokes Identifier renumbering must preserve this executable evidence mapping.
        // consent, leaves the saved person, adds a block, deletes history, or
        // changes an unrelated person.
        let dir = TempDir::new().unwrap();
        let consent = store(&dir);
        let peers = peers(&dir);
        let removed = fp(1);
        let retained = fp(2);
        let now = "2026-08-11T10:00:00Z".to_string();
        let people = BTreeMap::from([
            (
                removed.clone(),
                crate::p2p::PeerInfo {
                    identity: removed.clone(),
                    endpoint: removed.clone(),
                    label: "Alice".into(),
                    first_seen: now.clone(),
                    last_seen: now.clone(),
                    admitted_at: None,
                    asked_at: None,
                    paths: Vec::new(),
                    send_suspended: false,
                    xwing_public_key_b64u: None,
                },
            ),
            (
                retained.clone(),
                crate::p2p::PeerInfo {
                    identity: retained.clone(),
                    endpoint: retained.clone(),
                    label: "Jonas".into(),
                    first_seen: now.clone(),
                    last_seen: now,
                    admitted_at: None,
                    asked_at: None,
                    paths: Vec::new(),
                    send_suspended: false,
                    xwing_public_key_b64u: None,
                },
            ),
        ]);
        fs::write(
            dir.path().join("peers.json"),
            serde_json::to_vec_pretty(&people).unwrap(),
        )
        .unwrap();
        consent
            .submit_request(&removed, &removed, "please", false)
            .unwrap();
        consent.grant(&removed, ConsentOrigin::Request).unwrap();
        fs::create_dir_all(dir.path().join("inbox")).unwrap();
        fs::write(
            dir.path().join("inbox").join("history.bin"),
            b"received-history",
        )
        .unwrap();
        fs::write(dir.path().join("shares.json"), b"share-history").unwrap();

        forget_person(&peers, &consent, &removed).unwrap();

        assert_eq!(
            peers
                .list_peers()
                .unwrap()
                .iter()
                .map(|peer| &peer.identity)
                .collect::<Vec<_>>(),
            vec![&retained]
        );
        assert_eq!(consent.admit(&removed).unwrap(), Admission::Unknown);
        assert!(!consent
            .list_requests()
            .unwrap()
            .iter()
            .any(|request| request.identity == removed));
        assert!(!peers.is_blocked(&removed));
        assert_eq!(
            fs::read(dir.path().join("inbox").join("history.bin")).unwrap(),
            b"received-history"
        );
        assert_eq!(
            fs::read(dir.path().join("shares.json")).unwrap(),
            b"share-history"
        );

        // A retry after the row has disappeared is safe and changes nothing.
        forget_person(&peers, &consent, &removed).unwrap();
        assert_eq!(peers.list_peers().unwrap()[0].identity, retained);
    }

    /// UT-PAP-142 (traces to DET-PAP-118)
    #[test]
    fn ut_pap_142_consent_decisions_are_ordered_read_only_and_fail_closed() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);

        // A fresh store consents to nobody — the safe direction.
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Unknown);
        store.grant(&fp(1), ConsentOrigin::Request).unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Consented);
        block_identity(&peers, &store, &fp(2), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Blocked);

        // Both sides of the gate on one identity, in both application orders:
        // precedence must be structural, not a race between checks.
        store.grant(&fp(3), ConsentOrigin::Request).unwrap();
        block_identity(&peers, &store, &fp(3), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(3)), Admission::Blocked);
        block_identity(&peers, &store, &fp(4), "").unwrap();
        // A grant after a block cannot re-admit: the blocklist is consulted first.
        store.grant(&fp(4), ConsentOrigin::Request).unwrap();
        assert_eq!(gate(&peers, &store, &fp(4)), Admission::Blocked);

        // No failure mode is distinguishable through an error path.
        for malformed in ["", "nonsense", &"a".repeat(10_000), "GG"] {
            assert_eq!(
                gate(&peers, &store, malformed),
                Admission::Unknown,
                "a malformed fingerprint is refused, never an error"
            );
        }

        // Reads are provably side-effect-free.
        let snapshot: Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> = [
            "consent.json",
            "invitations.json",
            "requests.json",
            "blocked.json",
        ]
        .iter()
        .filter_map(|name| {
            let path = dir.path().join(name);
            let bytes = fs::read(&path).ok()?;
            let mtime = fs::metadata(&path).ok()?.modified().ok()?;
            Some((path, bytes, mtime))
        })
        .collect();
        assert!(!snapshot.is_empty(), "at least consent.json exists");
        for i in 0..300u32 {
            let _ = gate(&peers, &store, &fp((i % 250) as u8));
        }
        for (path, bytes, mtime) in snapshot {
            assert_eq!(
                fs::read(&path).unwrap(),
                bytes,
                "{} unchanged",
                path.display()
            );
            assert_eq!(
                fs::metadata(&path).unwrap().modified().unwrap(),
                mtime,
                "{} not even touched",
                path.display()
            );
        }

        // A damaged blocklist must fail closed, never read as "nobody is
        // blocked" — that would silently admit everyone it used to refuse.
        // A damaged consent file must fail closed rather than read as an
        // empty map: silently forgetting who was let in is recoverable, but
        // silently answering "nobody" for the blocklist is not, which is why
        // the gate refuses on an unreadable blocklist (see `is_blocked_checked`).
        fs::write(dir.path().join("consent.json"), b"{ not json").unwrap();
        assert!(matches!(store.admit(&fp(1)), Err(ConsentError::Json(_))));
        fs::write(dir.path().join("consent.json"), b"{}").unwrap();
        fs::write(dir.path().join("blocklist.json"), b"{ not json").unwrap();
        assert!(
            peers.is_blocked_checked(&fp(2)).is_err(),
            "a corrupt blocklist is an error the gate refuses on, never a quiet 'nobody is blocked'"
        );
    }

    /// UT-PAP-144 (traces to DET-PAP-120)
    #[test]
    fn ut_pap_144_invitations_verify_bind_to_issuer_and_expire() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);
        let endpoint = id.fingerprint();

        let token = store.issue_invitation(&id, &endpoint, 7, "", &[]).unwrap();
        assert_eq!(token.payload.version, INVITATION_VERSION);
        assert_eq!(token.payload.invitation_id.len(), 32);
        assert!(token
            .payload
            .invitation_id
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
        assert_eq!(token.payload.issuer, id.fingerprint());
        assert_eq!(token.payload.endpoint, endpoint);
        assert!(token.payload.paths.is_empty());
        let addressed = store
            .issue_invitation(&id, &endpoint, 7, "", &["ip:127.0.0.1:4321".into()])
            .unwrap();
        assert_eq!(
            addressed.payload.paths,
            vec!["ip:127.0.0.1:4321".to_string()]
        );
        let mut stripped = addressed.clone();
        stripped.payload.paths.clear();
        assert!(
            verify_invitation(&stripped).is_err(),
            "CONFORMANCE: REQ-PAP-149 / UT-PAP-292 — paths are signature-covered"
        );
        assert_eq!(
            crate::store::rfc3339_cmp(&token.payload.expires_at, &token.payload.issued_at),
            std::cmp::Ordering::Greater
        );
        verify_invitation(&token).unwrap();

        // The record exists on disk before the token is ever handed out.
        let persisted: BTreeMap<String, InvitationRecord> =
            serde_json::from_slice(&fs::read(dir.path().join("invitations.json")).unwrap())
                .unwrap();
        assert!(persisted.contains_key(&token.payload.invitation_id));

        // Every payload field is covered by the signature.
        for mutate in [
            (|p: &mut InvitationPayload| p.invitation_id = fp(9)[..32].to_string())
                as fn(&mut InvitationPayload),
            |p: &mut InvitationPayload| p.issuer = fp(9),
            |p: &mut InvitationPayload| p.endpoint = fp(8),
            |p: &mut InvitationPayload| p.issued_at = "2000-01-01T00:00:00Z".into(),
            |p: &mut InvitationPayload| p.expires_at = "2999-01-01T00:00:00Z".into(),
            |p: &mut InvitationPayload| p.version = 9,
        ] {
            let mut tampered = token.clone();
            mutate(&mut tampered.payload);
            assert!(
                store
                    .redeem_invitation(
                        &id.fingerprint(),
                        &tampered,
                        &fp(1),
                        peers.is_blocked(&fp(1))
                    )
                    .is_err(),
                "a mutated field breaks redemption"
            );
        }

        // A token signed by somebody else is invalid, not merely unknown.
        let other_dir = TempDir::new().unwrap();
        let other = identity(&other_dir);
        let foreign = ConsentStore::new(other_dir.path().to_path_buf())
            .unwrap()
            .issue_invitation(&other, &other.fingerprint(), 7, "", &[])
            .unwrap();
        assert!(store
            .redeem_invitation(
                &id.fingerprint(),
                &foreign,
                &fp(1),
                peers.is_blocked(&fp(1))
            )
            .is_err());

        // The happy path records exactly who used it.
        store
            .redeem_invitation(&id.fingerprint(), &token, &fp(1), peers.is_blocked(&fp(1)))
            .unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Consented);
        let listed = store.list_invitations().unwrap();
        let used = listed
            .iter()
            .find(|invitation| invitation.invitation_id == token.payload.invitation_id)
            .expect("the redeemed invitation remains listed");
        assert!(matches!(
            &used.state,
            InvitationState::Used { by, .. } if by == &fp(1)
        ));
        assert!(matches!(
            store.list_consent().unwrap()[0].origin,
            ConsentOrigin::Invitation { .. }
        ));

        // A blocked redeemer cannot redeem.
        let blocked_token = store.issue_invitation(&id, &endpoint, 7, "", &[]).unwrap();
        block_identity(&peers, &store, &fp(5), "").unwrap();
        assert!(store
            .redeem_invitation(
                &id.fingerprint(),
                &blocked_token,
                &fp(5),
                peers.is_blocked(&fp(5))
            )
            .is_err());
        assert_eq!(gate(&peers, &store, &fp(5)), Admission::Blocked);

        // Oversized input is rejected before any parse.
        assert!(SignedInvitation::decode(&"A".repeat(MAX_INVITATION_BYTES + 1)).is_err());
        // A round trip through the user-facing encoding is lossless.
        let encoded = blocked_token.encode().unwrap();
        assert_eq!(SignedInvitation::decode(&encoded).unwrap(), blocked_token);
    }

    #[test]
    fn ut_pap_1218_invitation_v3_hybrid_signatures_and_v2_rejection() {
        // CONFORMANCE: REQ-PAP-080 / UT-PAP-1218; REQ-PAP-080 / UT-PAP-1221
        // COUNTEREXAMPLE: A v3 invitation with a corrupted ML-DSA-65 signature still verifies, downgrading v3 -> v2 with PQ fields passes, or a legacy classical v2 invitation is still accepted.
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let id = identity(&dir);
        let token = store
            .issue_invitation(
                &id,
                &id.fingerprint(),
                7,
                "Alice",
                &["ip:127.0.0.1:4321".into()],
            )
            .unwrap();
        assert_eq!(token.payload.version, 3);
        assert_eq!(token.alg.as_deref(), Some(INVITATION_ALG_V3));
        assert!(token.pq_public_key.is_some());
        assert!(token.pq_signature.is_some());
        verify_invitation(&token).unwrap();

        let encoded = token.encode().unwrap();
        assert!(encoded.len() <= MAX_INVITATION_BYTES);
        assert_eq!(SignedInvitation::decode(&encoded).unwrap(), token);

        // Corrupt ML-DSA-65 signature -> rejected.
        let mut bad_pq = token.clone();
        let mut sig = bad_pq.pq_signature.clone().unwrap();
        let flipped = if sig.starts_with('a') { "b" } else { "a" };
        sig.replace_range(0..1, flipped);
        bad_pq.pq_signature = Some(sig);
        assert!(verify_invitation(&bad_pq).is_err());

        // Downgrading v3 -> v2 with or without PQ fields is rejected fail-closed.
        let mut downgrade = token.clone();
        downgrade.payload.version = 2;
        assert!(verify_invitation(&downgrade).is_err());

        let mut v2_payload = token.payload;
        v2_payload.version = 2;
        let mut v2_bytes = b"papyrus-invitation-v2\0".to_vec();
        v2_bytes.extend_from_slice(&serde_json::to_vec(&v2_payload).unwrap());
        let v2_sig = hex_encode(&id.sign(&v2_bytes).to_bytes());
        let v2_token = SignedInvitation {
            payload: v2_payload,
            signature: v2_sig,
            alg: None,
            pq_public_key: None,
            pq_signature: None,
        };
        assert!(verify_invitation(&v2_token).is_err());
    }

    /// UT-PAP-145 (traces to DET-PAP-120)
    #[test]
    fn ut_pap_145_invitation_is_single_use_under_contention() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);

        let token = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        store
            .redeem_invitation(&id.fingerprint(), &token, &fp(1), peers.is_blocked(&fp(1)))
            .unwrap();
        // Neither the same identity nor a different one may redeem again.
        assert!(store
            .redeem_invitation(&id.fingerprint(), &token, &fp(1), peers.is_blocked(&fp(1)))
            .is_err());
        assert!(store
            .redeem_invitation(&id.fingerprint(), &token, &fp(2), peers.is_blocked(&fp(2)))
            .is_err());
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Unknown);

        // Concurrent redemption of one id resolves with exactly one winner.
        let contested = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        let local = id.fingerprint();
        let winners: Vec<usize> = std::thread::scope(|scope| {
            let handles: Vec<_> = (10..26u8)
                .map(|i| {
                    let store = store.clone();
                    let token = contested.clone();
                    let local = local.clone();
                    scope.spawn(move || {
                        store
                            .redeem_invitation(&local, &token, &fp(i), false)
                            .map(|_| i as usize)
                            .ok()
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap())
                .collect()
        });
        assert_eq!(winners.len(), 1, "exactly one redemption succeeds");
        let listed = store.list_invitations().unwrap();
        let record = listed
            .iter()
            .find(|i| i.invitation_id == contested.payload.invitation_id)
            .unwrap();
        assert!(matches!(
            &record.state,
            InvitationState::Used { by, .. } if by == &fp(winners[0] as u8)
        ));
        let consented: Vec<String> = store
            .list_consent()
            .unwrap()
            .into_iter()
            .map(|c| c.identity)
            .collect();
        assert_eq!(
            consented.iter().filter(|c| **c != fp(1)).count(),
            1,
            "one new consent record, not one per attempt"
        );

        // No interleaving of redemption and blocking leaves a blocked
        // identity holding consent.
        let raced = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        let target = fp(60);
        std::thread::scope(|scope| {
            for i in 0..8 {
                let store = store.clone();
                let registry = peers.clone();
                let token = raced.clone();
                let local = local.clone();
                let target = target.clone();
                scope.spawn(move || {
                    if i % 2 == 0 {
                        // The racing thread reads the one blocklist, exactly as the gate does.
                        let _ = store.redeem_invitation(
                            &local,
                            &token,
                            &target,
                            registry.is_blocked(&target),
                        );
                    } else {
                        let _ = block_identity(&registry, &store, &target, "");
                    }
                });
            }
        });
        assert_eq!(
            gate(&peers, &store, &target),
            Admission::Blocked,
            "block wins or is applied after; never blocked-and-consented"
        );
    }

    /// UT-PAP-146 (traces to DET-PAP-120)
    #[test]
    fn ut_pap_146_withdrawal_is_explicit_about_what_it_cannot_undo() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);

        let unused = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        store
            .withdraw_invitation(&unused.payload.invitation_id)
            .unwrap();
        assert!(store
            .redeem_invitation(&id.fingerprint(), &unused, &fp(1), peers.is_blocked(&fp(1)))
            .is_err());
        // Idempotent.
        store
            .withdraw_invitation(&unused.payload.invitation_id)
            .unwrap();

        let used = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        store
            .redeem_invitation(&id.fingerprint(), &used, &fp(2), peers.is_blocked(&fp(2)))
            .unwrap();
        let refusal = store.withdraw_invitation(&used.payload.invitation_id);
        let message = match refusal {
            Err(ConsentError::Invalid(message)) => message,
            other => panic!("withdrawing a used invitation must refuse loudly: {other:?}"),
        };
        assert!(
            message.contains("already been used") && message.contains("disconnect"),
            "the refusal says what it cannot undo and names the remedy: {message}"
        );
        // It neither silently succeeded nor silently revoked.
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Consented);

        assert!(store.withdraw_invitation("no-such-invitation").is_err());
    }

    /// UT-PAP-148 (traces to DET-PAP-122)
    #[test]
    fn ut_pap_148_request_queue_is_bounded_per_identity() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);

        // A repeat knock updates in place and never grows the queue.
        for i in 0..50 {
            store
                .submit_request(&fp(1), &fp(1), &format!("note {i}"), false)
                .unwrap();
        }
        let queued = store.list_requests().unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].note, "note 49");
        let first_seen = queued[0].first_seen.clone();
        store
            .submit_request(&fp(1), &fp(1), "later", false)
            .unwrap();
        assert_eq!(store.list_requests().unwrap()[0].first_seen, first_seen);

        // A full queue refuses without evicting.
        for i in 2..(MAX_PENDING_REQUESTS as u8 + 1) {
            store
                .submit_request(&fp(i), &fp(i), "hello", false)
                .unwrap();
        }
        assert_eq!(store.list_requests().unwrap().len(), MAX_PENDING_REQUESTS);
        let before: Vec<String> = store
            .list_requests()
            .unwrap()
            .into_iter()
            .map(|r| r.identity)
            .collect();
        assert!(store
            .submit_request(&fp(200), &fp(200), "let me in", false)
            .is_err());
        let after: Vec<String> = store
            .list_requests()
            .unwrap()
            .into_iter()
            .map(|r| r.identity)
            .collect();
        assert_eq!(before, after, "a flood evicts nobody");

        // The store does not rely on its caller having gated.
        let other = TempDir::new().unwrap();
        let store = ConsentStore::new(other.path().to_path_buf()).unwrap();
        store.grant(&fp(1), ConsentOrigin::Request).unwrap();
        block_identity(&peers, &store, &fp(2), "").unwrap();
        // Already consented, and blocked: refused on the store's own checks
        // rather than on the caller's say-so.
        assert!(store.submit_request(&fp(1), &fp(1), "hi", false).is_err());
        assert!(store
            .submit_request(&fp(2), &fp(2), "hi", peers.is_blocked(&fp(2)))
            .is_err());

        // The note bound counts characters, not bytes.
        let at_limit = "é".repeat(MAX_NOTE_CHARS);
        store
            .submit_request(&fp(3), &fp(3), &at_limit, false)
            .unwrap();
        assert!(store
            .submit_request(&fp(4), &fp(4), &"a".repeat(MAX_NOTE_CHARS + 1), false)
            .is_err());
        assert!(store
            .submit_request(&fp(7), &fp(7), "bad\u{0}note", false)
            .is_err());
        assert!(store
            .list_requests()
            .unwrap()
            .iter()
            .all(|r| r.identity != fp(7)));
        store
            .submit_request(&fp(5), &fp(5), "please", false)
            .unwrap();

        // Markup is stored verbatim and never interpreted here; escaping is
        // the renderer's job.
        let markup = "<script>alert(1)</script>";
        store.submit_request(&fp(6), &fp(6), markup, false).unwrap();
        let stored = store
            .list_requests()
            .unwrap()
            .into_iter()
            .find(|r| r.identity == fp(6))
            .unwrap();
        assert_eq!(stored.note, markup);

        // Approve grants exactly one consent; decline grants none.
        store.approve_request(&fp(3)).unwrap();
        assert_eq!(gate(&peers, &store, &fp(3)), Admission::Consented);
        assert!(store
            .list_requests()
            .unwrap()
            .iter()
            .all(|r| r.identity != fp(3)));
        store.decline_request(&fp(5)).unwrap();
        assert_eq!(gate(&peers, &store, &fp(5)), Admission::Unknown);
        assert!(store.approve_request(&fp(250)).is_err());
        assert!(store.decline_request(&fp(250)).is_err());
    }

    /// UT-PAP-149 (traces to DET-PAP-118)
    #[test]
    fn ut_pap_149_blocking_outranks_every_prior_state() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);

        // Consented.
        store.grant(&fp(1), ConsentOrigin::Request).unwrap();
        block_identity(&peers, &store, &fp(1), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Blocked);

        // Holding an unused invitation.
        let held = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        block_identity(&peers, &store, &fp(2), "").unwrap();
        assert!(store
            .redeem_invitation(&id.fingerprint(), &held, &fp(2), peers.is_blocked(&fp(2)))
            .is_err());

        // Holding a pending request, with and without consent.
        store
            .submit_request(&fp(3), &fp(3), "hello", false)
            .unwrap();
        block_identity(&peers, &store, &fp(3), "").unwrap();
        assert!(store
            .list_requests()
            .unwrap()
            .iter()
            .all(|r| r.identity != fp(3)));
        assert_eq!(gate(&peers, &store, &fp(3)), Admission::Blocked);

        // Migrated consent.
        store.grant(&fp(4), ConsentOrigin::Migrated).unwrap();
        block_identity(&peers, &store, &fp(4), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(4)), Admission::Blocked);
        assert!(store
            .list_consent()
            .unwrap()
            .iter()
            .all(|c| c.identity != fp(4)));

        // Blocking nothing, and blocking twice, both succeed.
        block_identity(&peers, &store, &fp(9), "").unwrap();
        block_identity(&peers, &store, &fp(9), "").unwrap();
        assert_eq!(
            peers
                .list_blocked()
                .unwrap()
                .iter()
                .filter(|b| b.identity == fp(9))
                .count(),
            1
        );

        // Per profile: another profile is unaffected.
        let other = TempDir::new().unwrap();
        let other_store = ConsentStore::new(other.path().to_path_buf()).unwrap();
        let other_peers = crate::p2p::PeerStore::new(other.path().to_path_buf()).unwrap();
        other_store.grant(&fp(1), ConsentOrigin::Request).unwrap();
        assert_eq!(
            gate(&other_peers, &other_store, &fp(1)),
            Admission::Consented,
            "blocking in one profile says nothing about another"
        );
    }

    /// UT-PAP-150 (traces to DET-PAP-118)
    #[test]
    fn ut_pap_150_revocation_is_forward_only_and_unblock_restores_nothing() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);

        store.grant(&fp(1), ConsentOrigin::Request).unwrap();
        store.revoke(&fp(1)).unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Unknown);
        // Idempotent on an identity holding nothing.
        store.revoke(&fp(1)).unwrap();
        store.revoke(&fp(99)).unwrap();

        // Unblocking is not a restore.
        let token = store
            .issue_invitation(&id, &id.fingerprint(), 7, "", &[])
            .unwrap();
        store
            .redeem_invitation(&id.fingerprint(), &token, &fp(2), peers.is_blocked(&fp(2)))
            .unwrap();
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Consented);
        block_identity(&peers, &store, &fp(2), "").unwrap();
        unblock_identity(&peers, &fp(2)).unwrap();
        assert_eq!(
            gate(&peers, &store, &fp(2)),
            Admission::Unknown,
            "a previously blocked identity is a stranger, not a contact"
        );
        assert!(store
            .list_consent()
            .unwrap()
            .iter()
            .all(|c| c.identity != fp(2)));
        // The spent invitation stays spent, so it cannot be the way back in.
        assert!(store
            .redeem_invitation(&id.fingerprint(), &token, &fp(2), peers.is_blocked(&fp(2)))
            .is_err());
        unblock_identity(&peers, &fp(77)).unwrap();
    }

    /// UT-PAP-151 (traces to DET-PAP-118)
    #[test]
    fn ut_pap_151_migration_grandfathers_deliberate_peers_only_once() {
        let dir = TempDir::new().unwrap();
        let seeded = serde_json::json!({
            fp(1): { "identity": fp(1), "endpoint": fp(1), "label": "Alice",
                     "first_seen": "2026-01-01T00:00:00Z", "last_seen": "2026-01-01T00:00:00Z" },
            fp(2): { "identity": fp(2), "endpoint": fp(2), "label": "Bob",
                     "first_seen": "2026-01-01T00:00:00Z", "last_seen": "2026-01-01T00:00:00Z" },
            fp(3): { "identity": fp(3), "endpoint": fp(3), "label": "",
                     "first_seen": "2026-01-01T00:00:00Z", "last_seen": "2026-01-01T00:00:00Z" },
            fp(4): { "identity": fp(4), "endpoint": fp(4), "label": "   ",
                     "first_seen": "2026-01-01T00:00:00Z", "last_seen": "2026-01-01T00:00:00Z" },
        });
        let peers_path = dir.path().join("peers.json");
        fs::write(&peers_path, serde_json::to_vec_pretty(&seeded).unwrap()).unwrap();
        let peers_bytes = fs::read(&peers_path).unwrap();

        let store = store(&dir);
        let registry = peers(&dir);
        assert_eq!(gate(&registry, &store, &fp(1)), Admission::Consented);
        assert_eq!(gate(&registry, &store, &fp(2)), Admission::Consented);
        // An empty and a whitespace-only label are both "never deliberately
        // added", so neither is grandfathered.
        assert_eq!(gate(&registry, &store, &fp(3)), Admission::Unknown);
        assert_eq!(gate(&registry, &store, &fp(4)), Admission::Unknown);
        assert!(store
            .list_consent()
            .unwrap()
            .iter()
            .all(|c| matches!(c.origin, ConsentOrigin::Migrated)));
        // Every saved peer stays a valid outbound destination.
        assert_eq!(fs::read(&peers_path).unwrap(), peers_bytes);
        assert!(registry.list_blocked().unwrap().is_empty());

        // Idempotent, driven by the file's existence.
        let consent_bytes = fs::read(dir.path().join("consent.json")).unwrap();
        for _ in 0..2 {
            let _ = ConsentStore::new(dir.path().to_path_buf()).unwrap();
            assert_eq!(
                fs::read(dir.path().join("consent.json")).unwrap(),
                consent_bytes
            );
        }

        // A later revocation is never undone by a subsequent start.
        store.revoke(&fp(1)).unwrap();
        let store = ConsentStore::new(dir.path().to_path_buf()).unwrap();
        assert_eq!(gate(&registry, &store, &fp(1)), Admission::Unknown);

        // A peer added after migration is not retroactively grandfathered.
        let mut grown: serde_json::Value = serde_json::from_slice(&peers_bytes).unwrap();
        grown[fp(5)] = serde_json::json!({ "identity": fp(5), "endpoint": fp(5),
            "label": "Late", "first_seen": "2026-01-01T00:00:00Z",
            "last_seen": "2026-01-01T00:00:00Z" });
        fs::write(&peers_path, serde_json::to_vec_pretty(&grown).unwrap()).unwrap();
        let store = ConsentStore::new(dir.path().to_path_buf()).unwrap();
        assert_eq!(gate(&registry, &store, &fp(5)), Admission::Unknown);

        // A profile with no peers migrates to a present-but-empty marker.
        let fresh = TempDir::new().unwrap();
        let fresh_store = ConsentStore::new(fresh.path().to_path_buf()).unwrap();
        assert!(fresh.path().join("consent.json").exists());
        assert!(fresh_store.list_consent().unwrap().is_empty());
    }
    /// UT-PAP-144 (traces to DET-PAP-120): the suggested name is signed, so it
    /// is authenticated as what the issuer calls itself — and nothing more.
    #[test]
    fn ut_pap_144_suggested_name_is_signed_bounded_and_only_a_suggestion() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        let id = identity(&dir);

        let token = store
            .issue_invitation(&id, &id.fingerprint(), 7, "  Alice at Work  ", &[])
            .unwrap();
        assert_eq!(token.payload.display_name, "Alice at Work", "trimmed, kept");

        // It is covered by the signature: an attacker cannot swap the name on
        // an otherwise valid invitation.
        let mut tampered = token.clone();
        tampered.payload.display_name = "Papyrus Support".into();
        assert!(verify_invitation(&tampered).is_err());

        // Anything unusable degrades to no suggestion rather than failing the
        // invitation — being unable to name someone is no reason to refuse to
        // connect.
        for hostile in [
            "",
            "   ",
            &"n".repeat(MAX_SUGGESTED_NAME_CHARS + 1),
            "line\u{0}break",
        ] {
            let issued = store
                .issue_invitation(&id, &id.fingerprint(), 7, hostile, &[])
                .unwrap();
            assert_eq!(
                issued.payload.display_name, "",
                "unusable suggestion is dropped"
            );
            verify_invitation(&issued).unwrap();
        }
        assert_eq!(usable_suggested_name("<script>alert(1)</script>"), "<script>alert(1)</script>",
            "markup is carried verbatim and left for the renderer to escape, never interpreted here");

        // A name suggestion grants nothing on its own.
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Unknown);
    }

    /// UT-PAP-156 (DET-PAP-128): the reciprocal origin is provenance the
    /// surface can report — and nothing the decision ever consults.
    #[test]
    fn ut_pap_156_reciprocal_origin_round_trips_and_never_reaches_a_decision() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);

        store
            .grant(
                &fp(1),
                ConsentOrigin::Invitation {
                    id: "inv-issued".into(),
                },
            )
            .unwrap();
        store.grant(&fp(2), ConsentOrigin::Request).unwrap();
        store.grant(&fp(3), ConsentOrigin::Migrated).unwrap();
        store
            .grant(
                &fp(4),
                ConsentOrigin::Reciprocal {
                    invitation_id: "inv-theirs".into(),
                },
            )
            .unwrap();

        // All four are distinguishable, and the reciprocal one carries the
        // invitation it arose from — the surface has to be able to say "you
        // granted this when you used their invitation" rather than misreport
        // it as an invitation this profile issued.
        let by_identity = |want: &str| {
            store
                .list_consent()
                .unwrap()
                .into_iter()
                .find(|c| c.identity == want)
                .expect("consent record")
                .origin
        };
        assert!(
            matches!(by_identity(&fp(1)), ConsentOrigin::Invitation { id } if id == "inv-issued")
        );
        assert_eq!(by_identity(&fp(2)), ConsentOrigin::Request);
        assert_eq!(by_identity(&fp(3)), ConsentOrigin::Migrated);
        assert!(
            matches!(by_identity(&fp(4)), ConsentOrigin::Reciprocal { invitation_id } if invitation_id == "inv-theirs"),
            "the reciprocal origin must survive the write-then-read cycle with its invitation id",
        );

        // Serialized under the existing discriminator, so a stored record is
        // readable by the same parser as the other three.
        let raw = crate::library_fs::read_to_string(dir.path().join("consent.json")).unwrap();
        let stored: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            stored[&fp(4)]["origin"]["kind"],
            "reciprocal",
            "unexpected on-disk shape: {raw}",
        );

        // The decision turns on presence alone. A reciprocal grant is admitted
        // byte-for-byte as a requested one is: no branch anywhere may consult
        // the origin to reach an admission.
        for identity in [fp(1), fp(2), fp(3), fp(4)] {
            assert_eq!(store.admit(&identity).unwrap(), Admission::Consented);
            assert_eq!(gate(&peers, &store, &identity), Admission::Consented);
        }

        // An unknown kind is an error, never a permissive default: a corrupt
        // store must not read as one that admits.
        crate::library_fs::write(
            dir.path().join("consent.json"),
            br#"{"aa":{"granted_at":"2026-07-25T00:00:00Z","origin":{"kind":"whatever"}}}"#,
        )
        .unwrap();
        assert!(
            store.admit(&fp(1)).is_err(),
            "an unreadable consent store must fail closed, not answer 'nobody'",
        );
    }

    /// UT-PAP-157 (DET-PAP-128), store half: blocking outranks a reciprocal
    /// grant, and revocation treats it like any other consent.
    #[test]
    fn ut_pap_157_blocking_outranks_reciprocity_and_revocation_is_ordinary() {
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);

        // Granted, then blocked through the one composing operation the API
        // uses — `PeerStore::block` alone only lists the identity; ending the
        // consent in the same act is what REQ-PAP-147 requires, and testing
        // the half would have asserted a guarantee nothing provides.
        store
            .grant(
                &fp(1),
                ConsentOrigin::Reciprocal {
                    invitation_id: "inv".into(),
                },
            )
            .unwrap();
        block_identity(&peers, &store, &fp(1), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Blocked);
        assert!(
            store
                .list_consent()
                .unwrap()
                .iter()
                .all(|c| c.identity != fp(1)),
            "blocking must end the consent, not merely outrank it",
        );

        // Unblocking restores nothing (REQ-PAP-147): the identity is a
        // stranger again and must be invited or approved afresh.
        unblock_identity(&peers, &fp(1)).unwrap();
        assert_eq!(
            gate(&peers, &store, &fp(1)),
            Admission::Unknown,
            "unblocking must not hand a reciprocal relationship back",
        );

        // Disconnect removes it with no special case.
        store
            .grant(
                &fp(2),
                ConsentOrigin::Reciprocal {
                    invitation_id: "inv".into(),
                },
            )
            .unwrap();
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Consented);
        store.revoke(&fp(2)).unwrap();
        assert_eq!(gate(&peers, &store, &fp(2)), Admission::Unknown);
    }

    /// UT-PAP-292 (DET-PAP-211): paths are inside the signed payload.
    #[test]
    fn ut_pap_292_invitation_paths_are_signed_and_required() {
        // CONFORMANCE: REQ-PAP-149 / UT-PAP-292
        // COUNTEREXAMPLE: an invitation with only an endpoint id is accepted
        // and then fails at dial time with iroh's "No addressing information available".
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let id = identity(&dir);
        let token = store
            .issue_invitation(
                &id,
                &id.fingerprint(),
                7,
                "",
                &[
                    "relay:https://relay.example".into(),
                    "ip:127.0.0.1:9".into(),
                ],
            )
            .unwrap();
        assert_eq!(token.payload.version, INVITATION_VERSION);
        assert_eq!(
            token.payload.paths,
            vec![
                "relay:https://relay.example".to_string(),
                "ip:127.0.0.1:9".to_string()
            ]
        );
        let mut stripped = token.clone();
        stripped.payload.paths.clear();
        assert!(
            verify_invitation(&stripped).is_err(),
            "clearing signed paths must fail verification"
        );
        let mut v1 = token.clone();
        v1.payload.version = 1;
        assert!(
            verify_invitation(&v1).is_err(),
            "version-1 tokens are not accepted"
        );
    }

    /// UT-PAP-293 (DET-PAP-212): receive-off suspends; block remains permanent.
    #[test]
    fn ut_pap_293_receive_off_suspends_without_blocking() {
        // CONFORMANCE: REQ-PAP-147 / UT-PAP-293
        // COUNTEREXAMPLE: receive-off writes the blocklist, or clearing the
        // switch requires a new invitation.
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);
        store
            .grant(
                &fp(1),
                ConsentOrigin::Reciprocal {
                    invitation_id: "inv".into(),
                },
            )
            .unwrap();
        assert_eq!(store.admit(&fp(1)).unwrap(), Admission::Consented);
        store.set_receive_suspended(&fp(1), true).unwrap();
        assert_eq!(store.admit(&fp(1)).unwrap(), Admission::Unknown);
        let listed = store.list_consent().unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].receive_suspended);
        assert!(matches!(listed[0].origin, ConsentOrigin::Reciprocal { .. }));
        store.set_receive_suspended(&fp(1), false).unwrap();
        assert_eq!(store.admit(&fp(1)).unwrap(), Admission::Consented);
        assert!(!store.list_consent().unwrap()[0].receive_suspended);
        assert!(store.set_receive_suspended(&fp(3), true).is_err());
        block_identity(&peers, &store, &fp(1), "").unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Blocked);
        assert!(store.list_consent().unwrap().is_empty());
        unblock_identity(&peers, &fp(1)).unwrap();
        assert_eq!(gate(&peers, &store, &fp(1)), Admission::Unknown);
    }

    #[test]
    fn ut_pap_142_and_144_lowercase_fingerprints_owner_only_and_relay_ssrf() {
        // CONFORMANCE: REQ-PAP-143 / UT-PAP-142
        // CONFORMANCE: REQ-PAP-145 / UT-PAP-144
        // COUNTEREXAMPLE: an uppercase 64-hex fingerprint is written to blocklist.json and misses iroh's lowercase EndpointId, consent.json/peers.json are world-readable, or a peer stores an http://169.254.169.254 relay URL.
        let dir = TempDir::new().unwrap();
        let store = store(&dir);
        let peers = peers(&dir);

        let upper = "AA".repeat(32);
        let lower = "aa".repeat(32);
        assert!(
            peers.block(&upper, "bad").is_err(),
            "uppercase hex fingerprint must be rejected by PeerStore"
        );
        assert!(
            store.grant(&upper, ConsentOrigin::Request).is_err(),
            "uppercase hex fingerprint must be rejected by ConsentStore"
        );

        // Legacy mixed-case on-disk entry in blocklist.json must still match lowercase iroh EndpointId.
        fs::write(
            dir.path().join("blocklist.json"),
            format!(
                r#"{{"{upper}": {{"label": "legacy", "blocked_at": "2026-11-30T00:00:00Z"}}}}"#
            ),
        )
        .unwrap();
        assert!(
            peers.is_blocked(&lower),
            "legacy mixed-case blocklist key must match lowercase EndpointId"
        );
        assert!(
            peers.is_blocked_checked(&lower).unwrap(),
            "is_blocked_checked must match lowercase EndpointId against legacy mixed-case key"
        );

        // Owner-only file permissions on atomically written consent/peer files.
        store.grant(&fp(4), ConsentOrigin::Request).unwrap();
        peers.connect_peer(&fp(4), &fp(4)).unwrap();
        assert!(
            crate::private_fs::is_owner_only(&dir.path().join("consent.json")).unwrap(),
            "consent.json must be owner-only"
        );
        assert!(
            crate::private_fs::is_owner_only(&dir.path().join("peers.json")).unwrap(),
            "peers.json must be owner-only"
        );

        // Non-HTTPS or private/loopback relay URLs must be rejected in peer paths.
        for bad_relay in [
            "relay:http://169.254.169.254:80",
            "relay:https://127.0.0.1:443",
            "relay:https://10.0.0.1:443",
            "relay:https://localhost:443",
        ] {
            let res = peers.record_peer_paths(&fp(4), &[bad_relay.to_string()]);
            assert!(
                res.is_err() && peers.peer(&fp(4)).unwrap().paths.is_empty(),
                "forged relay path {bad_relay} must not be stored"
            );
        }

        // Single-use Accepted receipt and retirement on revoke / forget_person.
        let id = identity(&dir);
        let paths = vec!["relay:https://relay.example".to_string()];
        let token1 = store
            .issue_invitation(&id, &id.fingerprint(), 7, "Alice", &paths)
            .unwrap();
        store
            .redeem_invitation(&id.fingerprint(), &token1, &fp(5), false)
            .unwrap();
        assert!(
            store
                .consume_accepted_receipt(&token1.payload.invitation_id, &fp(5))
                .unwrap(),
            "first Accepted receipt must be consumed"
        );
        assert!(
            !store
                .consume_accepted_receipt(&token1.payload.invitation_id, &fp(5))
                .unwrap(),
            "replayed Accepted receipt must be rejected"
        );

        let token2 = store
            .issue_invitation(&id, &id.fingerprint(), 7, "Alice", &paths)
            .unwrap();
        store
            .redeem_invitation(&id.fingerprint(), &token2, &fp(6), false)
            .unwrap();
        peers.connect_peer(&fp(6), &fp(6)).unwrap();
        forget_person(&peers, &store, &fp(6)).unwrap();
        assert!(
            !store
                .consume_accepted_receipt(&token2.payload.invitation_id, &fp(6))
                .unwrap(),
            "Accepted receipt after forget_person/revoke must be rejected"
        );
    }
}
