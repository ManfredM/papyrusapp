//! Closed, bounded application messages; never deserialize arbitrary EndpointAddr.
use crate::{Error, Result};
use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, str::FromStr};

pub const ALPN: &[u8] = b"papyrus/companion/1";
pub const MAX_QR: usize = 8192;
pub const MAX_REQUEST: usize = 16384;
pub const MAX_RESPONSE: usize = 96 * 1024 * 1024;
pub const PAGE_SIZE: usize = 100;
pub const PAIR_SECONDS: u64 = 120;
pub const CAPABILITY_LIBRARY_TREE: &str = "library_tree_v1";
pub const CAPABILITY_SEARCH: &str = "search_v1";
/// REQ-PAP-279 / DET-PAP-272 (issue #1675): header frame plus raw document bytes.
pub const CAPABILITY_DOCUMENT_STREAM: &str = "document_stream_v1";
/// REQ-PAP-432 / DET-PAP-444 (issue #1739): identity-explicit state entry write & reader state.
pub const CAPABILITY_DOCUMENT_STATE: &str = "document_state_v1";
/// REQ-PAP-448 / DET-PAP-471 (issue #1740): document conversation read, send, live status & stop.
pub const CAPABILITY_DOCUMENT_CONVERSATION: &str = "document_conversation_v1";
/// REQ-PAP-448 / REQ-PAP-449 (issue #1959): low-latency push document change stream (`0x02` prefix).
pub const CAPABILITY_DOCUMENT_EVENTS: &str = "document_events_v1";
/// REQ-PAP-448 / REQ-PAP-449 (issue #2414): photo/image attachments in document conversations.
pub const CAPABILITY_CONVERSATION_ATTACHMENTS: &str = "conversation_attachments_v1";
/// REQ-PAP-448 / REQ-PAP-449 (issue #2414): interactive desktop model & thinking selection.
pub const CAPABILITY_MODEL_SELECTION: &str = "model_selection_v1";
pub const CAPABILITY_CONVERSATION_SOURCES: &str = "conversation_sources_v1";
pub const MAX_SOURCE_ID_LEN: usize = 128;
pub const STREAM_EVENTS_PREFIX: u8 = 0x02;
/// The largest document the desktop library stores (`api::MAX_DOCUMENT_BYTES`).
pub const MAX_DOCUMENT: u64 = 64 * 1024 * 1024;
pub const MAX_WRITE_OPERATIONS: usize = 1024;
pub const MAX_PATH_SEGMENTS: usize = 64;
pub const MAX_OPERATION_ID_LEN: usize = 64;
pub const MAX_CONVERSATION_MESSAGE: u64 = 1024 * 1024;
pub const MAX_CONVERSATION_ATTACHMENT_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_ATTACHMENT_NAME_LEN: usize = 255;
pub const MAX_INGESTION_KEY_LEN: usize = 128;
pub const ALLOWED_ATTACHMENT_MIMES: [&str; 6] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
];
pub const CONVERSATION_PAGE_SIZE: usize = 100;
/// Synced with `MobileConversationEntry.knownEntryKinds` (`tests/mobile-build.test.mjs`).
pub const KNOWN_CONVERSATION_ENTRY_KINDS: [&str; 14] = [
    "user_message",
    "assistant_message",
    "model_route",
    "delivery_plan",
    "usage_summary",
    "source_access",
    "model_file_upload",
    "helper_job",
    "attached_source",
    "review_comment",
    "tool_step",
    "provider_memory",
    "refusal_or_error",
    "received_notice",
];

pub fn is_public_relay_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && ip.octets()[0] != 0
                && ip.octets()[0] < 224
                && !(ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                && !(ip.octets()[0] == 198 && (18..=19).contains(&ip.octets()[1]))
                && !(ip.octets()[0] == 192 && ip.octets()[1] == 0 && ip.octets()[2] == 0)
                && !(ip.octets()[0] == 192 && ip.octets()[1] == 88 && ip.octets()[2] == 99)
        }
        std::net::IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(|v| is_public_relay_ip(std::net::IpAddr::V4(v)))
            .unwrap_or(
                (0x2000..0x4000).contains(&ip.segments()[0])
                    && !(ip.segments()[0] == 0x2001
                        && (ip.segments()[1] < 0x0200 || ip.segments()[1] == 0x0db8))
                    && ip.segments()[0] != 0x2002
                    && !(ip.segments()[0] == 0x3fff && ip.segments()[1] < 0x1000)
                    && !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && !ip.is_unique_local()
                    && !ip.is_unicast_link_local(),
            ),
    }
}

pub fn validate_companion_relay(url: &str) -> Result<RelayUrl> {
    if url.len() > 2048 {
        return Err(Error("Invalid relay address"));
    }
    let parsed = url::Url::parse(url).map_err(|_| Error("Invalid relay address"))?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error("Invalid relay address"));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or(Error("Invalid relay address"))?;
    let bare = host.trim_matches(['[', ']']);
    let lower = bare.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err(Error("Invalid relay address"));
    }
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if !is_public_relay_ip(ip) {
            return Err(Error("Invalid relay address"));
        }
    }
    RelayUrl::from_str(url).map_err(|_| Error("Invalid relay address"))
}

pub(crate) fn validate_companion_resolved_ips(ips: &[std::net::IpAddr]) -> Result<()> {
    if ips.is_empty() || ips.iter().any(|ip| !is_public_relay_ip(*ip)) {
        return Err(Error("Invalid relay address"));
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub endpoint: String,
    pub ips: Vec<SocketAddr>,
    pub relay: Option<String>,
}
impl Host {
    pub fn address(&self) -> Result<EndpointAddr> {
        let id =
            EndpointId::from_str(&self.endpoint).map_err(|_| Error("Invalid desktop identity"))?;
        if self.ips.len() > 32 || (self.ips.is_empty() && self.relay.is_none()) {
            return Err(Error("Desktop has no usable address"));
        }
        if self
            .ips
            .iter()
            .any(|ip| ip.port() == 0 || ip.ip().is_unspecified() || ip.ip().is_multicast())
        {
            return Err(Error("Invalid desktop address"));
        }
        let mut addr = EndpointAddr::new(id);
        for ip in &self.ips {
            addr = addr.with_ip_addr(*ip);
        }
        if let Some(relay) = &self.relay {
            addr = addr.with_relay_url(validate_companion_relay(relay)?);
        }
        Ok(addr)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingCode {
    pub version: u8,
    pub host: Host,
    pub capability: String,
    pub expires_at: u64,
}
impl PairingCode {
    pub fn parse(value: &str) -> Result<Self> {
        if value.len() > MAX_QR {
            return Err(Error("Pairing code is too large"));
        }
        let code: Self =
            serde_json::from_str(value).map_err(|_| Error("Invalid Papyrus pairing code"))?;
        if code.version != 1 || decode_secret(&code.capability).is_err() || code.expires_at <= now()
        {
            return Err(Error("Invalid or expired Papyrus pairing code"));
        }
        code.host.address()?;
        Ok(code)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Local,
    Inbox,
    Publication,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Pair {
        capability: String,
        device_name: String,
    },
    Identities {},
    Documents {
        identity: String,
        offset: usize,
    },
    LibraryTree {
        identity: String,
        archived: bool,
    },
    Search {
        query: String,
        scope: SearchScope,
        archived: bool,
        limit: usize,
    },
    SearchRetry {
        identities: Vec<String>,
    },
    Read {
        identity: String,
        source: Source,
        document_id: String,
        version: Option<u64>,
    },
    /// Issue #1675: the same selector as `Read`, answered by a header frame
    /// and the raw bytes `[offset, length)`.
    ReadStream {
        identity: String,
        source: Source,
        document_id: String,
        version: Option<u64>,
        offset: u64,
        expected_sha256: Option<String>,
    },
    /// Issue #1739 / DET-PAP-444: effective state for a received document.
    ReaderState {
        identity: String,
        source: Source,
        document_id: String,
    },
    /// Issue #1740 / DET-PAP-471: read-only paginated document conversation.
    ConversationRead {
        identity: String,
        source: Source,
        document_id: String,
        offset: usize,
        limit: Option<usize>,
    },
    /// Issue #1740 / DET-PAP-471: bounded live conversation status & counters.
    ConversationStatus {
        identity: String,
        source: Source,
        document_id: String,
        after_seq: u64,
    },
    /// Issue #2414 / DET-PAP-471: list writing models & active choice for a document.
    ModelsList {
        identity: String,
        source: Source,
        document_id: String,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversationSendOrigin {
    Composer,
    DocumentScript,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum FramedHeader {
    WriteState {
        identity: String,
        source: Source,
        document_id: String,
        sent_ms: u64,
        length: u64,
        sha256: String,
    },
    ConversationSend {
        identity: String,
        source: Source,
        document_id: String,
        client_message_id: String,
        origin: ConversationSendOrigin,
        length: u64,
        sha256: String,
    },
    ConversationStop {
        identity: String,
        source: Source,
        document_id: String,
        #[serde(default)]
        length: u64,
    },
    /// Issue #2414 / DET-PAP-471: framed image attachment upload into a document conversation.
    ConversationAttachImage {
        identity: String,
        source: Source,
        document_id: String,
        name: String,
        mime_type: String,
        ingestion_key: String,
        length: u64,
        sha256: String,
    },
    /// Issue #2414 / DET-PAP-471: framed update of a document's writing model & thinking level.
    SetDocumentModel {
        identity: String,
        source: Source,
        document_id: String,
        length: u64,
        sha256: String,
    },
    /// Issue #2414 / DET-PAP-471: framed move-to-context / move-to-parking / remove source action.
    ConversationManageSource {
        identity: String,
        source: Source,
        document_id: String,
        length: u64,
        sha256: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationAttachImageRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub name: String,
    pub mime_type: String,
    pub ingestion_key: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompanionModelChoice {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompanionRouteOption {
    pub mode: String,
    pub label: String,
    #[serde(default)]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompanionModelOption {
    #[serde(rename = "ref")]
    pub reference: String,
    pub provider: String,
    pub provider_name: String,
    pub runs: String,
    pub label: String,
    #[serde(default)]
    pub automatic: bool,
    #[serde(default)]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<CompanionRouteOption>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetDocumentModelRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub choice: CompanionModelChoice,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConversationSourceAction {
    MoveToContext,
    MoveToParking,
    Remove,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationManageSourceBody {
    pub source_id: String,
    pub action: ConversationSourceAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationManageSourceRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub source_id: String,
    pub action: ConversationSourceAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSendRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub client_message_id: String,
    pub origin: ConversationSendOrigin,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationStopRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationMention {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationPlanStep {
    pub title: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub changed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationDeliveryPlan {
    #[serde(default)]
    pub request: String,
    #[serde(default)]
    pub revision: u32,
    pub steps: Vec<ConversationPlanStep>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationUsageBucket {
    pub coverage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationUsageSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_coverage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_input: Option<ConversationUsageBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_thinking: Option<ConversationUsageBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_cache: Option<ConversationUsageBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_output: Option<ConversationUsageBucket>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationSource {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub in_context: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_design: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_data_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationReviewComment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_text: Option<String>,
    pub text: String,
    pub timestamp: String,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationToolStep {
    pub id: String,
    pub name: String,
    pub label: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub timestamp: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationApprovalWait {
    pub request_id: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConversationEntry {
    pub id: String,
    pub kind: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ConversationDeliveryPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ConversationUsageSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<ConversationMention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_data_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConversationLiveTurn {
    pub turn_id: String,
    pub origin: ConversationSendOrigin,
    pub user_message: String,
    pub seq: u64,
    pub active: bool,
    pub phase: String,
    pub step_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_total: Option<u32>,
    #[serde(default)]
    pub streaming_text: String,
    #[serde(default)]
    pub reasoning_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<ConversationDeliveryPlan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_steps: Vec<ConversationToolStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_approval: Option<ConversationApprovalWait>,
    #[serde(default)]
    pub document_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_notice: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WriteStateHeader {
    pub op: String,
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub sent_ms: u64,
    pub length: u64,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StateOp {
    Set,
    Delete,
}

fn deserialize_present_json_value<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<serde_json::Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WriteOperation {
    pub id: String,
    pub op: StateOp,
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    pub entered_ms: u64,
}

impl<'de> Deserialize<'de> for WriteOperation {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            id: String,
            op: StateOp,
            path: Vec<String>,
            #[serde(default, deserialize_with = "deserialize_present_json_value")]
            value: Option<serde_json::Value>,
            entered_ms: u64,
        }
        let raw = Raw::deserialize(deserializer)?;
        match raw.op {
            StateOp::Set if raw.value.is_none() => {
                return Err(serde::de::Error::custom("set operation requires value"));
            }
            StateOp::Delete if raw.value.is_some() => {
                return Err(serde::de::Error::custom(
                    "delete operation cannot carry value",
                ));
            }
            _ => {}
        }
        Ok(Self {
            id: raw.id,
            op: raw.op,
            path: raw.path,
            value: raw.value,
            entered_ms: raw.entered_ms,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WriteRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub sent_ms: u64,
    pub operations: Vec<WriteOperation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentRef {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Saved,
    Superseded,
    Refused,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct WriteOutcome {
    pub id: String,
    pub outcome: OutcomeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl<'de> Deserialize<'de> for WriteOutcome {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            id: String,
            outcome: OutcomeStatus,
            #[serde(default)]
            reason: Option<String>,
        }
        let raw = Raw::deserialize(deserializer)?;
        match raw.outcome {
            OutcomeStatus::Refused => {
                if !raw.reason.as_deref().is_some_and(|r| !r.is_empty()) {
                    return Err(serde::de::Error::custom(
                        "refused outcome requires non-empty reason",
                    ));
                }
            }
            OutcomeStatus::Saved | OutcomeStatus::Superseded => {
                if raw.reason.is_some() {
                    return Err(serde::de::Error::custom(
                        "non-refused outcome cannot carry reason",
                    ));
                }
            }
        }
        Ok(Self {
            id: raw.id,
            outcome: raw.outcome,
            reason: raw.reason,
        })
    }
}

impl WriteOutcome {
    pub fn saved(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            outcome: OutcomeStatus::Saved,
            reason: None,
        }
    }
    pub fn superseded(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            outcome: OutcomeStatus::Superseded,
            reason: None,
        }
    }
    pub fn refused(id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            outcome: OutcomeStatus::Refused,
            reason: Some(reason.into()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub fingerprint: String,
    pub display_name: String,
    pub state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    pub version: Option<u64>,
    pub title: String,
    pub modified: String,
    pub archived: bool,
    pub immutable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SearchScope {
    Identity { fingerprint: String },
    All,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TreeFolder {
    pub id: String,
    pub name: String,
    pub count: usize,
    pub folders: Vec<TreeFolder>,
    pub documents: Vec<Document>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchHealth {
    Ready,
    Partial,
    Rebuilding,
    Dirty,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchPhase {
    Discovering,
    Indexing,
    Committing,
    Publishing,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SearchExclusions {
    pub unreadable: usize,
    pub too_large: usize,
    pub token_limit: usize,
    pub passage_limit: usize,
    pub projection_failed: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SearchStatus {
    pub health: SearchHealth,
    pub generation: u64,
    pub phase: Option<SearchPhase>,
    pub processed_documents: usize,
    pub total_documents: Option<usize>,
    pub excluded_documents: usize,
    pub exclusion_reasons: SearchExclusions,
    pub retryable: bool,
    pub failure_category: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchQueryOutcome {
    Complete,
    TimedOut,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SearchIdentityStatus {
    pub identity_ref: String,
    pub identity_label: String,
    #[serde(flatten)]
    pub status: SearchStatus,
    pub query_outcome: SearchQueryOutcome,
    pub query_error_category: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SnippetFragment {
    pub text: String,
    pub highlighted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    pub document_id: String,
    pub title: String,
    pub identity_ref: String,
    pub identity_label: String,
    pub folder_path: String,
    pub modified_at: String,
    pub archived: bool,
    pub immutable: bool,
    pub match_kind: String,
    pub score: f32,
    pub snippet: Option<Vec<SnippetFragment>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Paired {
        device: String,
    },
    Identities {
        identities: Vec<Identity>,
        #[serde(default)]
        capabilities: Vec<String>,
    },
    Documents {
        identity: String,
        documents: Vec<Document>,
        next_offset: Option<usize>,
    },
    LibraryTree {
        identity: String,
        archived: bool,
        generation: String,
        folders: Vec<TreeFolder>,
        documents: Vec<Document>,
        inbox: Vec<Document>,
        publications: Vec<Document>,
    },
    Search {
        query: String,
        scope: SearchScope,
        include_archived: bool,
        content_complete: bool,
        results_complete: bool,
        #[serde(default)]
        has_more: bool,
        identities: Vec<SearchIdentityStatus>,
        rebuilding_identities: Vec<String>,
        failed_identities: Vec<String>,
        results: Vec<SearchResult>,
    },
    SearchRetryAccepted {
        identities: Vec<String>,
    },
    Content {
        document: Document,
        html: String,
    },
    /// Issue #1675: header of a streamed read; `length` raw bytes follow on
    /// the stream minus the `offset` already held by the phone.
    ContentStream {
        document: Document,
        length: u64,
        sha256: String,
        offset: u64,
    },
    /// Issue #1739 / DET-PAP-444: per-operation entry write outcome.
    StateWritten {
        document: DocumentRef,
        outcomes: Vec<WriteOutcome>,
    },
    /// Issue #1739 / DET-PAP-444: effective state for a received document.
    ReaderState {
        document: DocumentRef,
        state: Option<serde_json::Value>,
    },
    /// Issue #1740 / DET-PAP-471: document conversation & metadata.
    Conversation {
        document: DocumentRef,
        entries: Vec<ConversationEntry>,
        total_entries: usize,
        next_offset: Option<usize>,
        sources: Vec<ConversationSource>,
        reviews: Vec<ConversationReviewComment>,
        live: Option<ConversationLiveTurn>,
        writable: bool,
        read_only_reason: Option<String>,
        model_ready: bool,
        model_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_thinking: Option<String>,
        model_unavailable_reason: Option<String>,
        document_modified: String,
        document_etag: Option<String>,
    },
    /// Issue #1740 / DET-PAP-471: bounded live status poll answer.
    ConversationStatus {
        document: DocumentRef,
        live: Option<ConversationLiveTurn>,
        total_entries: usize,
        document_modified: String,
        document_etag: Option<String>,
        writable: bool,
        read_only_reason: Option<String>,
        model_ready: bool,
        model_unavailable_reason: Option<String>,
    },
    /// Issue #1740 / DET-PAP-471: admission result for a conversation send.
    ConversationSent {
        document: DocumentRef,
        accepted: bool,
        turn_id: Option<String>,
        client_message_id: String,
        reason: Option<String>,
        detail: Option<String>,
    },
    /// Issue #1740 / DET-PAP-471: server-confirmed stop answer.
    ConversationStopped {
        document: DocumentRef,
        stopped: bool,
    },
    /// Issue #2414 / DET-PAP-471: uploaded image attachment stored as managed source.
    ConversationImageAttached {
        document: DocumentRef,
        source_id: String,
        name: String,
        mime_type: String,
        size: u64,
    },
    /// Issue #2414 / DET-PAP-471: writing models listing & active selection for a document.
    ModelsListed {
        document: DocumentRef,
        active: Option<CompanionModelChoice>,
        active_label: Option<String>,
        models: Vec<CompanionModelOption>,
    },
    /// Issue #2414 / DET-PAP-471: updated writing model & thinking level for a document.
    DocumentModelSet {
        document: DocumentRef,
        active: CompanionModelChoice,
        model_label: String,
        model_ready: bool,
    },
    /// Issue #2414 / DET-PAP-471: updated sources list after park / unpark / remove.
    ConversationSourcesUpdated {
        document: DocumentRef,
        sources: Vec<ConversationSource>,
    },
    Refused,
    Error {
        message: String,
    },
}

/// Issue #1959: framed request opening a `0x02` push stream for one document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscribeDocumentRequest {
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    #[serde(default)]
    pub known_sha256: Option<String>,
}

/// Issue #1959: newline-delimited JSON push frame pushed from desktop to phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentEventFrame {
    pub event: String,
    pub identity: String,
    pub source: Source,
    pub document_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}
impl Response {
    pub fn error(error: Error) -> Self {
        Self::Error {
            message: error.to_string(),
        }
    }
}

pub fn encode<T: Serialize>(value: &T, bound: usize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error("Cannot encode companion message"))?;
    if bytes.len() > bound {
        return Err(Error("Companion message exceeds the supported size"));
    }
    Ok(bytes)
}
/// Issue #1675: a 4-byte big-endian length, then at most `MAX_REQUEST` bytes of JSON.
pub fn encode_frame(response: &Response) -> Result<Vec<u8>> {
    let body = encode(response, MAX_REQUEST)?;
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&body);
    Ok(frame)
}
pub fn frame_length(prefix: [u8; 4]) -> Result<usize> {
    let length = u32::from_be_bytes(prefix) as usize;
    if length == 0 || length > MAX_REQUEST {
        return Err(Error("Invalid document header"));
    }
    Ok(length)
}
pub fn decode_frame(body: &[u8]) -> Result<Response> {
    if body.len() > MAX_REQUEST {
        return Err(Error("Invalid document header"));
    }
    serde_json::from_slice(body).map_err(|_| Error("Invalid document header"))
}
pub fn sha256_hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn decode_write_header(bytes: &[u8]) -> Result<WriteStateHeader> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST {
        return Err(Error("Companion request is too large"));
    }
    let header: WriteStateHeader =
        serde_json::from_slice(bytes).map_err(|_| Error("Invalid companion request"))?;
    if header.op != "write_state"
        || header.length < 2
        || header.length > MAX_DOCUMENT
        || !is_sha256_hex(&header.sha256)
    {
        return Err(Error("Invalid companion request"));
    }
    Ok(header)
}

pub fn valid_operation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_OPERATION_ID_LEN
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn valid_ingestion_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_INGESTION_KEY_LEN
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn valid_attachment_mime(mime: &str) -> bool {
    ALLOWED_ATTACHMENT_MIMES.contains(&mime)
}

pub fn decode_model_choice_body(bytes: &[u8]) -> Result<CompanionModelChoice> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST {
        return Err(Error("Invalid model selection request"));
    }
    let choice: CompanionModelChoice =
        serde_json::from_slice(bytes).map_err(|_| Error("Invalid model selection request"))?;
    if choice.model.trim().is_empty() || choice.model.len() > 256 {
        return Err(Error("Invalid model identifier"));
    }
    Ok(choice)
}

pub fn decode_framed_header(bytes: &[u8]) -> Result<FramedHeader> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST {
        return Err(Error("Companion request is too large"));
    }
    let header: FramedHeader =
        serde_json::from_slice(bytes).map_err(|_| Error("Invalid companion request"))?;
    match &header {
        FramedHeader::WriteState { length, sha256, .. } => {
            if *length < 2 || *length > MAX_DOCUMENT || !is_sha256_hex(sha256) {
                return Err(Error("Invalid companion request"));
            }
        }
        FramedHeader::ConversationSend {
            client_message_id,
            length,
            sha256,
            ..
        } => {
            if !valid_operation_id(client_message_id)
                || *length == 0
                || *length > MAX_CONVERSATION_MESSAGE
                || !is_sha256_hex(sha256)
            {
                return Err(Error("Invalid companion request"));
            }
        }
        FramedHeader::ConversationStop { length, .. } => {
            if *length != 0 {
                return Err(Error("Invalid companion request"));
            }
        }
        FramedHeader::ConversationAttachImage {
            name,
            mime_type,
            ingestion_key,
            length,
            sha256,
            ..
        } => {
            if name.trim().is_empty()
                || name.len() > MAX_ATTACHMENT_NAME_LEN
                || !valid_attachment_mime(mime_type)
                || !valid_ingestion_key(ingestion_key)
                || *length == 0
                || *length > MAX_CONVERSATION_ATTACHMENT_BYTES
                || !is_sha256_hex(sha256)
            {
                return Err(Error("Invalid companion request"));
            }
        }
        FramedHeader::SetDocumentModel { length, sha256, .. }
        | FramedHeader::ConversationManageSource { length, sha256, .. } => {
            if *length == 0 || *length > MAX_REQUEST as u64 || !is_sha256_hex(sha256) {
                return Err(Error("Invalid companion request"));
            }
        }
    }
    Ok(header)
}

pub fn valid_source_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SOURCE_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn decode_manage_source_body(bytes: &[u8]) -> Result<ConversationManageSourceBody> {
    if bytes.is_empty() || bytes.len() > MAX_REQUEST {
        return Err(Error("Invalid source management request"));
    }
    let body: ConversationManageSourceBody =
        serde_json::from_slice(bytes).map_err(|_| Error("Invalid source management request"))?;
    if !valid_source_id(&body.source_id) {
        return Err(Error("Invalid source identifier"));
    }
    Ok(body)
}

pub fn decode_conversation_send_body(bytes: &[u8]) -> Result<String> {
    if bytes.is_empty() || (bytes.len() as u64) > MAX_CONVERSATION_MESSAGE {
        return Err(Error("Invalid conversation message"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error("Invalid conversation message"))?;
    if text.trim().is_empty() {
        return Err(Error("Conversation message cannot be empty"));
    }
    Ok(text.to_string())
}

pub fn validate_write_operation_shapes(operations: &[WriteOperation]) -> Result<()> {
    if operations.is_empty() || operations.len() > MAX_WRITE_OPERATIONS {
        return Err(Error("Invalid entry operations"));
    }
    let mut seen = std::collections::HashSet::with_capacity(operations.len());
    for op in operations {
        if op.id.is_empty()
            || op.id.len() > MAX_OPERATION_ID_LEN
            || !op
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !seen.insert(op.id.as_str())
        {
            return Err(Error("Invalid entry operation identifier"));
        }
        if op.path.is_empty()
            || op.path.len() > MAX_PATH_SEGMENTS
            || op.path.iter().any(|segment| segment.is_empty())
        {
            return Err(Error("Invalid entry operation path"));
        }
        match op.op {
            StateOp::Set if op.value.is_none() => {
                return Err(Error("Set operation requires value"));
            }
            StateOp::Delete if op.value.is_some() => {
                return Err(Error("Delete operation cannot carry value"));
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn validate_write_operations(
    operations: &[WriteOperation],
    sent_ms: u64,
) -> Result<Vec<WriteOperation>> {
    validate_write_operation_shapes(operations)?;
    Ok(operations
        .iter()
        .map(|op| {
            let mut normalized = op.clone();
            if normalized.entered_ms > sent_ms {
                normalized.entered_ms = sent_ms;
            }
            normalized
        })
        .collect())
}

pub fn decode_write_body(bytes: &[u8], sent_ms: u64) -> Result<Vec<WriteOperation>> {
    let ops: Vec<WriteOperation> =
        serde_json::from_slice(bytes).map_err(|_| Error("Invalid entry write body"))?;
    validate_write_operations(&ops, sent_ms)
}

pub fn decode_request(bytes: &[u8]) -> Result<Request> {
    if bytes.len() > MAX_REQUEST {
        return Err(Error("Companion request is too large"));
    }
    serde_json::from_slice(bytes).map_err(|_| Error("Invalid companion request"))
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn new_secret() -> Result<String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| Error("Secure randomness is unavailable"))?;
    Ok(seed.iter().map(|b| format!("{b:02x}")).collect())
}
pub fn decode_secret(value: &str) -> Result<[u8; 32]> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error("Invalid device secret"));
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&value[i * 2..i * 2 + 2], 16)
            .map_err(|_| Error("Invalid device secret"))?;
    }
    Ok(out)
}
pub fn secret_key(value: &str) -> Result<SecretKey> {
    Ok(SecretKey::from_bytes(&decode_secret(value)?))
}
pub fn valid_name(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= 80 && !value.chars().any(char::is_control)
}
pub fn capability_matches(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (decode_secret(a), decode_secret(b)) else {
        return false;
    };
    let mut difference = 0u8;
    for i in 0..32 {
        difference |= a[i] ^ b[i];
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_500_companion_protocol_and_qr_bounds() {
        // CONFORMANCE: REQ-PAP-276 / UT-PAP-500
        // COUNTEREXAMPLE: an unknown field or expired QR grants a usable host address.
        let secret = new_secret().unwrap();
        let host = Host {
            endpoint: secret_key(&secret).unwrap().public().to_string(),
            ips: vec!["127.0.0.1:44001".parse().unwrap()],
            relay: None,
        };
        let code = PairingCode {
            version: 1,
            host: host.clone(),
            capability: secret.clone(),
            expires_at: now() + 120,
        };
        let encoded = serde_json::to_string(&code).unwrap();
        let parsed = PairingCode::parse(&encoded).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.host.endpoint, host.endpoint);
        assert_eq!(parsed.host.ips, host.ips);
        assert_eq!(parsed.host.relay, None);
        assert_eq!(parsed.capability, secret);
        assert_eq!(parsed.expires_at, code.expires_at);
        for change in [
            serde_json::json!({"version":2}),
            serde_json::json!({"expires_at":0}),
            serde_json::json!({"capability":"wrong"}),
            serde_json::json!({"unknown":true}),
        ] {
            let mut bad = serde_json::to_value(&code).unwrap();
            for (k, v) in change.as_object().unwrap() {
                bad[k] = v.clone();
            }
            assert!(PairingCode::parse(&bad.to_string()).is_err());
        }
        assert!(PairingCode::parse(&"x".repeat(MAX_QR + 1)).is_err());
        assert!(decode_request(br#"{"op":"identities","secret":"ignore"}"#).is_err());
        assert!(decode_request(br#"{"op":"delete"}"#).is_err());
        assert!(decode_request(&vec![0; MAX_REQUEST + 1]).is_err());
        assert!(encode(&"xxx", 2).is_err());
        for name in ["", " ", "bad\nname"] {
            assert!(!valid_name(name));
        }
        assert!(!valid_name(&"x".repeat(81)));
        assert!(valid_name("Manfred's iPhone"));
        assert!(capability_matches(&secret, &secret));
        assert!(!capability_matches(&secret, &new_secret().unwrap()));
        assert!(!capability_matches(&secret, "x"));
        let mut bad = host.clone();
        bad.endpoint = "wrong".into();
        assert!(bad.address().is_err());
        let mut bad = host.clone();
        bad.ips.clear();
        assert!(bad.address().is_err());
        let mut bad = host.clone();
        bad.relay = Some("http://relay.invalid".into());
        assert!(bad.address().is_err());
        for forbidden_relay in [
            "https://127.0.0.1:443",
            "https://10.0.0.1:443",
            "https://169.254.169.254/latest",
            "https://100.64.0.1:443",
            "https://[::1]:443",
            "https://[fc00::1]:443",
            "https://localhost:443",
            "https://sub.localhost:443",
            "https://relay.local:443",
            "https://relay.internal:443",
            "https://user:pass@relay.example",
        ] {
            let mut private_host = host.clone();
            private_host.relay = Some(forbidden_relay.into());
            assert!(
                private_host.address().is_err(),
                "companion Host::address must reject private/loopback/internal relay {forbidden_relay}"
            );
        }
        let mut good_relay = host.clone();
        good_relay.relay = Some("https://relay.example:443".into());
        assert!(good_relay.address().is_ok());
        let populated = Document {
            identity: "identity".into(),
            source: Source::Publication,
            document_id: "document".into(),
            version: Some(7),
            title: "Distinct title".into(),
            modified: "2026-09-03".into(),
            archived: true,
            immutable: true,
        };
        for source in [Source::Local, Source::Inbox, Source::Publication] {
            let mut document = populated.clone();
            document.source = source.clone();
            for flags in [false, true] {
                document.archived = flags;
                document.immutable = flags;
                document.version = if flags { Some(7) } else { None };
                let result: Response = serde_json::from_slice(
                    &encode(
                        &Response::Content {
                            document: document.clone(),
                            html: "<h1>Hello</h1>".into(),
                        },
                        MAX_RESPONSE,
                    )
                    .unwrap(),
                )
                .unwrap();
                let Response::Content {
                    document: actual,
                    html,
                } = result
                else {
                    panic!("content variant lost")
                };
                assert_eq!(actual.identity, "identity");
                assert_eq!(actual.source, source);
                assert_eq!(actual.document_id, "document");
                assert_eq!(actual.version, document.version);
                assert_eq!(actual.title, "Distinct title");
                assert_eq!(actual.modified, "2026-09-03");
                assert_eq!(actual.archived, flags);
                assert_eq!(actual.immutable, flags);
                assert_eq!(html, "<h1>Hello</h1>");
            }
        }
    }

    #[test]
    fn ut_pap_559_tree_wire_contract_preserves_every_node_and_selector() {
        // CONFORMANCE: REQ-PAP-309 / UT-PAP-559
        // COUNTEREXAMPLE: a recursive/empty folder, root row, Inbox selector,
        // publication version, archive flag, or generation disappears on the wire.
        let document = Document {
            identity: "identity-a".into(),
            source: Source::Local,
            document_id: "doc-1".into(),
            version: None,
            title: "Papyrus".into(),
            modified: "2026-09-08".into(),
            archived: true,
            immutable: false,
        };
        let child = TreeFolder {
            id: "root/child".into(),
            name: "Child".into(),
            count: 1,
            folders: vec![TreeFolder {
                id: "root/child/empty".into(),
                name: "Empty".into(),
                count: 0,
                folders: vec![],
                documents: vec![],
            }],
            documents: vec![document.clone()],
        };
        let folder = TreeFolder {
            id: "root".into(),
            name: "Root".into(),
            count: 0,
            folders: vec![child],
            documents: vec![],
        };
        let mut inbox_document = document.clone();
        inbox_document.source = Source::Inbox;
        inbox_document.version = Some(4);
        inbox_document.immutable = true;
        let mut publication_document = document.clone();
        publication_document.source = Source::Publication;
        publication_document.version = Some(7);
        publication_document.immutable = true;
        let tree = Response::LibraryTree {
            identity: "identity-a".into(),
            archived: true,
            generation: "generation-7".into(),
            folders: vec![folder.clone()],
            documents: vec![document],
            inbox: vec![inbox_document],
            publications: vec![publication_document],
        };
        let decoded: Response =
            serde_json::from_slice(&encode(&tree, MAX_RESPONSE).unwrap()).unwrap();
        assert_eq!(decoded, tree);
        assert!(decode_request(
            br#"{"op":"library_tree","identity":"a","archived":false,"write":true}"#
        )
        .is_err());
        assert!(encode(&tree, 8).is_err());
    }

    #[test]
    fn ut_pap_561_search_wire_contract_and_requests_preserve_every_field() {
        // CONFORMANCE: REQ-PAP-310 / UT-PAP-561
        // COUNTEREXAMPLE: scope, completeness, a zero/optional status field,
        // exclusion reason, score, snippet fragment, or retry target disappears.
        let status = SearchIdentityStatus {
            identity_ref: "identity-a".into(),
            identity_label: "Alpha".into(),
            status: SearchStatus {
                health: SearchHealth::Partial,
                generation: 7,
                phase: Some(SearchPhase::Indexing),
                processed_documents: 3,
                total_documents: Some(5),
                excluded_documents: 2,
                exclusion_reasons: SearchExclusions {
                    unreadable: 1,
                    too_large: 1,
                    token_limit: 0,
                    passage_limit: 0,
                    projection_failed: 0,
                },
                retryable: true,
                failure_category: Some("read".into()),
            },
            query_outcome: SearchQueryOutcome::TimedOut,
            query_error_category: Some("deadline".into()),
        };
        let result = SearchResult {
            document_id: "doc-1".into(),
            title: "Papyrus".into(),
            identity_ref: "identity-a".into(),
            identity_label: "Alpha".into(),
            folder_path: "Root/Child".into(),
            modified_at: "2026-09-08".into(),
            archived: true,
            immutable: false,
            match_kind: "content".into(),
            score: 0.75,
            snippet: Some(vec![SnippetFragment {
                text: "papyrus".into(),
                highlighted: true,
            }]),
        };
        let search = Response::Search {
            query: "papyrus".into(),
            scope: SearchScope::Identity {
                fingerprint: "identity-a".into(),
            },
            include_archived: true,
            content_complete: false,
            results_complete: false,
            has_more: true,
            identities: vec![status],
            rebuilding_identities: vec!["identity-b".into()],
            failed_identities: vec!["identity-a".into()],
            results: vec![result],
        };
        let decoded: Response =
            serde_json::from_slice(&encode(&search, MAX_RESPONSE).unwrap()).unwrap();
        assert_eq!(decoded, search);
        let empty = Response::Search {
            query: String::new(),
            scope: SearchScope::All,
            include_archived: false,
            content_complete: true,
            results_complete: true,
            has_more: false,
            identities: vec![SearchIdentityStatus {
                identity_ref: "identity-z".into(),
                identity_label: String::new(),
                status: SearchStatus {
                    health: SearchHealth::Ready,
                    generation: 0,
                    phase: None,
                    processed_documents: 0,
                    total_documents: None,
                    excluded_documents: 0,
                    exclusion_reasons: SearchExclusions {
                        unreadable: 0,
                        too_large: 0,
                        token_limit: 0,
                        passage_limit: 0,
                        projection_failed: 0,
                    },
                    retryable: false,
                    failure_category: None,
                },
                query_outcome: SearchQueryOutcome::Complete,
                query_error_category: None,
            }],
            rebuilding_identities: vec![],
            failed_identities: vec![],
            results: vec![],
        };
        let decoded: Response =
            serde_json::from_slice(&encode(&empty, MAX_RESPONSE).unwrap()).unwrap();
        assert_eq!(decoded, empty);
        let retry: Request =
            decode_request(br#"{"op":"search_retry","identities":["identity-a"]}"#).unwrap();
        assert!(
            matches!(retry, Request::SearchRetry { identities } if identities == ["identity-a"])
        );
        let request: Request = decode_request(br#"{"op":"search","query":"needle","scope":{"kind":"all"},"archived":false,"limit":50}"#).unwrap();
        assert!(
            matches!(request, Request::Search { query, scope: SearchScope::All, archived: false, limit: 50 } if query == "needle")
        );
        assert!(decode_request(br#"{"op":"search","query":"needle","scope":{"kind":"all"},"archived":false,"limit":50,"unexpected":true}"#).is_err());
        assert!(decode_request(&vec![b'x'; MAX_REQUEST + 1]).is_err());
    }

    #[test]
    fn ut_pap_1008_stream_request_and_header_preserve_every_field() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-1008
        // COUNTEREXAMPLE: the header loses the version, length, hash or
        // offset, a resume drops its expected hash, or a bad frame decodes.
        let hash = "ab".repeat(32);
        for source in [Source::Local, Source::Inbox, Source::Publication] {
            for (version, offset, expected) in
                [(None, 0, None), (Some(7), 1234, Some(hash.clone()))]
            {
                let request = Request::ReadStream {
                    identity: "identity".into(),
                    source: source.clone(),
                    document_id: "document".into(),
                    version,
                    offset,
                    expected_sha256: expected.clone(),
                };
                let Request::ReadStream {
                    identity,
                    source: decoded_source,
                    document_id,
                    version: decoded_version,
                    offset: decoded_offset,
                    expected_sha256,
                } = decode_request(&encode(&request, MAX_REQUEST).unwrap()).unwrap()
                else {
                    panic!("stream request lost")
                };
                assert_eq!(identity, "identity");
                assert_eq!(decoded_source, source);
                assert_eq!(document_id, "document");
                assert_eq!(decoded_version, version);
                assert_eq!(decoded_offset, offset);
                assert_eq!(expected_sha256, expected);
                let document = Document {
                    identity: "identity".into(),
                    source: source.clone(),
                    document_id: "document".into(),
                    version,
                    title: "Digital Twin".into(),
                    modified: "2026-11-21".into(),
                    archived: version.is_some(),
                    immutable: version.is_some(),
                };
                let header = Response::ContentStream {
                    document: document.clone(),
                    length: 18_423_931,
                    sha256: hash.clone(),
                    offset,
                };
                let frame = encode_frame(&header).unwrap();
                let length = frame_length(frame[..4].try_into().unwrap()).unwrap();
                assert_eq!(length, frame.len() - 4);
                assert_eq!(decode_frame(&frame[4..]).unwrap(), header);
            }
        }
        assert!(decode_request(
            br#"{"op":"read_stream","identity":"a","source":"local","document_id":"d","version":null,"offset":0,"expected_sha256":null,"extra":1}"#
        )
        .is_err());
        assert!(decode_request(
            br#"{"op":"read_stream","identity":"a","source":"local","document_id":"d","version":null}"#
        )
        .is_err());
        assert!(frame_length(0u32.to_be_bytes()).is_err());
        assert!(frame_length(((MAX_REQUEST + 1) as u32).to_be_bytes()).is_err());
        assert_eq!(
            frame_length((MAX_REQUEST as u32).to_be_bytes()).unwrap(),
            MAX_REQUEST
        );
        assert!(decode_frame(b"{not json").is_err());
        assert!(decode_frame(&vec![b' '; MAX_REQUEST + 1]).is_err());
        assert_eq!(sha256_hex(&[0, 15, 255]), "000fff");
    }

    #[test]
    fn ut_pap_1106_entry_write_protocol_contracts_and_bounds() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1106
        // COUNTEREXAMPLE: an invalid header, missing value on set, value on delete,
        // duplicate id, 0/1025 operations, or dropped reason decodes or round-trips.
        let valid_hash = "ab".repeat(32);
        let valid_header = serde_json::json!({
            "op": "write_state",
            "identity": "id-1",
            "source": "local",
            "document_id": "doc-1",
            "sent_ms": 5000,
            "length": 42,
            "sha256": valid_hash,
        });
        let decoded_header =
            decode_write_header(&serde_json::to_vec(&valid_header).unwrap()).unwrap();
        assert_eq!(decoded_header.op, "write_state");
        assert_eq!(decoded_header.length, 42);

        // Header bounds & malformed cases.
        for mut bad in [
            serde_json::json!({"op":"read","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":2,"sha256":valid_hash}),
            serde_json::json!({"op":"write_state","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":1,"sha256":valid_hash}),
            serde_json::json!({"op":"write_state","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":MAX_DOCUMENT + 1,"sha256":valid_hash}),
            serde_json::json!({"op":"write_state","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":2,"sha256":"AB".repeat(32)}),
            serde_json::json!({"op":"write_state","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":2,"sha256":"abcd"}),
            serde_json::json!({"op":"write_state","identity":"id-1","source":"local","document_id":"doc-1","sent_ms":5,"length":2,"sha256":valid_hash,"extra":true}),
        ] {
            assert!(
                decode_write_header(&serde_json::to_vec(&bad).unwrap()).is_err(),
                "{bad}"
            );
            if let Some(obj) = bad.as_object_mut() {
                obj.remove("sha256");
                assert!(decode_write_header(&serde_json::to_vec(&bad).unwrap()).is_err());
            }
        }
        assert!(decode_write_header(&vec![b' '; MAX_REQUEST + 1]).is_err());

        // Operation field checks: set with null vs absent value, delete with value, id/path bounds.
        let ops = decode_write_body(
            br#"[
                {"id":"op-1","op":"set","path":["a","b"],"value":null,"entered_ms":4000},
                {"id":"op-2","op":"delete","path":["c"],"entered_ms":9000}
            ]"#,
            5000,
        )
        .unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].value, Some(serde_json::Value::Null));
        assert_eq!(ops[0].entered_ms, 4000);
        assert_eq!(ops[1].value, None);
        assert_eq!(
            ops[1].entered_ms, 5000,
            "entered_ms later than sent_ms clamped"
        );

        for bad_body in [
            r#"[]"#,
            r#"[{"id":"","op":"delete","path":["a"],"entered_ms":1}]"#,
            r#"[{"id":"bad_id","op":"delete","path":["a"],"entered_ms":1}]"#,
            &format!(
                r#"[{{"id":"{}","op":"delete","path":["a"],"entered_ms":1}}]"#,
                "a".repeat(65)
            ),
            r#"[{"id":"a","op":"delete","path":["x"],"entered_ms":1},{"id":"a","op":"delete","path":["y"],"entered_ms":2}]"#,
            r#"[{"id":"a","op":"replace","path":["x"],"value":1,"entered_ms":1}]"#,
            r#"[{"id":"a","op":"delete","path":[],"entered_ms":1}]"#,
            r#"[{"id":"a","op":"delete","path":[""],"entered_ms":1}]"#,
            &format!(
                r#"[{{"id":"a","op":"delete","path":{},"entered_ms":1}}]"#,
                serde_json::to_string(&vec!["k"; 65]).unwrap()
            ),
            r#"[{"id":"a","op":"set","path":["x"],"entered_ms":1}]"#,
            r#"[{"id":"a","op":"delete","path":["x"],"value":null,"entered_ms":1}]"#,
            r#"[{"id":"a","op":"delete","path":["x"],"value":1,"entered_ms":1}]"#,
            r#"[{"id":"a","op":"delete","path":["x"],"entered_ms":1,"extra":1}]"#,
        ] {
            assert!(
                decode_write_body(bad_body.as_bytes(), 5000).is_err(),
                "{bad_body}"
            );
        }

        // 1024 accepted, 1025 refused.
        let ops_1024: Vec<_> = (0..1024)
            .map(|i| WriteOperation {
                id: format!("op-{i}"),
                op: StateOp::Set,
                path: vec!["k".into()],
                value: Some(serde_json::json!(i)),
                entered_ms: 100,
            })
            .collect();
        let body_1024 = serde_json::to_vec(&ops_1024).unwrap();
        assert_eq!(decode_write_body(&body_1024, 500).unwrap().len(), 1024);
        let mut ops_1025 = ops_1024;
        ops_1025.push(WriteOperation {
            id: "op-1024".into(),
            op: StateOp::Delete,
            path: vec!["k".into()],
            value: None,
            entered_ms: 100,
        });
        assert!(decode_write_body(&serde_json::to_vec(&ops_1025).unwrap(), 500).is_err());

        // StateWritten & ReaderState round-trips.
        let written = Response::StateWritten {
            document: DocumentRef {
                identity: "id-1".into(),
                source: Source::Inbox,
                document_id: "doc-1".into(),
            },
            outcomes: vec![
                WriteOutcome::saved("op-1"),
                WriteOutcome::superseded("op-2"),
                WriteOutcome::refused("op-3", "locked by the author"),
            ],
        };
        let encoded_written = encode(&written, MAX_RESPONSE).unwrap();
        let encoded_json: serde_json::Value = serde_json::from_slice(&encoded_written).unwrap();
        assert!(encoded_json["outcomes"][0].get("reason").is_none());
        assert!(encoded_json["outcomes"][1].get("reason").is_none());
        assert_eq!(
            encoded_json["outcomes"][2]["reason"],
            "locked by the author"
        );
        let decoded_written: Response = serde_json::from_slice(&encoded_written).unwrap();
        assert_eq!(decoded_written, written);
        assert!(serde_json::from_str::<WriteOutcome>(
            r#"{"id":"x","outcome":"saved","reason":"bad"}"#
        )
        .is_err());
        assert!(serde_json::from_str::<WriteOutcome>(r#"{"id":"x","outcome":"refused"}"#).is_err());
        assert!(serde_json::from_str::<WriteOutcome>(
            r#"{"id":"x","outcome":"refused","reason":""}"#
        )
        .is_err());

        for state in [Some(serde_json::json!({"a": 1})), None] {
            let rs = Response::ReaderState {
                document: DocumentRef {
                    identity: "id-1".into(),
                    source: Source::Local,
                    document_id: "doc-1".into(),
                },
                state,
            };
            let decoded: Response =
                serde_json::from_slice(&encode(&rs, MAX_RESPONSE).unwrap()).unwrap();
            assert_eq!(decoded, rs);
        }
        assert!(decode_request(
            br#"{"op":"reader_state","identity":"id-1","source":"inbox","document_id":"doc-1"}"#
        )
        .is_ok());
    }

    #[test]
    fn ut_pap_1156_conversation_wire_entries_frames_and_bounds() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: unknown entry kinds break decoding, missing fields on framed conversation headers pass, or oversized/empty messages slip through.
        let mut entries: Vec<ConversationEntry> = KNOWN_CONVERSATION_ENTRY_KINDS
            .iter()
            .enumerate()
            .map(|(i, kind)| ConversationEntry {
                id: format!("entry-{i}"),
                kind: (*kind).into(),
                timestamp: "2026-12-02T10:00:00Z".into(),
                title: Some(format!("Title {i}")),
                text: Some(format!("Body {i}")),
                ..Default::default()
            })
            .collect();
        entries.push(ConversationEntry {
            id: "future-1".into(),
            kind: "future_custom_kind".into(),
            timestamp: "2026-12-02T10:01:00Z".into(),
            detail: Some("New computer feature".into()),
            ..Default::default()
        });
        let resp = Response::Conversation {
            document: DocumentRef {
                identity: "id-1".into(),
                source: Source::Local,
                document_id: "doc-1".into(),
            },
            entries,
            total_entries: 15,
            next_offset: Some(15),
            sources: vec![],
            reviews: vec![],
            live: Some(ConversationLiveTurn {
                turn_id: "turn-1".into(),
                origin: ConversationSendOrigin::Composer,
                user_message: "Hello".into(),
                seq: 3,
                active: true,
                phase: "generating".into(),
                step_label: "Writing response".into(),
                step_index: Some(1),
                step_total: Some(2),
                streaming_text: "Draft".into(),
                reasoning_summary: String::new(),
                plan: None,
                tool_steps: vec![],
                waiting_approval: Some(ConversationApprovalWait {
                    request_id: "req-1".into(),
                    kind: "website_consent_required".into(),
                    title: "Website permission".into(),
                    detail: "Waiting for approval on your computer.".into(),
                }),
                document_changed: false,
                terminal_error: None,
                terminal_notice: None,
            }),
            writable: true,
            read_only_reason: None,
            model_ready: true,
            model_label: Some("Gemini 4".into()),
            active_thinking: None,
            model_unavailable_reason: None,
            document_modified: "2026-12-02T10:00:00Z".into(),
            document_etag: Some("v1:abc".into()),
        };
        let encoded = encode(&resp, MAX_RESPONSE).unwrap();
        let decoded: Response = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, resp);

        use sha2::{Digest, Sha256};
        let hash = sha256_hex(&Sha256::digest(b"hello world"));
        assert!(decode_framed_header(
            &serde_json::to_vec(&serde_json::json!({
                "op": "conversation_send",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "client_message_id": "msg-1",
                "origin": "composer",
                "length": 11,
                "sha256": hash,
            }))
            .unwrap()
        )
        .is_ok());
        assert!(decode_framed_header(
            &serde_json::to_vec(&serde_json::json!({
                "op": "conversation_stop",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
            }))
            .unwrap()
        )
        .is_ok());
        for bad in [
            serde_json::json!({"op":"conversation_send","identity":"id-1","source":"local","document_id":"doc-1","client_message_id":"","origin":"composer","length":1,"sha256":hash}),
            serde_json::json!({"op":"conversation_send","identity":"id-1","source":"local","document_id":"doc-1","client_message_id":"msg-1","origin":"composer","length":0,"sha256":hash}),
            serde_json::json!({"op":"conversation_send","identity":"id-1","source":"local","document_id":"doc-1","client_message_id":"msg-1","origin":"composer","length":MAX_CONVERSATION_MESSAGE + 1,"sha256":hash}),
            serde_json::json!({"op":"conversation_send","identity":"id-1","source":"local","document_id":"doc-1","client_message_id":"msg-1","origin":"composer","length":5,"sha256":"bad","extra":1}),
            serde_json::json!({"op":"conversation_stop","identity":"id-1","source":"local","document_id":"doc-1","length":1}),
        ] {
            assert!(
                decode_framed_header(&serde_json::to_vec(&bad).unwrap()).is_err(),
                "{bad}"
            );
        }
        assert!(decode_conversation_send_body(b"").is_err());
        assert!(decode_conversation_send_body(b"   \n\t ").is_err());
        assert!(decode_conversation_send_body(b"\xff\xfe").is_err());
        assert_eq!(
            decode_conversation_send_body(b"Continue").unwrap(),
            "Continue"
        );
    }

    #[test]
    fn ut_pap_1156_attachment_and_model_selection_framing_bounds() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: an oversized image, svg+xml MIME, invalid ingestion_key, or invalid model body passes framing validation.
        use sha2::{Digest, Sha256};
        let hash = sha256_hex(&Sha256::digest(b"png-bytes"));
        assert!(decode_framed_header(
            &serde_json::to_vec(&serde_json::json!({
                "op": "conversation_attach_image",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "name": "photo.png",
                "mime_type": "image/png",
                "ingestion_key": "msg-1:0",
                "length": 9,
                "sha256": hash,
            }))
            .unwrap()
        )
        .is_ok());
        for bad in [
            serde_json::json!({"op":"conversation_attach_image","identity":"id-1","source":"local","document_id":"doc-1","name":"x.svg","mime_type":"image/svg+xml","ingestion_key":"msg-1:0","length":9,"sha256":hash}),
            serde_json::json!({"op":"conversation_attach_image","identity":"id-1","source":"local","document_id":"doc-1","name":"","mime_type":"image/png","ingestion_key":"msg-1:0","length":9,"sha256":hash}),
            serde_json::json!({"op":"conversation_attach_image","identity":"id-1","source":"local","document_id":"doc-1","name":"photo.png","mime_type":"image/png","ingestion_key":"bad key/!","length":9,"sha256":hash}),
            serde_json::json!({"op":"conversation_attach_image","identity":"id-1","source":"local","document_id":"doc-1","name":"photo.png","mime_type":"image/png","ingestion_key":"msg-1:0","length":0,"sha256":hash}),
            serde_json::json!({"op":"conversation_attach_image","identity":"id-1","source":"local","document_id":"doc-1","name":"photo.png","mime_type":"image/png","ingestion_key":"msg-1:0","length":MAX_CONVERSATION_ATTACHMENT_BYTES + 1,"sha256":hash}),
            serde_json::json!({"op":"set_document_model","identity":"id-1","source":"local","document_id":"doc-1","length":0,"sha256":hash}),
            serde_json::json!({"op":"set_document_model","identity":"id-1","source":"local","document_id":"doc-1","length":(MAX_REQUEST as u64) + 1,"sha256":hash}),
        ] {
            assert!(
                decode_framed_header(&serde_json::to_vec(&bad).unwrap()).is_err(),
                "{bad}"
            );
        }
        assert!(decode_framed_header(
            &serde_json::to_vec(&serde_json::json!({
                "op": "set_document_model",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "length": 24,
                "sha256": hash,
            }))
            .unwrap()
        )
        .is_ok());
        assert!(decode_model_choice_body(
            br#"{"model":"gemini/auto","route":"fast","thinking":"low"}"#
        )
        .is_ok());
        assert!(decode_model_choice_body(br#"{"model":""}"#).is_err());
        assert!(decode_model_choice_body(br#"{"model":"gemini/auto","unknown":1}"#).is_err());
        // Source management header & body validation.
        assert!(decode_framed_header(
            &serde_json::to_vec(&serde_json::json!({
                "op": "conversation_manage_source",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "length": 40,
                "sha256": hash,
            }))
            .unwrap()
        )
        .is_ok());
        assert!(decode_manage_source_body(
            br#"{"source_id":"src_1-a.b","action":"move_to_parking"}"#
        )
        .is_ok());
        assert!(
            decode_manage_source_body(br#"{"source_id":"src_1","action":"move_to_context"}"#)
                .is_ok()
        );
        assert!(decode_manage_source_body(br#"{"source_id":"src_1","action":"remove"}"#).is_ok());
        assert!(decode_manage_source_body(br#"{"source_id":"","action":"remove"}"#).is_err());
        assert!(
            decode_manage_source_body(br#"{"source_id":"../evil","action":"remove"}"#).is_err()
        );
        let too_long = format!(
            r#"{{"source_id":"{}","action":"remove"}}"#,
            "a".repeat(MAX_SOURCE_ID_LEN + 1)
        );
        assert!(decode_manage_source_body(too_long.as_bytes()).is_err());
        assert!(decode_manage_source_body(br#"{"source_id":"src_1","action":"explode"}"#).is_err());
        assert!(
            decode_manage_source_body(br#"{"source_id":"src_1","action":"remove","extra":1}"#)
                .is_err()
        );
    }

    #[test]
    fn ut_pap_500_companion_relay_resolved_ip_validation() {
        use std::net::IpAddr;
        assert!(validate_companion_resolved_ips(&[]).is_err());
        assert!(validate_companion_resolved_ips(&[
            "8.8.8.8".parse::<IpAddr>().unwrap(),
            "127.0.0.1".parse::<IpAddr>().unwrap(),
        ])
        .is_err());
        assert!(
            validate_companion_resolved_ips(&["169.254.169.254".parse::<IpAddr>().unwrap(),])
                .is_err()
        );
        assert!(validate_companion_resolved_ips(&[
            "8.8.8.8".parse::<IpAddr>().unwrap(),
            "1.1.1.1".parse::<IpAddr>().unwrap(),
        ])
        .is_ok());
    }
}
