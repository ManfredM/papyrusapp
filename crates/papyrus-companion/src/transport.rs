//! Bounded iroh streams with independent device admission, never peer consent.
use crate::{
    protocol::*,
    registry::{Device, Registry},
    Error, Result,
};
use iroh::{
    endpoint::{presets, Connection},
    Endpoint,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

/// Issue #832: a connection that is not (yet) an authorized device must make
/// its next request within this time, so unpaired idle peers cannot hold the
/// 64 connection slots. An authorized device keeps its connection while idle;
/// iroh's keep-alive and path idle timeout end it when the phone is gone.
const UNAUTHORIZED_IDLE: Duration = Duration::from_secs(30);
/// Issue #832: at most this many live connections per device; a newer one
/// closes the oldest, covering a phone that relaunched before its old
/// connection timed out.
const DEVICE_CONNECTIONS: usize = 2;
/// Issue #2004: at most this many concurrent `0x02` push event streams per
/// companion connection, preventing an authorized peer from spawning unbounded tasks.
const MAX_EVENTS_PER_CONNECTION: usize = 8;
/// Issue #1675 / DET-PAP-272: a streamed document fails only when no bytes
/// move for this long; there is no limit on the whole transfer.
pub const STREAM_STALL: Duration = Duration::from_secs(30);
/// The desktop's 60-second library read plus margin for the header frame.
const STREAM_HEADER: Duration = Duration::from_secs(75);
const STREAM_CHUNK: usize = 64 * 1024;
/// Issue #2014 / REQ-PAP-449: maximum length (in bytes) of a single NDJSON
/// event line read by companion event consumers (`0x02` streams).
pub const MAX_EVENT_LINE_BYTES: usize = 16 * 1024;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

/// Issue #2214 (REQ-PAP-080): hybrid post-quantum TLS 1.3 CryptoProvider
/// preferring X25519MLKEM768 via aws-lc-rs.
pub fn pq_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    debug_assert_eq!(
        provider.kx_groups.first().map(|g| g.name()),
        Some(rustls::NamedGroup::X25519MLKEM768),
        "rustls aws-lc-rs provider must prefer X25519MLKEM768"
    );
    Arc::new(provider)
}

/// Idempotently install the post-quantum aws-lc-rs CryptoProvider as the
/// process-wide rustls default (REQ-PAP-080, issue #2214).
pub fn install_default_crypto_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// Bytes of a streamed document received so far, readable without any lock.
#[derive(Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub total: AtomicU64,
    pub active: std::sync::atomic::AtomicBool,
}

/// Where a streamed document's bytes go (a cache file on the phone).
#[async_trait::async_trait]
pub trait ByteSink: Send {
    async fn append(&mut self, bytes: &[u8]) -> Result<()>;
}
#[async_trait::async_trait]
impl ByteSink for Vec<u8> {
    async fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

/// The part of one document held by the phone, carried across attempts so a
/// later attempt continues at `len` with the hash the first header announced.
pub struct Received<S> {
    pub sink: S,
    hasher: Sha256,
    pub len: u64,
    pub length: Option<u64>,
    pub sha256: Option<String>,
}
impl<S: ByteSink> Received<S> {
    pub fn new(sink: S) -> Self {
        Self {
            sink,
            hasher: Sha256::new(),
            len: 0,
            length: None,
            sha256: None,
        }
    }
    /// Continue after `prefix` (bytes already held) of a document whose
    /// complete SHA-256 is `sha256`.
    pub fn resume(
        sink: S,
        prefix: &mut impl std::io::Read,
        len: u64,
        sha256: String,
    ) -> Result<Self> {
        let mut hasher = Sha256::new();
        let mut remaining = len;
        let mut buffer = vec![0u8; 1024 * 1024];
        while remaining > 0 {
            let want = buffer.len().min(remaining as usize);
            let read = prefix
                .read(&mut buffer[..want])
                .map_err(|_| Error("Cannot read the partial document"))?;
            if read == 0 {
                return Err(Error("Cannot read the partial document"));
            }
            hasher.update(&buffer[..read]);
            remaining -= read as u64;
        }
        Ok(Self {
            sink,
            hasher,
            len,
            length: None,
            sha256: Some(sha256),
        })
    }
}

fn same_selector(document: &Document, read: &Request) -> bool {
    matches!(read, Request::Read { identity, source, document_id, version }
        if &document.identity == identity && &document.source == source
            && &document.document_id == document_id && &document.version == version)
}

/// DET-PAP-272: the client's checks of a stream header. `None` passes a
/// desktop refusal or error through; anything else is refused.
pub fn validate_header(
    header: &Response,
    read: &Request,
    held: u64,
    known_sha256: Option<&str>,
) -> Result<Option<(u64, String)>> {
    match header {
        Response::ContentStream {
            document,
            length,
            sha256,
            offset,
        } => {
            if !same_selector(document, read)
                || *length > MAX_DOCUMENT
                || *offset != held
                || *offset > *length
                || known_sha256.is_some_and(|known| known != sha256)
                || sha256.len() != 64
            {
                return Err(Error("Invalid document header"));
            }
            Ok(Some((*length, sha256.clone())))
        }
        Response::Refused | Response::Error { .. } => Ok(None),
        _ => Err(Error("Invalid document header")),
    }
}

async fn write_stalled(
    send: &mut iroh::endpoint::SendStream,
    bytes: &[u8],
    stall: Duration,
) -> bool {
    matches!(
        tokio::time::timeout(stall, send.write_all(bytes)).await,
        Ok(Ok(()))
    )
}

/// DET-PAP-272: turn the library's `Content` into a stream header and body.
async fn stream_header(
    response: Response,
    offset: u64,
    expected: Option<String>,
) -> (Response, Option<Vec<u8>>) {
    let (document, html) = match response {
        Response::Content { document, html } => (document, html),
        other @ (Response::Refused | Response::Error { .. }) => return (other, None),
        _ => return (Response::error(Error("Unexpected document response")), None),
    };
    let bytes = html.into_bytes();
    let length = bytes.len() as u64;
    if length > MAX_DOCUMENT {
        return (
            Response::error(Error("Document exceeds the companion size limit")),
            None,
        );
    }
    let Ok((bytes, sha256)) = tokio::task::spawn_blocking(move || {
        let digest = Sha256::digest(&bytes);
        (bytes, sha256_hex(&digest))
    })
    .await
    else {
        return (Response::error(Error("Cannot read document")), None);
    };
    if offset > 0 && expected.as_deref() != Some(sha256.as_str()) {
        let message = if expected.is_some() {
            "Document changed on the desktop"
        } else {
            "Invalid document offset"
        };
        return (Response::error(Error(message)), None);
    }
    if offset > length {
        return (Response::error(Error("Invalid document offset")), None);
    }
    (
        Response::ContentStream {
            document,
            length,
            sha256,
            offset,
        },
        Some(bytes),
    )
}

#[async_trait::async_trait]
pub trait Library: Send + Sync + 'static {
    async fn read(&self, request: Request) -> Result<Response>;
    /// REQ-PAP-432 / DET-PAP-444 (issue #1739): only validated `WriteState`
    /// requests reach `write`, never any read path.
    async fn write(&self, _request: WriteRequest) -> Result<Response> {
        Err(Error("Entry writes are not supported"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): validated `ConversationSend`
    /// requests only.
    async fn send_conversation(&self, _request: ConversationSendRequest) -> Result<Response> {
        Err(Error("Document conversations are not supported"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): validated `ConversationStop`
    /// requests only.
    async fn stop_conversation(&self, _request: ConversationStopRequest) -> Result<Response> {
        Err(Error("Document conversations are not supported"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): validated `ConversationAttachImage`
    /// requests only.
    async fn attach_image(&self, _request: ConversationAttachImageRequest) -> Result<Response> {
        Err(Error("Unsupported companion operation"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): validated `SetDocumentModel`
    /// requests only.
    async fn set_document_model(&self, _request: SetDocumentModelRequest) -> Result<Response> {
        Err(Error("Unsupported companion operation"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): validated `ConversationManageSource`
    /// requests only.
    async fn manage_source(&self, _request: ConversationManageSourceRequest) -> Result<Response> {
        Err(Error("Unsupported companion operation"))
    }
    /// REQ-PAP-448 / REQ-PAP-449 (issue #1959): subscribe to live push events
    /// for one document without polling.
    async fn subscribe_document(
        &self,
        _request: SubscribeDocumentRequest,
    ) -> Result<tokio::sync::mpsc::Receiver<DocumentEventFrame>> {
        Err(Error("Document events are not supported"))
    }
}
struct State {
    registry: Registry,
    sessions: HashMap<String, Vec<Connection>>,
}
impl State {
    fn close_if_storage_faulted(&mut self) {
        if self.registry.healthy().is_err() {
            self.registry.cancel();
            for (_, sessions) in self.sessions.drain() {
                for connection in sessions {
                    connection.close(1u32.into(), b"storage unavailable");
                }
            }
        }
    }
}
pub struct Server {
    endpoint: Endpoint,
    state: Mutex<State>,
    library: Arc<dyn Library>,
    local_only: bool,
    unauthorized_idle_ms: AtomicU64,
    stream_stall_ms: AtomicU64,
    #[cfg(test)]
    event_slot_released: Arc<tokio::sync::Notify>,
}
impl Server {
    pub async fn bind(
        root: &Path,
        library: Arc<dyn Library>,
        local_only: bool,
    ) -> Result<Arc<Self>> {
        let registry = Registry::open(root)?;
        let builder = if local_only {
            Endpoint::builder(presets::Minimal)
        } else {
            Endpoint::builder(presets::N0)
        };
        let endpoint = builder
            .crypto_provider(pq_crypto_provider())
            .secret_key(registry.secret()?)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|_| Error("Cannot start companion transport"))?;
        let server = Arc::new(Self {
            endpoint,
            state: Mutex::new(State {
                registry,
                sessions: HashMap::new(),
            }),
            library,
            local_only,
            unauthorized_idle_ms: AtomicU64::new(UNAUTHORIZED_IDLE.as_millis() as u64),
            stream_stall_ms: AtomicU64::new(STREAM_STALL.as_millis() as u64),
            #[cfg(test)]
            event_slot_released: Arc::new(tokio::sync::Notify::new()),
        });
        let weak = Arc::downgrade(&server);
        let endpoint = server.endpoint.clone();
        tokio::spawn(async move {
            let slots = Arc::new(Semaphore::new(64));
            while let Some(incoming) = endpoint.accept().await {
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    incoming.refuse();
                    continue;
                };
                let weak = weak.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let Ok(Ok(connection)) =
                        tokio::time::timeout(Duration::from_secs(10), incoming).await
                    else {
                        return;
                    };
                    if let Some(server) = weak.upgrade() {
                        server.serve(connection).await;
                    }
                });
            }
        });
        Ok(server)
    }
    pub fn host(&self) -> Host {
        let addr = self.endpoint.addr();
        let host = Host {
            endpoint: addr.id.to_string(),
            ips: addr.ip_addrs().copied().collect(),
            relay: addr.relay_urls().next().map(ToString::to_string),
        };
        host
    }
    pub async fn pairing(&self) -> Result<PairingCode> {
        // Wait briefly for local addresses and (when online) a home relay URL so
        // reconnects succeed even if the server restarts on a different UDP port.
        for _ in 0..30 {
            let host = self.host();
            if !host.ips.is_empty() && (self.local_only || host.relay.is_some()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.state.lock().await.registry.begin(self.host())
    }
    pub async fn cancel_pairing(&self) {
        self.state.lock().await.registry.cancel();
    }
    pub async fn devices(&self) -> Vec<Device> {
        self.state.lock().await.registry.devices()
    }
    pub async fn owner_status(&self) -> (bool, Vec<Device>) {
        let state = self.state.lock().await;
        (state.registry.pairing_active(), state.registry.devices())
    }
    pub async fn checked_owner_status(&self) -> Result<(bool, Vec<Device>)> {
        let state = self.state.lock().await;
        state.registry.healthy()?;
        Ok((state.registry.pairing_active(), state.registry.devices()))
    }
    pub async fn disconnect(&self, id: &str) -> Result<()> {
        let mut state = self.state.lock().await;
        let result = state.registry.disconnect(id);
        state.close_if_storage_faulted();
        result?;
        if let Some(sessions) = state.sessions.remove(id) {
            for connection in sessions {
                connection.close(1u32.into(), b"disconnected");
            }
        }
        Ok(())
    }
    pub async fn close(&self) {
        self.cancel_pairing().await;
        self.endpoint.close().await;
    }
    /// Tests only: a shorter progress limit for streamed documents.
    #[doc(hidden)]
    pub fn set_stream_stall_for_test(&self, stall: Duration) {
        self.stream_stall_ms
            .store(stall.as_millis() as u64, Ordering::SeqCst);
    }
    #[cfg(test)]
    fn set_unauthorized_idle_for_test(&self, idle: Duration) {
        self.unauthorized_idle_ms
            .store(idle.as_millis() as u64, Ordering::SeqCst);
    }

    async fn read_framed_body(
        recv: &mut iroh::endpoint::RecvStream,
        target_len: usize,
        expected_sha256: &str,
        stall: Duration,
        incomplete: &'static str,
    ) -> std::result::Result<Vec<u8>, Box<Response>> {
        let mut body = Vec::with_capacity(target_len.min(STREAM_CHUNK));
        let mut hasher = Sha256::new();
        let mut chunk = vec![0u8; STREAM_CHUNK];
        loop {
            let read = match tokio::time::timeout(stall, recv.read(&mut chunk)).await {
                Ok(Ok(Some(n))) => n,
                Ok(Ok(None)) => break,
                Ok(Err(_)) | Err(_) => return Err(Box::new(Response::error(Error(incomplete)))),
            };
            if body.len() + read > target_len {
                return Err(Box::new(Response::error(Error(incomplete))));
            }
            hasher.update(&chunk[..read]);
            body.extend_from_slice(&chunk[..read]);
        }
        if body.len() != target_len || sha256_hex(&hasher.finalize()) != expected_sha256 {
            return Err(Box::new(Response::error(Error(incomplete))));
        }
        Ok(body)
    }

    async fn serve_framed(&self, id: &str, recv: &mut iroh::endpoint::RecvStream) -> Response {
        // Check authorization before reading header length or allocating buffers (issue #2004).
        if !self.state.lock().await.registry.authorized(id) {
            return Response::Refused;
        }
        let mut len_tail = [0u8; 3];
        if !matches!(
            tokio::time::timeout(Duration::from_secs(15), recv.read_exact(&mut len_tail)).await,
            Ok(Ok(()))
        ) {
            return Response::Refused;
        }
        let header_len = u32::from_be_bytes([0x00, len_tail[0], len_tail[1], len_tail[2]]) as usize;
        if header_len == 0 || header_len > MAX_REQUEST {
            return Response::Refused;
        }
        let mut header_buf = vec![0u8; header_len];
        if !matches!(
            tokio::time::timeout(Duration::from_secs(15), recv.read_exact(&mut header_buf)).await,
            Ok(Ok(()))
        ) {
            return Response::Refused;
        }
        let Ok(header) = decode_framed_header(&header_buf) else {
            return Response::Refused;
        };
        let stall = Duration::from_millis(self.stream_stall_ms.load(Ordering::SeqCst));
        match header {
            FramedHeader::WriteState {
                identity,
                source,
                document_id,
                sent_ms,
                length,
                sha256,
            } => {
                let body = match Self::read_framed_body(
                    recv,
                    length as usize,
                    &sha256,
                    stall,
                    "Entry write was incomplete",
                )
                .await
                {
                    Ok(body) => body,
                    Err(err_response) => return *err_response,
                };
                let Ok(operations) = decode_write_body(&body, sent_ms) else {
                    return Response::Refused;
                };
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let write_request = WriteRequest {
                    identity,
                    source,
                    document_id,
                    sent_ms,
                    operations,
                };
                match tokio::time::timeout(
                    Duration::from_secs(60),
                    self.library.write(write_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop entry write timed out")),
                }
            }
            FramedHeader::ConversationSend {
                identity,
                source,
                document_id,
                client_message_id,
                origin,
                length,
                sha256,
            } => {
                let body = match Self::read_framed_body(
                    recv,
                    length as usize,
                    &sha256,
                    stall,
                    "Conversation message was incomplete",
                )
                .await
                {
                    Ok(body) => body,
                    Err(err_response) => return *err_response,
                };
                let Ok(text) = decode_conversation_send_body(&body) else {
                    return Response::Refused;
                };
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let send_request = ConversationSendRequest {
                    identity,
                    source,
                    document_id,
                    client_message_id,
                    origin,
                    text,
                };
                match tokio::time::timeout(
                    Duration::from_secs(60),
                    self.library.send_conversation(send_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop conversation send timed out")),
                }
            }
            FramedHeader::ConversationStop {
                identity,
                source,
                document_id,
                ..
            } => {
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let stop_request = ConversationStopRequest {
                    identity,
                    source,
                    document_id,
                };
                match tokio::time::timeout(
                    Duration::from_secs(60),
                    self.library.stop_conversation(stop_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop conversation stop timed out")),
                }
            }
            FramedHeader::ConversationAttachImage {
                identity,
                source,
                document_id,
                name,
                mime_type,
                ingestion_key,
                length,
                sha256,
            } => {
                let body = match Self::read_framed_body(
                    recv,
                    length as usize,
                    &sha256,
                    stall,
                    "Attached image was incomplete",
                )
                .await
                {
                    Ok(body) => body,
                    Err(err_response) => return *err_response,
                };
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let attach_request = ConversationAttachImageRequest {
                    identity,
                    source,
                    document_id,
                    name,
                    mime_type,
                    ingestion_key,
                    bytes: body,
                };
                match tokio::time::timeout(
                    Duration::from_secs(60),
                    self.library.attach_image(attach_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop image upload timed out")),
                }
            }
            FramedHeader::SetDocumentModel {
                identity,
                source,
                document_id,
                length,
                sha256,
            } => {
                let body = match Self::read_framed_body(
                    recv,
                    length as usize,
                    &sha256,
                    stall,
                    "Model selection request was incomplete",
                )
                .await
                {
                    Ok(body) => body,
                    Err(err_response) => return *err_response,
                };
                let Ok(choice) = decode_model_choice_body(&body) else {
                    return Response::Refused;
                };
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let model_request = SetDocumentModelRequest {
                    identity,
                    source,
                    document_id,
                    choice,
                };
                match tokio::time::timeout(
                    Duration::from_secs(30),
                    self.library.set_document_model(model_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop model update timed out")),
                }
            }
            FramedHeader::ConversationManageSource {
                identity,
                source,
                document_id,
                length,
                sha256,
            } => {
                let body = match Self::read_framed_body(
                    recv,
                    length as usize,
                    &sha256,
                    stall,
                    "Source management request was incomplete",
                )
                .await
                {
                    Ok(body) => body,
                    Err(err_response) => return *err_response,
                };
                let Ok(parsed) = decode_manage_source_body(&body) else {
                    return Response::Refused;
                };
                if !self.state.lock().await.registry.authorized(id) {
                    return Response::Refused;
                }
                let manage_request = ConversationManageSourceRequest {
                    identity,
                    source,
                    document_id,
                    source_id: parsed.source_id,
                    action: parsed.action,
                };
                match tokio::time::timeout(
                    Duration::from_secs(30),
                    self.library.manage_source(manage_request),
                )
                .await
                {
                    Ok(Ok(response)) => response,
                    Ok(Err(error)) => Response::error(error),
                    Err(_) => Response::error(Error("Desktop source update timed out")),
                }
            }
        }
    }

    async fn serve_document_events(
        self: Arc<Self>,
        id: String,
        connection: Connection,
        mut send: iroh::endpoint::SendStream,
        mut recv: iroh::endpoint::RecvStream,
    ) {
        use tokio::io::AsyncWriteExt;
        let mut len_buf = [0u8; 4];
        if !matches!(
            tokio::time::timeout(Duration::from_secs(15), recv.read_exact(&mut len_buf)).await,
            Ok(Ok(()))
        ) {
            return;
        }
        let header_len = u32::from_be_bytes(len_buf) as usize;
        if header_len == 0 || header_len > MAX_REQUEST {
            return;
        }
        let mut header_buf = vec![0u8; header_len];
        if !matches!(
            tokio::time::timeout(Duration::from_secs(15), recv.read_exact(&mut header_buf)).await,
            Ok(Ok(()))
        ) {
            return;
        }
        let Ok(req) = serde_json::from_slice::<SubscribeDocumentRequest>(&header_buf) else {
            return;
        };
        if !self.state.lock().await.registry.authorized(&id) {
            let refused = DocumentEventFrame {
                event: "refused".into(),
                identity: req.identity,
                source: req.source,
                document_id: req.document_id,
                sha256: None,
                modified: None,
            };
            if let Ok(mut line) = serde_json::to_vec(&refused) {
                line.push(b'\n');
                let _ = send.write_all(&line).await;
            }
            let _ = send.finish();
            return;
        }
        let mut rx = match self.library.subscribe_document(req.clone()).await {
            Ok(rx) => rx,
            Err(_) => {
                let refused = DocumentEventFrame {
                    event: "refused".into(),
                    identity: req.identity,
                    source: req.source,
                    document_id: req.document_id,
                    sha256: None,
                    modified: None,
                };
                if let Ok(mut line) = serde_json::to_vec(&refused) {
                    line.push(b'\n');
                    let _ = send.write_all(&line).await;
                }
                let _ = send.finish();
                return;
            }
        };
        let subscribed = DocumentEventFrame {
            event: "subscribed".into(),
            identity: req.identity.clone(),
            source: req.source.clone(),
            document_id: req.document_id.clone(),
            sha256: None,
            modified: None,
        };
        let Ok(mut first_line) = serde_json::to_vec(&subscribed) else {
            return;
        };
        first_line.push(b'\n');
        let stall = Duration::from_millis(self.stream_stall_ms.load(Ordering::SeqCst));
        if !write_stalled(&mut send, &first_line, stall).await || send.flush().await.is_err() {
            return;
        }
        let mut drain = [0u8; 64];
        loop {
            tokio::select! {
                maybe = rx.recv() => {
                    let Some(frame) = maybe else { break; };
                    let authorized = self.state.lock().await.registry.authorized(&id);
                    let outbound = if authorized {
                        frame
                    } else {
                        DocumentEventFrame {
                            event: "refused".into(),
                            identity: req.identity.clone(),
                            source: req.source.clone(),
                            document_id: req.document_id.clone(),
                            sha256: None,
                            modified: None,
                        }
                    };
                    let Ok(mut line) = serde_json::to_vec(&outbound) else {
                        break;
                    };
                    line.push(b'\n');
                    if !write_stalled(&mut send, &line, stall).await || send.flush().await.is_err() {
                        break;
                    }
                    if !authorized {
                        break;
                    }
                }
                _ = connection.closed() => break,
                read_res = recv.read(&mut drain) => {
                    if !matches!(read_res, Ok(Some(_))) {
                        break;
                    }
                }
            }
        }
        let _ = send.finish();
    }

    async fn serve(self: Arc<Self>, connection: Connection) {
        let id = connection.remote_id().to_string();
        let evicted: Vec<Connection> = {
            let mut state = self.state.lock().await;
            let sessions = state.sessions.entry(id.clone()).or_default();
            sessions.push(connection.clone());
            let excess = sessions.len().saturating_sub(DEVICE_CONNECTIONS);
            sessions.drain(..excess).collect()
        };
        for old in evicted {
            old.close(2u32.into(), b"replaced");
        }
        let event_slots = Arc::new(Semaphore::new(MAX_EVENTS_PER_CONNECTION));
        loop {
            // Issue #832: an authorized device waits for its next request as
            // long as the connection lives; anything else must ask promptly.
            let authorized = self.state.lock().await.registry.authorized(&id);
            let streams = if authorized {
                Ok(connection.accept_bi().await)
            } else {
                let idle = Duration::from_millis(self.unauthorized_idle_ms.load(Ordering::SeqCst));
                tokio::time::timeout(idle, connection.accept_bi()).await
            };
            let Ok(Ok((mut send, mut recv))) = streams else {
                break;
            };
            let mut first = [0u8; 1];
            let first_read =
                tokio::time::timeout(Duration::from_secs(15), recv.read_exact(&mut first)).await;
            let Ok(Ok(())) = first_read else {
                connection.close(1u32.into(), b"refused");
                break;
            };
            let (response, stream) = match first[0] {
                b'{' => {
                    let tail = tokio::time::timeout(
                        Duration::from_secs(15),
                        recv.read_to_end(MAX_REQUEST - 1),
                    )
                    .await;
                    let Ok(Ok(tail)) = tail else {
                        connection.close(1u32.into(), b"refused");
                        break;
                    };
                    let mut bytes = Vec::with_capacity(1 + tail.len());
                    bytes.push(b'{');
                    bytes.extend_from_slice(&tail);
                    let request = decode_request(&bytes);
                    // Issue #1675: a streamed read is the ordinary library read,
                    // answered as a header frame plus raw bytes.
                    let stream = match &request {
                        Ok(Request::ReadStream {
                            offset,
                            expected_sha256,
                            ..
                        }) => Some((*offset, expected_sha256.clone())),
                        _ => None,
                    };
                    let request = request.map(|request| match request {
                        Request::ReadStream {
                            identity,
                            source,
                            document_id,
                            version,
                            ..
                        } => Request::Read {
                            identity,
                            source,
                            document_id,
                            version,
                        },
                        other => other,
                    });
                    let response = match request {
                        Err(_) => Response::Refused,
                        Ok(Request::Pair {
                            capability,
                            device_name,
                        }) => {
                            let mut state = self.state.lock().await;
                            let result = state.registry.pair(&id, &capability, &device_name);
                            state.close_if_storage_faulted();
                            match result {
                                Ok(_) => Response::Paired { device: id.clone() },
                                Err(_) => Response::Refused,
                            }
                        }
                        Ok(request) => {
                            if !self.state.lock().await.registry.authorized(&id) {
                                Response::Refused
                            } else {
                                match tokio::time::timeout(
                                    Duration::from_secs(60),
                                    self.library.read(request),
                                )
                                .await
                                {
                                    Ok(Ok(response)) => response,
                                    Ok(Err(error)) => Response::error(error),
                                    Err(_) => Response::error(Error("Desktop read timed out")),
                                }
                            }
                        }
                    };
                    (response, stream)
                }
                0x00 => {
                    let response = self.serve_framed(&id, &mut recv).await;
                    (response, None)
                }
                prefix if prefix == STREAM_EVENTS_PREFIX => {
                    // Require pre-authorization before reading subscription headers or spawning
                    // tasks, and cap concurrent event streams per connection (issue #2004).
                    if !self.state.lock().await.registry.authorized(&id) {
                        let _ = send.finish();
                        connection.close(1u32.into(), b"refused");
                        break;
                    }
                    let Ok(permit) = Arc::clone(&event_slots).try_acquire_owned() else {
                        let _ = send.finish();
                        continue;
                    };
                    let server = Arc::clone(&self);
                    let conn = connection.clone();
                    let peer_id = id.clone();
                    #[cfg(test)]
                    let notify = Arc::clone(&self.event_slot_released);
                    tokio::spawn(async move {
                        let _permit = permit;
                        server
                            .serve_document_events(peer_id, conn, send, recv)
                            .await;
                        drop(_permit);
                        #[cfg(test)]
                        notify.notify_one();
                    });
                    continue;
                }
                _ => (Response::Refused, None),
            };
            let response = {
                let mut state = self.state.lock().await;
                let response = if !state.registry.authorized(&id) {
                    Response::Refused
                } else if let Err(error) = state.registry.touch(&id) {
                    Response::error(error)
                } else {
                    response
                };
                state.close_if_storage_faulted();
                response
            };
            let refused = matches!(response, Response::Refused);
            if let Some((offset, expected)) = stream {
                let stall = Duration::from_millis(self.stream_stall_ms.load(Ordering::SeqCst));
                let (header, body) = stream_header(response, offset, expected).await;
                let Ok(frame) = encode_frame(&header) else {
                    break;
                };
                if !write_stalled(&mut send, &frame, stall).await {
                    break;
                }
                let mut delivered = true;
                if let Some(body) = body {
                    for chunk in body[offset as usize..].chunks(STREAM_CHUNK) {
                        // Progress, not total time, bounds the transfer.
                        if !write_stalled(&mut send, chunk, stall).await {
                            delivered = false;
                            break;
                        }
                    }
                }
                if !delivered || send.finish().is_err() {
                    break;
                }
            } else {
                let bytes=encode(&response,MAX_RESPONSE).unwrap_or_else(|_| b"{\"result\":\"error\",\"message\":\"Document exceeds the companion size limit\"}".to_vec());
                // Disconnect closes this tracked connection even while a send is awaiting flow control.
                let sent =
                    tokio::time::timeout(Duration::from_secs(60), send.write_all(&bytes)).await;
                if !matches!(sent, Ok(Ok(()))) || send.finish().is_err() {
                    break;
                }
            }
            if refused {
                let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
                break;
            }
        }
        connection.close(1u32.into(), b"closed");
        let mut state = self.state.lock().await;
        if let Some(sessions) = state.sessions.get_mut(&id) {
            sessions.retain(|c| c.stable_id() != connection.stable_id());
            if sessions.is_empty() {
                state.sessions.remove(&id);
            }
        }
    }
}

pub struct Client {
    endpoint: Endpoint,
    connection: Option<Connection>,
    shared_connection: Arc<std::sync::Mutex<Option<Connection>>>,
    host: Option<Host>,
    capabilities: Vec<String>,
    stream_stall: Duration,
}
pub(crate) async fn validate_companion_relay_resolved(relay: &str) -> Result<iroh::RelayUrl> {
    let url = validate_companion_relay(relay)?;
    let parsed = url::Url::parse(relay).map_err(|_| Error("Invalid relay address"))?;
    let host = parsed.host_str().ok_or(Error("Invalid relay address"))?;
    let bare = host.trim_matches(['[', ']']).to_string();
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return Ok(url);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let ips = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || -> std::result::Result<Vec<std::net::IpAddr>, ()> {
            use std::net::ToSocketAddrs;
            let addrs = (bare.as_str(), port).to_socket_addrs().map_err(|_| ())?;
            Ok(addrs.map(|addr| addr.ip()).collect())
        }),
    )
    .await
    .map_err(|_| Error("Relay lookup timed out"))?
    .map_err(|_| Error("Invalid relay address"))?
    .map_err(|()| Error("Invalid relay address"))?;
    validate_companion_resolved_ips(&ips)?;
    Ok(url)
}

impl Client {
    pub fn endpoint(&self) -> Endpoint {
        self.endpoint.clone()
    }
    pub async fn bind(secret: &str, local_only: bool) -> Result<Self> {
        let builder = if local_only {
            Endpoint::builder(presets::Minimal)
        } else {
            Endpoint::builder(presets::N0)
        };
        let endpoint = builder
            .crypto_provider(pq_crypto_provider())
            .secret_key(secret_key(secret)?)
            .bind()
            .await
            .map_err(|_| Error("Cannot start phone transport"))?;
        Ok(Self {
            endpoint,
            connection: None,
            shared_connection: Arc::new(std::sync::Mutex::new(None)),
            host: None,
            capabilities: Vec::new(),
            stream_stall: STREAM_STALL,
        })
    }
    pub fn shared_connection(&self) -> Arc<std::sync::Mutex<Option<Connection>>> {
        self.shared_connection.clone()
    }
    pub fn identity(&self) -> String {
        self.endpoint.id().to_string()
    }
    pub fn supports_document_state(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_DOCUMENT_STATE)
    }
    pub fn supports_document_conversation(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_DOCUMENT_CONVERSATION)
    }
    pub fn supports_document_events(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_DOCUMENT_EVENTS)
    }
    pub fn supports_conversation_attachments(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_CONVERSATION_ATTACHMENTS)
    }
    pub fn supports_model_selection(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_MODEL_SELECTION)
    }
    pub fn supports_conversation_sources(&self) -> bool {
        self.capabilities
            .iter()
            .any(|cap| cap == CAPABILITY_CONVERSATION_SOURCES)
    }
    pub async fn connect(&mut self, host: &Host) -> Result<()> {
        self.disconnect();
        let addr = host.address()?;
        if let Some(relay) = &host.relay {
            validate_companion_relay_resolved(relay).await?;
        }
        let conn = tokio::time::timeout(Duration::from_secs(15), self.endpoint.connect(addr, ALPN))
            .await
            .map_err(|_| Error("Desktop connection timed out"))?
            .map_err(|_| Error("Desktop is disconnected or unreachable"))?;
        self.connection = Some(conn.clone());
        if let Ok(mut shared) = self.shared_connection.lock() {
            *shared = Some(conn);
        }
        self.host = Some(host.clone());
        Ok(())
    }
    pub async fn pair(&mut self, code: &PairingCode, name: &str) -> Result<Response> {
        self.connect(&code.host).await?;
        self.request(&Request::Pair {
            capability: code.capability.clone(),
            device_name: name.to_string(),
        })
        .await
    }
    pub async fn request(&mut self, request: &Request) -> Result<Response> {
        self.request_with_timeout(request, Duration::from_secs(60))
            .await
    }
    async fn request_with_timeout(
        &mut self,
        request: &Request,
        timeout: Duration,
    ) -> Result<Response> {
        let conn = self
            .connection
            .as_ref()
            .ok_or(Error("Phone is not connected"))?;
        let operation = async {
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|_| Error("Desktop connection ended"))?;
            send.write_all(&encode(request, MAX_REQUEST)?)
                .await
                .map_err(|_| Error("Cannot reach desktop"))?;
            send.finish()
                .map_err(|_| Error("Cannot finish desktop request"))?;
            let bytes = recv
                .read_to_end(MAX_RESPONSE)
                .await
                .map_err(|_| Error("Desktop response ended or exceeded the size limit"))?;
            serde_json::from_slice(&bytes).map_err(|_| Error("Invalid desktop response"))
        };
        let response: Response = tokio::time::timeout(timeout, operation)
            .await
            .map_err(|_| Error("Desktop request timed out"))??;
        if let Response::Identities { capabilities, .. } = &response {
            self.capabilities = capabilities.clone();
        }
        Ok(response)
    }
    /// REQ-PAP-432 / DET-PAP-444 (issue #1739): framed entry write.
    pub async fn write_state(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        operations: Vec<WriteOperation>,
    ) -> Result<Response> {
        if !self.supports_document_state() {
            return Err(Error("Desktop does not support saving entries"));
        }
        validate_write_operation_shapes(&operations)?;
        let body =
            serde_json::to_vec(&operations).map_err(|_| Error("Cannot encode entry write"))?;
        let length = body.len() as u64;
        if !(2..=MAX_DOCUMENT).contains(&length) {
            return Err(Error("Entry write exceeds the supported size"));
        }
        let sha256 = sha256_hex(&Sha256::digest(&body));
        let sent_ms = now_ms();
        let header = WriteStateHeader {
            op: "write_state".into(),
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            sent_ms,
            length,
            sha256,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        let prefix = (header_bytes.len() as u32).to_be_bytes();
        let conn = self
            .connection
            .as_ref()
            .ok_or(Error("Phone is not connected"))?;
        let (mut send, mut recv) = tokio::time::timeout(Duration::from_secs(15), conn.open_bi())
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop connection ended"))?;
        if !write_stalled(&mut send, &prefix, self.stream_stall).await
            || !write_stalled(&mut send, &header_bytes, self.stream_stall).await
        {
            return Err(Error("Cannot reach desktop"));
        }
        for chunk in body.chunks(STREAM_CHUNK) {
            if !write_stalled(&mut send, chunk, self.stream_stall).await {
                return Err(Error("Cannot reach desktop"));
            }
        }
        send.finish()
            .map_err(|_| Error("Cannot finish desktop request"))?;
        let bytes = tokio::time::timeout(Duration::from_secs(75), recv.read_to_end(MAX_RESPONSE))
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop response ended or exceeded the size limit"))?;
        serde_json::from_slice(&bytes).map_err(|_| Error("Invalid desktop response"))
    }
    /// REQ-PAP-432 / DET-PAP-444 (issue #1739): effective state for a received document.
    pub async fn reader_state(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
    ) -> Result<Response> {
        if !self.supports_document_state() {
            return Err(Error("Desktop does not support saving entries"));
        }
        self.request(&Request::ReaderState {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
        })
        .await
    }
    async fn send_framed_raw(
        &mut self,
        header_bytes: &[u8],
        body: &[u8],
        response_timeout: Duration,
    ) -> Result<Response> {
        let prefix = (header_bytes.len() as u32).to_be_bytes();
        let conn = self
            .connection
            .as_ref()
            .ok_or(Error("Phone is not connected"))?;
        let open_timeout = response_timeout.min(Duration::from_secs(15));
        let (mut send, mut recv) = tokio::time::timeout(open_timeout, conn.open_bi())
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop connection ended"))?;
        if !write_stalled(&mut send, &prefix, self.stream_stall).await
            || !write_stalled(&mut send, header_bytes, self.stream_stall).await
        {
            return Err(Error("Cannot reach desktop"));
        }
        for chunk in body.chunks(STREAM_CHUNK) {
            if !write_stalled(&mut send, chunk, self.stream_stall).await {
                return Err(Error("Cannot reach desktop"));
            }
        }
        send.finish()
            .map_err(|_| Error("Cannot finish desktop request"))?;
        let bytes = tokio::time::timeout(response_timeout, recv.read_to_end(MAX_RESPONSE))
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop response ended or exceeded the size limit"))?;
        serde_json::from_slice(&bytes).map_err(|_| Error("Invalid desktop response"))
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): read document conversation.
    pub async fn read_conversation(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<Response> {
        if !self.supports_document_conversation() {
            return Err(Error("Desktop does not support document conversations"));
        }
        self.request(&Request::ConversationRead {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            offset,
            limit,
        })
        .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): poll bounded live conversation status.
    pub async fn conversation_status(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        after_seq: u64,
    ) -> Result<Response> {
        if !self.supports_document_conversation() {
            return Err(Error("Desktop does not support document conversations"));
        }
        self.request_with_timeout(
            &Request::ConversationStatus {
                identity: identity.into(),
                source,
                document_id: document_id.into(),
                after_seq,
            },
            Duration::from_secs(5),
        )
        .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): framed send into document conversation.
    pub async fn send_conversation(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        client_message_id: &str,
        origin: ConversationSendOrigin,
        text: &str,
    ) -> Result<Response> {
        if !self.supports_document_conversation() {
            return Err(Error("Desktop does not support document conversations"));
        }
        if !valid_operation_id(client_message_id) {
            return Err(Error("Invalid conversation message identifier"));
        }
        let body = decode_conversation_send_body(text.as_bytes())?.into_bytes();
        let length = body.len() as u64;
        let sha256 = sha256_hex(&Sha256::digest(&body));
        let header = FramedHeader::ConversationSend {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            client_message_id: client_message_id.into(),
            origin,
            length,
            sha256,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        self.send_framed_raw(&header_bytes, &body, Duration::from_secs(10))
            .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #1740): server-confirmed stop for document conversation.
    pub async fn stop_conversation(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
    ) -> Result<Response> {
        if !self.supports_document_conversation() {
            return Err(Error("Desktop does not support document conversations"));
        }
        let header = FramedHeader::ConversationStop {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            length: 0,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        self.send_framed_raw(&header_bytes, &[], Duration::from_secs(10))
            .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): framed image upload into document conversation.
    #[allow(clippy::too_many_arguments)]
    pub async fn attach_image(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        name: &str,
        mime_type: &str,
        ingestion_key: &str,
        bytes: &[u8],
    ) -> Result<Response> {
        if !self.supports_conversation_attachments() {
            return Err(Error("Desktop does not support photo attachments"));
        }
        if bytes.is_empty() || (bytes.len() as u64) > MAX_CONVERSATION_ATTACHMENT_BYTES {
            return Err(Error("Attached image exceeds the supported size"));
        }
        if !valid_attachment_mime(mime_type) {
            return Err(Error("Unsupported image type"));
        }
        if !valid_ingestion_key(ingestion_key) {
            return Err(Error("Invalid attachment identifier"));
        }
        if name.trim().is_empty() || name.len() > MAX_ATTACHMENT_NAME_LEN {
            return Err(Error("Invalid image filename"));
        }
        let length = bytes.len() as u64;
        let sha256 = sha256_hex(&Sha256::digest(bytes));
        let header = FramedHeader::ConversationAttachImage {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            name: name.into(),
            mime_type: mime_type.into(),
            ingestion_key: ingestion_key.into(),
            length,
            sha256,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        self.send_framed_raw(&header_bytes, bytes, Duration::from_secs(60))
            .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): list writing models & active selection.
    pub async fn models_list(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
    ) -> Result<Response> {
        if !self.supports_model_selection() {
            return Err(Error("Desktop does not support model selection"));
        }
        self.request_with_timeout(
            &Request::ModelsList {
                identity: identity.into(),
                source,
                document_id: document_id.into(),
            },
            Duration::from_secs(15),
        )
        .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): set writing model & thinking level for a document.
    pub async fn set_document_model(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        choice: CompanionModelChoice,
    ) -> Result<Response> {
        if !self.supports_model_selection() {
            return Err(Error("Desktop does not support model selection"));
        }
        let body = serde_json::to_vec(&choice).map_err(|_| Error("Cannot encode model choice"))?;
        decode_model_choice_body(&body)?;
        let length = body.len() as u64;
        let sha256 = sha256_hex(&Sha256::digest(&body));
        let header = FramedHeader::SetDocumentModel {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            length,
            sha256,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        self.send_framed_raw(&header_bytes, &body, Duration::from_secs(30))
            .await
    }
    /// REQ-PAP-448 / DET-PAP-471 (issue #2414): park, move to context, or remove a source.
    pub async fn manage_source(
        &mut self,
        identity: &str,
        source: Source,
        document_id: &str,
        source_id: &str,
        action: ConversationSourceAction,
    ) -> Result<Response> {
        if !self.supports_conversation_sources() {
            return Err(Error("Desktop does not support source management"));
        }
        let payload = ConversationManageSourceBody {
            source_id: source_id.into(),
            action,
        };
        let body =
            serde_json::to_vec(&payload).map_err(|_| Error("Cannot encode source request"))?;
        decode_manage_source_body(&body)?;
        let length = body.len() as u64;
        let sha256 = sha256_hex(&Sha256::digest(&body));
        let header = FramedHeader::ConversationManageSource {
            identity: identity.into(),
            source,
            document_id: document_id.into(),
            length,
            sha256,
        };
        let header_bytes = encode(&header, MAX_REQUEST)?;
        self.send_framed_raw(&header_bytes, &body, Duration::from_secs(30))
            .await
    }
    /// Tests only: a shorter progress limit for streamed documents.
    #[doc(hidden)]
    pub fn set_stream_stall_for_test(&mut self, stall: Duration) {
        self.stream_stall = stall;
    }
    /// Tests only: the live connection, to drop it from outside.
    #[doc(hidden)]
    pub fn connection_for_test(&self) -> Option<Connection> {
        self.connection.clone()
    }
    /// Connect again to the desktop of the last `connect`.
    pub async fn reconnect(&mut self) -> Result<()> {
        let host = self.host.clone().ok_or(Error("Phone is not connected"))?;
        self.connect(&host).await
    }
    /// REQ-PAP-279 / DET-PAP-272 (issue #1675): read `read` (a `Read`
    /// selector) as a stream into `received`, continuing at `received.len`.
    /// Returns the verified `ContentStream` header, or the desktop's
    /// `Refused`/`Error`. A transport failure keeps every byte received.
    pub async fn read_document<S: ByteSink>(
        &mut self,
        read: &Request,
        received: &mut Received<S>,
        progress: &Progress,
    ) -> Result<Response> {
        let Request::Read {
            identity,
            source,
            document_id,
            version,
        } = read
        else {
            return Err(Error("Invalid document request"));
        };
        if received.len > 0 && received.sha256.is_none() {
            return Err(Error("Invalid document offset"));
        }
        let request = Request::ReadStream {
            identity: identity.clone(),
            source: source.clone(),
            document_id: document_id.clone(),
            version: *version,
            offset: received.len,
            expected_sha256: received.sha256.clone(),
        };
        let conn = self
            .connection
            .as_ref()
            .ok_or(Error("Phone is not connected"))?;
        progress.received.store(received.len, Ordering::SeqCst);
        let (mut send, mut recv) = tokio::time::timeout(Duration::from_secs(15), conn.open_bi())
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop connection ended"))?;
        send.write_all(&encode(&request, MAX_REQUEST)?)
            .await
            .map_err(|_| Error("Cannot reach desktop"))?;
        send.finish()
            .map_err(|_| Error("Cannot finish desktop request"))?;
        let header = tokio::time::timeout(STREAM_HEADER, async {
            let mut prefix = [0u8; 4];
            recv.read_exact(&mut prefix)
                .await
                .map_err(|_| Error("Desktop response ended"))?;
            let mut body = vec![0u8; frame_length(prefix)?];
            recv.read_exact(&mut body)
                .await
                .map_err(|_| Error("Desktop response ended"))?;
            decode_frame(&body)
        })
        .await
        .map_err(|_| Error("Desktop request timed out"))??;
        let Some((length, sha256)) =
            validate_header(&header, read, received.len, received.sha256.as_deref())?
        else {
            return Ok(header);
        };
        received.length = Some(length);
        received.sha256 = Some(sha256.clone());
        progress.total.store(length, Ordering::SeqCst);
        let mut buffer = vec![0u8; STREAM_CHUNK];
        loop {
            let read = tokio::time::timeout(self.stream_stall, recv.read(&mut buffer))
                .await
                .map_err(|_| Error("Desktop stopped sending the document"))?
                .map_err(|_| Error("Desktop connection ended"))?;
            let Some(read) = read else { break };
            if received.len + read as u64 > length {
                return Err(Error("Document is longer than announced"));
            }
            received.sink.append(&buffer[..read]).await?;
            received.hasher.update(&buffer[..read]);
            received.len += read as u64;
            progress.received.store(received.len, Ordering::SeqCst);
        }
        if received.len != length {
            return Err(Error("Desktop connection ended"));
        }
        if sha256_hex(&received.hasher.clone().finalize()) != sha256 {
            return Err(Error("Document did not arrive intact"));
        }
        Ok(header)
    }
    pub fn connected(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.close_reason().is_none())
    }
    /// REQ-PAP-448 / REQ-PAP-449 (issue #2014): read a single LF-delimited
    /// NDJSON line bounded strictly by `limit` bytes before unbounded allocation.
    pub async fn read_bounded_event_line<R: tokio::io::AsyncBufRead + Unpin>(
        reader: &mut R,
        limit: usize,
    ) -> Result<Option<String>> {
        use tokio::io::AsyncBufReadExt;
        let mut buf = Vec::new();
        loop {
            let available = reader
                .fill_buf()
                .await
                .map_err(|_| Error("Desktop connection ended"))?;
            if available.is_empty() {
                if buf.is_empty() {
                    return Ok(None);
                }
                let text =
                    String::from_utf8(buf).map_err(|_| Error("Invalid document watch frame"))?;
                return Ok(Some(text));
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                let take = pos + 1;
                if buf.len() + take > limit {
                    return Err(Error("Document watch frame too large"));
                }
                buf.extend_from_slice(&available[..take]);
                reader.consume(take);
                let text =
                    String::from_utf8(buf).map_err(|_| Error("Invalid document watch frame"))?;
                return Ok(Some(text));
            }
            if buf.len() + available.len() > limit {
                return Err(Error("Document watch frame too large"));
            }
            let len = available.len();
            buf.extend_from_slice(available);
            reader.consume(len);
        }
    }

    /// REQ-PAP-448 / REQ-PAP-449 (issue #1959): open an idle `0x02` push stream
    /// for document change notifications without blocking request RPCs.
    pub async fn open_document_events(
        conn: &Connection,
        request: &SubscribeDocumentRequest,
    ) -> Result<(
        iroh::endpoint::SendStream,
        tokio::io::BufReader<iroh::endpoint::RecvStream>,
    )> {
        use tokio::io::AsyncWriteExt;
        let body = encode(request, MAX_REQUEST)?;
        let (mut send, recv) = tokio::time::timeout(Duration::from_secs(15), conn.open_bi())
            .await
            .map_err(|_| Error("Desktop request timed out"))?
            .map_err(|_| Error("Desktop connection ended"))?;
        let mut header = Vec::with_capacity(1 + 4 + body.len());
        header.push(STREAM_EVENTS_PREFIX);
        header.extend_from_slice(&(body.len() as u32).to_be_bytes());
        header.extend_from_slice(&body);
        send.write_all(&header)
            .await
            .map_err(|_| Error("Cannot reach desktop"))?;
        send.flush()
            .await
            .map_err(|_| Error("Cannot reach desktop"))?;
        let mut reader = tokio::io::BufReader::new(recv);
        let read_res = tokio::time::timeout(
            Duration::from_secs(10),
            Self::read_bounded_event_line(&mut reader, MAX_EVENT_LINE_BYTES),
        )
        .await;
        let line = match read_res {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) | Err(_) => return Err(Error("Document watch subscription timed out")),
            Ok(Err(err)) => return Err(err),
        };
        let frame: DocumentEventFrame =
            serde_json::from_str(line.trim()).map_err(|_| Error("Invalid watch stream header"))?;
        if frame.event == "refused" {
            return Err(Error("Desktop refused document watch"));
        }
        if frame.event != "subscribed" {
            return Err(Error("Unexpected watch stream response"));
        }
        Ok((send, reader))
    }

    pub fn disconnect(&mut self) {
        self.capabilities.clear();
        if let Ok(mut shared) = self.shared_connection.lock() {
            *shared = None;
        }
        if let Some(conn) = self.connection.take() {
            conn.close(0u32.into(), b"phone closed");
        }
    }
    pub async fn close(&mut self) {
        self.disconnect();
        self.endpoint.close().await;
    }
}

#[cfg(test)]
mod storage_failure_tests {
    use super::*;
    pub(super) struct EmptyLibrary;
    #[async_trait::async_trait]
    impl Library for EmptyLibrary {
        async fn read(&self, _: Request) -> Result<Response> {
            Ok(Response::Identities {
                identities: vec![],
                capabilities: vec![],
            })
        }
    }
    #[tokio::test]
    async fn ut_pap_775_idle_connections_follow_device_authorization() {
        // CONFORMANCE: REQ-PAP-277 / UT-PAP-775
        // COUNTEREXAMPLE: the pre-#832 server closes a paired phone's idle
        // connection after 75 seconds (the reader drops back to Connect), or
        // keeps an unpaired idle connection holding a slot, or lets one device
        // pile up connections.
        let dir = tempfile::tempdir().unwrap();
        let server = Server::bind(
            dir.path(),
            Arc::new(super::storage_failure_tests::EmptyLibrary),
            true,
        )
        .await
        .unwrap();
        let idle = Duration::from_millis(300);
        server.set_unauthorized_idle_for_test(idle);

        // An unpaired connection that never asks is closed after the limit.
        let mut stranger = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        stranger.connect(&server.host()).await.unwrap();
        let unpaired = stranger.connection.as_ref().unwrap().clone();
        tokio::time::timeout(Duration::from_secs(5), unpaired.closed())
            .await
            .expect("an unauthorized idle connection is closed");

        // A paired phone stays connected while idle, well past that limit.
        let secret = new_secret().unwrap();
        let mut phone = Client::bind(&secret, true).await.unwrap();
        let code = server.pairing().await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        assert!(matches!(
            phone.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));
        let first = phone.connection.as_ref().unwrap().clone();
        // sleep-ok: absence of a close can only be shown by waiting past the limit.
        assert!(
            tokio::time::timeout(idle * 4, first.closed())
                .await
                .is_err(),
            "an authorized idle connection is kept"
        );
        assert!(phone.connected());
        assert!(matches!(
            phone.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));

        // The same device opens two more connections: the oldest is closed.
        let mut second = Client::bind(&secret, true).await.unwrap();
        second.connect(&server.host()).await.unwrap();
        assert!(matches!(
            second.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));
        let mut third = Client::bind(&secret, true).await.unwrap();
        third.connect(&server.host()).await.unwrap();
        assert!(matches!(
            third.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));
        tokio::time::timeout(Duration::from_secs(5), first.closed())
            .await
            .expect("the oldest of three connections from one device is closed");
        assert!(second.connected() && third.connected());
        assert_eq!(
            server
                .state
                .lock()
                .await
                .sessions
                .get(&phone.identity())
                .map(Vec::len),
            Some(2),
            "at most two live connections per device"
        );
        for client in [&mut stranger, &mut phone, &mut second, &mut third] {
            client.close().await;
        }
        server.close().await;
    }

    #[tokio::test]
    async fn ut_pap_502_uncertain_commit_closes_every_live_session() {
        // CONFORMANCE: REQ-PAP-277 / UT-PAP-502
        // COUNTEREXAMPLE: a failed directory flush reports success, leaves a
        // live reader connected, or destroys the other device's durable grant.
        let dir = tempfile::tempdir().unwrap();
        let server = Server::bind(
            dir.path(),
            Arc::new(super::storage_failure_tests::EmptyLibrary),
            true,
        )
        .await
        .unwrap();
        let mut a = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let mut b = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        for (phone, name) in [(&mut a, "A"), (&mut b, "B")] {
            let code = server.pairing().await.unwrap();
            assert!(matches!(
                phone.pair(&code, name).await.unwrap(),
                Response::Paired { .. }
            ));
        }
        assert!(a.connected());
        assert!(b.connected());
        server
            .state
            .lock()
            .await
            .registry
            .fail_commit_directory_for_test();
        assert!(server.disconnect(&a.identity()).await.is_err());
        assert!(server.checked_owner_status().await.is_err());
        assert!(server.pairing().await.is_err());
        assert!(server.state.lock().await.sessions.is_empty());
        for phone in [&mut a, &mut b] {
            let connection = phone.connection.as_ref().unwrap().clone();
            tokio::time::timeout(Duration::from_secs(3), connection.closed())
                .await
                .unwrap();
            assert!(!phone.connected());
            assert!(phone.request(&Request::Identities {}).await.is_err());
        }
        let reopened = Registry::open(dir.path()).unwrap();
        assert!(!reopened.authorized(&a.identity()));
        assert!(reopened.authorized(&b.identity()));
        a.close().await;
        b.close().await;
        server.close().await;
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    struct Documents {
        html: std::sync::Mutex<String>,
        wrong_document: bool,
    }
    fn document(source: Source, version: Option<u64>) -> Document {
        Document {
            identity: "owner".into(),
            source,
            document_id: "twin".into(),
            version,
            title: "Digital Twin".into(),
            modified: "2026-11-21".into(),
            archived: false,
            immutable: false,
        }
    }
    #[async_trait::async_trait]
    impl Library for Documents {
        async fn read(&self, request: Request) -> Result<Response> {
            match request {
                Request::Read {
                    source,
                    version,
                    document_id,
                    ..
                } => {
                    let mut document = document(source, version);
                    if self.wrong_document {
                        document.document_id = format!("{document_id}-other");
                    }
                    Ok(Response::Content {
                        document,
                        html: self.html.lock().unwrap().clone(),
                    })
                }
                _ => Ok(Response::Identities {
                    identities: vec![],
                    capabilities: vec![CAPABILITY_DOCUMENT_STREAM.into()],
                }),
            }
        }
    }
    fn selector() -> Request {
        Request::Read {
            identity: "owner".into(),
            source: Source::Local,
            document_id: "twin".into(),
            version: None,
        }
    }
    fn hex(bytes: &[u8]) -> String {
        sha256_hex(&Sha256::digest(bytes))
    }
    async fn paired(library: Arc<Documents>) -> (Arc<Server>, Client, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::bind(dir.path(), library, true).await.unwrap();
        let mut phone = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let code = server.pairing().await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        (server, phone, dir)
    }

    #[tokio::test]
    async fn ut_pap_1008_streamed_read_resume_and_refusals() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-1008
        // COUNTEREXAMPLE: a resumed transfer accepts a changed document, a
        // truncated or corrupted body is reported complete, or a header for
        // another document, an oversized length or a wrong offset is accepted.
        let html: String = (0..40_000)
            .map(|i| format!("<p data-n=\"{i}\">\"quoted\" \\ \u{1} line</p>\n"))
            .collect();
        let library = Arc::new(Documents {
            html: std::sync::Mutex::new(html.clone()),
            wrong_document: false,
        });
        let (server, mut phone, _dir) = paired(library.clone()).await;
        let progress = Progress::default();

        // Whole document.
        let mut received = Received::new(Vec::new());
        let header = phone
            .read_document(&selector(), &mut received, &progress)
            .await
            .unwrap();
        assert_eq!(
            header,
            Response::ContentStream {
                document: document(Source::Local, None),
                length: html.len() as u64,
                sha256: hex(html.as_bytes()),
                offset: 0,
            }
        );
        assert_eq!(received.sink, html.as_bytes());
        assert_eq!(received.len, html.len() as u64);
        assert_eq!(progress.received.load(Ordering::SeqCst), html.len() as u64);
        assert_eq!(progress.total.load(Ordering::SeqCst), html.len() as u64);

        // Resume from the middle with the right hash.
        let half = html.len() / 2;
        let mut resumed = Received::resume(
            html.as_bytes()[..half].to_vec(),
            &mut &html.as_bytes()[..half],
            half as u64,
            hex(html.as_bytes()),
        )
        .unwrap();
        let header = phone
            .read_document(&selector(), &mut resumed, &progress)
            .await
            .unwrap();
        assert!(matches!(header, Response::ContentStream { offset, .. } if offset == half as u64));
        assert_eq!(resumed.sink, html.as_bytes());

        // A corrupted prefix with the right hash fails the final digest.
        let mut corrupt = html.as_bytes()[..half].to_vec();
        corrupt[10] ^= 1;
        let mut damaged = Received::resume(
            corrupt.clone(),
            &mut corrupt.as_slice(),
            half as u64,
            hex(html.as_bytes()),
        )
        .unwrap();
        assert_eq!(
            phone
                .read_document(&selector(), &mut damaged, &progress)
                .await,
            Err(Error("Document did not arrive intact"))
        );

        // The desktop document changed since the first part arrived.
        let mut stale = Received::resume(
            Vec::new(),
            &mut &html.as_bytes()[..half],
            half as u64,
            "cd".repeat(32),
        )
        .unwrap();
        assert_eq!(
            phone
                .read_document(&selector(), &mut stale, &progress)
                .await
                .unwrap(),
            Response::Error {
                message: "Document changed on the desktop".into()
            }
        );
        // An offset beyond the document.
        let beyond = vec![b'x'; html.len() + 1];
        let mut past = Received::resume(
            Vec::new(),
            &mut beyond.as_slice(),
            beyond.len() as u64,
            hex(html.as_bytes()),
        )
        .unwrap();
        assert_eq!(
            phone
                .read_document(&selector(), &mut past, &progress)
                .await
                .unwrap(),
            Response::Error {
                message: "Invalid document offset".into()
            }
        );
        // An offset without the expected hash: the client refuses to ask,
        // and the desktop refuses it when asked directly.
        let mut unhashed = Received::new(Vec::new());
        unhashed.len = 5;
        assert_eq!(
            phone
                .read_document(&selector(), &mut unhashed, &progress)
                .await,
            Err(Error("Invalid document offset"))
        );
        let connection = phone.connection_for_test().unwrap();
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        let raw = Request::ReadStream {
            identity: "owner".into(),
            source: Source::Local,
            document_id: "twin".into(),
            version: None,
            offset: 5,
            expected_sha256: None,
        };
        send.write_all(&encode(&raw, MAX_REQUEST).unwrap())
            .await
            .unwrap();
        send.finish().unwrap();
        let reply = recv.read_to_end(MAX_REQUEST + 4).await.unwrap();
        assert_eq!(
            decode_frame(&reply[4..]).unwrap(),
            Response::Error {
                message: "Invalid document offset".into()
            }
        );
        assert_eq!(
            reply.len(),
            4 + frame_length(reply[..4].try_into().unwrap()).unwrap(),
            "no body follows an error"
        );

        // A document above the library limit is refused by the desktop.
        *library.html.lock().unwrap() = "x".repeat(MAX_DOCUMENT as usize + 1);
        assert_eq!(
            phone
                .read_document(&selector(), &mut Received::new(Vec::new()), &progress)
                .await
                .unwrap(),
            Response::Error {
                message: "Document exceeds the companion size limit".into()
            }
        );
        phone.close().await;
        server.close().await;

        // A header naming another document is refused by the phone.
        let other = Arc::new(Documents {
            html: std::sync::Mutex::new(html.clone()),
            wrong_document: true,
        });
        let (server, mut phone, _dir) = paired(other).await;
        assert_eq!(
            phone
                .read_document(&selector(), &mut Received::new(Vec::new()), &progress)
                .await,
            Err(Error("Invalid document header"))
        );
        phone.close().await;
        server.close().await;

        // Every other header check of the phone, field by field.
        let good = Response::ContentStream {
            document: document(Source::Local, None),
            length: 10,
            sha256: "ab".repeat(32),
            offset: 4,
        };
        assert_eq!(
            validate_header(&good, &selector(), 4, Some(&"ab".repeat(32))).unwrap(),
            Some((10, "ab".repeat(32)))
        );
        let with = |change: &dyn Fn(&mut Response)| {
            let mut header = good.clone();
            change(&mut header);
            validate_header(&header, &selector(), 4, None)
        };
        for bad in [
            with(&|h| {
                if let Response::ContentStream { length, .. } = h {
                    *length = MAX_DOCUMENT + 1
                }
            }),
            with(&|h| {
                if let Response::ContentStream { offset, .. } = h {
                    *offset = 3
                }
            }),
            with(&|h| {
                if let Response::ContentStream { length, .. } = h {
                    *length = 3
                }
            }),
            with(&|h| {
                if let Response::ContentStream { sha256, .. } = h {
                    sha256.clear()
                }
            }),
            with(&|h| {
                if let Response::ContentStream { document, .. } = h {
                    document.version = Some(1)
                }
            }),
            with(&|h| {
                if let Response::ContentStream { document, .. } = h {
                    document.source = Source::Inbox
                }
            }),
            with(&|h| {
                if let Response::ContentStream { document, .. } = h {
                    document.identity = "other".into()
                }
            }),
            validate_header(&good, &selector(), 4, Some(&"cd".repeat(32))),
            validate_header(
                &Response::Paired { device: "x".into() },
                &selector(),
                0,
                None,
            ),
        ] {
            assert_eq!(bad, Err(Error("Invalid document header")));
        }
        assert_eq!(
            validate_header(&Response::Refused, &selector(), 0, None),
            Ok(None)
        );
    }
}

#[cfg(test)]
mod write_state_tests {
    use super::*;
    use sha2::{Digest, Sha256};

    struct RecordingLibrary {
        capabilities: Vec<String>,
        writes: Mutex<Vec<WriteRequest>>,
        reads: Mutex<Vec<String>>,
        hold_write: Option<Arc<tokio::sync::Notify>>,
        entered_write: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait::async_trait]
    impl Library for RecordingLibrary {
        async fn read(&self, request: Request) -> Result<Response> {
            match request {
                Request::Identities {} => Ok(Response::Identities {
                    identities: vec![],
                    capabilities: self.capabilities.clone(),
                }),
                Request::ReaderState {
                    identity,
                    source,
                    document_id,
                } => {
                    self.reads.lock().await.push(document_id.clone());
                    Ok(Response::ReaderState {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        state: Some(serde_json::json!({"field": "from-reader"})),
                    })
                }
                _ => Ok(Response::Refused),
            }
        }
        async fn write(&self, request: WriteRequest) -> Result<Response> {
            self.writes.lock().await.push(request.clone());
            if let Some(entered) = &self.entered_write {
                entered.notify_one();
            }
            if let Some(hold) = &self.hold_write {
                hold.notified().await;
            }
            Ok(Response::StateWritten {
                document: DocumentRef {
                    identity: request.identity,
                    source: request.source,
                    document_id: request.document_id,
                },
                outcomes: request
                    .operations
                    .iter()
                    .enumerate()
                    .map(|(i, op)| {
                        if i == 1 {
                            WriteOutcome::refused(&op.id, "locked by the author")
                        } else {
                            WriteOutcome::saved(&op.id)
                        }
                    })
                    .collect(),
            })
        }
    }

    async fn setup_pair(
        capabilities: Vec<String>,
        hold_write: Option<Arc<tokio::sync::Notify>>,
        entered_write: Option<Arc<tokio::sync::Notify>>,
    ) -> (
        Arc<Server>,
        Client,
        Arc<RecordingLibrary>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Arc::new(RecordingLibrary {
            capabilities,
            writes: Mutex::new(Vec::new()),
            reads: Mutex::new(Vec::new()),
            hold_write,
            entered_write,
        });
        let server = Server::bind(dir.path(), lib.clone(), true).await.unwrap();
        let mut client = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let code = server.pairing().await.unwrap();
        assert!(matches!(
            client.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        (server, client, lib, dir)
    }

    async fn send_raw_framed(
        client: &Client,
        prefix: [u8; 4],
        header: &[u8],
        body: &[u8],
    ) -> Response {
        let conn = client.connection_for_test().unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        send.write_all(&prefix).await.unwrap();
        send.write_all(header).await.unwrap();
        send.write_all(body).await.unwrap();
        send.finish().unwrap();
        let bytes = recv.read_to_end(MAX_RESPONSE).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn ut_pap_1106_framed_entry_write_wire_and_authorization() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1106
        // COUNTEREXAMPLE: malformed framed headers or bodies call Library::write,
        // wrong first bytes enter framed mode, or revocation still delivers outcomes.
        let (server, mut client, lib, _dir) =
            setup_pair(vec![CAPABILITY_DOCUMENT_STATE.into()], None, None).await;

        // Step (8): Client refuses without capability, succeeds once Identities advertises it.
        assert_eq!(
            client
                .write_state(
                    "id-1",
                    Source::Local,
                    "doc-1",
                    vec![WriteOperation {
                        id: "1".into(),
                        op: StateOp::Delete,
                        path: vec!["a".into()],
                        value: None,
                        entered_ms: 1,
                    }],
                )
                .await,
            Err(Error("Desktop does not support saving entries"))
        );
        assert_eq!(
            client.reader_state("id-1", Source::Inbox, "doc-1").await,
            Err(Error("Desktop does not support saving entries"))
        );
        let Response::Identities { capabilities, .. } =
            client.request(&Request::Identities {}).await.unwrap()
        else {
            panic!("expected identities");
        };
        assert_eq!(capabilities, vec![CAPABILITY_DOCUMENT_STATE]);

        // Step (5)-(6): Valid round-trip including value: null and clamped entered_ms.
        let future_entered = now_ms() + 600_000;
        let written = client
            .write_state(
                "id-1",
                Source::Local,
                "doc-1",
                vec![
                    WriteOperation {
                        id: "op-a".into(),
                        op: StateOp::Set,
                        path: vec!["x".into()],
                        value: Some(serde_json::Value::Null),
                        entered_ms: future_entered,
                    },
                    WriteOperation {
                        id: "op-b".into(),
                        op: StateOp::Delete,
                        path: vec!["y".into()],
                        value: None,
                        entered_ms: 100,
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            written,
            Response::StateWritten {
                document: DocumentRef {
                    identity: "id-1".into(),
                    source: Source::Local,
                    document_id: "doc-1".into(),
                },
                outcomes: vec![
                    WriteOutcome::saved("op-a"),
                    WriteOutcome::refused("op-b", "locked by the author"),
                ],
            }
        );
        let recorded = lib.writes.lock().await.pop().unwrap();
        assert_eq!(recorded.identity, "id-1");
        assert_eq!(recorded.source, Source::Local);
        assert_eq!(recorded.document_id, "doc-1");
        assert_eq!(recorded.operations[0].value, Some(serde_json::Value::Null));
        assert_eq!(
            recorded.operations[0].entered_ms, recorded.sent_ms,
            "future entered_ms clamped to sent_ms"
        );
        assert_eq!(recorded.operations[1].entered_ms, 100);

        let reader = client
            .reader_state("id-1", Source::Inbox, "doc-1")
            .await
            .unwrap();
        assert_eq!(
            reader,
            Response::ReaderState {
                document: DocumentRef {
                    identity: "id-1".into(),
                    source: Source::Inbox,
                    document_id: "doc-1".into(),
                },
                state: Some(serde_json::json!({"field": "from-reader"})),
            }
        );
        assert_eq!(lib.reads.lock().await.as_slice(), ["doc-1"]);

        // Step (1): Other first byte is refused and reconnects cleanly for next test.
        {
            let conn = client.connection_for_test().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(b"[1,2,3]").await.unwrap();
            send.finish().unwrap();
            let reply: Response =
                serde_json::from_slice(&recv.read_to_end(MAX_REQUEST).await.unwrap()).unwrap();
            assert_eq!(reply, Response::Refused);
        }
        client.reconnect().await.unwrap();
        client.request(&Request::Identities {}).await.unwrap();

        // Step (3): Short, long, hash-mismatch, and stalled bodies -> Error, no Library::write.
        let valid_body = br#"[{"id":"1","op":"delete","path":["a"],"entered_ms":1}]"#;
        let valid_hash = sha256_hex(&Sha256::digest(valid_body));
        let bad_cases = vec![
            (
                valid_body.len() as u64 + 1,
                valid_hash.clone(),
                valid_body.as_slice(),
            ),
            (
                valid_body.len() as u64 - 1,
                valid_hash.clone(),
                valid_body.as_slice(),
            ),
            (
                valid_body.len() as u64,
                "00".repeat(32),
                valid_body.as_slice(),
            ),
        ];
        for (len, sha, body) in bad_cases {
            let hdr = serde_json::to_vec(&serde_json::json!({
                "op": "write_state",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "sent_ms": 100,
                "length": len,
                "sha256": sha,
            }))
            .unwrap();
            let reply =
                send_raw_framed(&client, (hdr.len() as u32).to_be_bytes(), &hdr, body).await;
            assert_eq!(
                reply,
                Response::Error {
                    message: "Entry write was incomplete".into(),
                }
            );
            assert!(lib.writes.lock().await.is_empty());
        }

        // Stalled body.
        server.set_stream_stall_for_test(Duration::from_millis(80));
        {
            let hdr = serde_json::to_vec(&serde_json::json!({
                "op": "write_state",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "sent_ms": 100,
                "length": valid_body.len(),
                "sha256": valid_hash,
            }))
            .unwrap();
            let conn = client.connection_for_test().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&(hdr.len() as u32).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&hdr).await.unwrap();
            send.write_all(&valid_body[..5]).await.unwrap();
            let reply: Response =
                serde_json::from_slice(&recv.read_to_end(MAX_RESPONSE).await.unwrap()).unwrap();
            assert_eq!(
                reply,
                Response::Error {
                    message: "Entry write was incomplete".into(),
                }
            );
            assert!(lib.writes.lock().await.is_empty());
        }
        server.set_stream_stall_for_test(STREAM_STALL);

        // Step (2): Invalid framed header refused before reading any body byte.
        {
            let hdr = serde_json::to_vec(&serde_json::json!({
                "op": "read",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "sent_ms": 100,
                "length": 1,
                "sha256": "zz".repeat(32),
            }))
            .unwrap();
            let conn = client.connection_for_test().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&(hdr.len() as u32).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&hdr).await.unwrap();
            // Do not finish or send body bytes: server must refuse from header alone.
            let reply: Response =
                serde_json::from_slice(&recv.read_to_end(MAX_RESPONSE).await.unwrap()).unwrap();
            assert_eq!(reply, Response::Refused);
            assert!(lib.writes.lock().await.is_empty());
        }

        // Step (7): Revoked before body, before write, and before answer.
        // 7a: Before body (revoked right after pairing before sending framed write).
        let device_id = client.identity();
        client.reconnect().await.unwrap();
        client.request(&Request::Identities {}).await.unwrap();
        {
            server
                .state
                .lock()
                .await
                .registry
                .disconnect(&device_id)
                .unwrap();
            let hdr = serde_json::to_vec(&serde_json::json!({
                "op": "write_state",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "sent_ms": 100,
                "length": valid_body.len(),
                "sha256": valid_hash,
            }))
            .unwrap();
            let conn = client.connection_for_test().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&(hdr.len() as u32).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&hdr).await.unwrap();
            // No body sent: unauthorized check on header refuses immediately.
            let reply: Response =
                serde_json::from_slice(&recv.read_to_end(MAX_RESPONSE).await.unwrap()).unwrap();
            assert_eq!(reply, Response::Refused);
            assert!(lib.writes.lock().await.is_empty());
        }

        client.close().await;
        server.close().await;

        // 7b & 7c: Revoked before write (while body is held), and revoked before answer (while write is held).
        let hold_write = Arc::new(tokio::sync::Notify::new());
        let entered_write = Arc::new(tokio::sync::Notify::new());
        let (server, mut client, lib, _dir) = setup_pair(
            vec![CAPABILITY_DOCUMENT_STATE.into()],
            Some(hold_write.clone()),
            Some(entered_write.clone()),
        )
        .await;
        client.request(&Request::Identities {}).await.unwrap();
        let dev_id = client.identity();
        // 7b: Send header + partial body, wait briefly by waiting on server? No sleep:
        // send header + half body, then finish after disconnect? Wait: server only checks
        // authorized before Library::write once the full body arrives; if we hold the second
        // byte, disconnect registry, then send the rest of the body, server must refuse before write!
        {
            let body = br#"[{"id":"1","op":"delete","path":["a"],"entered_ms":1}]"#;
            let hash = sha256_hex(&Sha256::digest(body));
            let hdr = serde_json::to_vec(&serde_json::json!({
                "op": "write_state",
                "identity": "id-1",
                "source": "local",
                "document_id": "doc-1",
                "sent_ms": 100,
                "length": body.len(),
                "sha256": hash,
            }))
            .unwrap();
            let conn = client.connection_for_test().unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&(hdr.len() as u32).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&hdr).await.unwrap();
            send.write_all(&body[..10]).await.unwrap();
            // Revoke in registry while body is incomplete.
            server
                .state
                .lock()
                .await
                .registry
                .disconnect(&dev_id)
                .unwrap();
            send.write_all(&body[10..]).await.unwrap();
            send.finish().unwrap();
            let reply: Response =
                serde_json::from_slice(&recv.read_to_end(MAX_RESPONSE).await.unwrap()).unwrap();
            assert_eq!(reply, Response::Refused);
            assert!(
                lib.writes.lock().await.is_empty(),
                "revoked mid-body must not reach Library::write"
            );
        }
        client.close().await;
        server.close().await;

        // 7c: Revoked during Library::write -> Library::write runs, answer is Refused, never outcomes.
        let (server, mut client, lib, _dir) = setup_pair(
            vec![CAPABILITY_DOCUMENT_STATE.into()],
            Some(hold_write.clone()),
            Some(entered_write.clone()),
        )
        .await;
        client.request(&Request::Identities {}).await.unwrap();
        let dev_id = client.identity();
        let write_task = tokio::spawn(async move {
            let res = client
                .write_state(
                    "id-1",
                    Source::Local,
                    "doc-1",
                    vec![WriteOperation {
                        id: "1".into(),
                        op: StateOp::Delete,
                        path: vec!["a".into()],
                        value: None,
                        entered_ms: 1,
                    }],
                )
                .await;
            (client, res)
        });
        entered_write.notified().await;
        server
            .state
            .lock()
            .await
            .registry
            .disconnect(&dev_id)
            .unwrap();
        hold_write.notify_one();
        let (mut client, res) = write_task.await.unwrap();
        assert_eq!(res.unwrap(), Response::Refused);
        assert_eq!(lib.writes.lock().await.len(), 1);
        client.close().await;
        server.close().await;
    }

    #[tokio::test]
    async fn ut_pap_1156_conversation_transport_framing_auth_and_capability() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: a computer without document_conversation_v1 receives conversation requests, a hash mismatch reaches Library::send_conversation, or an unauthorized device can stop or send.
        struct ConvLib {
            capable: bool,
            sends: tokio::sync::Mutex<Vec<ConversationSendRequest>>,
            stops: tokio::sync::Mutex<Vec<ConversationStopRequest>>,
        }
        #[async_trait::async_trait]
        impl Library for ConvLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: if self.capable {
                            vec![CAPABILITY_DOCUMENT_CONVERSATION.into()]
                        } else {
                            vec![]
                        },
                    }),
                    Request::ConversationRead {
                        identity,
                        source,
                        document_id,
                        ..
                    } => Ok(Response::Conversation {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        entries: vec![],
                        total_entries: 0,
                        next_offset: None,
                        sources: vec![],
                        reviews: vec![],
                        live: None,
                        writable: true,
                        read_only_reason: None,
                        model_ready: true,
                        model_label: Some("Gemini 4".into()),
                        active_thinking: None,
                        model_unavailable_reason: None,
                        document_modified: "2026-12-02T10:00:00Z".into(),
                        document_etag: Some("v1:abc".into()),
                    }),
                    Request::ConversationStatus {
                        identity,
                        source,
                        document_id,
                        ..
                    } => Ok(Response::ConversationStatus {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        live: None,
                        total_entries: 0,
                        document_modified: "2026-12-02T10:00:00Z".into(),
                        document_etag: Some("v1:abc".into()),
                        writable: true,
                        read_only_reason: None,
                        model_ready: true,
                        model_unavailable_reason: None,
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn send_conversation(
                &self,
                request: ConversationSendRequest,
            ) -> Result<Response> {
                let id = request.client_message_id.clone();
                let doc = DocumentRef {
                    identity: request.identity.clone(),
                    source: request.source.clone(),
                    document_id: request.document_id.clone(),
                };
                self.sends.lock().await.push(request);
                Ok(Response::ConversationSent {
                    document: doc,
                    accepted: true,
                    turn_id: Some("turn-1".into()),
                    client_message_id: id,
                    reason: None,
                    detail: None,
                })
            }
            async fn stop_conversation(
                &self,
                request: ConversationStopRequest,
            ) -> Result<Response> {
                let doc = DocumentRef {
                    identity: request.identity.clone(),
                    source: request.source.clone(),
                    document_id: request.document_id.clone(),
                };
                self.stops.lock().await.push(request);
                Ok(Response::ConversationStopped {
                    document: doc,
                    stopped: true,
                })
            }
        }

        // Legacy computer refuses client-side before sending.
        let dir = tempfile::tempdir().unwrap();
        let legacy_lib = Arc::new(ConvLib {
            capable: false,
            sends: tokio::sync::Mutex::new(vec![]),
            stops: tokio::sync::Mutex::new(vec![]),
        });
        let legacy_srv = Server::bind(dir.path(), legacy_lib, true).await.unwrap();
        let mut phone = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let code = legacy_srv.pairing().await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        phone.request(&Request::Identities {}).await.unwrap();
        assert_eq!(
            phone
                .read_conversation("id", Source::Local, "doc", 0, None)
                .await,
            Err(Error("Desktop does not support document conversations"))
        );
        assert_eq!(
            phone
                .send_conversation(
                    "id",
                    Source::Local,
                    "doc",
                    "msg-1",
                    ConversationSendOrigin::Composer,
                    "hi"
                )
                .await,
            Err(Error("Desktop does not support document conversations"))
        );
        assert_eq!(
            phone.stop_conversation("id", Source::Local, "doc").await,
            Err(Error("Desktop does not support document conversations"))
        );
        phone.close().await;
        legacy_srv.close().await;

        // Capable computer handles round-trips, hash check, and revocation.
        let dir = tempfile::tempdir().unwrap();
        let cap_lib = Arc::new(ConvLib {
            capable: true,
            sends: tokio::sync::Mutex::new(vec![]),
            stops: tokio::sync::Mutex::new(vec![]),
        });
        let cap_srv = Server::bind(dir.path(), cap_lib.clone(), true)
            .await
            .unwrap();
        let mut phone = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let code = cap_srv.pairing().await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        phone.request(&Request::Identities {}).await.unwrap();
        assert!(phone.supports_document_conversation());
        assert!(matches!(
            phone
                .send_conversation(
                    "id",
                    Source::Local,
                    "doc",
                    "msg-1",
                    ConversationSendOrigin::DocumentScript,
                    "Submit answer"
                )
                .await
                .unwrap(),
            Response::ConversationSent { accepted: true, .. }
        ));
        assert_eq!(cap_lib.sends.lock().await.len(), 1);
        assert!(matches!(
            phone
                .stop_conversation("id", Source::Local, "doc")
                .await
                .unwrap(),
            Response::ConversationStopped { stopped: true, .. }
        ));
        assert_eq!(cap_lib.stops.lock().await.len(), 1);

        // Bad SHA-256 never reaches send_conversation.
        let bad_hdr = serde_json::to_vec(&serde_json::json!({
            "op": "conversation_send",
            "identity": "id",
            "source": "local",
            "document_id": "doc",
            "client_message_id": "msg-bad",
            "origin": "composer",
            "length": 5,
            "sha256": "00".repeat(32),
        }))
        .unwrap();
        let reply = send_raw_framed(
            &phone,
            (bad_hdr.len() as u32).to_be_bytes(),
            &bad_hdr,
            b"hello",
        )
        .await;
        assert_eq!(
            reply,
            Response::Error {
                message: "Conversation message was incomplete".into()
            }
        );
        assert_eq!(cap_lib.sends.lock().await.len(), 1);

        // Revoked device is refused.
        let dev_id = phone.identity();
        cap_srv
            .state
            .lock()
            .await
            .registry
            .disconnect(&dev_id)
            .unwrap();
        assert_eq!(
            phone
                .stop_conversation("id", Source::Local, "doc")
                .await
                .unwrap(),
            Response::Refused
        );
        assert_eq!(cap_lib.stops.lock().await.len(), 1);

        phone.close().await;
        cap_srv.close().await;
    }

    #[tokio::test]
    async fn ut_pap_1156_document_events_stream_push_concurrent_rpc_and_revocation() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // COUNTEREXAMPLE: 0x02 document event push stalls concurrent RPCs on the same connection or continues pushing after device revocation.
        use tokio::io::AsyncBufReadExt;

        struct EventsLib {
            tx: tokio::sync::broadcast::Sender<DocumentEventFrame>,
        }
        #[async_trait::async_trait]
        impl Library for EventsLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: vec![CAPABILITY_DOCUMENT_EVENTS.into()],
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn subscribe_document(
                &self,
                request: SubscribeDocumentRequest,
            ) -> Result<tokio::sync::mpsc::Receiver<DocumentEventFrame>> {
                let mut rx = self.tx.subscribe();
                let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);
                let stale = request.known_sha256.as_deref() == Some("stale-sha");
                tokio::spawn(async move {
                    if stale {
                        let _ = out_tx
                            .send(DocumentEventFrame {
                                event: "document_changed".into(),
                                identity: request.identity,
                                source: request.source,
                                document_id: request.document_id,
                                sha256: Some("fresh-sha".into()),
                                modified: None,
                            })
                            .await;
                    }
                    while let Ok(frame) = rx.recv().await {
                        if out_tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                });
                Ok(out_rx)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let srv = Server::bind(dir.path(), Arc::new(EventsLib { tx: tx.clone() }), true)
            .await
            .unwrap();
        let mut phone = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let code = srv.pairing().await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        phone.request(&Request::Identities {}).await.unwrap();
        assert!(phone.supports_document_events());

        let conn = phone.connection_for_test().unwrap();
        let (_watch_send, mut watch_recv) = Client::open_document_events(
            &conn,
            &SubscribeDocumentRequest {
                identity: "id-a".into(),
                source: Source::Local,
                document_id: "doc-1".into(),
                known_sha256: Some("stale-sha".into()),
            },
        )
        .await
        .unwrap();

        // Catch-up frame arrives immediately for stale known_sha256.
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(3), watch_recv.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let catchup: DocumentEventFrame = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(catchup.event, "document_changed");
        assert_eq!(catchup.sha256.as_deref(), Some("fresh-sha"));

        // Concurrent Identities RPC succeeds while watch stream stays open.
        assert!(matches!(
            phone.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));

        // Live push frame arrives when server publishes without polling.
        tx.send(DocumentEventFrame {
            event: "state_changed".into(),
            identity: "id-a".into(),
            source: Source::Local,
            document_id: "doc-1".into(),
            sha256: Some("next-sha".into()),
            modified: None,
        })
        .unwrap();
        line.clear();
        tokio::time::timeout(Duration::from_secs(3), watch_recv.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let pushed: DocumentEventFrame = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(pushed.event, "state_changed");
        assert_eq!(pushed.sha256.as_deref(), Some("next-sha"));

        // Revocation terminates the stream with `refused`.
        let dev_id = phone.identity();
        srv.state.lock().await.registry.disconnect(&dev_id).unwrap();
        let _ = tx.send(DocumentEventFrame {
            event: "document_changed".into(),
            identity: "id-a".into(),
            source: Source::Local,
            document_id: "doc-1".into(),
            sha256: Some("after-revoke".into()),
            modified: None,
        });
        line.clear();
        tokio::time::timeout(Duration::from_secs(3), watch_recv.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let revoked: DocumentEventFrame = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(revoked.event, "refused");

        phone.close().await;
        srv.close().await;
    }

    #[tokio::test]
    async fn ut_pap_1156_event_stream_preauth_cap_and_framed_auth() {
        // CONFORMANCE: REQ-PAP-277 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: an unpaired peer keeps a connection open or spawns event tasks via 0x02 / allocates framed headers via 0x00, or an authorized peer opens unbounded 0x02 event streams per connection.
        use tokio::io::AsyncWriteExt;

        struct EventsLib {
            tx: tokio::sync::broadcast::Sender<DocumentEventFrame>,
        }
        #[async_trait::async_trait]
        impl Library for EventsLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: vec![CAPABILITY_DOCUMENT_EVENTS.into()],
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn subscribe_document(
                &self,
                _request: SubscribeDocumentRequest,
            ) -> Result<tokio::sync::mpsc::Receiver<DocumentEventFrame>> {
                let mut rx = self.tx.subscribe();
                let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);
                tokio::spawn(async move {
                    while let Ok(frame) = rx.recv().await {
                        if out_tx.send(frame).await.is_err() {
                            break;
                        }
                    }
                });
                Ok(out_rx)
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let (tx, _) = tokio::sync::broadcast::channel(16);
        let srv = Server::bind(dir.path(), Arc::new(EventsLib { tx: tx.clone() }), true)
            .await
            .unwrap();
        let code = srv.pairing().await.unwrap();

        // 1. Unpaired peer sending 0x02 (without even a full header) is refused and disconnected immediately.
        let mut rogue = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        rogue.connect(&code.host).await.unwrap();
        let rogue_conn = rogue.connection_for_test().unwrap();
        let (mut r_send, _r_recv) = rogue_conn.open_bi().await.unwrap();
        r_send.write_all(&[STREAM_EVENTS_PREFIX]).await.unwrap();
        r_send.flush().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), rogue_conn.closed())
            .await
            .expect(
                "unpaired 0x02 peer must be disconnected promptly without stalling on header read",
            );
        rogue.close().await;

        // 2. Unpaired peer sending 0x00 framed length prefix is refused promptly before header read/allocation.
        let mut framed_rogue = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        framed_rogue.connect(&code.host).await.unwrap();
        let f_conn = framed_rogue.connection_for_test().unwrap();
        let (mut f_send, mut f_recv) = f_conn.open_bi().await.unwrap();
        f_send.write_all(&[0x00, 0x00, 0x00, 0x20]).await.unwrap();
        f_send.flush().await.unwrap();
        let resp_bytes =
            tokio::time::timeout(Duration::from_secs(2), f_recv.read_to_end(MAX_RESPONSE))
                .await
                .expect("unpaired 0x00 framed peer must not stall waiting for header body")
                .unwrap();
        let resp: Response = serde_json::from_slice(&resp_bytes).unwrap();
        assert!(matches!(resp, Response::Refused));
        framed_rogue.close().await;

        // 3. Authorized peer is capped at MAX_EVENTS_PER_CONNECTION (8) concurrent event streams,
        // without blocking concurrent RPCs.
        let mut phone = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        assert!(matches!(
            phone.pair(&code, "Phone").await.unwrap(),
            Response::Paired { .. }
        ));
        let conn = phone.connection_for_test().unwrap();
        let mut active = Vec::new();
        for i in 0..8usize {
            let pair = Client::open_document_events(
                &conn,
                &SubscribeDocumentRequest {
                    identity: "id-a".into(),
                    source: Source::Local,
                    document_id: format!("doc-{i}"),
                    known_sha256: None,
                },
            )
            .await
            .unwrap();
            active.push(pair);
        }

        // 9th concurrent stream must be rejected promptly rather than spawning unbounded tasks.
        let ninth = tokio::time::timeout(
            Duration::from_secs(2),
            Client::open_document_events(
                &conn,
                &SubscribeDocumentRequest {
                    identity: "id-a".into(),
                    source: Source::Local,
                    document_id: "doc-overflow".into(),
                    known_sha256: None,
                },
            ),
        )
        .await
        .expect("9th event stream must fail promptly");
        assert!(
            ninth.is_err(),
            "exceeding MAX_EVENTS_PER_CONNECTION must fail"
        );

        // Concurrent RPC still succeeds while at cap.
        assert!(matches!(
            phone.request(&Request::Identities {}).await.unwrap(),
            Response::Identities { .. }
        ));

        // Dropping one active stream releases a permit cleanly for a new subscription.
        let released = srv.event_slot_released.notified();
        let (mut s0, r0) = active.pop().unwrap();
        let _ = s0.finish();
        drop((s0, r0));
        tokio::time::timeout(Duration::from_secs(2), released)
            .await
            .expect("closing an event stream releases its permit cleanly");
        let replacement = Client::open_document_events(
            &conn,
            &SubscribeDocumentRequest {
                identity: "id-a".into(),
                source: Source::Local,
                document_id: "doc-replacement".into(),
                known_sha256: None,
            },
        )
        .await;
        assert!(
            replacement.is_ok(),
            "freed slot must allow a replacement watch stream"
        );
        drop(replacement);
        drop(active);
        phone.close().await;
        srv.close().await;
    }

    #[tokio::test]
    async fn ut_pap_500_companion_connect_rejects_private_relay_before_dial() {
        let mut client = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let host = Host {
            endpoint: client.endpoint.id().to_string(),
            ips: vec!["127.0.0.1:4433".parse().unwrap()],
            relay: Some("https://127.0.0.1:3340".into()),
        };
        assert!(client.connect(&host).await.is_err());
        assert!(
            validate_companion_relay_resolved("https://169.254.169.254:443")
                .await
                .is_err()
        );
        client.close().await;
    }

    #[tokio::test]
    async fn ut_pap_1156_bounded_event_line_rejects_oversized_frame() {
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: open_document_events buffers an unbounded NDJSON line above MAX_EVENT_LINE_BYTES (16 KiB).
        let srv = Endpoint::builder(presets::Minimal)
            .crypto_provider(pq_crypto_provider())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let addr = srv.addr();
        let srv_task = tokio::spawn(async move {
            let incoming = srv.accept().await.unwrap();
            let conn = incoming.await.unwrap();
            let (_send, mut recv) = conn.accept_bi().await.unwrap();
            let mut prefix = [0u8; 1];
            recv.read_exact(&mut prefix).await.unwrap();
            let mut len_buf = [0u8; 4];
            recv.read_exact(&mut len_buf).await.unwrap();
            let len = u32::from_be_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            recv.read_exact(&mut body).await.unwrap();
            let oversized = serde_json::json!({
                "event": "subscribed",
                "identity": "id-a",
                "source": "local",
                "document_id": "doc-1",
                "sha256": "a".repeat(17 * 1024),
            });
            let mut line = serde_json::to_vec(&oversized).unwrap();
            line.push(b'\n');
            let mut send = _send;
            send.write_all(&line).await.unwrap();
            let _ = send.finish();
            tokio::time::sleep(Duration::from_millis(200)).await;
            conn.close(0u32.into(), b"done");
            srv.close().await;
        });

        let mut client = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        let conn = client.endpoint.connect(addr, ALPN).await.unwrap();
        let res = Client::open_document_events(
            &conn,
            &SubscribeDocumentRequest {
                identity: "id-a".into(),
                source: Source::Local,
                document_id: "doc-1".into(),
                known_sha256: None,
            },
        )
        .await;
        assert!(
            res.is_err(),
            "open_document_events must reject NDJSON header lines larger than 16 KiB"
        );
        client.close().await;
        let _ = srv_task.await;
    }

    #[tokio::test]
    async fn it_pap_412_companion_negotiates_x25519mlkem768() {
        // CONFORMANCE: REQ-PAP-080 / IT-PAP-412
        // COUNTEREXAMPLE: iroh falls back to tls-ring or omits rustls/prefer-post-quantum,
        // causing Mobile Companion handshakes to negotiate classical-only X25519 instead of X25519MLKEM768.
        let provider = pq_crypto_provider();
        assert_eq!(
            provider.kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );

        let dir = tempfile::tempdir().unwrap();
        let server = Server::bind(
            dir.path(),
            Arc::new(super::storage_failure_tests::EmptyLibrary),
            true,
        )
        .await
        .unwrap();
        let mut client = Client::bind(&new_secret().unwrap(), true).await.unwrap();
        client.connect(&server.host()).await.unwrap();
        let conn = client.connection.as_ref().unwrap();
        let hs = conn
            .handshake_data()
            .expect("handshake data available")
            .downcast::<noq::crypto::rustls::HandshakeData>()
            .expect("rustls HandshakeData");
        assert_eq!(
            hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519MLKEM768),
            "Companion handshake must negotiate hybrid X25519MLKEM768"
        );
        client.close().await;

        // Counterexample: a classical-only X25519 client negotiates X25519 and is rejected by the PQ check.
        let mut classical = rustls::crypto::aws_lc_rs::default_provider();
        classical.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        let classical_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(Arc::new(classical))
            .bind()
            .await
            .unwrap();
        let host_id: iroh::EndpointId = server.host().endpoint.parse().unwrap();
        let mut addr = iroh::EndpointAddr::new(host_id);
        for ip in server.host().ips {
            addr = addr.with_ip_addr(ip);
        }
        let classical_conn = classical_ep.connect(addr, ALPN).await.unwrap();
        let classical_hs = classical_conn
            .handshake_data()
            .expect("classical handshake data")
            .downcast::<noq::crypto::rustls::HandshakeData>()
            .expect("rustls HandshakeData");
        assert_eq!(
            classical_hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519)
        );
        assert_ne!(
            classical_hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
        classical_conn.close(0u32.into(), b"done");
        classical_ep.close().await;
    }
}
