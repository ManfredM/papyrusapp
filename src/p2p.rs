//! Signed peer introductions and direct artifact exchange (SYS-PAP-007,
//! DET-PAP-039/040).

use crate::library_fs as fs;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::ledger::proof::{self, Verdict};
use crate::ledger::PeerIntroduction;

pub use crate::peer_transport::protocol::{
    P2pError, ALPN, CONNECT_ALPN, INTRODUCTION_VERSION, MAX_ARTIFACT_BYTES, MAX_CONNECT_BYTES,
    PROTOCOL,
};
pub use crate::peer_transport::reception::{
    DropReturnSummary, ReceivedArtifact, ReceivedGroup, ReceivedVersion,
};
pub use crate::peer_transport::{
    node::{ArrivalNotify, P2pNode},
    use_test_relay,
};
/// REQ-PAP-143: the blocklist's own refusal, kept for the paths that report a
/// reason to the *local* user. The wire refusal stays `REFUSED_REASON`, so a
/// blocked identity still cannot tell itself apart from an uninvited one.
pub(crate) const BLOCKED_MSG: &str = "sender is blocked";

// Process-wide guard for the blocklist ledger (REQ-PAP-143). A module static
// rather than a `PeerStore` field so the artifact path, the review path (which
// builds its own `PeerStore` over the same data dir), and any direct caller all
// serialize read-modify-write on the same on-disk file.
static BLOCK_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerInfo {
    pub identity: String,
    pub endpoint: String,
    pub label: String,
    pub first_seen: String,
    pub last_seen: String,
    /// DET-PAP-137: when a redemption *this* profile performed succeeded
    /// against this identity. Redemption executes on the **issuing** node and
    /// grants consent there before it can return success, so this is the one
    /// local fact besides a landed delivery that proves the remote node
    /// admitted us. Optional and skipped when absent, so an existing
    /// `peers.json` reads unchanged and an unrelated write does not rewrite it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admitted_at: Option<String>,
    /// DET-PAP-137: when a connection request was submitted to this identity.
    /// Evidence of an *act*, never of a permission: REQ-PAP-146's approval is
    /// silent, so this says only that the direction is no longer known shut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_at: Option<String>,
    /// Dialable paths learned from an invitation or a successful contact
    /// (DET-PAP-211). Empty means the peer can only be reached by address
    /// lookup. Existing `peers.json` rows read as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// DET-PAP-212: send-off for this person. Local only; `admit()` never
    /// reads it. Default false so older `peers.json` rows stay sendable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub send_suspended: bool,
    /// REQ-PAP-463 (issue #2340): peer's attested hybrid post-quantum `X-Wing`
    /// (`X25519` + `ML-KEM-768`) encryption public key (1,216 bytes, base64url).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xwing_public_key_b64u: Option<String>,
}

/// DET-PAP-137: what a registry write records about the outbound direction.
/// Deliberately not two booleans: the two facts arise from different acts and
/// no write establishes both, so a single value makes that structural.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundEvidence {
    /// The write says nothing new about whether this user may send.
    None,
    /// A redemption this profile performed succeeded against this identity.
    Admitted,
    /// A connection request was submitted to this identity.
    Asked,
}

/// REQ-PAP-143 / DET-PAP-115: one blocklist entry as stored in `blocklist.json`
/// (keyed by full fingerprint). Carries only a device-local label and the
/// first-blocked time — never content, endpoint secret, or private key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
struct BlockRecord {
    label: String,
    blocked_at: String,
}

/// The API/UI view of a blocked identity (the fingerprint key folded back in).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockedIdentity {
    pub identity: String,
    pub label: String,
    pub blocked_at: String,
}

#[derive(Clone)]
pub struct PeerStore {
    pub(crate) root: PathBuf,
    pub(crate) lock: Arc<Mutex<()>>,
}

impl PeerStore {
    pub fn new(root: PathBuf) -> Result<Self, P2pError> {
        fs::create_dir_all(root.join("inbox"))?;
        Ok(Self {
            root,
            lock: Arc::new(Mutex::new(())),
        })
    }

    /// Construct a read-only handle over a profile root without creating
    /// directories or files on disk (DET-PAP-395).
    pub fn open_readonly(root: PathBuf) -> Self {
        Self {
            root,
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn peers_path(&self) -> PathBuf {
        self.root.join("peers.json")
    }
    pub(crate) fn inbox_index_path(&self) -> PathBuf {
        self.root.join("inbox").join("index.json")
    }

    pub fn list_peers(&self) -> Result<Vec<PeerInfo>, P2pError> {
        let peers = read_peers_canonical(&self.peers_path())?;
        Ok(peers.into_values().collect())
    }

    pub fn peer(&self, identity: &str) -> Result<PeerInfo, P2pError> {
        let key = identity.to_ascii_lowercase();
        self.list_peers()?
            .into_iter()
            .find(|p| p.identity == key)
            .ok_or_else(|| P2pError::Invalid(format!("unknown peer identity {identity}")))
    }

    /// Rename only the device-local presentation of a saved identity
    /// (REQ-PAP-066). Transport addressing always remains fingerprint-based.
    pub fn rename_peer(&self, identity: &str, label: &str) -> Result<PeerInfo, P2pError> {
        validate_fingerprint(identity)?;
        validate_label(label)?;
        let label = label.trim();
        if label.is_empty() {
            return Err(P2pError::Invalid("peer name cannot be empty".into()));
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let peer = peers
            .get_mut(identity)
            .ok_or_else(|| P2pError::Invalid(format!("unknown peer identity {identity}")))?;
        peer.label = label.to_string();
        let renamed = peer.clone();
        write_json_atomic(&self.peers_path(), &peers)?;
        Ok(renamed)
    }

    pub fn set_send_suspended(
        &self,
        identity: &str,
        suspended: bool,
    ) -> Result<PeerInfo, P2pError> {
        validate_fingerprint(identity)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let peer = peers
            .get_mut(identity)
            .ok_or_else(|| P2pError::Invalid(format!("unknown peer identity {identity}")))?;
        peer.send_suspended = suspended;
        let updated = peer.clone();
        write_json_atomic(&self.peers_path(), &peers)?;
        Ok(updated)
    }

    pub fn import_artifact(&self, artifact: &[u8], label: &str) -> Result<PeerInfo, P2pError> {
        let presented = proof::verify_presented(artifact);
        if presented.verdict != Verdict::Verified {
            return Err(P2pError::Invalid(format!(
                "cannot introduce a peer from a {} document: {}",
                verdict_name(presented.verdict),
                presented.detail
            )));
        }
        let entry = presented.entry.expect("verified proof has an entry");
        let intro = validate_introduction(&entry.author, entry.peer.as_ref())?;
        self.upsert(&entry.author, &intro.endpoint, label)
    }

    fn upsert(&self, identity: &str, endpoint: &str, label: &str) -> Result<PeerInfo, P2pError> {
        self.upsert_with(identity, endpoint, label, OutboundEvidence::None)
    }

    /// As [`PeerStore::upsert`], recording one piece of outbound evidence
    /// (DET-PAP-137). Evidence already held is never cleared: the two facts are
    /// independent, and a later write of one must not erase the other.
    fn upsert_with(
        &self,
        identity: &str,
        endpoint: &str,
        label: &str,
        evidence: OutboundEvidence,
    ) -> Result<PeerInfo, P2pError> {
        validate_fingerprint(identity)?;
        validate_label(label)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let now = crate::store::now_rfc3339();
        let first_seen = peers
            .get(identity)
            .map(|p| p.first_seen.clone())
            .unwrap_or_else(|| now.clone());
        let effective_label = if label.trim().is_empty() {
            peers
                .get(identity)
                .map(|p| p.label.clone())
                .unwrap_or_default()
        } else {
            label.trim().to_string()
        };
        let existing = peers.get(identity);
        let admitted_at = match evidence {
            OutboundEvidence::Admitted => Some(now.clone()),
            _ => existing.and_then(|p| p.admitted_at.clone()),
        };
        let asked_at = match evidence {
            OutboundEvidence::Asked => Some(now.clone()),
            _ => existing.and_then(|p| p.asked_at.clone()),
        };
        let paths = existing.map(|p| p.paths.clone()).unwrap_or_default();
        let send_suspended = existing.map(|p| p.send_suspended).unwrap_or(false);
        let xwing_public_key_b64u = existing.and_then(|p| p.xwing_public_key_b64u.clone());
        let peer = PeerInfo {
            identity: identity.to_string(),
            endpoint: endpoint.to_string(),
            label: effective_label,
            first_seen,
            last_seen: now,
            admitted_at,
            asked_at,
            paths,
            send_suspended,
            xwing_public_key_b64u,
        };
        peers.insert(identity.to_string(), peer.clone());
        write_json_atomic(&self.peers_path(), &peers)?;
        Ok(peer)
    }

    fn blocklist_path(&self) -> PathBuf {
        self.root.join("blocklist.json")
    }

    /// REQ-PAP-143 / DET-PAP-115: whether an identity is on the blocklist. The
    /// accept path consults this first, before reading or verifying anything.
    /// As [`PeerStore::is_blocked`], but surfacing a damaged blocklist instead
    /// of reporting "not blocked". The gate refuses on the error: a blocklist
    /// that cannot be read must not silently admit everyone it used to refuse.
    pub fn is_blocked_checked(&self, identity: &str) -> Result<bool, P2pError> {
        let _guard = BLOCK_LOCK
            .lock()
            .map_err(|_| P2pError::Invalid("blocklist lock poisoned".into()))?;
        let key = identity.to_ascii_lowercase();
        Ok(
            read_json_map_lowercase::<BlockRecord>(&self.blocklist_path())?
                .contains_key(key.as_str()),
        )
    }

    pub fn is_blocked(&self, identity: &str) -> bool {
        let _guard = BLOCK_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let key = identity.to_ascii_lowercase();
        read_json_map_lowercase::<BlockRecord>(&self.blocklist_path())
            .map(|map| map.contains_key(key.as_str()))
            .unwrap_or(false)
    }

    /// Add an identity to the blocklist and atomically detach any saved peer of
    /// that fingerprint, so the user can no longer send to it (REQ-PAP-143).
    pub fn block(&self, identity: &str, label: &str) -> Result<BlockedIdentity, P2pError> {
        validate_fingerprint(identity)?;
        validate_label(label)?;
        let blocked = {
            let _guard = BLOCK_LOCK
                .lock()
                .map_err(|_| P2pError::Invalid("blocklist lock poisoned".into()))?;
            let mut map = read_json_map_lowercase::<BlockRecord>(&self.blocklist_path())?;
            let now = crate::store::now_rfc3339();
            let record = map
                .entry(identity.to_string())
                .or_insert_with(|| BlockRecord {
                    label: label.trim().to_string(),
                    blocked_at: now.clone(),
                });
            if !label.trim().is_empty() {
                record.label = label.trim().to_string();
            }
            let view = BlockedIdentity {
                identity: identity.to_string(),
                label: record.label.clone(),
                blocked_at: record.blocked_at.clone(),
            };
            write_json_atomic(&self.blocklist_path(), &map)?;
            view
        };
        self.forget_peer(identity)?;
        Ok(blocked)
    }

    /// Remove an identity from the blocklist. It does **not** restore any peer
    /// relationship — the user must deliberately re-add the peer (REQ-PAP-143).
    pub fn unblock(&self, identity: &str) -> Result<(), P2pError> {
        validate_fingerprint(identity)?;
        let _guard = BLOCK_LOCK
            .lock()
            .map_err(|_| P2pError::Invalid("blocklist lock poisoned".into()))?;
        let mut map = read_json_map_lowercase::<BlockRecord>(&self.blocklist_path())?;
        if map.remove(identity).is_some() {
            write_json_atomic(&self.blocklist_path(), &map)?;
        }
        Ok(())
    }

    pub fn list_blocked(&self) -> Result<Vec<BlockedIdentity>, P2pError> {
        let _guard = BLOCK_LOCK
            .lock()
            .map_err(|_| P2pError::Invalid("blocklist lock poisoned".into()))?;
        let map = read_json_map_lowercase::<BlockRecord>(&self.blocklist_path())?;
        let mut blocked: Vec<BlockedIdentity> = map
            .into_iter()
            .map(|(identity, record)| BlockedIdentity {
                identity,
                label: record.label,
                blocked_at: record.blocked_at,
            })
            .collect();
        blocked.sort_by(|a, b| {
            a.blocked_at
                .cmp(&b.blocked_at)
                .then(a.identity.cmp(&b.identity))
        });
        Ok(blocked)
    }

    pub(crate) fn forget_peer(&self, identity: &str) -> Result<(), P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let key = identity.to_ascii_lowercase();
        if peers.remove(key.as_str()).is_some() {
            write_json_atomic(&self.peers_path(), &peers)?;
        }
        Ok(())
    }

    /// Record a newly connected identity as somewhere this user may send.
    ///
    /// Called when consent is *established* — an invitation redeemed or a
    /// request approved — never on receipt. That distinction is the whole
    /// point: agreeing to be in contact is mutual, whereas a document simply
    /// arriving is not an agreement (REQ-PAP-144).
    pub fn connect_peer(&self, identity: &str, endpoint: &str) -> Result<(), P2pError> {
        self.connect_peer_named(identity, endpoint, "", OutboundEvidence::None)
    }

    /// As [`PeerStore::connect_peer`], with a starting name and whatever the
    /// connecting act says about the outbound direction (DET-PAP-137). An
    /// unusable suggestion degrades to no name rather than failing the
    /// connection — being unable to name someone is not a reason to refuse to
    /// connect — and it must not cost the evidence either, so both attempts
    /// carry it.
    pub fn connect_peer_named(
        &self,
        identity: &str,
        endpoint: &str,
        suggested: &str,
        evidence: OutboundEvidence,
    ) -> Result<(), P2pError> {
        if !suggested.is_empty()
            && self
                .upsert_with(identity, endpoint, suggested, evidence)
                .is_ok()
        {
            return Ok(());
        }
        self.upsert_with(identity, endpoint, "", evidence)
            .map(|_| ())
    }

    /// Remember dialable paths for a peer already in the registry (DET-PAP-211).
    pub fn record_peer_paths(&self, identity: &str, paths: &[String]) -> Result<(), P2pError> {
        if paths.is_empty() {
            return Ok(());
        }
        validate_fingerprint(identity)?;
        for path in paths {
            if let Some(url) = path.strip_prefix("relay:") {
                crate::peer_transport::validate_peer_relay(url)?;
            } else if let Some(ip) = path.strip_prefix("ip:") {
                ip.parse::<std::net::SocketAddr>()
                    .map_err(|e| P2pError::Invalid(format!("peer IP address is invalid: {e}")))?;
            } else {
                return Err(P2pError::Invalid(
                    "peer path must use relay: or ip: scheme".into(),
                ));
            }
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let Some(peer) = peers.get_mut(identity) else {
            return Ok(());
        };
        peer.paths = paths.to_vec();
        write_json_atomic(&self.peers_path(), &peers)
    }

    /// DET-PAP-137: record that a connection request was submitted to an
    /// identity **already** in the registry, and do nothing otherwise. Asking
    /// deliberately does not create an entry: an entry means *somewhere this
    /// user may send*, and an unanswered request has made nobody that.
    pub fn record_request_sent(&self, identity: &str) -> Result<(), P2pError> {
        validate_fingerprint(identity)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let Some(peer) = peers.get_mut(identity) else {
            return Ok(());
        };
        peer.asked_at = Some(crate::store::now_rfc3339());
        write_json_atomic(&self.peers_path(), &peers)
    }

    /// Refresh `last_seen` for a fingerprint **already present** in the
    /// registry, and do nothing otherwise (DET-PAP-119).
    pub(crate) fn touch_last_seen(&self, identity: &str) -> Result<(), P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let key = identity.to_ascii_lowercase();
        let Some(peer) = peers.get_mut(key.as_str()) else {
            return Ok(());
        };
        peer.last_seen = crate::store::now_rfc3339();
        write_json_atomic(&self.peers_path(), &peers)
    }

    /// Persist a peer's verified hybrid `X-Wing` encryption public key
    /// (`REQ-PAP-463`, issue #2340).
    pub fn record_peer_xwing_public_key(
        &self,
        identity: &str,
        xwing_public_key_b64u: &str,
    ) -> Result<(), P2pError> {
        validate_fingerprint(identity)?;
        let trimmed = xwing_public_key_b64u.trim();
        if !papyrus_core::pairing::is_hybrid_requester_public_key_b64u(trimmed) {
            return Err(P2pError::Invalid(
                "invalid hybrid X-Wing public key encoding".into(),
            ));
        }
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("peer store lock poisoned".into()))?;
        let mut peers = read_peers_canonical(&self.peers_path())?;
        let key = identity.to_ascii_lowercase();
        let Some(peer) = peers.get_mut(key.as_str()) else {
            return Ok(());
        };
        peer.xwing_public_key_b64u = Some(trimmed.to_string());
        write_json_atomic(&self.peers_path(), &peers)
    }
}

pub(crate) fn validate_introduction(
    author: &str,
    peer: Option<&PeerIntroduction>,
) -> Result<PeerIntroduction, P2pError> {
    validate_fingerprint(author)?;
    let peer = peer.ok_or_else(|| P2pError::Invalid("document has no P2P introduction".into()))?;
    if peer.version != INTRODUCTION_VERSION || peer.protocol != PROTOCOL {
        return Err(P2pError::Invalid(
            "document uses an unsupported P2P introduction".into(),
        ));
    }
    let endpoint = EndpointId::from_str(&peer.endpoint)
        .map_err(|e| P2pError::Invalid(format!("document endpoint is invalid: {e}")))?;
    if endpoint.to_string() != author {
        return Err(P2pError::Invalid(
            "document endpoint does not match its signing identity".into(),
        ));
    }
    Ok(peer.clone())
}

/// Whether a verified ledger entry can introduce a directly shareable peer.
/// This is presentation metadata only; peer import repeats proof and
/// introduction validation before writing either registry (DET-PAP-046).
pub(crate) fn has_valid_introduction(entry: &crate::ledger::LedgerEntry) -> bool {
    validate_introduction(&entry.author, entry.peer.as_ref()).is_ok()
}

pub(crate) fn validate_fingerprint(value: &str) -> Result<(), P2pError> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(P2pError::Invalid(
            "identity must be a lowercase 64-hex Ed25519 fingerprint".into(),
        ))
    }
}
fn validate_label(value: &str) -> Result<(), P2pError> {
    if value.chars().count() <= 80 {
        Ok(())
    } else {
        Err(P2pError::Invalid(
            "peer label is longer than 80 characters".into(),
        ))
    }
}
pub(crate) fn validate_inbox_name(value: &str) -> Result<(), P2pError> {
    let hash = value
        .strip_suffix(".html")
        .ok_or_else(|| P2pError::Invalid("invalid inbox artifact name".into()))?;
    validate_fingerprint(hash)
}
pub(crate) fn verdict_name(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Verified => "verified",
        Verdict::Tampered => "tampered",
        Verdict::BadSignature => "bad_signature",
        Verdict::Unsigned => "unsigned",
        Verdict::Malformed => "malformed",
    }
}

/// Human-readable document metadata derived from the already-verified bytes
/// (REQ-PAP-067 / DET-PAP-040). It is display content, never an identity claim.
pub(crate) fn artifact_title(artifact: &[u8]) -> String {
    const MAX_TITLE_CHARS: usize = 240;
    let Ok(html) = std::str::from_utf8(artifact) else {
        return String::new();
    };
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    let content = loop {
        let Some(relative) = lower[offset..].find("<title") else {
            return String::new();
        };
        let start = offset + relative;
        let boundary = lower.as_bytes().get(start + 6).copied();
        if !matches!(
            boundary,
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')
        ) {
            offset = start + 6;
            continue;
        }
        let Some(open_end) = lower[start + 6..].find('>') else {
            return String::new();
        };
        let content_start = start + 6 + open_end + 1;
        let Some(close) = lower[content_start..].find("</title>") else {
            return String::new();
        };
        break &html[content_start..content_start + close];
    };
    let decoded = content
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    decoded
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

pub(crate) fn read_json_or_default<T>(path: &Path) -> Result<T, P2pError>
where
    T: serde::de::DeserializeOwned + Default,
{
    if !path.exists() {
        return Ok(T::default());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn read_json_map_lowercase<V>(path: &Path) -> Result<BTreeMap<String, V>, P2pError>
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

fn read_peers_canonical(path: &Path) -> Result<BTreeMap<String, PeerInfo>, P2pError> {
    let raw = read_json_or_default::<BTreeMap<String, PeerInfo>>(path)?;
    let mut normalized = BTreeMap::new();
    for (key, mut peer) in raw {
        let lower = key.to_ascii_lowercase();
        peer.identity = lower.clone();
        peer.endpoint = peer.endpoint.to_ascii_lowercase();
        normalized.insert(lower, peer);
    }
    Ok(normalized)
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), P2pError> {
    write_bytes_atomic(path, &serde_json::to_vec_pretty(value)?)
}
pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), P2pError> {
    crate::private_fs::write_owner_only_atomic(path, bytes).map_err(P2pError::Io)
}

#[cfg(test)]
#[path = "peer_transport/tests.rs"]
mod tests;
