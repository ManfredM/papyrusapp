//! Desktop fill-and-return drop domain, secret custody, and authoritative open-mark verification
//! (REQ-PAP-453, SYS-PAP-255, DET-PAP-477, issue #2055).
//!
//! Domain-only module: never imports `axum::`. `recipient_label` is kept strictly local in
//! `<profile_dir>/drops.json` and never placed into `DropOutboundBundle` or Store payloads.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use papyrus_core::drops::{
    derive_outbound_key, derive_unlock_verifier, open_return_payload_any, return_public_key_v2,
    seal_outbound_bundle, validate_return_payload, DropAiDisclosure, DropEditMode,
    DropError as CoreDropError, DropOpenPolicy, DropOutboundBundle, DropReturnPayload,
    SealedReturnEnvelope, DROP_CODE_ALPHABET, DROP_OUTBOUND_SCHEMA_V2, DROP_RETURN_SEED_V2_BYTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

use crate::reader_access::{open_slices, open_text_blocks, OpenSlices};
use crate::secrets;
use crate::store::now_rfc3339;

pub const PRODUCTION_WEB_ORIGIN: &str = "https://app.papyrusapp.net";
pub const WEB_ORIGIN_ENV: &str = "PAPYRUS_WEB_ORIGIN";
/// Uses `STORE_SERVICE` because `crate::secrets::item_service` allowlists only
/// `STORE_SERVICE` and `VAULT_SERVICE`.
pub const DROP_SERVICE: &str = secrets::STORE_SERVICE;
pub const MAX_EXPIRY_DAYS: u32 = 90;
pub const DEFAULT_EXPIRY_DAYS: u32 = 14;

pub fn return_secret_account(drop_id: &str) -> String {
    format!("papyrus-drop-return/{drop_id}")
}

/// Validates that a sender display name is non-empty and is not a raw 64-hex
/// identity fingerprint (REQ-PAP-453, DET-PAP-477).
pub fn is_valid_sender_display_name(name: &str, fingerprint: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return false;
    }
    if !fingerprint.trim().is_empty() && trimmed.eq_ignore_ascii_case(fingerprint.trim()) {
        return false;
    }
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    true
}

fn development_build() -> bool {
    cfg!(any(test, debug_assertions, feature = "development-build"))
}

pub fn web_origin_from(value: Option<&str>, development: bool) -> String {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return PRODUCTION_WEB_ORIGIN.to_string();
    };
    if !development {
        return PRODUCTION_WEB_ORIGIN.to_string();
    }
    if let Ok(parsed) = reqwest::Url::parse(raw) {
        let allowed = match parsed.scheme() {
            "https" => parsed.host_str().is_some(),
            "http" => matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")),
            _ => false,
        };
        if allowed
            && parsed.path() == "/"
            && parsed.query().is_none()
            && parsed.fragment().is_none()
        {
            return parsed.origin().ascii_serialization();
        }
    }
    PRODUCTION_WEB_ORIGIN.to_string()
}

pub fn web_origin() -> String {
    web_origin_from(
        std::env::var(WEB_ORIGIN_ENV).ok().as_deref(),
        development_build(),
    )
}

fn encode_fragment_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Format a guest drop link, embedding `preview_key` in the `#` fragment only
/// for development builds pointed at a non-production preview web origin when
/// `PAPYRUS_STORE_TEST_KEY` is configured (REQ-PAP-453, issue #2085).
pub fn format_drop_url(
    origin: &str,
    drop_id: &str,
    url_secret_b64: &str,
    dev_build: bool,
    preview_test_key: Option<&str>,
) -> String {
    let base_origin = origin.trim_end_matches('/');
    let mut url = format!("{base_origin}/drop/{drop_id}#k={url_secret_b64}");
    if dev_build && base_origin != PRODUCTION_WEB_ORIGIN {
        if let Some(key) = preview_test_key.map(str::trim).filter(|k| !k.is_empty()) {
            url.push_str("&preview_key=");
            url.push_str(&encode_fragment_value(key));
        }
    }
    url
}

#[derive(Debug)]
pub enum DropError {
    InvalidInput(String),
    Core(CoreDropError),
    PolicyViolation(String),
    SecretStore(String),
    Io(std::io::Error),
    Json(serde_json::Error),
    NotFound(String),
}

impl fmt::Display for DropError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DropError::InvalidInput(msg) => write!(f, "{msg}"),
            DropError::Core(err) => write!(f, "{err}"),
            DropError::PolicyViolation(msg) => write!(f, "{msg}"),
            DropError::SecretStore(msg) => write!(f, "{msg}"),
            DropError::Io(err) => write!(f, "drop storage failed: {err}"),
            DropError::Json(err) => write!(f, "drop registry is malformed: {err}"),
            DropError::NotFound(id) => write!(f, "drop '{id}' was not found"),
        }
    }
}

impl std::error::Error for DropError {}

impl From<CoreDropError> for DropError {
    fn from(value: CoreDropError) -> Self {
        Self::Core(value)
    }
}

impl From<std::io::Error> for DropError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for DropError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropStatus {
    Waiting,
    Opened,
    Returned,
    PickedUp,
    Expired,
    Revoked,
    Locked,
}

impl DropStatus {
    pub fn from_remote(raw: &str) -> Self {
        match raw.trim() {
            "opened" => Self::Opened,
            "returned" => Self::Returned,
            "picked_up" => Self::PickedUp,
            "expired" => Self::Expired,
            "revoked" => Self::Revoked,
            "locked" => Self::Locked,
            _ => Self::Waiting,
        }
    }

    pub fn is_terminal_without_return(self) -> bool {
        matches!(
            self,
            Self::PickedUp | Self::Expired | Self::Revoked | Self::Locked
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailDraft {
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropRecord {
    pub drop_id: String,
    pub document_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_version: Option<u64>,
    pub title: String,
    /// Strictly local to this device/profile; never sent to Store or Relay.
    pub recipient_label: String,
    pub edit_mode: DropEditMode,
    pub status: DropStatus,
    pub created_at: String,
    pub expires_at: String,
    pub expires_ms: u64,
    pub ai_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_model: Option<String>,
    #[serde(default)]
    pub ai_max_turns: u32,
    #[serde(default)]
    pub ai_turns_used: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_up_inbox_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_up_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
    pub canonical_sha256: String,
}

#[derive(Debug, Clone)]
pub struct CreateDropInput {
    pub document_id: String,
    pub document_version: Option<u64>,
    pub source_document_id: Option<String>,
    pub source_version: Option<u64>,
    pub title: String,
    pub sender_name: String,
    pub sender_fingerprint: String,
    pub canonical_html: String,
    pub recipient_label: String,
    pub edit_mode: Option<DropEditMode>,
    pub expiry_days: Option<u32>,
    pub ai: DropAiDisclosure,
}

#[derive(Debug, Clone)]
pub struct PreparedDrop {
    pub record: DropRecord,
    pub outbound_b64: String,
    pub unlock_verifier_hash: String,
    pub unlock_code: String,
    pub url_secret_b64: String,
    pub drop_url: String,
    pub email_link_draft: EmailDraft,
    pub email_code_draft: EmailDraft,
}

#[derive(Debug, Clone)]
pub struct RemoteDropUpdate {
    pub drop_id: String,
    pub status: String,
    pub ai_turns_used: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DropReturnReceipt {
    pub drop_id: String,
    pub title: String,
    pub document_id: String,
    pub document_version: Option<u64>,
    pub recipient_label: String,
    pub returned_at: String,
    pub edit_mode: DropEditMode,
    pub note: Option<String>,
    pub body_html: String,
    pub text: BTreeMap<String, String>,
    pub state: BTreeMap<String, serde_json::Value>,
    pub deleted: Vec<String>,
    pub completed_html: Vec<u8>,
    pub entries_json: serde_json::Value,
    pub entry_count: usize,
}

pub struct DropStore {
    root: PathBuf,
    lock: Mutex<()>,
}

impl DropStore {
    pub fn open(profile_dir: &Path) -> Self {
        Self {
            root: profile_dir.to_path_buf(),
            lock: Mutex::new(()),
        }
    }

    fn index_path(&self) -> PathBuf {
        self.root.join("drops.json")
    }

    fn snapshots_dir(&self) -> PathBuf {
        self.root.join("drops")
    }

    fn snapshot_path(&self, drop_id: &str) -> PathBuf {
        self.snapshots_dir().join(format!("{drop_id}.html"))
    }

    fn read_index_unlocked(&self) -> Result<Vec<DropRecord>, DropError> {
        let path = self.index_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)?;
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_str(&raw)?)
    }

    fn write_index_unlocked(&self, records: &[DropRecord]) -> Result<(), DropError> {
        fs::create_dir_all(&self.root)?;
        let path = self.index_path();
        let tmp = self.root.join("drops.json.tmp");
        let bytes = serde_json::to_vec_pretty(records)?;
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<DropRecord>, DropError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let mut records = self.read_index_unlocked()?;
        records.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(records)
    }

    pub fn get(&self, drop_id: &str) -> Result<Option<DropRecord>, DropError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let records = self.read_index_unlocked()?;
        Ok(records.into_iter().find(|r| r.drop_id == drop_id))
    }

    pub fn open_policy_from_html(html: &str) -> DropOpenPolicy {
        match open_slices(html) {
            OpenSlices::Default => DropOpenPolicy {
                default_all_slices: true,
                slices: BTreeSet::new(),
                text_anchors: open_text_blocks(html),
            },
            OpenSlices::Declared(slices) => DropOpenPolicy {
                default_all_slices: false,
                slices,
                text_anchors: open_text_blocks(html),
            },
        }
    }

    /// Default edit mode (REQ-PAP-453): `FillOpenParts` when `data-papyrus-open`,
    /// `data-papyrus-locked`, or open text blocks are present; `FullEdit` otherwise.
    pub fn default_edit_mode_for_html(html: &str) -> DropEditMode {
        let has_open_or_locked =
            html.contains("data-papyrus-open") || html.contains("data-papyrus-locked");
        if has_open_or_locked || !open_text_blocks(html).is_empty() {
            DropEditMode::FillOpenParts
        } else {
            DropEditMode::FullEdit
        }
    }

    pub fn build_outbound_drop(&self, input: CreateDropInput) -> Result<PreparedDrop, DropError> {
        let sender_name = input.sender_name.trim().to_string();
        if !is_valid_sender_display_name(&sender_name, &input.sender_fingerprint) {
            return Err(DropError::InvalidInput(
                "Set a display name for your identity in People before sending a document to fill in."
                    .into(),
            ));
        }
        let recipient_label = input.recipient_label.trim().to_string();
        if recipient_label.is_empty() {
            return Err(DropError::InvalidInput(
                "Enter who you are sending this document to (kept only on your device).".into(),
            ));
        }
        if recipient_label.chars().count() > 120 {
            return Err(DropError::InvalidInput(
                "Recipient label must be at most 120 characters.".into(),
            ));
        }
        let expiry_days = input
            .expiry_days
            .unwrap_or(DEFAULT_EXPIRY_DAYS)
            .clamp(1, MAX_EXPIRY_DAYS);

        let mut id_bytes = [0u8; 16];
        getrandom::fill(&mut id_bytes)
            .map_err(|e| DropError::InvalidInput(format!("RNG failed: {e}")))?;
        let drop_id = URL_SAFE_NO_PAD.encode(id_bytes);

        let mut url_secret = [0u8; 16];
        getrandom::fill(&mut url_secret)
            .map_err(|e| DropError::InvalidInput(format!("RNG failed: {e}")))?;
        let url_secret_b64 = URL_SAFE_NO_PAD.encode(url_secret);

        let unlock_code = generate_unlock_code()?;

        let mut return_seed = Zeroizing::new([0u8; DROP_RETURN_SEED_V2_BYTES]);
        getrandom::fill(&mut *return_seed)
            .map_err(|e| DropError::InvalidInput(format!("RNG failed: {e}")))?;
        let return_pub = return_public_key_v2(&return_seed);
        let return_pub_b64 = URL_SAFE_NO_PAD.encode(return_pub);

        let verifier_bytes = derive_unlock_verifier(&drop_id, &unlock_code)?;
        let verifier_b64 = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let unlock_verifier_hash = sha256_hex(verifier_b64.as_bytes());

        let open_policy = Self::open_policy_from_html(&input.canonical_html);
        let edit_mode = input
            .edit_mode
            .unwrap_or_else(|| Self::default_edit_mode_for_html(&input.canonical_html));

        let bundle = DropOutboundBundle {
            schema: DROP_OUTBOUND_SCHEMA_V2,
            drop_id: drop_id.clone(),
            document_id: input.document_id.clone(),
            document_version: input.document_version,
            title: input.title.clone(),
            sender_name,
            sender_fingerprint: input.sender_fingerprint,
            edit_mode,
            canonical_html: input.canonical_html.clone(),
            open_policy,
            sender_return_pub_b64url: return_pub_b64,
            ai_disclosure: input.ai.clone(),
        };

        let outbound_key = derive_outbound_key(&drop_id, &url_secret, &unlock_code)?;
        let mut nonce = [0u8; 12];
        getrandom::fill(&mut nonce)
            .map_err(|e| DropError::InvalidInput(format!("RNG failed: {e}")))?;
        let sealed_bytes = seal_outbound_bundle(&drop_id, &outbound_key, &nonce, &bundle)?;
        let outbound_b64 = URL_SAFE_NO_PAD.encode(sealed_bytes);

        let mut seed_b64 = Zeroizing::new(URL_SAFE_NO_PAD.encode(*return_seed));
        let secret_res =
            secrets::set_item(DROP_SERVICE, &return_secret_account(&drop_id), &seed_b64);
        seed_b64.zeroize();
        secret_res.map_err(DropError::SecretStore)?;

        let canonical_sha256 = sha256_hex(input.canonical_html.as_bytes());
        let now = time::OffsetDateTime::now_utc();
        let expires = now + time::Duration::days(i64::from(expiry_days));
        let created_at = now_rfc3339();
        let expires_at = expires
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_else(|_| created_at.clone());
        let expires_ms =
            u64::try_from((expires.unix_timestamp_nanos() / 1_000_000).max(0)).unwrap_or(u64::MAX);

        let record = DropRecord {
            drop_id: drop_id.clone(),
            document_id: input.document_id,
            document_version: input.document_version,
            source_document_id: input.source_document_id,
            source_version: input.source_version,
            title: input.title.clone(),
            recipient_label,
            edit_mode,
            status: DropStatus::Waiting,
            created_at,
            expires_at: expires_at.clone(),
            expires_ms,
            ai_enabled: input.ai.enabled,
            ai_provider: input.ai.provider.clone(),
            ai_model: input.ai.model.clone(),
            ai_max_turns: input.ai.max_turns,
            ai_turns_used: 0,
            picked_up_inbox_name: None,
            picked_up_at: None,
            revoked_at: None,
            canonical_sha256,
        };

        let save_result = (|| -> Result<(), DropError> {
            let _guard = self
                .lock
                .lock()
                .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
            fs::create_dir_all(self.snapshots_dir())?;
            let snap_tmp = self.snapshots_dir().join(format!("{drop_id}.html.tmp"));
            fs::write(&snap_tmp, input.canonical_html.as_bytes())?;
            fs::rename(&snap_tmp, self.snapshot_path(&drop_id))?;
            let mut records = self.read_index_unlocked()?;
            records.push(record.clone());
            self.write_index_unlocked(&records)?;
            Ok(())
        })();
        if let Err(err) = save_result {
            let _ = Self::delete_return_secret(&drop_id);
            return Err(err);
        }

        let origin = web_origin();
        let preview_test_key = std::env::var("PAPYRUS_STORE_TEST_KEY").ok();
        let drop_url = format_drop_url(
            &origin,
            &drop_id,
            &url_secret_b64,
            development_build(),
            preview_test_key.as_deref(),
        );
        let email_link_draft = build_link_email_draft(&input.title, &drop_url, expiry_days);
        let email_code_draft = build_code_email_draft(&input.title, &unlock_code, expiry_days);

        Ok(PreparedDrop {
            record,
            outbound_b64,
            unlock_verifier_hash,
            unlock_code,
            url_secret_b64,
            drop_url,
            email_link_draft,
            email_code_draft,
        })
    }

    pub fn remove_local_drop(&self, drop_id: &str) -> Result<(), DropError> {
        let _ = Self::delete_return_secret(drop_id);
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let mut records = self.read_index_unlocked()?;
        records.retain(|r| r.drop_id != drop_id);
        self.write_index_unlocked(&records)?;
        let _ = fs::remove_file(self.snapshot_path(drop_id));
        Ok(())
    }

    pub fn reconcile_remote_statuses(
        &self,
        remote: &[RemoteDropUpdate],
    ) -> Result<Vec<DropRecord>, DropError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let mut records = self.read_index_unlocked()?;
        let by_id: BTreeMap<&str, &RemoteDropUpdate> =
            remote.iter().map(|r| (r.drop_id.as_str(), r)).collect();
        let now_ms = u64::try_from(
            (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).max(0),
        )
        .unwrap_or(0);
        let mut cleanup_ids = Vec::new();
        for rec in &mut records {
            if let Some(upd) = by_id.get(rec.drop_id.as_str()) {
                let next_status = DropStatus::from_remote(&upd.status);
                if rec.status != DropStatus::PickedUp {
                    rec.status = next_status;
                }
                rec.ai_turns_used = upd.ai_turns_used;
            } else if matches!(rec.status, DropStatus::Waiting | DropStatus::Opened)
                && rec.expires_ms <= now_ms
            {
                rec.status = DropStatus::Expired;
            }
            if matches!(
                rec.status,
                DropStatus::Expired
                    | DropStatus::Revoked
                    | DropStatus::Locked
                    | DropStatus::PickedUp
            ) {
                cleanup_ids.push(rec.drop_id.clone());
            }
        }
        self.write_index_unlocked(&records)?;
        drop(_guard);
        for id in cleanup_ids {
            let _ = Self::delete_return_secret(&id);
            let _ = fs::remove_file(self.snapshot_path(&id));
        }
        records.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(records)
    }

    /// Decrypts a returned envelope, checks schema via `papyrus_core`, and authoritatively
    /// re-verifies every `FillOpenParts` write against `crate::reader_access` on the stored
    /// canonical HTML snapshot.
    pub fn process_return_ciphertext(
        &self,
        drop_id: &str,
        envelope_bytes: &[u8],
    ) -> Result<DropReturnReceipt, DropError> {
        let record = self
            .get(drop_id)?
            .ok_or_else(|| DropError::NotFound(drop_id.to_string()))?;
        let mut priv_b64 = secrets::get_item(DROP_SERVICE, &return_secret_account(drop_id))
            .map_err(DropError::SecretStore)?
            .ok_or_else(|| {
                DropError::SecretStore(
                    "return private key is no longer present for this drop".into(),
                )
            })?;
        let priv_vec = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(priv_b64.trim())
                .map_err(|_| DropError::SecretStore("stored return key is corrupted".into()))?,
        );
        priv_b64.zeroize();

        let envelope: SealedReturnEnvelope = serde_json::from_slice(envelope_bytes)?;
        let payload = open_return_payload_any(drop_id, &priv_vec, &envelope)?;
        if payload.edit_mode != record.edit_mode {
            return Err(DropError::PolicyViolation(
                "returned edit_mode does not match the drop's authorized mode".into(),
            ));
        }

        let canonical_html = fs::read_to_string(self.snapshot_path(drop_id)).map_err(|err| {
            DropError::InvalidInput(format!("original drop snapshot missing: {err}"))
        })?;
        if sha256_hex(canonical_html.as_bytes()) != record.canonical_sha256 {
            return Err(DropError::PolicyViolation(
                "stored canonical drop snapshot failed integrity check".into(),
            ));
        }

        if record.edit_mode == DropEditMode::FillOpenParts {
            verify_fill_open_parts_authoritative(&canonical_html, &payload)?;
        }
        let authoritative_policy = Self::open_policy_from_html(&canonical_html);
        validate_return_payload(record.edit_mode, &authoritative_policy, &payload)?;

        let (clean_body_html, completed_html) =
            render_completed_html(&record, &canonical_html, &payload);
        let entry_count = payload.state.len() + payload.deleted.len() + payload.text.len();
        let entries_json = serde_json::json!({
            "drop_id": record.drop_id,
            "edit_mode": record.edit_mode,
            "state": &payload.state,
            "deleted": &payload.deleted,
            "text": &payload.text,
            "note": &payload.note,
            "returned_at": &payload.returned_at,
        });

        Ok(DropReturnReceipt {
            drop_id: record.drop_id,
            title: record.title,
            document_id: record.document_id,
            document_version: record.document_version,
            recipient_label: record.recipient_label,
            returned_at: payload.returned_at,
            edit_mode: record.edit_mode,
            note: payload.note,
            body_html: clean_body_html,
            text: payload.text,
            state: payload.state,
            deleted: payload.deleted.into_iter().collect(),
            completed_html,
            entries_json,
            entry_count,
        })
    }

    pub fn mark_picked_up(&self, drop_id: &str, inbox_name: &str) -> Result<(), DropError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let mut records = self.read_index_unlocked()?;
        let rec = records
            .iter_mut()
            .find(|r| r.drop_id == drop_id)
            .ok_or_else(|| DropError::NotFound(drop_id.to_string()))?;
        rec.status = DropStatus::PickedUp;
        rec.picked_up_inbox_name = Some(inbox_name.to_string());
        rec.picked_up_at = Some(now_rfc3339());
        self.write_index_unlocked(&records)?;
        drop(_guard);
        Self::delete_return_secret(drop_id)?;
        let _ = fs::remove_file(self.snapshot_path(drop_id));
        Ok(())
    }

    pub fn mark_revoked(&self, drop_id: &str) -> Result<DropRecord, DropError> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| DropError::Io(std::io::Error::other("drop lock poisoned")))?;
        let mut records = self.read_index_unlocked()?;
        let rec = records
            .iter_mut()
            .find(|r| r.drop_id == drop_id)
            .ok_or_else(|| DropError::NotFound(drop_id.to_string()))?;
        rec.status = DropStatus::Revoked;
        rec.revoked_at = Some(now_rfc3339());
        let updated = rec.clone();
        self.write_index_unlocked(&records)?;
        drop(_guard);
        Self::delete_return_secret(drop_id)?;
        let _ = fs::remove_file(self.snapshot_path(drop_id));
        Ok(updated)
    }

    pub fn delete_return_secret(drop_id: &str) -> Result<(), DropError> {
        secrets::delete_item(DROP_SERVICE, &return_secret_account(drop_id))
            .map_err(DropError::SecretStore)
    }
}

fn verify_fill_open_parts_authoritative(
    canonical_html: &str,
    payload: &DropReturnPayload,
) -> Result<(), DropError> {
    if payload.body_html.is_some() {
        return Err(DropError::PolicyViolation(
            "FillOpenParts returns may not include full body_html".into(),
        ));
    }
    let allowed_slices = open_slices(canonical_html);
    for key in payload.state.keys().chain(payload.deleted.iter()) {
        let first = key.split('.').next().unwrap_or("");
        if !allowed_slices.admits(first) {
            return Err(DropError::PolicyViolation(format!(
                "returned state key '{key}' is locked or outside open slices"
            )));
        }
    }
    let allowed_anchors = open_text_blocks(canonical_html);
    for anchor in payload.text.keys() {
        if !allowed_anchors.contains(anchor) {
            return Err(DropError::PolicyViolation(format!(
                "returned text anchor '{anchor}' is locked or not marked open"
            )));
        }
    }
    Ok(())
}

fn render_completed_html(
    record: &DropRecord,
    canonical_html: &str,
    payload: &DropReturnPayload,
) -> (String, Vec<u8>) {
    let mut body = if record.edit_mode == DropEditMode::FullEdit {
        payload
            .body_html
            .as_deref()
            .map(strip_unsafe_tags_and_proof)
            .unwrap_or_else(|| strip_proof_block(canonical_html))
    } else {
        apply_open_text_entries(&strip_proof_block(canonical_html), &payload.text)
    };
    if !payload.state.is_empty() || !payload.deleted.is_empty() {
        let existing = crate::tools::state_json(&body)
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        let mut ops: Vec<crate::document_state::StateOperation> = Vec::new();
        for key in &payload.deleted {
            let path: Vec<String> = key
                .split('.')
                .filter(|seg| !seg.is_empty())
                .map(str::to_string)
                .collect();
            if !path.is_empty() {
                ops.push(crate::document_state::StateOperation::Delete { path });
            }
        }
        for (key, val) in &payload.state {
            let path: Vec<String> = key
                .split('.')
                .filter(|seg| !seg.is_empty())
                .map(str::to_string)
                .collect();
            if !path.is_empty() {
                ops.push(crate::document_state::StateOperation::Set {
                    path,
                    value: val.clone(),
                });
            }
        }
        if !ops.is_empty() {
            if let Ok(next_state) = crate::document_state::apply_operations(&existing, &ops) {
                if let Ok(json) = serde_json::to_string(&next_state) {
                    body = crate::tools::set_state_json(&body, &json);
                }
            }
        }
    }
    let title = html_escape(&record.title);
    let doc = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>{title}</title></head>\n<body>\n{body}\n</body>\n</html>\n"
    );
    (body, doc.into_bytes())
}

pub(crate) fn apply_open_text_entries(
    html: &str,
    text_entries: &BTreeMap<String, String>,
) -> String {
    if text_entries.is_empty() {
        return extract_body_inner(html);
    }
    let inner = extract_body_inner(html);
    let rewritten = lol_html::rewrite_str(
        &inner,
        lol_html::RewriteStrSettings::new().append_element_content_handler(lol_html::element!(
            "[data-papyrus-anchor]",
            |el| {
                if let Some(anchor) = el.get_attribute("data-papyrus-anchor") {
                    if let Some(replacement) = text_entries.get(&anchor) {
                        el.set_inner_content(
                            &html_escape(replacement),
                            lol_html::html_content::ContentType::Html,
                        );
                    }
                }
                Ok(())
            }
        )),
    );
    rewritten.unwrap_or(inner)
}

fn strip_proof_block(html: &str) -> String {
    let cleaned = match crate::ledger::proof::strip(html) {
        Ok(Some((without, _))) => without,
        _ => html.to_string(),
    };
    strip_unsafe_tags_and_proof(&cleaned)
}

fn strip_unsafe_tags_and_proof(html: &str) -> String {
    let body = extract_body_inner(html);
    lol_html::rewrite_str(
        &body,
        lol_html::RewriteStrSettings::new()
            .append_element_content_handler(lol_html::element!(
                "script, iframe, object, embed",
                |el| {
                    el.remove();
                    Ok(())
                }
            ))
            .append_element_content_handler(lol_html::element!("*", |el| {
                let drop_attrs: Vec<String> = el
                    .attributes()
                    .iter()
                    .filter_map(|a| {
                        let name = a.name().to_ascii_lowercase();
                        if name.starts_with("on") {
                            Some(a.name())
                        } else {
                            None
                        }
                    })
                    .collect();
                for name in drop_attrs {
                    el.remove_attribute(&name);
                }
                Ok(())
            })),
    )
    .unwrap_or(body)
}

fn extract_body_inner(html: &str) -> String {
    if let Ok(inner) = crate::document_store::render::extract_body(html) {
        return inner.to_string();
    }
    html.to_string()
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn generate_unlock_code() -> Result<String, DropError> {
    let alphabet: Vec<char> = DROP_CODE_ALPHABET.chars().collect();
    let len = alphabet.len(); // 30
    let max_valid = (256 / len) * len;
    let mut chars = Vec::with_capacity(8);
    let mut buf = [0u8; 32];
    while chars.len() < 8 {
        getrandom::fill(&mut buf)
            .map_err(|e| DropError::InvalidInput(format!("RNG failed: {e}")))?;
        for byte in buf {
            if usize::from(byte) < max_valid {
                chars.push(alphabet[usize::from(byte) % len]);
                if chars.len() == 8 {
                    break;
                }
            }
        }
    }
    Ok(format!(
        "{}-{}",
        chars[..4].iter().collect::<String>(),
        chars[4..].iter().collect::<String>()
    ))
}

fn build_link_email_draft(title: &str, drop_url: &str, expiry_days: u32) -> EmailDraft {
    EmailDraft {
        subject: format!("Document to review and fill in: {title}"),
        body: format!(
            "Hi,\n\n\
            Please review and fill in \"{title}\" using this link:\n\
            {drop_url}\n\n\
            I am sending your one-time unlock code in a separate message so the link and code stay apart. \
            Once you click Return, your answers are encrypted and sent back automatically.\n\n\
            This link stays active for {expiry_days} days."
        ),
    }
}

fn build_code_email_draft(title: &str, unlock_code: &str, expiry_days: u32) -> EmailDraft {
    EmailDraft {
        subject: format!("Unlock code for \"{title}\""),
        body: format!(
            "Hi,\n\n\
            Here is your unlock code for \"{title}\":\n\n\
            {unlock_code}\n\n\
            Enter this code after opening the separate document link. It stays valid for {expiry_days} days."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enable_test_keychain() {
        #[cfg(target_os = "macos")]
        crate::macos_keychain::ensure_process_test_keychain();
    }

    // CONFORMANCE: REQ-PAP-453 / UT-PAP-1179
    // COUNTEREXAMPLE: `recipient_label` appears in the Store create request or outbound bundle, the return private key is written into `drops.json` or survives pickup/revoke, or a tampered return touching a locked slice/text block passes verification.
    #[test]
    fn ut_pap_1179_desktop_drop_custody_open_mark_reverification_and_label_isolation() {
        enable_test_keychain();
        let dir = tempfile::TempDir::new().unwrap();
        let drops = DropStore::open(dir.path());
        let locked_anchor = "0000000000000001";
        let open_anchor = "0000000000000002";
        let html = format!(
            r#"<!doctype html><html><body>
            <h1 data-papyrus-locked data-papyrus-anchor="{locked_anchor}">Locked Header</h1>
            <p data-papyrus-open="notes" data-papyrus-anchor="{open_anchor}">Original note</p>
            <input name="applicant.name" data-papyrus-open="applicant" />
            <input name="secret.admin" data-papyrus-locked />
        </body></html>"#
        );

        // Unnamed or fingerprint-only sender must be rejected before creating a drop.
        for bad_name in ["", "   ", &"a".repeat(64)] {
            let rejected = drops.build_outbound_drop(CreateDropInput {
                document_id: "doc-1".into(),
                document_version: Some(2),
                source_document_id: None,
                source_version: None,
                title: "Onboarding Agreement".into(),
                sender_name: bad_name.into(),
                sender_fingerprint: "a".repeat(64),
                canonical_html: html.clone(),
                recipient_label: "Jane Contractor (Private Local Label)".into(),
                edit_mode: None,
                expiry_days: Some(14),
                ai: DropAiDisclosure {
                    enabled: false,
                    provider: None,
                    model: None,
                    max_turns: 0,
                },
            });
            assert!(matches!(rejected, Err(DropError::InvalidInput(_))));
        }

        let prepared = drops
            .build_outbound_drop(CreateDropInput {
                document_id: "doc-1".into(),
                document_version: Some(2),
                source_document_id: Some("template-1".into()),
                source_version: Some(0),
                title: "Onboarding Agreement".into(),
                sender_name: "Alice".into(),
                sender_fingerprint: "a".repeat(64),
                canonical_html: html,
                recipient_label: "Jane Contractor (Private Local Label)".into(),
                edit_mode: None,
                expiry_days: Some(14),
                ai: DropAiDisclosure {
                    enabled: false,
                    provider: None,
                    model: None,
                    max_turns: 0,
                },
            })
            .unwrap();

        let drop_id = prepared.record.drop_id.clone();
        assert_eq!(drop_id.len(), 22);
        assert_eq!(prepared.record.edit_mode, DropEditMode::FillOpenParts);
        assert!(!prepared
            .email_link_draft
            .body
            .contains(&prepared.unlock_code));
        assert!(!prepared
            .email_code_draft
            .body
            .contains(&prepared.url_secret_b64));
        assert!(prepared.email_link_draft.body.contains("#k="));
        assert!(prepared
            .email_code_draft
            .body
            .contains(&prepared.unlock_code));

        // drops.json must keep recipient_label locally, and never persist unlock_code/url_secret/private key.
        let drops_json = fs::read_to_string(dir.path().join("drops.json")).unwrap();
        assert!(drops_json.contains("Jane Contractor (Private Local Label)"));
        assert!(!drops_json.contains(&prepared.unlock_code));
        assert!(!drops_json.contains(&prepared.url_secret_b64));
        assert!(!drops_json.contains("papyrus-drop-return"));

        // Decrypt outbound bundle and confirm zero recipient_label leakage + accurate open marks.
        let url_secret = URL_SAFE_NO_PAD.decode(&prepared.url_secret_b64).unwrap();
        let key = derive_outbound_key(&drop_id, &url_secret, &prepared.unlock_code).unwrap();
        let sealed = URL_SAFE_NO_PAD.decode(&prepared.outbound_b64).unwrap();
        let bundle = papyrus_core::drops::open_outbound_bundle(&drop_id, &key, &sealed).unwrap();
        let bundle_json = serde_json::to_string(&bundle).unwrap();
        assert!(!bundle_json.contains("Jane Contractor"));
        assert!(bundle.open_policy.slices.contains("applicant"));
        assert!(bundle.open_policy.text_anchors.contains(open_anchor));
        assert!(!bundle.open_policy.text_anchors.contains(locked_anchor));

        // Secret key lives solely in secret store under "papyrus-drop-return/<drop_id>".
        let stored_priv = secrets::get_item(DROP_SERVICE, &return_secret_account(&drop_id))
            .unwrap()
            .expect("return private key stored");
        assert!(!drops_json.contains(&stored_priv));

        assert_eq!(bundle.schema, DROP_OUTBOUND_SCHEMA_V2);
        let sender_pub: [u8; 1216] = URL_SAFE_NO_PAD
            .decode(&bundle.sender_return_pub_b64url)
            .unwrap()
            .try_into()
            .unwrap();

        // Tampered return writing a locked slice or locked anchor must fail even if valid ciphertext.
        let forged_slice_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.clone(),
            edit_mode: DropEditMode::FillOpenParts,
            state: BTreeMap::from([("secret.admin".into(), serde_json::json!("hacked"))]),
            deleted: BTreeSet::new(),
            text: BTreeMap::new(),
            body_html: None,
            note: None,
            returned_at: "2026-12-04T12:00:00Z".into(),
        };
        let forged_env = papyrus_core::drops::seal_return_payload_v2(
            &drop_id,
            &sender_pub,
            &[7u8; 64],
            &[9u8; 12],
            &forged_slice_payload,
        )
        .unwrap();
        let err = drops
            .process_return_ciphertext(&drop_id, &serde_json::to_vec(&forged_env).unwrap())
            .unwrap_err();
        assert!(
            matches!(err, DropError::PolicyViolation(_)),
            "expected PolicyViolation, got {err}"
        );

        let forged_text_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.clone(),
            edit_mode: DropEditMode::FillOpenParts,
            state: BTreeMap::new(),
            deleted: BTreeSet::new(),
            text: BTreeMap::from([(locked_anchor.into(), "Tampered Header".into())]),
            body_html: None,
            note: None,
            returned_at: "2026-12-04T12:00:00Z".into(),
        };
        let forged_text_env = papyrus_core::drops::seal_return_payload_v2(
            &drop_id,
            &sender_pub,
            &[8u8; 64],
            &[10u8; 12],
            &forged_text_payload,
        )
        .unwrap();
        assert!(matches!(
            drops.process_return_ciphertext(
                &drop_id,
                &serde_json::to_vec(&forged_text_env).unwrap()
            ),
            Err(DropError::PolicyViolation(_))
        ));

        // Valid open-part return succeeds, then pickup deletes return private key.
        let valid_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.clone(),
            edit_mode: DropEditMode::FillOpenParts,
            state: BTreeMap::from([("applicant.name".into(), serde_json::json!("Jane Doe"))]),
            deleted: BTreeSet::new(),
            text: BTreeMap::from([(
                open_anchor.into(),
                "Updated note & <script>alert(1)</script>".into(),
            )]),
            body_html: None,
            note: Some("Signed today".into()),
            returned_at: "2026-12-04T12:01:00Z".into(),
        };
        let valid_env = papyrus_core::drops::seal_return_payload_v2(
            &drop_id,
            &sender_pub,
            &[11u8; 64],
            &[12u8; 12],
            &valid_payload,
        )
        .unwrap();
        let receipt = drops
            .process_return_ciphertext(&drop_id, &serde_json::to_vec(&valid_env).unwrap())
            .unwrap();
        let rendered = String::from_utf8(receipt.completed_html).unwrap();
        assert!(!rendered.contains("data-papyrus-drop-summary"));
        assert!(!rendered.contains("Returned fill-in copy"));
        assert!(rendered.contains("Jane Doe"));
        assert!(rendered.contains("Updated note &amp;"));
        assert!(!rendered.contains("<script>alert(1)</script>"));
        assert!(!rendered.contains("application/papyrus-proof+json"));

        drops.mark_picked_up(&drop_id, "abc.html").unwrap();
        assert_eq!(
            secrets::get_item(DROP_SERVICE, &return_secret_account(&drop_id)).unwrap(),
            None
        );

        // Revoke on another drop also removes its return private key.
        let second = drops
            .build_outbound_drop(CreateDropInput {
                document_id: "doc-2".into(),
                document_version: None,
                source_document_id: None,
                source_version: None,
                title: "NDA".into(),
                sender_name: "Alice".into(),
                sender_fingerprint: "a".repeat(64),
                canonical_html: "<p>Full body</p>".into(),
                recipient_label: "Bob".into(),
                edit_mode: None,
                expiry_days: Some(7),
                ai: DropAiDisclosure {
                    enabled: false,
                    provider: None,
                    model: None,
                    max_turns: 0,
                },
            })
            .unwrap();
        assert_eq!(second.record.edit_mode, DropEditMode::FullEdit);
        assert!(
            secrets::get_item(DROP_SERVICE, &return_secret_account(&second.record.drop_id))
                .unwrap()
                .is_some()
        );
        drops.mark_revoked(&second.record.drop_id).unwrap();
        assert_eq!(
            secrets::get_item(DROP_SERVICE, &return_secret_account(&second.record.drop_id))
                .unwrap(),
            None
        );

        // CONFORMANCE: REQ-PAP-453 / UT-PAP-1179 (issue #2085)
        // COUNTEREXAMPLE: format_drop_url leaks preview_key in production or against app.papyrusapp.net, or omits it on dev preview links.
        assert_eq!(
            format_drop_url(
                "https://papyrus-web-preview.manfred-c32.workers.dev",
                &drop_id,
                "secret123",
                false,
                Some("pk-secret"),
            ),
            format!(
                "https://papyrus-web-preview.manfred-c32.workers.dev/drop/{drop_id}#k=secret123"
            )
        );
        assert_eq!(
            format_drop_url(
                PRODUCTION_WEB_ORIGIN,
                &drop_id,
                "secret123",
                true,
                Some("pk-secret"),
            ),
            format!("{PRODUCTION_WEB_ORIGIN}/drop/{drop_id}#k=secret123")
        );
        assert_eq!(
            format_drop_url(
                "https://papyrus-web-preview.manfred-c32.workers.dev",
                &drop_id,
                "secret123",
                true,
                Some("pk+secret/="),
            ),
            format!("https://papyrus-web-preview.manfred-c32.workers.dev/drop/{drop_id}#k=secret123&preview_key=pk%2Bsecret%2F%3D")
        );
    }

    #[test]
    fn it_pap_415_desktop_hybrid_xwing_drop_creation_pickup_and_v1_compat() {
        // CONFORMANCE: REQ-PAP-452 / IT-PAP-415
        // COUNTEREXAMPLE: Desktop DropStore emits classical schema: 1 bundles for new drops,
        // accepts a v: 1 downgrade envelope for a 96-byte v: 2 drop, or fails to open an
        // in-flight 32-byte v: 1 drop during the transition window.
        enable_test_keychain();
        let dir = tempfile::TempDir::new().unwrap();
        let drops = DropStore::open(dir.path());
        let prepared = drops
            .build_outbound_drop(CreateDropInput {
                document_id: "doc-pqc-1".into(),
                document_version: Some(0),
                source_document_id: None,
                source_version: None,
                title: "PQC Intake".into(),
                sender_name: "Alice".into(),
                sender_fingerprint: "a".repeat(64),
                canonical_html: "<p>Confidential</p>".into(),
                recipient_label: "Bob".into(),
                edit_mode: Some(DropEditMode::FullEdit),
                expiry_days: Some(7),
                ai: DropAiDisclosure {
                    enabled: false,
                    provider: None,
                    model: None,
                    max_turns: 0,
                },
            })
            .unwrap();
        let drop_id = prepared.record.drop_id.clone();
        let url_secret = URL_SAFE_NO_PAD.decode(&prepared.url_secret_b64).unwrap();
        let out_key = derive_outbound_key(&drop_id, &url_secret, &prepared.unlock_code).unwrap();
        let bundle = papyrus_core::drops::open_outbound_bundle(
            &drop_id,
            &out_key,
            &URL_SAFE_NO_PAD.decode(&prepared.outbound_b64).unwrap(),
        )
        .unwrap();
        assert_eq!(bundle.schema, DROP_OUTBOUND_SCHEMA_V2);
        let sender_pub: [u8; 1216] = URL_SAFE_NO_PAD
            .decode(&bundle.sender_return_pub_b64url)
            .unwrap()
            .try_into()
            .unwrap();
        let stored_seed = secrets::get_item(DROP_SERVICE, &return_secret_account(&drop_id))
            .unwrap()
            .unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.decode(stored_seed.trim()).unwrap().len(),
            DROP_RETURN_SEED_V2_BYTES
        );

        let ret_payload = DropReturnPayload {
            schema: 1,
            drop_id: drop_id.clone(),
            edit_mode: DropEditMode::FullEdit,
            state: BTreeMap::new(),
            deleted: BTreeSet::new(),
            text: BTreeMap::new(),
            body_html: Some("<p>Returned safely</p>".into()),
            note: Some("X-Wing returned".into()),
            returned_at: "2026-12-10T09:15:00Z".into(),
        };

        // 1. Downgrading a 96-byte v2 drop to a v1 envelope must fail closed.
        let v1_downgrade = papyrus_core::drops::SealedReturnEnvelope {
            v: 1,
            suite: None,
            epk: URL_SAFE_NO_PAD.encode([3u8; 32]),
            kem_ct: None,
            iv: URL_SAFE_NO_PAD.encode([4u8; 12]),
            ct: URL_SAFE_NO_PAD.encode(b"fake-ciphertext"),
        };
        assert!(drops
            .process_return_ciphertext(&drop_id, &serde_json::to_vec(&v1_downgrade).unwrap())
            .is_err());

        // 2. Tampering kem_ct on a v2 envelope must fail closed.
        let mut valid_v2 = papyrus_core::drops::seal_return_payload_v2(
            &drop_id,
            &sender_pub,
            &[5u8; 64],
            &[6u8; 12],
            &ret_payload,
        )
        .unwrap();
        let mut kem_bytes = URL_SAFE_NO_PAD
            .decode(valid_v2.kem_ct.as_deref().unwrap())
            .unwrap();
        kem_bytes[0] ^= 0xff;
        valid_v2.kem_ct = Some(URL_SAFE_NO_PAD.encode(&kem_bytes));
        assert!(drops
            .process_return_ciphertext(&drop_id, &serde_json::to_vec(&valid_v2).unwrap())
            .is_err());

        // 3. Legacy 32-byte v: 1 drop secret in Keychain is rejected fail-closed (UT-PAP-1221).
        // CONFORMANCE: REQ-PAP-080 / UT-PAP-1221
        // COUNTEREXAMPLE: Desktop process_return_ciphertext still accepts a 32-byte X25519 secret or v: 1 envelope.
        let legacy_priv = [0x33u8; 32];
        secrets::set_item(
            DROP_SERVICE,
            &return_secret_account(&drop_id),
            &URL_SAFE_NO_PAD.encode(legacy_priv),
        )
        .unwrap();
        assert!(drops
            .process_return_ciphertext(&drop_id, &serde_json::to_vec(&v1_downgrade).unwrap())
            .is_err());

        let _ = drops.mark_revoked(&drop_id);
    }
}
