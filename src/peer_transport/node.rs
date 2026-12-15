//! Peer node state and arrival-notification contracts.

use std::sync::Arc;

use iroh::Endpoint;
use zeroize::Zeroizing;

use crate::consent::ConsentStore;
use crate::key_leases::KeyLeaseStore;
use crate::p2p::PeerStore;
use crate::reviews::ReviewStore;

/// Hook invoked after the accept loop stores a verified inbound artifact
/// (DET-PAP-113). Deliberately carries nothing: the observer decides what an
/// arrival means; the transport never says whose it was or what it holds.
pub type ArrivalNotify = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct P2pNode {
    pub(crate) endpoint: Endpoint,
    pub(crate) wait_relay: bool,
    pub(crate) drain:
        Arc<std::sync::OnceLock<futures::future::Shared<futures::future::BoxFuture<'static, ()>>>>,
    pub(crate) store: PeerStore,
    pub(crate) reviews: ReviewStore,
    pub(crate) consent: ConsentStore,
    pub(crate) key_leases: Arc<KeyLeaseStore>,
    pub(crate) identity_seed: Arc<Zeroizing<[u8; 32]>>,
    pub(crate) xwing_attestation: Arc<crate::ledger::identity::XWingKeyAttestation>,
    /// Read per connection, never cached at bind time, so the toggle takes
    /// effect without a restart (DET-PAP-122).
    pub(crate) accept_requests: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) notify: Option<ArrivalNotify>,
}
