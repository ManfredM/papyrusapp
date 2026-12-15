//! Identity-scoped outgoing delivery queue (SYS-PAP-133, DET-PAP-228).
//!
//! Persist before the first peer dial. Timeout is still trying. Restart maps
//! leftover sending to still trying and never infers delivered.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::p2p::{read_json_or_default, validate_fingerprint, write_json_atomic, P2pError};
use crate::store::now_rfc3339;

pub const FILE_NAME: &str = "deliveries.json";
pub const NO_ADDRESSING_DETAIL: &str = "Papyrus does not know how to reach them.";
const SCHEMA: u32 = 1;
const LIMIT: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryKind {
    Ask,
    Send,
    ReviewShare,
    Redeem,
    KeyLeaseOffer,
    KeyLeaseRevoke,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Waiting,
    Sending,
    Delivered,
    StillTrying,
    Cancelled,
    CannotComplete,
}

impl DeliveryState {
    pub fn unsettled(self) -> bool {
        matches!(
            self,
            DeliveryState::Waiting | DeliveryState::Sending | DeliveryState::StillTrying
        )
    }

    pub fn retryable(self) -> bool {
        matches!(self, DeliveryState::Waiting | DeliveryState::StillTrying)
    }

    pub fn needs_attention(self) -> bool {
        self.unsettled() || self == DeliveryState::CannotComplete
    }

    fn legal_next(self) -> &'static [DeliveryState] {
        match self {
            DeliveryState::Waiting => &[DeliveryState::Sending, DeliveryState::Cancelled],
            DeliveryState::Sending => &[
                DeliveryState::Delivered,
                DeliveryState::StillTrying,
                DeliveryState::CannotComplete,
                DeliveryState::Cancelled,
            ],
            DeliveryState::StillTrying => &[DeliveryState::Sending, DeliveryState::Cancelled],
            DeliveryState::CannotComplete => &[DeliveryState::Cancelled],
            DeliveryState::Delivered | DeliveryState::Cancelled => &[],
        }
    }
}

/// Timeout stays still trying. Missing addressing cannot be retried.
pub fn classify_network_failure(message: &str) -> (DeliveryState, String) {
    if message
        .to_ascii_lowercase()
        .contains("no addressing information")
    {
        (
            DeliveryState::CannotComplete,
            NO_ADDRESSING_DETAIL.to_string(),
        )
    } else {
        (DeliveryState::StillTrying, message.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeliveryPayload {
    Ask {
        note: String,
    },
    Send {
        document_id: String,
        document_title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        publication_index: Option<u64>,
    },
    ReviewShare {
        document_id: String,
        comment_ids: Vec<String>,
    },
    Redeem {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        invitation: String,
        reciprocate: bool,
        requested_label: String,
    },
    KeyLeaseOffer {
        lease_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        grant_token: String,
    },
    KeyLeaseRevoke {
        lease_id: String,
        revoked_ms: u64,
    },
}

impl DeliveryPayload {
    fn kind(&self) -> DeliveryKind {
        match self {
            DeliveryPayload::Ask { .. } => DeliveryKind::Ask,
            DeliveryPayload::Send { .. } => DeliveryKind::Send,
            DeliveryPayload::ReviewShare { .. } => DeliveryKind::ReviewShare,
            DeliveryPayload::Redeem { .. } => DeliveryKind::Redeem,
            DeliveryPayload::KeyLeaseOffer { .. } => DeliveryKind::KeyLeaseOffer,
            DeliveryPayload::KeyLeaseRevoke { .. } => DeliveryKind::KeyLeaseRevoke,
        }
    }

    fn drop_secret(&mut self) {
        match self {
            DeliveryPayload::Redeem { invitation, .. } => invitation.clear(),
            DeliveryPayload::KeyLeaseOffer { grant_token, .. } => grant_token.clear(),
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeliveryJob {
    pub schema: u32,
    pub id: String,
    pub kind: DeliveryKind,
    pub peer: String,
    pub peer_label: String,
    pub state: DeliveryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempted_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_at: Option<String>,
    pub attempt_count: u32,
    pub payload: DeliveryPayload,
}

impl DeliveryJob {
    pub fn to_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "id": self.id,
            "kind": self.kind,
            "peer": self.peer,
            "peer_label": self.peer_label,
            "state": self.state,
            "detail": self.detail,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "attempted_at": self.attempted_at,
            "next_attempt_at": self.next_attempt_at,
            "attempt_count": self.attempt_count,
        });
        match &self.payload {
            DeliveryPayload::Ask { note } => {
                value["note"] = serde_json::json!(note);
            }
            DeliveryPayload::Send {
                document_id,
                document_title,
                version,
                publication_index,
            } => {
                value["document_id"] = serde_json::json!(document_id);
                value["document_title"] = serde_json::json!(document_title);
                value["version"] = serde_json::json!(version);
                value["publication_index"] = serde_json::json!(publication_index);
            }
            DeliveryPayload::ReviewShare {
                document_id,
                comment_ids,
            } => {
                value["document_id"] = serde_json::json!(document_id);
                value["comment_ids"] = serde_json::json!(comment_ids);
            }
            DeliveryPayload::Redeem {
                reciprocate,
                requested_label,
                ..
            } => {
                value["reciprocate"] = serde_json::json!(reciprocate);
                value["requested_label"] = serde_json::json!(requested_label);
            }
            DeliveryPayload::KeyLeaseOffer { lease_id, .. } => {
                value["lease_id"] = serde_json::json!(lease_id);
            }
            DeliveryPayload::KeyLeaseRevoke {
                lease_id,
                revoked_ms,
            } => {
                value["lease_id"] = serde_json::json!(lease_id);
                value["revoked_ms"] = serde_json::json!(revoked_ms);
            }
        }
        value
    }
}

impl DeliveryJob {
    fn coalesce_key(&self) -> String {
        match &self.payload {
            DeliveryPayload::Ask { .. } => format!("ask:{}", self.peer),
            DeliveryPayload::Send {
                document_id,
                version,
                publication_index,
                ..
            } => format!(
                "send:{}:{}:{}:{}",
                self.peer,
                document_id,
                version.unwrap_or(u64::MAX),
                publication_index.unwrap_or(u64::MAX)
            ),
            DeliveryPayload::ReviewShare { document_id, .. } => {
                format!("review_share:{}:{document_id}", self.peer)
            }
            DeliveryPayload::Redeem { .. } => format!("redeem:{}", self.peer),
            DeliveryPayload::KeyLeaseOffer { lease_id, .. } => {
                format!("key_lease_offer:{}:{lease_id}", self.peer)
            }
            DeliveryPayload::KeyLeaseRevoke { lease_id, .. } => {
                format!("key_lease_revoke:{}:{lease_id}", self.peer)
            }
        }
    }
}

#[derive(Clone)]
pub struct DeliveryStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl DeliveryStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self {
            path: profile_dir.join(FILE_NAME),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn list(&self) -> Result<Vec<DeliveryJob>, P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        Ok(self.load_locked()?.jobs)
    }

    pub fn attention_count(&self) -> Result<usize, P2pError> {
        Ok(self
            .list()?
            .into_iter()
            .filter(|job| job.state.needs_attention())
            .count())
    }

    pub fn has_unsettled(&self) -> Result<bool, P2pError> {
        Ok(self.list()?.into_iter().any(|job| job.state.unsettled()))
    }

    /// Process start: leftover `sending` becomes still trying and is eligible now.
    pub fn recover_interrupted(&self) -> Result<usize, P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        let mut file = self.load_locked()?;
        let mut changed = 0usize;
        for job in &mut file.jobs {
            if job.state == DeliveryState::Sending {
                job.state = DeliveryState::StillTrying;
                job.next_attempt_at = Some(job.updated_at.clone());
                job.detail = None;
                changed += 1;
            }
        }
        if changed > 0 {
            prune(&mut file.jobs);
            self.save_locked(&file)?;
        }
        Ok(changed)
    }

    pub fn enqueue(&self, job: DeliveryJob) -> Result<DeliveryJob, P2pError> {
        validate_job(&job)?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        let mut file = self.load_locked()?;
        if let Some(existing) = file
            .jobs
            .iter_mut()
            .find(|item| item.state.unsettled() && item.coalesce_key() == job.coalesce_key())
        {
            existing.payload = job.payload;
            existing.peer_label = job.peer_label;
            existing.updated_at = job.updated_at;
            existing.detail = None;
            validate_job(existing)?;
            let stored = existing.clone();
            self.save_locked(&file)?;
            return Ok(stored);
        }
        file.jobs.insert(0, job.clone());
        prune(&mut file.jobs);
        self.save_locked(&file)?;
        Ok(job)
    }

    pub fn transition(
        &self,
        id: &str,
        state: DeliveryState,
        detail: Option<String>,
        now: Option<&str>,
    ) -> Result<DeliveryJob, P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        let mut file = self.load_locked()?;
        let job = file
            .jobs
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| P2pError::Invalid("unknown delivery".into()))?;
        if !job.state.legal_next().contains(&state) {
            return Err(P2pError::Invalid(format!(
                "illegal delivery transition from {:?} to {state:?}",
                job.state
            )));
        }
        let stamp = now.map(str::to_string).unwrap_or_else(now_rfc3339);
        job.state = state;
        job.detail = detail;
        job.updated_at = stamp.clone();
        match state {
            DeliveryState::Sending => {
                job.attempted_at = Some(stamp.clone());
                job.attempt_count = job.attempt_count.saturating_add(1);
                job.next_attempt_at = None;
            }
            DeliveryState::StillTrying => {
                job.next_attempt_at = Some(add_duration(&stamp, backoff(job.attempt_count))?);
            }
            DeliveryState::Delivered | DeliveryState::Cancelled | DeliveryState::CannotComplete => {
                job.next_attempt_at = None;
                job.payload.drop_secret();
            }
            DeliveryState::Waiting => {}
        }
        validate_job(job)?;
        let stored = job.clone();
        prune(&mut file.jobs);
        self.save_locked(&file)?;
        Ok(stored)
    }

    pub fn retry_now(&self, id: &str, now: Option<&str>) -> Result<DeliveryJob, P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        let mut file = self.load_locked()?;
        let job = file
            .jobs
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| P2pError::Invalid("unknown delivery".into()))?;
        if !job.state.retryable() {
            return Err(P2pError::Invalid("delivery is not retryable".into()));
        }
        let stamp = now.map(str::to_string).unwrap_or_else(now_rfc3339);
        job.next_attempt_at = Some(stamp.clone());
        job.updated_at = stamp;
        let stored = job.clone();
        self.save_locked(&file)?;
        Ok(stored)
    }

    pub fn get(&self, id: &str) -> Result<DeliveryJob, P2pError> {
        self.list()?
            .into_iter()
            .find(|job| job.id == id)
            .ok_or_else(|| P2pError::Invalid("unknown delivery".into()))
    }

    pub fn cancel(&self, id: &str, now: Option<&str>) -> Result<DeliveryJob, P2pError> {
        let job = self.get(id)?;
        match job.state {
            DeliveryState::Waiting => self.transition(id, DeliveryState::Cancelled, None, now),
            DeliveryState::Sending | DeliveryState::StillTrying | DeliveryState::CannotComplete => {
                self.transition(id, DeliveryState::Cancelled, None, now)
            }
            _ => Err(P2pError::Invalid("delivery is already settled".into())),
        }
    }

    pub fn cancel_key_lease_offer(
        &self,
        lease_id: &str,
        now: Option<&str>,
    ) -> Result<usize, P2pError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| P2pError::Invalid("delivery store lock poisoned".into()))?;
        let mut file = self.load_locked()?;
        let stamp = now.map(str::to_string).unwrap_or_else(now_rfc3339);
        let mut cancelled = 0usize;
        for job in &mut file.jobs {
            if !job.state.needs_attention() {
                continue;
            }
            let matches = matches!(
                &job.payload,
                DeliveryPayload::KeyLeaseOffer { lease_id: id, .. } if id == lease_id
            );
            if matches {
                job.state = DeliveryState::Cancelled;
                job.detail = None;
                job.updated_at = stamp.clone();
                job.next_attempt_at = None;
                job.payload.drop_secret();
                cancelled += 1;
            }
        }
        if cancelled > 0 {
            prune(&mut file.jobs);
            self.save_locked(&file)?;
        }
        Ok(cancelled)
    }

    pub fn retry_unsettled(&self, now: Option<&str>) -> Result<Vec<DeliveryJob>, P2pError> {
        let ids: Vec<String> = self
            .list()?
            .into_iter()
            .filter(|job| job.state.retryable())
            .map(|job| job.id)
            .collect();
        let mut updated = Vec::new();
        for id in ids {
            updated.push(self.retry_now(&id, now)?);
        }
        Ok(updated)
    }

    pub fn eligible(&self, now: &str) -> Result<Vec<DeliveryJob>, P2pError> {
        let stamp = OffsetDateTime::parse(now, &Rfc3339).unwrap_or(OffsetDateTime::UNIX_EPOCH);
        Ok(self
            .list()?
            .into_iter()
            .filter(|job| {
                job.state.retryable()
                    && job
                        .next_attempt_at
                        .as_deref()
                        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
                        .map(|when| when <= stamp)
                        .unwrap_or(true)
            })
            .collect())
    }

    fn load_locked(&self) -> Result<DeliveryFile, P2pError> {
        let mut jobs = read_json_or_default::<Vec<DeliveryJob>>(&self.path).unwrap_or_default();
        if !jobs.iter().all(|job| validate_job(job).is_ok()) {
            jobs.clear();
        }
        Ok(DeliveryFile { jobs })
    }

    fn save_locked(&self, file: &DeliveryFile) -> Result<(), P2pError> {
        write_json_atomic(&self.path, &file.jobs)
    }
}

#[derive(Default)]
struct DeliveryFile {
    jobs: Vec<DeliveryJob>,
}

fn validate_job(job: &DeliveryJob) -> Result<(), P2pError> {
    if job.schema != SCHEMA {
        return Err(P2pError::Invalid("unsupported delivery schema".into()));
    }
    if job.id.trim().is_empty() || job.id.len() > 128 {
        return Err(P2pError::Invalid("delivery id is invalid".into()));
    }
    validate_fingerprint(&job.peer)?;
    if job.peer_label.chars().count() > 512 {
        return Err(P2pError::Invalid("delivery peer label is too long".into()));
    }
    if job.kind != job.payload.kind() {
        return Err(P2pError::Invalid(
            "delivery kind does not match its payload".into(),
        ));
    }
    if let Some(detail) = &job.detail {
        if detail.len() > 2048 {
            return Err(P2pError::Invalid("delivery detail is too long".into()));
        }
    }
    Ok(())
}

fn prune(jobs: &mut Vec<DeliveryJob>) {
    jobs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let unsettled: Vec<DeliveryJob> = jobs
        .iter()
        .filter(|job| job.state.unsettled())
        .cloned()
        .collect();
    let settled: Vec<DeliveryJob> = jobs
        .iter()
        .filter(|job| !job.state.unsettled())
        .cloned()
        .collect();
    let keep_settled = LIMIT.saturating_sub(unsettled.len());
    *jobs = unsettled
        .into_iter()
        .chain(settled.into_iter().take(keep_settled))
        .take(LIMIT)
        .collect();
}

/// Spent invitation: complete if outbound is already admitted, otherwise stop.
/// Timeout is still trying and is not this path.
pub fn spent_redeem_state(admitted: bool) -> DeliveryState {
    if admitted {
        DeliveryState::Delivered
    } else {
        DeliveryState::CannotComplete
    }
}

pub fn backoff(attempt_count: u32) -> Duration {
    match attempt_count {
        0 | 1 => Duration::from_secs(15),
        2 => Duration::from_secs(30),
        3 => Duration::from_secs(60),
        4 => Duration::from_secs(120),
        _ => Duration::from_secs(300),
    }
}

fn add_duration(stamp: &str, delay: Duration) -> Result<String, P2pError> {
    let parsed = OffsetDateTime::parse(stamp, &Rfc3339)
        .map_err(|_| P2pError::Invalid("delivery timestamp is not RFC 3339".into()))?;
    let next = parsed + time::Duration::new(delay.as_secs() as i64, delay.subsec_nanos() as i32);
    next.format(&Rfc3339)
        .map_err(|_| P2pError::Invalid("delivery timestamp formatting failed".into()))
}

pub fn new_job(
    kind: DeliveryKind,
    peer: impl Into<String>,
    peer_label: impl Into<String>,
    payload: DeliveryPayload,
    now: &str,
) -> DeliveryJob {
    let peer = peer.into();
    let peer_label = peer_label.into();
    let mut nonce = [0u8; 8];
    let _ = getrandom::fill(&mut nonce);
    DeliveryJob {
        schema: SCHEMA,
        id: format!(
            "{now}:{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            nonce[0], nonce[1], nonce[2], nonce[3], nonce[4], nonce[5], nonce[6], nonce[7]
        ),
        kind,
        peer,
        peer_label,
        state: DeliveryState::Waiting,
        detail: None,
        created_at: now.to_string(),
        updated_at: now.to_string(),
        attempted_at: None,
        next_attempt_at: Some(now.to_string()),
        attempt_count: 0,
        payload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const PEER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const NOW: &str = "2026-08-25T06:00:00Z";

    fn store() -> (TempDir, DeliveryStore) {
        let dir = TempDir::new().expect("tempdir");
        let store = DeliveryStore::new(dir.path());
        (dir, store)
    }

    fn ask_job() -> DeliveryJob {
        let mut job = new_job(
            DeliveryKind::Ask,
            PEER,
            "Ada",
            DeliveryPayload::Ask {
                note: "hello".into(),
            },
            NOW,
        );
        job.id = "ask-1".into();
        job
    }

    fn send_job(version: u64) -> DeliveryJob {
        let mut job = new_job(
            DeliveryKind::Send,
            PEER,
            "Ada",
            DeliveryPayload::Send {
                document_id: "doc-1".into(),
                document_title: "Quarterly".into(),
                version: Some(version),
                publication_index: Some(version),
            },
            NOW,
        );
        job.id = format!("send-{version}");
        job
    }

    #[test]
    fn ut_pap_346_delivery_store_preserves_every_field() {
        // CONFORMANCE: REQ-PAP-245 / UT-PAP-346
        // COUNTEREXAMPLE: load drops next_attempt_at or kind, or crash
        // sending is stored as delivered.
        let (_dir, store) = store();
        let mut job = ask_job();
        job.detail = Some("note".into());
        job.attempted_at = Some(NOW.into());
        job.next_attempt_at = Some("2026-08-25T06:00:15Z".into());
        job.attempt_count = 3;
        store.enqueue(job.clone()).unwrap();
        let loaded = store.list().unwrap();
        assert_eq!(loaded.len(), 1, "jobs");
        let got = &loaded[0];
        assert_eq!(got.schema, SCHEMA, "schema");
        assert_eq!(got.id, "ask-1", "id");
        assert_eq!(got.kind, DeliveryKind::Ask, "kind");
        assert_eq!(got.peer, PEER, "peer");
        assert_eq!(got.peer_label, "Ada", "peer_label");
        assert_eq!(got.state, DeliveryState::Waiting, "state");
        assert_eq!(got.detail.as_deref(), Some("note"), "detail");
        assert_eq!(got.created_at, NOW, "created_at");
        assert_eq!(got.updated_at, NOW, "updated_at");
        assert_eq!(got.attempted_at.as_deref(), Some(NOW), "attempted_at");
        assert_eq!(
            got.next_attempt_at.as_deref(),
            Some("2026-08-25T06:00:15Z"),
            "next_attempt_at"
        );
        assert_eq!(got.attempt_count, 3, "attempt_count");
        assert_eq!(
            got.payload,
            DeliveryPayload::Ask {
                note: "hello".into()
            },
            "payload"
        );

        let zero_dir = TempDir::new().expect("zero");
        let zero = DeliveryStore::new(zero_dir.path());
        assert!(zero.list().unwrap().is_empty(), "nil file is empty");
        crate::library_fs::write(zero_dir.path().join(FILE_NAME), "not-json").unwrap();
        assert!(zero.list().unwrap().is_empty(), "malformed file is empty");

        let sending = store
            .transition("ask-1", DeliveryState::Sending, None, Some(NOW))
            .unwrap();
        assert_eq!(sending.state, DeliveryState::Sending);
        let delivered = store
            .transition(
                "ask-1",
                DeliveryState::Delivered,
                None,
                Some("2026-08-25T06:01:00Z"),
            )
            .unwrap();
        assert_eq!(delivered.state, DeliveryState::Delivered);
        assert!(
            store
                .transition("ask-1", DeliveryState::Sending, None, None)
                .is_err(),
            "delivered cannot return to sending"
        );
    }

    #[test]
    fn ut_pap_346_crash_sending_becomes_still_trying() {
        // CONFORMANCE: REQ-PAP-245 / UT-PAP-346
        // COUNTEREXAMPLE: load maps sending to unknown or delivered.
        let (dir, store) = store();
        store.enqueue(ask_job()).unwrap();
        store
            .transition("ask-1", DeliveryState::Sending, None, Some(NOW))
            .unwrap();
        let raw = crate::library_fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        assert!(
            raw.contains("\"sending\""),
            "persisted sending before reload"
        );
        let reloaded = DeliveryStore::new(dir.path());
        assert_eq!(reloaded.recover_interrupted().unwrap(), 1);
        let jobs = reloaded.list().unwrap();
        assert_eq!(jobs[0].state, DeliveryState::StillTrying, "state");
        assert_eq!(
            jobs[0].next_attempt_at.as_deref(),
            Some(NOW),
            "eligible immediately"
        );
        assert_ne!(jobs[0].state, DeliveryState::Delivered);
    }

    #[test]
    fn ut_pap_347_coalesce_prune_and_cancel() {
        // CONFORMANCE: REQ-PAP-180 / UT-PAP-347
        // COUNTEREXAMPLE: a second ask creates a second row, or cancel
        // leaves a redeem invitation on disk.
        let (_dir, store) = store();
        store.enqueue(ask_job()).unwrap();
        let mut again = ask_job();
        again.payload = DeliveryPayload::Ask {
            note: "later".into(),
        };
        store.enqueue(again).unwrap();
        assert_eq!(store.list().unwrap().len(), 1, "coalesced ask");
        match &store.list().unwrap()[0].payload {
            DeliveryPayload::Ask { note } => assert_eq!(note, "later"),
            other => panic!("expected ask, got {other:?}"),
        }

        store.enqueue(send_job(1)).unwrap();
        store.enqueue(send_job(2)).unwrap();
        assert_eq!(
            store
                .list()
                .unwrap()
                .iter()
                .filter(|job| job.kind == DeliveryKind::Send)
                .count(),
            2,
            "different versions stay distinct"
        );

        let mut redeem = new_job(
            DeliveryKind::Redeem,
            OTHER,
            "Ben",
            DeliveryPayload::Redeem {
                invitation: "secret-token".into(),
                reciprocate: true,
                requested_label: "Ben".into(),
            },
            NOW,
        );
        redeem.id = "redeem-1".into();
        store.enqueue(redeem).unwrap();
        store
            .transition("redeem-1", DeliveryState::Sending, None, Some(NOW))
            .unwrap();
        let cancelled = store
            .transition("redeem-1", DeliveryState::Cancelled, None, Some(NOW))
            .unwrap();
        match cancelled.payload {
            DeliveryPayload::Redeem { invitation, .. } => {
                assert!(invitation.is_empty(), "token dropped on cancel")
            }
            other => panic!("expected redeem, got {other:?}"),
        }

        for index in 0..50u32 {
            let mut delivered = send_job(100 + u64::from(index));
            delivered.id = format!("old-{index}");
            delivered.peer = OTHER.to_string();
            delivered.state = DeliveryState::Delivered;
            delivered.updated_at = format!("2026-08-24T00:00:{index:02}Z");
            store.enqueue(delivered).unwrap();
        }
        let jobs = store.list().unwrap();
        assert!(jobs.len() <= LIMIT, "ceiling");
        assert!(
            jobs.iter().any(|job| job.state.unsettled()),
            "unsettled survive prune"
        );
    }

    #[test]
    fn ut_pap_348_backoff_and_retry_now() {
        // CONFORMANCE: REQ-PAP-245 / UT-PAP-348
        // COUNTEREXAMPLE: unreachable becomes cannot_complete, or restart
        // sending stays sending forever without a next attempt.
        assert_eq!(backoff(1), Duration::from_secs(15));
        assert_eq!(backoff(2), Duration::from_secs(30));
        assert_eq!(backoff(3), Duration::from_secs(60));
        assert_eq!(backoff(4), Duration::from_secs(120));
        assert_eq!(backoff(5), Duration::from_secs(300));

        let (_dir, store) = store();
        store.enqueue(ask_job()).unwrap();
        store
            .transition("ask-1", DeliveryState::Sending, None, Some(NOW))
            .unwrap();
        let trying = store
            .transition(
                "ask-1",
                DeliveryState::StillTrying,
                Some("timed out".into()),
                Some(NOW),
            )
            .unwrap();
        assert_eq!(trying.state, DeliveryState::StillTrying);
        assert_eq!(
            trying.next_attempt_at.as_deref(),
            Some("2026-08-25T06:00:15Z"),
            "first backoff is 15s"
        );
        let now = store.retry_now("ask-1", Some(NOW)).unwrap();
        assert_eq!(now.next_attempt_at.as_deref(), Some(NOW));

        // CONFORMANCE: REQ-PAP-180 / UT-PAP-348
        // COUNTEREXAMPLE: missing addressing keeps still_trying and Retry.
        let (state, detail) = classify_network_failure("No addressing information available");
        assert_eq!(state, DeliveryState::CannotComplete);
        assert_eq!(detail, NO_ADDRESSING_DETAIL);
        let (timeout_state, timeout_detail) = classify_network_failure("timed out");
        assert_eq!(timeout_state, DeliveryState::StillTrying);
        assert_eq!(timeout_detail, "timed out");
        store
            .transition("ask-1", DeliveryState::Sending, None, Some(NOW))
            .unwrap();
        store
            .transition(
                "ask-1",
                DeliveryState::CannotComplete,
                Some(NO_ADDRESSING_DETAIL.into()),
                Some(NOW),
            )
            .unwrap();
        assert_eq!(store.attention_count().unwrap(), 1);
        assert!(!store.has_unsettled().unwrap());
        let dismissed = store.cancel("ask-1", Some(NOW)).unwrap();
        assert_eq!(dismissed.state, DeliveryState::Cancelled);
    }

    #[test]
    fn ut_pap_349_redeem_spent_token_branches() {
        // CONFORMANCE: REQ-PAP-245 / UT-PAP-349
        // COUNTEREXAMPLE: a spent invitation with no admission keeps retrying,
        // or a spent invitation with admission is still trying.
        assert_eq!(
            spent_redeem_state(true),
            DeliveryState::Delivered,
            "admitted spent token completes"
        );
        assert_eq!(
            spent_redeem_state(false),
            DeliveryState::CannotComplete,
            "unadmitted spent token stops"
        );
        assert_ne!(spent_redeem_state(false), DeliveryState::StillTrying);
    }

    #[test]
    fn ut_pap_1238_key_lease_delivery_queue_redacts_token_and_cancels_on_revoke() {
        // CONFORMANCE: REQ-PAP-463 / UT-PAP-1238
        // COUNTEREXAMPLE: queued KeyLeaseOffer exposes grant_token via to_json(),
        // or cancel_key_lease_offer leaves the unsettled offer active.
        let (_dir, store) = store();
        let job = new_job(
            DeliveryKind::KeyLeaseOffer,
            PEER,
            "Bob",
            DeliveryPayload::KeyLeaseOffer {
                lease_id: "LEASE_QUEUE_1".into(),
                grant_token: "pklease2.secret_sealed_grant".into(),
            },
            NOW,
        );
        let stored = store.enqueue(job).unwrap();
        let public_json = stored.to_json();
        assert_eq!(public_json["kind"], "key_lease_offer");
        assert_eq!(public_json["lease_id"], "LEASE_QUEUE_1");
        assert!(
            public_json.get("grant_token").is_none(),
            "public delivery JSON must never expose grant_token"
        );
        assert!(store.has_unsettled().unwrap());

        assert_eq!(
            store
                .cancel_key_lease_offer("LEASE_QUEUE_1", Some(NOW))
                .unwrap(),
            1
        );
        assert!(!store.has_unsettled().unwrap());
        let after = store.get(&stored.id).unwrap();
        assert_eq!(after.state, DeliveryState::Cancelled);
        match after.payload {
            DeliveryPayload::KeyLeaseOffer { grant_token, .. } => {
                assert!(grant_token.is_empty(), "terminal drop_secret clears token");
            }
            _ => panic!("expected KeyLeaseOffer payload"),
        }
    }
}
