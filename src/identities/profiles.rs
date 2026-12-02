//! Identity profile domain contracts.

use std::io;

use serde::{Deserialize, Serialize};

use crate::ledger::identity::IdentityError;

#[derive(Debug)]
pub enum IdentitiesError {
    Io(io::Error),
    /// Durable identity state fails validation; nothing was changed.
    Corrupt(String),
    /// An identity-sensitive operation is in flight; retry after it settles.
    Busy(String),
    /// No profile has the addressed fingerprint.
    NotFound(String),
    /// The request conflicts with existing profile state.
    Conflict(String),
    /// A required exact confirmation or recoverability proof is missing.
    Confirmation(String),
    /// The request itself is malformed (bad name, bad fingerprint form).
    Invalid(String),
    Identity(IdentityError),
}

impl std::fmt::Display for IdentitiesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdentitiesError::Io(e) => write!(f, "identity profile i/o error: {e}"),
            IdentitiesError::Corrupt(m) => write!(f, "identity profiles are corrupt: {m}"),
            IdentitiesError::Busy(m) => write!(f, "identity operation in progress: {m}"),
            IdentitiesError::NotFound(m) => write!(f, "unknown identity: {m}"),
            IdentitiesError::Conflict(m) => write!(f, "identity conflict: {m}"),
            IdentitiesError::Confirmation(m) => write!(f, "confirmation required: {m}"),
            IdentitiesError::Invalid(m) => write!(f, "invalid identity request: {m}"),
            IdentitiesError::Identity(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for IdentitiesError {}

impl From<io::Error> for IdentitiesError {
    fn from(e: io::Error) -> Self {
        IdentitiesError::Io(e)
    }
}

impl From<IdentityError> for IdentitiesError {
    fn from(e: IdentityError) -> Self {
        IdentitiesError::Identity(e)
    }
}

/// Lifecycle state of one profile in the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileState {
    Established,
    /// Retirement was durably decided; removal resumes across restart.
    Retiring,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub fingerprint: String,
    pub display_name: String,
    pub state: ProfileState,
    /// Whether this profile's inbound endpoint stays bound while another
    /// profile is active (REQ-PAP-141). Absent in older indexes means off, so
    /// existing collections adopt the default without migration. Device-local
    /// index metadata like `display_name`: never in any shared artifact.
    #[serde(default)]
    pub background_reception: bool,
    /// Whether identities this profile has never met may ask to connect
    /// (REQ-PAP-146). Absent means off, so every pre-existing profile — and
    /// every new one — starts with the door shut and no migration step.
    #[serde(default)]
    pub accept_requests: bool,
}

/// One identity that has been set aside, and what is needed to name it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetiredRecord {
    pub fingerprint: String,
    pub display_name: Option<String>,
    pub retired_at: String,
    /// Directory name under `identities/retired/`, not a full path: the data
    /// directory can move between runs, and a stored absolute path would then
    /// point at nothing.
    pub directory: String,
}

/// Non-secret view of one profile for the authenticated list route.
#[derive(Debug, Clone, Serialize)]
pub struct ProfileView {
    pub fingerprint: String,
    pub display_name: String,
    pub state: ProfileState,
    pub active: bool,
    /// The stay-reachable preference (REQ-PAP-141).
    pub background_reception: bool,
    /// The ask-to-connect preference (REQ-PAP-146). Off by default.
    pub accept_requests: bool,
    /// Most recent inbound bind failure for this profile, if any — isolated
    /// per profile, never fatal to the collection (DET-PAP-113).
    pub bind_error: Option<String>,
}

impl super::IdentityRegistry {
    /// Validate every recoverability and collection invariant while the caller
    /// owns the mutation gate, before external cleanup or durable retirement.
    pub(super) fn validate_retirement(
        &self,
        fingerprint: &str,
        confirmation: &str,
        evidence: super::RetireEvidence,
    ) -> Result<String, IdentitiesError> {
        let fingerprint = super::validate_fingerprint(fingerprint)?;
        if confirmation != super::RETIRE_CONFIRMATION {
            return Err(IdentitiesError::Confirmation(format!(
                "enter exactly {}",
                super::RETIRE_CONFIRMATION
            )));
        }
        {
            let index = self.index.lock().expect("index lock poisoned");
            if !index
                .profiles
                .iter()
                .any(|profile| profile.fingerprint == fingerprint)
            {
                return Err(IdentitiesError::NotFound(fingerprint));
            }
            if index.profiles.len() <= 1 {
                return Err(IdentitiesError::Conflict(
                    "the last remaining identity cannot be retired; create or restore a replacement first"
                        .into(),
                ));
            }
            if index.active_fingerprint == fingerprint {
                return Err(IdentitiesError::Conflict(
                    "this identity is active; switch to another identity before retiring it".into(),
                ));
            }
        }
        match evidence {
            super::RetireEvidence::VerifiedBackup { digest } => {
                let verified = self
                    .verified_backups
                    .lock()
                    .expect("verification lock poisoned")
                    .get(&fingerprint)
                    .cloned();
                if !matches!(
                    verified,
                    Some((expected, at))
                        if expected == digest
                            && at.elapsed() <= super::BACKUP_VERIFICATION_WINDOW
                ) {
                    return Err(IdentitiesError::Confirmation(
                        "no freshly verified backup for this identity; verify its backup again"
                            .into(),
                    ));
                }
            }
            super::RetireEvidence::LoseContinuity { acknowledgement } => {
                if acknowledgement != super::CONTINUITY_LOSS {
                    return Err(IdentitiesError::Confirmation(format!(
                        "enter exactly {}",
                        super::CONTINUITY_LOSS
                    )));
                }
            }
        }
        Ok(fingerprint)
    }
}
