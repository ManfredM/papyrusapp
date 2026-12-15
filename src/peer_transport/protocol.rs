//! Peer wire identifiers, bounds, envelopes, errors, and framing.

use serde::{Deserialize, Serialize};

use super::reception::ReceivedArtifact;

pub const ALPN: &[u8] = b"papyrus/artifact/1";
pub const PROTOCOL: &str = "papyrus/artifact/1";
/// Direct consented peer channel for E2E `Share_P2P` grant offers and
/// best-effort revocation notices (REQ-PAP-463, DET-PAP-487, issue #2336).
pub const KEY_LEASE_ALPN: &[u8] = b"papyrus/key-lease/1";
pub const MAX_KEY_LEASE_BYTES: usize = 32 * 1024;
pub const INTRODUCTION_VERSION: u8 = 1;
pub const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_ACK_BYTES: usize = 4096;
pub(crate) const MAX_CONNECT_ACK_BYTES: usize = 16 * 1024;
pub(crate) const MAX_KEY_LEASE_ACK_BYTES: usize = 16 * 1024;

/// The two consent-establishing exchanges, kept on their own ALPN so their
/// admission rules, bounds, and failure modes are independent of transport
/// that only consented identities can reach (DET-PAP-121).
pub const CONNECT_ALPN: &[u8] = b"papyrus/connect/1";
/// Three orders of magnitude below `MAX_ARTIFACT_BYTES` (2048x smaller) while
/// accommodating hybrid post-quantum (`Ed25519` + `ML-DSA-65`) `SignedInvitation`
/// v3 redemptions (`MAX_INVITATION_BYTES` = 16 KiB): this is the one channel an
/// uninvited identity can reach, so it must be cheapest to refuse.
pub const MAX_CONNECT_BYTES: usize = 32 * 1024;

/// One refusal for every rejected connection, whatever the reason. Blocked and
/// merely-uninvited identities must be indistinguishable from outside.
pub(crate) const REFUSED_CODE: u32 = 0;
pub(crate) const REFUSED_REASON: &[u8] = b"refused";
/// The same constancy on the control channel's acknowledgement.
pub(crate) const REFUSED_DETAIL: &str = "refused";

#[derive(Debug)]
pub enum P2pError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
    Network(String),
}

impl std::fmt::Display for P2pError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "peer storage error: {e}"),
            Self::Json(e) => write!(f, "peer data error: {e}"),
            Self::Invalid(e) => write!(f, "{e}"),
            Self::Network(e) => write!(f, "peer is unreachable: {e}"),
        }
    }
}

impl std::error::Error for P2pError {}

impl From<std::io::Error> for P2pError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for P2pError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Ack {
    pub(crate) ok: bool,
    pub(crate) detail: String,
    pub(crate) received: Option<ReceivedArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ReviewAck {
    pub(crate) ok: bool,
    pub(crate) detail: String,
    pub(crate) envelope_id: Option<String>,
}

/// The connection-control messages (DET-PAP-121). Nothing here carries a
/// document, a review, or an attachment of any kind.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ConnectRequest {
    Redeem {
        token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        xwing_attestation: Option<crate::ledger::identity::XWingKeyAttestation>,
    },
    Request {
        endpoint: String,
        note: String,
    },
    /// DET-PAP-211 / DD-147: acceptor notifies the issuer. Grants nothing.
    Accepted {
        invitation_id: String,
        acceptor: String,
        name: String,
        paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        xwing_attestation: Option<crate::ledger::identity::XWingKeyAttestation>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ConnectAck {
    pub(crate) ok: bool,
    /// Constant on every failure, so the acknowledgement distinguishes success
    /// from refusal and nothing else — the accept-requests switch's state is
    /// not observable from outside.
    pub(crate) detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) xwing_attestation: Option<crate::ledger::identity::XWingKeyAttestation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeyLeasePeerMessage {
    Offer { grant_token: String },
    Revoked { lease_id: String, revoked_ms: u64 },
    PubKeyRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyLeasePeerAck {
    pub ok: bool,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xwing_attestation: Option<crate::ledger::identity::XWingKeyAttestation>,
}

pub(crate) fn encode_frame(artifact: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(8 + artifact.len());
    framed.extend_from_slice(&(artifact.len() as u64).to_be_bytes());
    framed.extend_from_slice(artifact);
    framed
}

pub(crate) fn decode_frame(framed: &[u8]) -> Result<&[u8], P2pError> {
    if framed.len() < 8 {
        return Err(P2pError::Invalid("truncated artifact frame".into()));
    }
    let len = u64::from_be_bytes(framed[..8].try_into().expect("eight bytes"));
    if len > MAX_ARTIFACT_BYTES as u64 {
        return Err(P2pError::Invalid(
            "artifact exceeds the 64 MiB limit".into(),
        ));
    }
    let len = len as usize;
    if framed.len() != 8 + len {
        return Err(P2pError::Invalid("artifact frame length mismatch".into()));
    }
    Ok(&framed[8..])
}
