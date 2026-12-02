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
/// Issue #1675 / DET-PAP-272: a streamed document fails only when no bytes
/// move for this long; there is no limit on the whole transfer.
pub const STREAM_STALL: Duration = Duration::from_secs(30);
/// The desktop's 60-second library read plus margin for the header frame.
const STREAM_HEADER: Duration = Duration::from_secs(75);
const STREAM_CHUNK: usize = 64 * 1024;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, Semaphore};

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
    unauthorized_idle_ms: AtomicU64,
    stream_stall_ms: AtomicU64,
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
            unauthorized_idle_ms: AtomicU64::new(UNAUTHORIZED_IDLE.as_millis() as u64),
            stream_stall_ms: AtomicU64::new(STREAM_STALL.as_millis() as u64),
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
        // Direct addresses do not require an internet-dependent online() wait.
        for _ in 0..30 {
            if !self.host().ips.is_empty() {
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

    async fn serve(&self, connection: Connection) {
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
            let bytes =
                tokio::time::timeout(Duration::from_secs(15), recv.read_to_end(MAX_REQUEST)).await;
            let Ok(Ok(bytes)) = bytes else {
                connection.close(1u32.into(), b"refused");
                break;
            };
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
    host: Option<Host>,
    stream_stall: Duration,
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
            .secret_key(secret_key(secret)?)
            .bind()
            .await
            .map_err(|_| Error("Cannot start phone transport"))?;
        Ok(Self {
            endpoint,
            connection: None,
            host: None,
            stream_stall: STREAM_STALL,
        })
    }
    pub fn identity(&self) -> String {
        self.endpoint.id().to_string()
    }
    pub async fn connect(&mut self, host: &Host) -> Result<()> {
        self.disconnect();
        let conn = tokio::time::timeout(
            Duration::from_secs(15),
            self.endpoint.connect(host.address()?, ALPN),
        )
        .await
        .map_err(|_| Error("Desktop connection timed out"))?
        .map_err(|_| Error("Desktop is disconnected or unreachable"))?;
        self.connection = Some(conn);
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
        tokio::time::timeout(Duration::from_secs(60), operation)
            .await
            .map_err(|_| Error("Desktop request timed out"))?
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
    pub fn disconnect(&mut self) {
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
    struct EmptyLibrary;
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
        let server = Server::bind(dir.path(), Arc::new(EmptyLibrary), true)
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
        let server = Server::bind(dir.path(), Arc::new(EmptyLibrary), true)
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
