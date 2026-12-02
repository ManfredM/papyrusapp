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
/// The largest document the desktop library stores (`api::MAX_DOCUMENT_BYTES`).
pub const MAX_DOCUMENT: u64 = 64 * 1024 * 1024;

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
            if !relay.starts_with("https://") || relay.len() > 2048 {
                return Err(Error("Invalid relay address"));
            }
            addr = addr.with_relay_url(
                RelayUrl::from_str(relay).map_err(|_| Error("Invalid relay address"))?,
            );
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
    Refused,
    Error {
        message: String,
    },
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
}
