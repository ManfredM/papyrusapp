//! Peer endpoint lifecycle, admission dispatch, delivery, and connection control.

use futures::FutureExt;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

use std::net::SocketAddr;
use std::time::Duration;

use iroh::{endpoint::presets, Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};

use crate::consent::{Admission, ConsentOrigin, ConsentStore, SignedInvitation};
use crate::key_leases::{
    allow_loopback_endpoint_for_tests, now_ms, unseal_grant_for_identity, BorrowedKeyLease,
    KeyLeaseStatus, KeyLeaseStore,
};
use crate::ledger::identity::{verify_xwing_key_attestation, NodeIdentity, XWingKeyAttestation};
use crate::ledger::PeerIntroduction;
use crate::p2p::{OutboundEvidence, PeerStore, ReceivedArtifact};
use crate::reviews::{ReviewStore, MAX_REVIEW_BYTES, REVIEW_ALPN};

use super::node::{ArrivalNotify, P2pNode};
use super::protocol::{
    decode_frame, encode_frame, Ack, ConnectAck, ConnectRequest, KeyLeasePeerAck,
    KeyLeasePeerMessage, P2pError, ReviewAck, ALPN, CONNECT_ALPN, INTRODUCTION_VERSION,
    KEY_LEASE_ALPN, MAX_ACK_BYTES, MAX_ARTIFACT_BYTES, MAX_CONNECT_ACK_BYTES, MAX_CONNECT_BYTES,
    MAX_KEY_LEASE_ACK_BYTES, MAX_KEY_LEASE_BYTES, PROTOCOL, REFUSED_CODE, REFUSED_DETAIL,
    REFUSED_REASON,
};

/// Maximum concurrent inbound P2P connection tasks (issue #2013).
const MAX_INBOUND_CONNECTIONS: usize = 64;
/// Maximum time allowed for an inbound iroh handshake + ALPN negotiation (issue #2013).
const INBOUND_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum time allowed to receive a connection-control request on `CONNECT_ALPN` (issue #2013).
const CONNECT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum time allowed to resolve a peer relay hostname before dialing (issue #2013).
const RELAY_DNS_TIMEOUT: Duration = Duration::from_secs(5);

/// REQ-PAP-011 / issue #1004: a loopback relay for the offline system suite.
/// Set once by bootstrap only under `--test-provider-environment`; a normal
/// launch never sets it and keeps the public n0 relay and discovery.
static TEST_RELAY: std::sync::OnceLock<RelayUrl> = std::sync::OnceLock::new();
/// The suite's stand-in for n0 discovery: each bound endpoint publishes its id
/// here, and only published ids are dialled through the test relay. A
/// never-published endpoint then fails at once, as it does on the real network.
static TEST_DIRECTORY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Route every network endpoint of this process through `url` instead of n0,
/// publishing and resolving endpoint ids through `directory`. Callers must only
/// do this under `--test-provider-environment`.
pub fn use_test_relay(url: &str, directory: &std::path::Path) -> Result<(), String> {
    let url: RelayUrl = url
        .parse()
        .map_err(|error| format!("invalid test relay URL {url}: {error}"))?;
    if TEST_RELAY.set(url).is_ok() && TEST_DIRECTORY.set(directory.to_path_buf()).is_ok() {
        Ok(())
    } else {
        Err("the test relay is already set".into())
    }
}

fn publish_test_endpoint(id: EndpointId) {
    if TEST_RELAY.get().is_none() {
        return;
    }
    if let Some(directory) = TEST_DIRECTORY.get() {
        let _ = std::fs::create_dir_all(directory);
        let _ = std::fs::write(directory.join(id.to_string()), b"");
    }
}

fn test_endpoint_published(id: &EndpointId) -> bool {
    TEST_DIRECTORY
        .get()
        .is_some_and(|directory| directory.join(id.to_string()).is_file())
}

/// The network builder: n0 in the product, the loopback relay in the suite.
fn network_builder() -> iroh::endpoint::Builder {
    match TEST_RELAY.get() {
        Some(url) => Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Custom(iroh::RelayMap::from(url.clone()))),
        None => Endpoint::builder(presets::N0),
    }
}

/// Without discovery, a peer known only by endpoint id is reached through the
/// one shared test relay, which routes by id (issue #1004).
fn with_test_relay(addr: EndpointAddr) -> EndpointAddr {
    let published = test_endpoint_published(&addr.id);
    relay_fallback(addr, TEST_RELAY.get(), published)
}

fn relay_fallback(addr: EndpointAddr, relay: Option<&RelayUrl>, published: bool) -> EndpointAddr {
    match relay {
        Some(url) if published && addr.relay_urls().next().is_none() => {
            addr.with_relay_url(url.clone())
        }
        _ => addr,
    }
}

impl P2pNode {
    pub async fn bind(identity: &NodeIdentity, data_dir: &Path) -> Result<Self, P2pError> {
        Self::bind_with_builder(identity, data_dir, network_builder(), None, true, false).await
    }

    /// Bind with an arrival hook, for endpoints supervised across identity
    /// profiles (DET-PAP-113).
    pub async fn bind_notified(
        identity: &NodeIdentity,
        data_dir: &Path,
        notify: ArrivalNotify,
    ) -> Result<Self, P2pError> {
        Self::bind_with_builder(
            identity,
            data_dir,
            network_builder(),
            Some(notify),
            true,
            false,
        )
        .await
    }

    /// Deterministic local-only endpoint for the real two-node transport test.
    #[doc(hidden)]
    pub async fn bind_local(identity: &NodeIdentity, data_dir: &Path) -> Result<Self, P2pError> {
        Self::bind_with_builder(
            identity,
            data_dir,
            Endpoint::builder(presets::Minimal),
            None,
            false,
            false,
        )
        .await
    }

    /// Local-only variant of [`P2pNode::bind_notified`], for supervisor tests.
    #[doc(hidden)]
    pub async fn bind_local_notified(
        identity: &NodeIdentity,
        data_dir: &Path,
        notify: ArrivalNotify,
    ) -> Result<Self, P2pError> {
        Self::bind_with_builder(
            identity,
            data_dir,
            Endpoint::builder(presets::Minimal),
            Some(notify),
            false,
            false,
        )
        .await
    }

    /// REQ-PAP-346: local runtime readiness does not depend on relay discovery.
    pub(crate) async fn bind_runtime(
        identity: &NodeIdentity,
        data_dir: &Path,
        notify: Option<ArrivalNotify>,
        local_only: bool,
    ) -> Result<Self, P2pError> {
        let builder = if local_only {
            Endpoint::builder(presets::Minimal)
        } else {
            network_builder()
        };
        Self::bind_with_builder(identity, data_dir, builder, notify, !local_only, true).await
    }

    async fn bind_with_builder(
        identity: &NodeIdentity,
        data_dir: &Path,
        builder: iroh::endpoint::Builder,
        notify: Option<ArrivalNotify>,
        wait_relay: bool,
        defer_readiness: bool,
    ) -> Result<Self, P2pError> {
        let secret = SecretKey::from_bytes(&identity.secret_seed());
        if secret.public().to_string() != identity.fingerprint() {
            return Err(P2pError::Invalid(
                "iroh endpoint key differs from signing identity".into(),
            ));
        }
        let endpoint = builder
            .crypto_provider(papyrus_companion::transport::pq_crypto_provider())
            .secret_key(secret)
            .alpns(vec![
                ALPN.to_vec(),
                REVIEW_ALPN.to_vec(),
                CONNECT_ALPN.to_vec(),
                KEY_LEASE_ALPN.to_vec(),
            ])
            .bind()
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        publish_test_endpoint(endpoint.id());
        // N0 endpoints need a home relay (and published paths) before a
        // stranger can dial them from an invitation. Local-only tests use
        // Minimal and skip this wait (DET-PAP-211, issue #524).
        if !defer_readiness {
            let _ = wait_for_addressable(&endpoint, wait_relay).await;
        }
        let xwing_attestation = Arc::new(
            identity
                .xwing_key_attestation()
                .map_err(|e| P2pError::Invalid(e.to_string()))?,
        );
        let node = Self {
            endpoint,
            wait_relay,
            drain: Default::default(),
            store: PeerStore::new(data_dir.to_path_buf())?,
            reviews: ReviewStore::new(data_dir)
                .map_err(|error| P2pError::Invalid(error.to_string()))?,
            consent: ConsentStore::new(data_dir.to_path_buf())
                .map_err(|error| P2pError::Invalid(error.to_string()))?,
            key_leases: Arc::new(KeyLeaseStore::open(data_dir)),
            identity_seed: Arc::new(zeroize::Zeroizing::new(identity.secret_seed())),
            xwing_attestation,
            accept_requests: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            notify,
        };
        node.spawn_accept_loop();
        Ok(node)
    }

    pub fn consent(&self) -> &ConsentStore {
        &self.consent
    }

    /// Whether unknown identities may knock. Off unless the user opens it.
    pub fn accept_requests(&self) -> bool {
        self.accept_requests
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn set_accept_requests(&self, enabled: bool) {
        self.accept_requests
            .store(enabled, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn introduction(&self) -> PeerIntroduction {
        PeerIntroduction {
            version: INTRODUCTION_VERSION,
            protocol: PROTOCOL.to_string(),
            endpoint: self.endpoint.id().to_string(),
        }
    }

    pub fn endpoint_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    /// Close the transport endpoint. After this the accept loop drains and the
    /// node identity is no longer reachable; used when another identity
    /// profile becomes active (DET-PAP-060).
    fn close_future(&self) -> futures::future::Shared<futures::future::BoxFuture<'static, ()>> {
        self.drain
            .get_or_init(|| {
                let endpoint = self.endpoint.clone();
                async move { endpoint.close().await }.boxed().shared()
            })
            .clone()
    }

    pub async fn shutdown(&self) {
        self.close_future().await;
    }

    /// REQ-PAP-346: the first poll closes QUIC admission and connections before
    /// iroh waits for peer acknowledgements. Retain and finish that same future.
    pub(crate) fn begin_shutdown(&self) {
        let drain = self.close_future();
        if drain.clone().now_or_never().is_none() {
            tokio::spawn(drain);
        }
    }
    pub fn store(&self) -> &PeerStore {
        &self.store
    }

    pub fn reviews(&self) -> &ReviewStore {
        &self.reviews
    }

    fn spawn_accept_loop(&self) {
        let endpoint = self.endpoint.clone();
        let store = self.store.clone();
        let reviews = self.reviews.clone();
        let consent = self.consent.clone();
        let key_leases = self.key_leases.clone();
        let identity_seed = self.identity_seed.clone();
        let xwing_attestation = self.xwing_attestation.clone();
        let accept_requests = self.accept_requests.clone();
        let notify = self.notify.clone();
        let local_identity = self.endpoint.id().to_string();
        let inbound_slots = Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND_CONNECTIONS));
        tokio::spawn(async move {
            while let Some(incoming) = endpoint.accept().await {
                let Ok(permit) = inbound_slots.clone().try_acquire_owned() else {
                    drop(incoming);
                    continue;
                };
                let store = store.clone();
                let reviews = reviews.clone();
                let consent = consent.clone();
                let key_leases = key_leases.clone();
                let identity_seed = identity_seed.clone();
                let xwing_attestation = xwing_attestation.clone();
                let accept_requests = accept_requests.clone();
                let notify = notify.clone();
                let local_identity = local_identity.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let accept_fut = async {
                        let mut connecting = incoming.accept().ok()?;
                        let alpn = connecting.alpn().await.ok()?;
                        let connection = connecting.await.ok()?;
                        Some((alpn, connection))
                    };
                    let Some((alpn, connection)) =
                        tokio::time::timeout(INBOUND_HANDSHAKE_TIMEOUT, accept_fut)
                            .await
                            .ok()
                            .flatten()
                    else {
                        return;
                    };
                    let remote = connection.remote_id();

                    // The admission gate (DET-PAP-119). This is the earliest
                    // point at which the remote *identity* exists — iroh's
                    // pre-handshake filter sees only an address — and it still
                    // precedes `accept_bi()`, so a refused sender transfers no
                    // payload byte. ALPN dispatch happens only on the far side,
                    // so a protocol added later is unreachable from an
                    // unconsented identity rather than admitted by omission.
                    // REQ-PAP-143 first, then REQ-PAP-144: one blocklist —
                    // the peer registry's, which also detaches the saved peer —
                    // consulted before consent is looked at, so no ordering of
                    // user actions can leave a blocked identity admitted.
                    let remote_id = remote.to_string();
                    let admission = match store.is_blocked_checked(&remote_id) {
                        Ok(true) => Admission::Blocked,
                        Ok(false) => consent.admit(&remote_id).unwrap_or(Admission::Unknown),
                        // Unreadable blocklist: refuse. Admitting on a damaged
                        // file would silently let in everyone it used to keep out.
                        Err(_) => Admission::Blocked,
                    };
                    match admission {
                        Admission::Consented if alpn != CONNECT_ALPN => {}
                        // Every control-channel connection is handled, blocked
                        // included, so the refusal a blocked identity sees is
                        // the handler's constant acknowledgement rather than a
                        // transport-level close — otherwise the two cases are
                        // trivially distinguishable from outside. The store
                        // refuses a blocked redemption and a blocked request on
                        // its own, so nothing is granted by routing here.
                        _ if alpn == CONNECT_ALPN => {
                            handle_connect(
                                connection,
                                &consent,
                                &store,
                                &local_identity,
                                &remote.to_string(),
                                accept_requests.load(std::sync::atomic::Ordering::SeqCst),
                                Some(&xwing_attestation),
                            )
                            .await;
                            return;
                        }
                        Admission::Consented | Admission::Unknown | Admission::Blocked => {
                            refuse(&connection);
                            return;
                        }
                    }

                    let (mut send, mut recv) = match connection.accept_bi().await {
                        Ok(value) => value,
                        Err(_) => return,
                    };
                    if alpn == ALPN {
                        let result = match recv.read_to_end(MAX_ARTIFACT_BYTES + 8).await {
                            Ok(framed) => decode_frame(&framed)
                                .and_then(|artifact| store.accept_received(artifact, &remote)),
                            Err(e) => Err(P2pError::Network(e.to_string())),
                        };
                        // The arrival hook fires before the acknowledgement,
                        // so a sender's completed send implies the observer
                        // saw the arrival (DET-PAP-113).
                        if result.is_ok() {
                            if let Some(notify) = notify.as_ref() {
                                notify();
                            }
                        }
                        let ack = match result {
                            Ok(received) => Ack {
                                ok: true,
                                detail: "verified artifact stored".into(),
                                received: Some(received),
                            },
                            Err(e) => Ack {
                                ok: false,
                                detail: e.to_string(),
                                received: None,
                            },
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ack) {
                            let _ = send.write_all(&bytes).await;
                        }
                        let _ = send.finish();
                        let _ = send.stopped().await;
                        connection.close(0u32.into(), b"artifact acknowledged");
                    } else if alpn == REVIEW_ALPN {
                        let result = match recv.read_to_end(MAX_REVIEW_BYTES + 1).await {
                            Ok(bytes) if bytes.len() <= MAX_REVIEW_BYTES => reviews
                                .accept_received(&bytes, &remote.to_string(), &local_identity)
                                .map_err(|error| P2pError::Invalid(error.to_string())),
                            Ok(_) => Err(P2pError::Invalid(
                                "review envelope exceeds the 1 MiB limit".into(),
                            )),
                            Err(error) => Err(P2pError::Network(error.to_string())),
                        };
                        let ack = match result {
                            Ok(received) => ReviewAck {
                                ok: true,
                                detail: "verified review stored".into(),
                                envelope_id: Some(received.envelope.payload.envelope_id),
                            },
                            Err(error) => ReviewAck {
                                ok: false,
                                detail: error.to_string(),
                                envelope_id: None,
                            },
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ack) {
                            let _ = send.write_all(&bytes).await;
                        }
                        let _ = send.finish();
                        let _ = send.stopped().await;
                        connection.close(0u32.into(), b"review acknowledged");
                    } else if alpn == KEY_LEASE_ALPN {
                        let result = match recv.read_to_end(MAX_KEY_LEASE_BYTES + 1).await {
                            Ok(bytes) if bytes.len() <= MAX_KEY_LEASE_BYTES => {
                                handle_key_lease_message(
                                    &bytes,
                                    &remote.to_string(),
                                    &local_identity,
                                    &identity_seed,
                                    &xwing_attestation,
                                    &store,
                                    &key_leases,
                                )
                            }
                            Ok(_) => Err(P2pError::Invalid(
                                "key lease message exceeds 32 KiB limit".into(),
                            )),
                            Err(error) => Err(P2pError::Network(error.to_string())),
                        };
                        if result.is_ok() {
                            if let Some(notify) = notify.as_ref() {
                                notify();
                            }
                        }
                        let ack = match result {
                            Ok((detail, ack_attestation)) => KeyLeasePeerAck {
                                ok: true,
                                detail,
                                xwing_attestation: ack_attestation,
                            },
                            Err(error) => KeyLeasePeerAck {
                                ok: false,
                                detail: error.to_string(),
                                xwing_attestation: None,
                            },
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ack) {
                            let _ = send.write_all(&bytes).await;
                        }
                        let _ = send.finish();
                        let _ = send.stopped().await;
                        connection.close(0u32.into(), b"key lease acknowledged");
                    }
                });
            }
        });
    }

    pub async fn send(
        &self,
        peer_identity: &str,
        artifact: &[u8],
    ) -> Result<ReceivedArtifact, P2pError> {
        if artifact.len() > MAX_ARTIFACT_BYTES {
            return Err(P2pError::Invalid(
                "artifact exceeds the 64 MiB limit".into(),
            ));
        }
        let peer = self.store.peer(peer_identity)?;
        if peer.send_suspended {
            return Err(P2pError::Invalid(
                "sending to this person is turned off".into(),
            ));
        }
        let addr = addr_from_endpoint_and_paths(&peer.endpoint, &peer.paths, false)?;
        self.send_to_addr(addr, artifact).await
    }

    #[doc(hidden)]
    pub async fn send_to_addr(
        &self,
        addr: EndpointAddr,
        artifact: &[u8],
    ) -> Result<ReceivedArtifact, P2pError> {
        if artifact.len() > MAX_ARTIFACT_BYTES {
            return Err(P2pError::Invalid(
                "artifact exceeds the 64 MiB limit".into(),
            ));
        }
        let addr = with_test_relay(addr);
        validate_endpoint_relays(&addr).await?;
        let connection = self
            .endpoint
            .connect(addr, ALPN)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        let framed = encode_frame(artifact);
        send.write_all(&framed)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        send.finish()
            .map_err(|e| P2pError::Network(e.to_string()))?;
        let response = recv
            .read_to_end(MAX_CONNECT_ACK_BYTES)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        connection.close(0u32.into(), b"artifact delivered");
        let ack: Ack = serde_json::from_slice(&response)?;
        if !ack.ok {
            return Err(P2pError::Invalid(ack.detail));
        }
        ack.received
            .ok_or_else(|| P2pError::Invalid("peer acknowledgement omitted receipt".into()))
    }

    /// REQ-PAP-078 / DET-PAP-048: direct authenticated review delivery under a
    /// separate ALPN. The peer is still addressed by complete fingerprint.
    pub async fn send_review(
        &self,
        peer_identity: &str,
        envelope: &[u8],
    ) -> Result<String, P2pError> {
        if envelope.len() > MAX_REVIEW_BYTES {
            return Err(P2pError::Invalid(
                "review envelope exceeds the 1 MiB limit".into(),
            ));
        }
        let peer = self.store.peer(peer_identity)?;
        let endpoint_id = EndpointId::from_str(&peer.endpoint).map_err(|error| {
            P2pError::Invalid(format!("saved peer endpoint is invalid: {error}"))
        })?;
        self.send_review_to_addr(endpoint_id.into(), envelope).await
    }

    #[doc(hidden)]
    pub async fn send_review_to_addr(
        &self,
        addr: EndpointAddr,
        envelope: &[u8],
    ) -> Result<String, P2pError> {
        if envelope.len() > MAX_REVIEW_BYTES {
            return Err(P2pError::Invalid(
                "review envelope exceeds the 1 MiB limit".into(),
            ));
        }
        let addr = with_test_relay(addr);
        validate_endpoint_relays(&addr).await?;
        let connection = self
            .endpoint
            .connect(addr, REVIEW_ALPN)
            .await
            .map_err(|error| P2pError::Network(error.to_string()))?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|error| P2pError::Network(error.to_string()))?;
        send.write_all(envelope)
            .await
            .map_err(|error| P2pError::Network(error.to_string()))?;
        send.finish()
            .map_err(|error| P2pError::Network(error.to_string()))?;
        let response = recv
            .read_to_end(MAX_ACK_BYTES)
            .await
            .map_err(|error| P2pError::Network(error.to_string()))?;
        connection.close(0u32.into(), b"review delivered");
        let ack: ReviewAck = serde_json::from_slice(&response)?;
        if !ack.ok {
            return Err(P2pError::Invalid(ack.detail));
        }
        ack.envelope_id
            .ok_or_else(|| P2pError::Invalid("peer acknowledgement omitted review id".into()))
    }

    /// Best-effort direct E2E delivery of `KeyLeasePeerMessage` (`Offer` carrying
    /// sealed `Share_P2P` or `Revoked` notice) over consented `KEY_LEASE_ALPN`.
    pub async fn send_key_lease_message(
        &self,
        peer_identity: &str,
        message: &KeyLeasePeerMessage,
    ) -> Result<KeyLeasePeerAck, P2pError> {
        let peer = self.store.peer(peer_identity)?;
        let addr = addr_from_endpoint_and_paths(&peer.endpoint, &peer.paths, false)?;
        self.send_key_lease_to_addr(addr, message).await
    }

    #[doc(hidden)]
    pub async fn send_key_lease_to_addr(
        &self,
        addr: EndpointAddr,
        message: &KeyLeasePeerMessage,
    ) -> Result<KeyLeasePeerAck, P2pError> {
        let payload = serde_json::to_vec(message)?;
        if payload.len() > MAX_KEY_LEASE_BYTES {
            return Err(P2pError::Invalid(
                "key lease message exceeds 32 KiB limit".into(),
            ));
        }
        let addr = with_test_relay(addr);
        validate_endpoint_relays(&addr).await?;
        let endpoint = self.endpoint.clone();
        let fut = async move {
            let connection = endpoint
                .connect(addr, KEY_LEASE_ALPN)
                .await
                .map_err(|error| P2pError::Network(error.to_string()))?;
            let (mut send, mut recv) = connection
                .open_bi()
                .await
                .map_err(|error| P2pError::Network(error.to_string()))?;
            send.write_all(&payload)
                .await
                .map_err(|error| P2pError::Network(error.to_string()))?;
            send.finish()
                .map_err(|error| P2pError::Network(error.to_string()))?;
            let response = recv
                .read_to_end(MAX_KEY_LEASE_ACK_BYTES)
                .await
                .map_err(|error| P2pError::Network(error.to_string()))?;
            connection.close(0u32.into(), b"key lease delivered");
            let ack: KeyLeasePeerAck = serde_json::from_slice(&response)?;
            if !ack.ok {
                return Err(P2pError::Invalid(ack.detail));
            }
            Ok(ack)
        };
        tokio::time::timeout(Duration::from_secs(3), fut)
            .await
            .map_err(|_| P2pError::Network("peer key-lease delivery timed out".into()))?
    }

    /// Query a consented peer over `KEY_LEASE_ALPN` for their dual-signed
    /// hybrid post-quantum `X-Wing` public key and persist it locally.
    pub async fn fetch_peer_xwing_public_key(
        &self,
        peer_identity: &str,
    ) -> Result<String, P2pError> {
        let ack = self
            .send_key_lease_message(peer_identity, &KeyLeasePeerMessage::PubKeyRequest)
            .await?;
        let att = ack.xwing_attestation.ok_or_else(|| {
            P2pError::Invalid("peer response omitted hybrid X-Wing key attestation".into())
        })?;
        let pk = verify_xwing_key_attestation(peer_identity, &att)
            .map_err(|e| P2pError::Invalid(e.to_string()))?;
        self.store
            .record_peer_xwing_public_key(peer_identity, &pk)?;
        Ok(pk)
    }

    /// Present an invitation the peer issued to us (DET-PAP-121). Always an
    /// explicit user action; never performed automatically.
    /// Use an invitation somebody gave *me*. `reciprocate` opens the return
    /// direction in the same act (REQ-PAP-150); the returned flag says whether
    /// it actually did.
    pub async fn redeem_invitation(
        &self,
        token: &SignedInvitation,
        reciprocate: bool,
    ) -> Result<bool, P2pError> {
        self.redeem_invitation_named(token, reciprocate, "").await
    }

    /// REQ-PAP-149 / DET-PAP-211: suggest this acceptor's own profile name.
    pub async fn redeem_invitation_named(
        &self,
        token: &SignedInvitation,
        reciprocate: bool,
        acceptor_name: &str,
    ) -> Result<bool, P2pError> {
        let addr =
            addr_from_endpoint_and_paths(&token.payload.endpoint, &token.payload.paths, true)?;
        self.redeem_invitation_to_addr_named(addr, token, reciprocate, acceptor_name)
            .await
    }

    /// Address-explicit redemption, for the local-only transport used by the
    /// two-node tests, which has no discovery to resolve a bare endpoint id.
    #[doc(hidden)]
    pub async fn redeem_invitation_to_addr(
        &self,
        addr: EndpointAddr,
        token: &SignedInvitation,
        reciprocate: bool,
    ) -> Result<bool, P2pError> {
        self.redeem_invitation_to_addr_named(addr, token, reciprocate, "")
            .await
    }

    async fn redeem_invitation_to_addr_named(
        &self,
        addr: EndpointAddr,
        token: &SignedInvitation,
        reciprocate: bool,
        acceptor_name: &str,
    ) -> Result<bool, P2pError> {
        let encoded = token
            .encode()
            .map_err(|e| P2pError::Invalid(e.to_string()))?;
        // An invitation that did not work is the user's own business, so unlike
        // the knock this refusal is reported (DET-PAP-141).
        let ack = self
            .send_connect(
                addr.clone(),
                &ConnectRequest::Redeem {
                    token: encoded,
                    xwing_attestation: Some((*self.xwing_attestation).clone()),
                },
            )
            .await?;
        if !ack.ok {
            return Err(P2pError::Invalid(ack.detail));
        }
        self.store.connect_peer_named(
            &token.payload.issuer,
            &token.payload.endpoint,
            &crate::consent::usable_suggested_name(&token.payload.display_name),
            OutboundEvidence::Admitted,
        )?;
        if let Some(att) = ack.xwing_attestation {
            if let Ok(pk) = verify_xwing_key_attestation(&token.payload.issuer, &att) {
                let _ = self
                    .store
                    .record_peer_xwing_public_key(&token.payload.issuer, &pk);
            }
        }
        let _ = self
            .store
            .record_peer_paths(&token.payload.issuer, &token.payload.paths);
        // DD-147: Accepted is best-effort. Redeem must return once the token
        // is used; waiting on a second dial made Accept hang in the browser.
        let mut receipt = ConnectRequest::Accepted {
            invitation_id: token.payload.invitation_id.clone(),
            acceptor: self.endpoint_id(),
            name: crate::consent::usable_suggested_name(acceptor_name),
            paths: self.invitation_paths(),
            xwing_attestation: Some((*self.xwing_attestation).clone()),
        };
        let sender = self.clone();
        let receipt_addr = addr.clone();
        tokio::spawn(async move {
            let Ok(paths) = sender.ready_invitation_paths().await else {
                return;
            };
            if let ConnectRequest::Accepted {
                paths: receipt_paths,
                ..
            } = &mut receipt
            {
                *receipt_paths = paths;
            }
            let _ = tokio::time::timeout(
                Duration::from_secs(8),
                sender.send_connect(receipt_addr, &receipt),
            )
            .await;
        });
        if !reciprocate {
            return Ok(false);
        }
        // REQ-PAP-150 / DET-PAP-128: the return direction, when the user asked
        // for it. Inbound consent is held by the node that *receives*, and for
        // this direction that node is this one — so opening it is a local
        // write, not a message. Nothing is sent, and the issuer learns of it
        // only by successfully delivering later.
        //
        // Blocking outranks it (REQ-PAP-147). A damaged blocklist is an error
        // rather than a quiet "nobody is blocked", so this refuses to grant
        // rather than failing open — and the redemption itself still stands,
        // because it has already been recorded on the issuer's node and cannot
        // be recalled from here.
        if self.store.is_blocked_checked(&token.payload.issuer)? {
            return Ok(false);
        }
        self.consent
            .grant(
                &token.payload.issuer,
                ConsentOrigin::Reciprocal {
                    invitation_id: token.payload.invitation_id.clone(),
                },
            )
            .map_err(|e| P2pError::Invalid(e.to_string()))?;
        Ok(true)
    }

    /// Ask an identity to connect. Only reaches them if they have opened that
    /// door for the identity being addressed.
    pub async fn request_connection(
        &self,
        peer_fingerprint: &str,
        note: &str,
    ) -> Result<(), P2pError> {
        let paths = self
            .store
            .peer(peer_fingerprint)
            .map(|peer| peer.paths)
            .unwrap_or_default();
        let addr = addr_from_endpoint_and_paths(peer_fingerprint, &paths, false)?;
        self.request_connection_to_addr(addr, peer_fingerprint, note)
            .await
    }

    /// Address-explicit knock, for the local-only transport used by tests.
    #[doc(hidden)]
    pub async fn request_connection_to_addr(
        &self,
        addr: EndpointAddr,
        peer_fingerprint: &str,
        note: &str,
    ) -> Result<(), P2pError> {
        let ack = self
            .send_connect(
                addr,
                &ConnectRequest::Request {
                    endpoint: self.endpoint.id().to_string(),
                    note: note.to_string(),
                },
            )
            .await?;
        // REQ-PAP-078 (issue #307): the answer is not reported. The surface had
        // been printing the wire refusal verbatim — telling a sender the state
        // of a door two lines under its own promise that Papyrus cannot tell a
        // refusal from an unanswered request, in untranslated protocol
        // vocabulary. What is withheld is not replaced by a claim either: a
        // refused knock was never queued, so it stamps nothing below.
        if !ack.ok {
            return Ok(());
        }
        // DET-PAP-137: the ask happened, so the outbound direction is no longer
        // known shut — REQ-PAP-146's approval is silent, and this is the only
        // trace of the act that could have opened it. Never a claim that it
        // *was* approved. Recorded here rather than in the route so the
        // evidence follows the act itself and cannot be lost by a second
        // caller forgetting it; it stamps only an identity already in the
        // registry, because an entry means somewhere this user may send and an
        // unanswered request has made nobody that. A failure to record leaves
        // the request sent and the row at its weaker state, so it never costs
        // the user the ask.
        let _ = self.store.record_request_sent(peer_fingerprint);
        Ok(())
    }

    /// DET-PAP-141 (issue #307): returns the acknowledgement rather than turning
    /// a negative one into an error, because what a refusal *means* differs by
    /// caller. A refused knock is a fact about the recipient's door, which
    /// REQ-PAP-144 makes deliberately indistinguishable from silence; a refused
    /// redemption is the user's own invitation not working, which they must be
    /// told. A transport failure is neither, and still errors here.
    pub(crate) async fn send_connect(
        &self,
        addr: EndpointAddr,
        message: &ConnectRequest,
    ) -> Result<ConnectAck, P2pError> {
        let bytes = serde_json::to_vec(message)?;
        if bytes.len() > MAX_CONNECT_BYTES {
            return Err(P2pError::Invalid("connection message is too large".into()));
        }
        let addr = with_test_relay(addr);
        validate_endpoint_relays(&addr).await?;
        let connection = self
            .endpoint
            .connect(addr, CONNECT_ALPN)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        send.write_all(&bytes)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        send.finish()
            .map_err(|e| P2pError::Network(e.to_string()))?;
        let response = recv
            .read_to_end(MAX_CONNECT_ACK_BYTES)
            .await
            .map_err(|e| P2pError::Network(e.to_string()))?;
        connection.close(0u32.into(), b"connection message delivered");
        let ack: ConnectAck = serde_json::from_slice(&response)?;
        Ok(ack)
    }

    #[doc(hidden)]
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Paths to embed in an issued invitation so the redeemer can dial without
    /// an address lookup (DET-PAP-211, issue #524).
    pub fn invitation_paths(&self) -> Vec<String> {
        encode_invitation_paths(&self.endpoint.addr())
    }

    /// An explicit invitation owns its network wait; it never blocks local startup.
    pub async fn ready_invitation_paths(&self) -> Result<Vec<String>, P2pError> {
        wait_for_addressable(&self.endpoint, self.wait_relay).await
    }
}

/// One refusal for every rejected connection. Identical bytes and identical
/// control flow for blocked and uninvited identities, with no extra I/O on
/// either path, so neither the wire nor the timing distinguishes them. Writes
/// nothing, fires no arrival hook, and records nothing attributable to the
/// refused identity (DET-PAP-119).
#[cfg(test)]
static DISCOVERY_WAITS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, usize>>,
> = std::sync::LazyLock::new(Default::default);
#[cfg(test)]
impl P2pNode {
    pub(crate) fn discovery_waits(&self) -> usize {
        *DISCOVERY_WAITS
            .lock()
            .unwrap()
            .get(&self.endpoint_id())
            .unwrap_or(&0)
    }
}

async fn wait_for_addressable(
    endpoint: &Endpoint,
    wait_relay: bool,
) -> Result<Vec<String>, P2pError> {
    #[cfg(test)]
    {
        *DISCOVERY_WAITS
            .lock()
            .unwrap()
            .entry(endpoint.id().to_string())
            .or_default() += 1;
    }
    if endpoint.is_closed() {
        return Err(P2pError::Network(
            "This identity is no longer connected. Select it and retry.".into(),
        ));
    }
    if wait_relay {
        let _ = tokio::time::timeout(Duration::from_secs(12), endpoint.online()).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let paths = encode_invitation_paths(&endpoint.addr());
        if !endpoint.is_closed() && !paths.is_empty() {
            return Ok(paths);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(P2pError::Network(
        "Connection paths are not ready. Check your network and retry creating the invitation."
            .into(),
    ))
}

pub(crate) fn encode_invitation_paths(addr: &EndpointAddr) -> Vec<String> {
    addr.addrs.iter().map(ToString::to_string).collect()
}

fn encode_connection_paths(connection: &iroh::endpoint::Connection) -> Vec<String> {
    connection
        .paths()
        .iter()
        .map(|path| path.remote_addr().to_string())
        .filter(|path| path.starts_with("relay:") || path.starts_with("ip:"))
        .collect()
}

fn is_public_relay_ip(ip: std::net::IpAddr) -> bool {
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

pub(crate) fn validate_peer_relay(url: &str) -> Result<RelayUrl, P2pError> {
    let relay: RelayUrl = url
        .parse()
        .map_err(|e| P2pError::Invalid(format!("invitation relay is invalid: {e}")))?;
    if TEST_RELAY.get().is_some_and(|test_url| test_url == &relay) {
        return Ok(relay);
    }
    let parsed = reqwest::Url::parse(&relay.to_string())
        .map_err(|e| P2pError::Invalid(format!("invitation relay URL is invalid: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(P2pError::Invalid("peer relay URL must use HTTPS".into()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(P2pError::Invalid(
            "peer relay URL must not contain credentials".into(),
        ));
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| P2pError::Invalid("peer relay URL has no host".into()))?;
    let bare_host = host.trim_matches(['[', ']']);
    let lower_host = bare_host.to_ascii_lowercase();
    if lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || lower_host.ends_with(".local")
        || lower_host.ends_with(".internal")
    {
        return Err(P2pError::Invalid(
            "peer relay URL must not target localhost or internal hostnames".into(),
        ));
    }
    if let Ok(ip) = bare_host.parse::<std::net::IpAddr>() {
        if !is_public_relay_ip(ip) {
            return Err(P2pError::Invalid(
                "peer relay URL must not target a private or non-routable IP".into(),
            ));
        }
    }
    Ok(relay)
}

fn validate_resolved_relay_ips(ips: &[std::net::IpAddr]) -> Result<(), P2pError> {
    if ips.is_empty() {
        return Err(P2pError::Invalid(
            "peer relay host did not resolve to any address".into(),
        ));
    }
    if ips.iter().any(|ip| !is_public_relay_ip(*ip)) {
        return Err(P2pError::Invalid(
            "peer relay host resolved to a private or non-routable IP".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn validate_peer_relay_resolved(url: &str) -> Result<RelayUrl, P2pError> {
    let relay = validate_peer_relay(url)?;
    if TEST_RELAY.get().is_some_and(|test_url| test_url == &relay) {
        return Ok(relay);
    }
    let parsed = reqwest::Url::parse(&relay.to_string())
        .map_err(|e| P2pError::Invalid(format!("invitation relay URL is invalid: {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| P2pError::Invalid("peer relay URL has no host".into()))?;
    let bare_host = host.trim_matches(['[', ']']).to_string();
    if bare_host.parse::<std::net::IpAddr>().is_ok() {
        return Ok(relay);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved = tokio::time::timeout(
        RELAY_DNS_TIMEOUT,
        tokio::net::lookup_host((bare_host.as_str(), port)),
    )
    .await
    .map_err(|_| P2pError::Network("peer relay DNS resolution timed out".into()))?
    .map_err(|e| P2pError::Network(format!("peer relay DNS resolution failed: {e}")))?;
    let ips: Vec<std::net::IpAddr> = resolved.map(|addr| addr.ip()).collect();
    validate_resolved_relay_ips(&ips)?;
    Ok(relay)
}

async fn validate_endpoint_relays(addr: &EndpointAddr) -> Result<(), P2pError> {
    for relay_url in addr.relay_urls() {
        validate_peer_relay_resolved(&relay_url.to_string()).await?;
    }
    Ok(())
}

fn addr_from_endpoint_and_paths(
    endpoint: &str,
    paths: &[String],
    require_paths: bool,
) -> Result<EndpointAddr, P2pError> {
    let id = EndpointId::from_str(endpoint)
        .map_err(|e| P2pError::Invalid(format!("invitation endpoint is invalid: {e}")))?;
    let mut addr = EndpointAddr::new(id);
    for path in paths {
        if let Some(url) = path.strip_prefix("relay:") {
            let relay = validate_peer_relay(url)?;
            addr = addr.with_relay_url(relay);
        } else if let Some(ip) = path.strip_prefix("ip:") {
            let socket: SocketAddr = ip
                .parse()
                .map_err(|e| P2pError::Invalid(format!("invitation address is invalid: {e}")))?;
            addr = addr.with_ip_addr(socket);
        }
    }
    if addr.is_empty() && require_paths {
        return Err(P2pError::Invalid(
            "invitation has no addressing information".into(),
        ));
    }
    Ok(addr)
}

fn refuse(connection: &iroh::endpoint::Connection) {
    connection.close(REFUSED_CODE.into(), REFUSED_REASON);
}

fn handle_key_lease_message(
    bytes: &[u8],
    remote_id: &str,
    local_identity: &str,
    identity_seed: &[u8; 32],
    local_xwing_attestation: &XWingKeyAttestation,
    peer_store: &PeerStore,
    key_leases: &KeyLeaseStore,
) -> Result<(String, Option<XWingKeyAttestation>), P2pError> {
    let msg: KeyLeasePeerMessage = serde_json::from_slice(bytes)?;
    match msg {
        KeyLeasePeerMessage::PubKeyRequest => {
            Ok(("ok".into(), Some(local_xwing_attestation.clone())))
        }
        KeyLeasePeerMessage::Offer { grant_token } => {
            let (payload, share_p2p) = unseal_grant_for_identity(
                &grant_token,
                identity_seed,
                local_identity,
                allow_loopback_endpoint_for_tests(),
            )
            .map_err(|e| P2pError::Invalid(e.to_string()))?;
            if !payload.lender_fingerprint.eq_ignore_ascii_case(remote_id) {
                return Err(P2pError::Invalid(
                    "key lease sender fingerprint does not match authenticated peer".into(),
                ));
            }
            let lender_label = peer_store
                .peer(remote_id)
                .ok()
                .map(|p| p.label)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(payload.lender_name);
            let host = reqwest::Url::parse(&payload.endpoint)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            let record = BorrowedKeyLease {
                lease_id: payload.lease_id,
                lender_fingerprint: payload.lender_fingerprint,
                lender_name: lender_label,
                borrower_fingerprint: local_identity.to_string(),
                provider: payload.provider,
                endpoint: payload.endpoint,
                endpoint_host: host,
                custom_endpoint: payload.custom_endpoint,
                inference_geo: payload.inference_geo,
                allowed_models: payload.allowed_models,
                max_turns: payload.max_turns,
                turns_used: 0,
                input_tokens: 0,
                output_tokens: 0,
                total_tokens: 0,
                allow_web_search: payload.allow_web_search,
                allow_file_uploads: payload.allow_file_uploads,
                max_output_tokens: payload.max_output_tokens,
                status: KeyLeaseStatus::Active,
                accepted_at_ms: now_ms(),
                expires_ms: payload.expires_ms,
                store_origin: payload.store_origin,
                disclosure_acknowledged: false,
                share_p2p: Some(share_p2p),
                received_via_p2p: true,
            };
            key_leases
                .upsert_pending_p2p_offer(record)
                .map_err(|e| P2pError::Invalid(e.to_string()))?;
            Ok(("lent key offer stored".into(), None))
        }
        KeyLeasePeerMessage::Revoked {
            lease_id,
            revoked_ms: _,
        } => {
            if let Some(existing) = key_leases
                .get_borrowed(&lease_id)
                .map_err(|e| P2pError::Invalid(e.to_string()))?
            {
                if existing.lender_fingerprint.eq_ignore_ascii_case(remote_id) {
                    key_leases
                        .set_borrowed_status(&lease_id, KeyLeaseStatus::Revoked)
                        .map_err(|e| P2pError::Invalid(e.to_string()))?;
                }
            }
            Ok(("lent key revocation applied".into(), None))
        }
    }
}

struct ConnectHandlerContext<'a> {
    consent: &'a ConsentStore,
    store: &'a PeerStore,
    local_identity: &'a str,
    accept_requests: bool,
    local_xwing_attestation: Option<&'a XWingKeyAttestation>,
}

/// The connection-control handler (DET-PAP-121). Reached only from the gate,
/// for an identity that is not blocked.
async fn handle_connect(
    connection: iroh::endpoint::Connection,
    consent: &ConsentStore,
    store: &PeerStore,
    local_identity: &str,
    remote: &str,
    accept_requests: bool,
    local_xwing_attestation: Option<&XWingKeyAttestation>,
) {
    let ctx = ConnectHandlerContext {
        consent,
        store,
        local_identity,
        accept_requests,
        local_xwing_attestation,
    };
    handle_connect_with_timeout(connection, remote, CONNECT_REQUEST_TIMEOUT, &ctx).await;
}

async fn handle_connect_with_timeout(
    connection: iroh::endpoint::Connection,
    remote: &str,
    request_timeout: Duration,
    ctx: &ConnectHandlerContext<'_>,
) {
    // Blocked identities reach here so their refusal is the handler's constant
    // acknowledgement rather than a transport close (they would otherwise be
    // distinguishable). Fail closed if blocklist storage cannot be read (issue #2013).
    let blocked = match ctx.store.is_blocked_checked(remote) {
        Ok(blocked) => blocked,
        Err(error) => {
            eprintln!("[papyrus] p2p blocklist check failed for {remote}: {error}; failing closed");
            true
        }
    };
    let Ok(Ok((mut send, mut recv))) =
        tokio::time::timeout(request_timeout, connection.accept_bi()).await
    else {
        refuse(&connection);
        return;
    };
    // An overrun or stalled stream is refused/closed cleanly without holding a slot.
    let ok = match tokio::time::timeout(request_timeout, recv.read_to_end(MAX_CONNECT_BYTES + 1))
        .await
    {
        Ok(Ok(bytes)) if bytes.len() <= MAX_CONNECT_BYTES => {
            match serde_json::from_slice::<ConnectRequest>(&bytes) {
                Ok(_) if blocked => false,
                Ok(ConnectRequest::Redeem {
                    token,
                    xwing_attestation,
                }) => SignedInvitation::decode(&token)
                    .and_then(|token| {
                        ctx.consent
                            .redeem_invitation(ctx.local_identity, &token, remote, blocked)
                    })
                    .map(|()| {
                        // A connection is mutual: the person just let in also
                        // becomes somewhere this user can send, so a reply
                        // needs no second introduction (REQ-PAP-067). Unnamed,
                        // so the user can name them; a failure to record the
                        // outbound side never revokes the consent just granted.
                        let _ = ctx.store.connect_peer(remote, remote);
                        // The live Redeem connection already has the acceptor's
                        // dialable paths. Record them now so later send does
                        // not wait on the best-effort Accepted receipt (#524).
                        let _ = ctx
                            .store
                            .record_peer_paths(remote, &encode_connection_paths(&connection));
                        if let Some(att) = xwing_attestation {
                            if let Ok(pk) = verify_xwing_key_attestation(remote, &att) {
                                let _ = ctx.store.record_peer_xwing_public_key(remote, &pk);
                            }
                        }
                    })
                    .is_ok(),
                // The switch is consulted here rather than cached, so turning
                // it on or off takes effect on the next connection.
                Ok(ConnectRequest::Request { endpoint, note }) => {
                    ctx.accept_requests
                        && ctx
                            .consent
                            .submit_request(remote, &endpoint, &note, blocked)
                            .is_ok()
                }
                Ok(ConnectRequest::Accepted {
                    invitation_id,
                    acceptor: _,
                    name,
                    paths,
                    xwing_attestation,
                }) => {
                    // Receipt records evidence and dialable paths at most once
                    // while inbound consent remains active (DD-147 / issue #1856).
                    // Unknown, replayed, or mismatched receipts stay silent.
                    let known = ctx
                        .consent
                        .consume_accepted_receipt(&invitation_id, remote)
                        .unwrap_or(false);
                    if !known {
                        false
                    } else {
                        // REQ-PAP-149: a remote suggestion is not permission
                        // to replace a name this user has already assigned.
                        let suggested = ctx
                            .store
                            .peer(remote)
                            .ok()
                            .filter(|peer| !peer.label.trim().is_empty())
                            .map(|peer| peer.label)
                            .unwrap_or_else(|| crate::consent::usable_suggested_name(&name));
                        let _ = ctx.store.connect_peer_named(
                            remote,
                            remote,
                            &suggested,
                            OutboundEvidence::Admitted,
                        );
                        let _ = ctx.store.record_peer_paths(remote, &paths);
                        if let Some(att) = xwing_attestation {
                            if let Ok(pk) = verify_xwing_key_attestation(remote, &att) {
                                let _ = ctx.store.record_peer_xwing_public_key(remote, &pk);
                            }
                        }
                        true
                    }
                }
                Err(_) => false,
            }
        }
        _ => false,
    };
    let ack = ConnectAck {
        ok,
        detail: if ok {
            "accepted".into()
        } else {
            REFUSED_DETAIL.into()
        },
        xwing_attestation: if ok {
            ctx.local_xwing_attestation.cloned()
        } else {
            None
        },
    };
    if let Ok(bytes) = serde_json::to_vec(&ack) {
        let _ = send.write_all(&bytes).await;
    }
    let _ = send.finish();
    let _ = send.stopped().await;
    connection.close(0u32.into(), b"connection message acknowledged");
}

#[cfg(test)]
mod test_relay_tests {
    use super::*;

    #[test]
    fn it_pap_281_dials_add_the_test_relay_only_when_none_is_known() {
        // CONFORMANCE: REQ-PAP-011 / IT-PAP-281
        // COUNTEREXAMPLE: a peer known only by endpoint id cannot be reached
        // without n0 discovery, or a recorded relay is replaced by the test one.
        let id = SecretKey::generate().public();
        let test: RelayUrl = "http://127.0.0.1:3340".parse().unwrap();
        let recorded: RelayUrl = "https://relay.example".parse().unwrap();
        let bare = relay_fallback(EndpointAddr::new(id), Some(&test), true);
        assert_eq!(
            bare.relay_urls().cloned().collect::<Vec<_>>(),
            vec![test.clone()]
        );
        let known = relay_fallback(
            EndpointAddr::new(id).with_relay_url(recorded.clone()),
            Some(&test),
            true,
        );
        assert_eq!(
            known.relay_urls().cloned().collect::<Vec<_>>(),
            vec![recorded]
        );
        let ip: SocketAddr = "127.0.0.1:4000".parse().unwrap();
        let direct = relay_fallback(EndpointAddr::new(id).with_ip_addr(ip), Some(&test), true);
        assert_eq!(
            direct.relay_urls().cloned().collect::<Vec<_>>(),
            vec![test.clone()]
        );
        // A never-published endpoint gets no address, so the dial fails at once
        // as it does through n0 discovery.
        assert!(relay_fallback(EndpointAddr::new(id), Some(&test), false).is_empty());
        assert!(
            relay_fallback(EndpointAddr::new(id), None, true)
                .relay_urls()
                .next()
                .is_none(),
            "the product adds nothing"
        );
    }

    #[tokio::test]
    async fn ut_pap_143_relay_dns_and_accept_bounds() {
        // CONFORMANCE: REQ-PAP-144 / UT-PAP-143
        // COUNTEREXAMPLE: an attacker opens >64 stalled handshakes or silent
        // CONNECT_ALPN streams exhausting accept slots indefinitely, or a relay
        // hostname resolving to 127.0.0.1/10.0.0.1 or paired with userinfo/.local is dialed.
        for bad_relay in [
            "http://relay.example",
            "https://user:pass@relay.example",
            "https://localhost:443",
            "https://sub.localhost:443",
            "https://relay.local:443",
            "https://relay.internal:443",
            "https://127.0.0.1:443",
            "https://10.0.0.1:443",
            "https://169.254.169.254:443",
            "https://100.64.0.1:443",
            "https://[::1]:443",
            "https://[fc00::1]:443",
            "https://[::ffff:127.0.0.1]:443",
        ] {
            assert!(
                validate_peer_relay(bad_relay).is_err(),
                "validate_peer_relay must reject {bad_relay}"
            );
        }
        assert!(validate_peer_relay("https://8.8.8.8:443").is_ok());

        use std::net::IpAddr;
        assert!(validate_resolved_relay_ips(&[]).is_err());
        assert!(validate_resolved_relay_ips(&[
            "8.8.8.8".parse::<IpAddr>().unwrap(),
            "127.0.0.1".parse::<IpAddr>().unwrap(),
        ])
        .is_err());
        assert!(validate_resolved_relay_ips(&[
            "1.1.1.1".parse::<IpAddr>().unwrap(),
            "8.8.8.8".parse::<IpAddr>().unwrap(),
        ])
        .is_ok());
        assert!(validate_peer_relay_resolved("https://10.0.0.1:443")
            .await
            .is_err());

        // Inbound connection semaphore caps active slots at MAX_INBOUND_CONNECTIONS.
        let sem = Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND_CONNECTIONS));
        let mut held = Vec::new();
        for _ in 0..MAX_INBOUND_CONNECTIONS {
            held.push(sem.clone().try_acquire_owned().unwrap());
        }
        assert!(
            sem.clone().try_acquire_owned().is_err(),
            "slot 65 must be dropped immediately when saturated"
        );
        drop(held.pop());
        assert!(sem.clone().try_acquire_owned().is_ok());

        // Silent CONNECT_ALPN peer times out cleanly under handle_connect_with_timeout.
        let dir = tempfile::TempDir::new().unwrap();
        let store = PeerStore::new(dir.path().to_path_buf()).unwrap();
        let consent = ConsentStore::new(dir.path().to_path_buf()).unwrap();
        let srv_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(papyrus_companion::transport::pq_crypto_provider())
            .alpns(vec![CONNECT_ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let cli_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(papyrus_companion::transport::pq_crypto_provider())
            .bind()
            .await
            .unwrap();
        let srv_addr = srv_ep.addr();
        let accept_task = tokio::spawn(async move {
            let incoming = srv_ep.accept().await.unwrap();
            let conn = incoming.accept().unwrap().await.unwrap();
            let remote = conn.remote_id().to_string();
            let ctx = ConnectHandlerContext {
                consent: &consent,
                store: &store,
                local_identity: "local-id",
                accept_requests: false,
                local_xwing_attestation: None,
            };
            handle_connect_with_timeout(conn, &remote, Duration::from_millis(120), &ctx).await;
        });
        let cli_conn = cli_ep.connect(srv_addr, CONNECT_ALPN).await.unwrap();
        let (_send, _recv) = cli_conn.open_bi().await.unwrap();
        // Peer writes nothing: handler must close within the short timeout.
        tokio::time::timeout(Duration::from_secs(3), accept_task)
            .await
            .expect("silent CONNECT_ALPN handler must time out")
            .unwrap();
    }

    #[tokio::test]
    async fn it_pap_412_iroh_p2p_and_companion_negotiate_x25519mlkem768() {
        // CONFORMANCE: REQ-PAP-080 / IT-PAP-412
        // COUNTEREXAMPLE: iroh falls back to tls-ring or omits rustls/prefer-post-quantum,
        // causing P2P or Mobile Companion handshakes to negotiate classical-only X25519 instead of X25519MLKEM768.
        let provider = papyrus_companion::transport::pq_crypto_provider();
        assert_eq!(
            provider.kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );

        // 1. Real local P2pNode server + client handshake negotiates X25519MLKEM768 on both sides.
        let dir_srv = tempfile::TempDir::new().unwrap();
        let dir_cli = tempfile::TempDir::new().unwrap();
        let id_srv = NodeIdentity::load_or_generate(&dir_srv.path().join("node.key")).unwrap();
        let id_cli = NodeIdentity::load_or_generate(&dir_cli.path().join("node.key")).unwrap();
        let node_srv = P2pNode::bind_local(&id_srv, dir_srv.path()).await.unwrap();
        let node_cli = P2pNode::bind_local(&id_cli, dir_cli.path()).await.unwrap();

        let srv_addr = node_srv.endpoint.addr();
        let cli_conn = node_cli
            .endpoint
            .connect(srv_addr, CONNECT_ALPN)
            .await
            .unwrap();
        let cli_hs = cli_conn
            .handshake_data()
            .expect("client handshake data")
            .downcast::<noq::crypto::rustls::HandshakeData>()
            .expect("rustls HandshakeData");
        assert_eq!(
            cli_hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519MLKEM768),
            "P2P client must negotiate hybrid X25519MLKEM768"
        );
        cli_conn.close(0u32.into(), b"done");

        // Also check server-side HandshakeData directly via a dedicated Minimal PQ endpoint.
        let srv_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(provider.clone())
            .alpns(vec![CONNECT_ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let cli_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(provider)
            .bind()
            .await
            .unwrap();
        let ep_addr = srv_ep.addr();
        let srv_task = tokio::spawn(async move {
            let incoming = srv_ep.accept().await.unwrap();
            let conn = incoming.accept().unwrap().await.unwrap();
            let hs = conn
                .handshake_data()
                .expect("server handshake data")
                .downcast::<noq::crypto::rustls::HandshakeData>()
                .expect("rustls HandshakeData");
            assert_eq!(
                hs.negotiated_key_exchange_group,
                Some(rustls::NamedGroup::X25519MLKEM768),
                "P2P server must negotiate hybrid X25519MLKEM768"
            );
            conn.close(0u32.into(), b"done");
            srv_ep.close().await;
        });
        let ep_conn = cli_ep.connect(ep_addr, CONNECT_ALPN).await.unwrap();
        let ep_hs = ep_conn
            .handshake_data()
            .expect("ep client handshake data")
            .downcast::<noq::crypto::rustls::HandshakeData>()
            .expect("rustls HandshakeData");
        assert_eq!(
            ep_hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
        let _ = srv_task.await;
        cli_ep.close().await;

        // 2. Real local Companion Server + Client handshake negotiates X25519MLKEM768.
        let comp_dir = tempfile::TempDir::new().unwrap();
        #[derive(Default)]
        struct NoopLib;
        #[async_trait::async_trait]
        impl papyrus_companion::Library for NoopLib {
            async fn read(
                &self,
                _req: papyrus_companion::Request,
            ) -> papyrus_companion::Result<papyrus_companion::Response> {
                Ok(papyrus_companion::Response::Refused)
            }
        }
        let comp_srv = papyrus_companion::Server::bind(comp_dir.path(), Arc::new(NoopLib), true)
            .await
            .unwrap();
        let mut comp_cli = papyrus_companion::Client::bind(
            "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
            true,
        )
        .await
        .unwrap();
        comp_cli.connect(&comp_srv.host()).await.unwrap();
        let comp_conn_guard = comp_cli.shared_connection();
        let comp_conn = comp_conn_guard
            .lock()
            .unwrap()
            .as_ref()
            .cloned()
            .expect("companion shared connection");
        let comp_hs = comp_conn
            .handshake_data()
            .expect("companion handshake data")
            .downcast::<noq::crypto::rustls::HandshakeData>()
            .expect("rustls HandshakeData");
        assert_eq!(
            comp_hs.negotiated_key_exchange_group,
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
        comp_cli.close().await;

        // 3. Counterexample: classical-only X25519 peer against PQ P2pNode negotiates X25519 only.
        let mut classical = rustls::crypto::aws_lc_rs::default_provider();
        classical.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        let classical_ep = Endpoint::builder(presets::Minimal)
            .crypto_provider(Arc::new(classical))
            .bind()
            .await
            .unwrap();
        let classical_conn = classical_ep
            .connect(node_srv.endpoint.addr(), CONNECT_ALPN)
            .await
            .unwrap();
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
        node_cli.endpoint.close().await;
        node_srv.endpoint.close().await;
    }

    #[tokio::test]
    async fn it_pap_421_key_lease_alpn_consented_delivery_and_revocation() {
        // CONFORMANCE: REQ-PAP-463 / IT-PAP-421
        // COUNTEREXAMPLE: KEY_LEASE_ALPN admits unconsented peers, fails to unseal
        // Offer into a pending borrowed lease, or fails to wipe Share_P2P on Revoked.
        let dir_lender = tempfile::TempDir::new().unwrap();
        let dir_borrower = tempfile::TempDir::new().unwrap();
        let dir_stranger = tempfile::TempDir::new().unwrap();
        let id_lender =
            NodeIdentity::load_or_generate(&dir_lender.path().join("node.key")).unwrap();
        let id_borrower =
            NodeIdentity::load_or_generate(&dir_borrower.path().join("node.key")).unwrap();
        let id_stranger =
            NodeIdentity::load_or_generate(&dir_stranger.path().join("node.key")).unwrap();

        let lender = P2pNode::bind_local(&id_lender, dir_lender.path())
            .await
            .unwrap();
        let borrower = P2pNode::bind_local(&id_borrower, dir_borrower.path())
            .await
            .unwrap();
        let stranger = P2pNode::bind_local(&id_stranger, dir_stranger.path())
            .await
            .unwrap();

        // Consented invitation between borrower (issuer) and lender (redeemer).
        let inv = borrower
            .consent()
            .issue_invitation(
                &id_borrower,
                &borrower.endpoint_id(),
                7,
                "Bob Borrower",
                &[format!(
                    "ip:{}",
                    borrower.endpoint.addr().ip_addrs().next().unwrap()
                )],
            )
            .unwrap();
        lender
            .redeem_invitation_to_addr(borrower.endpoint.addr(), &inv, false)
            .await
            .unwrap();
        borrower
            .store()
            .connect_peer(&lender.endpoint_id(), "Alice Lender")
            .unwrap();

        // Invitation exchange already stored Bob's attested X-Wing key, and PubKeyRequest
        // also verifies & fetches it on demand over consented KEY_LEASE_ALPN.
        let expected_bob_xwing = id_borrower.xwing_public_key_b64u().unwrap();
        assert_eq!(
            lender
                .store()
                .peer(&id_borrower.fingerprint())
                .unwrap()
                .xwing_public_key_b64u
                .as_deref(),
            Some(expected_bob_xwing.as_str())
        );
        let fetched_pk = lender
            .fetch_peer_xwing_public_key(&id_borrower.fingerprint())
            .await
            .unwrap();
        assert_eq!(fetched_pk, expected_bob_xwing);

        let lease_id = crate::key_leases::new_lease_id().unwrap();
        let created = crate::key_leases::create_split_and_sealed_grant(
            &id_lender,
            &lease_id,
            "Alice Lender",
            &id_borrower.fingerprint(),
            &fetched_pk,
            "openai",
            "https://api.openai.com/v1/chat/completions",
            false,
            None,
            vec!["gpt-5.4".into()],
            3,
            false,
            false,
            None,
            crate::key_leases::now_ms() + 600_000,
            "https://store.papyrusapp.net",
            "sk-p2p-secret-key",
        )
        .unwrap();

        // Unconsented stranger is refused before reading any payload.
        let stranger_res = stranger
            .send_key_lease_to_addr(
                borrower.endpoint.addr(),
                &KeyLeasePeerMessage::Offer {
                    grant_token: created.grant_token.clone(),
                },
            )
            .await;
        assert!(stranger_res.is_err());

        // Consented lender delivers Offer -> borrower stores pending unacknowledged record + Share_P2P.
        let ack = lender
            .send_key_lease_to_addr(
                borrower.endpoint.addr(),
                &KeyLeasePeerMessage::Offer {
                    grant_token: created.grant_token.clone(),
                },
            )
            .await
            .unwrap();
        assert!(ack.ok);

        let borrower_store = KeyLeaseStore::open(dir_borrower.path());
        let stored = borrower_store.get_borrowed(&lease_id).unwrap().unwrap();
        assert!(!stored.disclosure_acknowledged);
        assert!(stored.received_via_p2p);
        assert!(stored.share_p2p.is_some());

        // Lender sends Revoked -> borrower status flips to Revoked and Share_P2P is wiped.
        let rev_ack = lender
            .send_key_lease_to_addr(
                borrower.endpoint.addr(),
                &KeyLeasePeerMessage::Revoked {
                    lease_id: lease_id.clone(),
                    revoked_ms: crate::key_leases::now_ms(),
                },
            )
            .await
            .unwrap();
        assert!(rev_ack.ok);

        let after_rev = borrower_store.get_borrowed(&lease_id).unwrap().unwrap();
        assert_eq!(after_rev.status, KeyLeaseStatus::Revoked);
        assert!(after_rev.share_p2p.is_none());

        stranger.endpoint.close().await;
        borrower.endpoint.close().await;
        lender.endpoint.close().await;
    }
}
