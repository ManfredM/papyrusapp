//! In-flight tool-loop limit decisions (REQ-PAP-021 / DET-PAP-020 3b).
//!
//! The store contains only one-shot wakeups. The loop itself remains on the
//! stack of the original chat response future, so no model/document state is
//! serialized or reconstructed across the user's decision.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub const MAX_TEMPORARY_LIMIT: usize = 1_000_000;
pub const DECISION_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoopContinuationDecision {
    Increase,
    Stop,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LoopContinuationPrompt {
    pub request_id: String,
    pub proposed_limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopContinuationOutcome {
    Increase(usize),
    Stop,
}

struct PendingContinuation {
    identity_scope: String,
    document_id: String,
    proposed_limit: usize,
    sender: oneshot::Sender<LoopContinuationOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopContinuationError {
    NotFound,
}

impl std::fmt::Display for LoopContinuationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tool-loop continuation request is no longer pending")
    }
}

impl std::error::Error for LoopContinuationError {}

#[derive(Default)]
pub struct LoopContinuationStore {
    pending: Mutex<HashMap<String, PendingContinuation>>,
}

impl LoopContinuationStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one identity/document-bound decision. `None` means the current
    /// ceiling is already at the hard cap and cannot be offered as continuable.
    pub fn begin(
        self: &Arc<Self>,
        identity_scope: &str,
        document_id: &str,
        current_limit: usize,
    ) -> Option<(LoopContinuationPrompt, LoopContinuationWaiter)> {
        let proposed_limit = current_limit.saturating_mul(2).min(MAX_TEMPORARY_LIMIT);
        if proposed_limit <= current_limit {
            return None;
        }
        let request_id = random_id();
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .expect("tool-loop continuation lock poisoned")
            .insert(
                request_id.clone(),
                PendingContinuation {
                    identity_scope: identity_scope.to_string(),
                    document_id: document_id.to_string(),
                    proposed_limit,
                    sender,
                },
            );
        let prompt = LoopContinuationPrompt {
            request_id: request_id.clone(),
            proposed_limit,
        };
        let waiter = LoopContinuationWaiter {
            request_id,
            receiver,
            store: self.clone(),
        };
        Some((prompt, waiter))
    }

    pub fn decide(
        &self,
        identity_scope: &str,
        document_id: &str,
        request_id: &str,
        decision: LoopContinuationDecision,
    ) -> Result<(), LoopContinuationError> {
        let mut pending = self
            .pending
            .lock()
            .expect("tool-loop continuation lock poisoned");
        if pending.get(request_id).is_none_or(|request| {
            request.identity_scope != identity_scope || request.document_id != document_id
        }) {
            return Err(LoopContinuationError::NotFound);
        }
        let request = pending.remove(request_id).expect("pending request checked");
        drop(pending);
        let outcome = match decision {
            LoopContinuationDecision::Increase => {
                LoopContinuationOutcome::Increase(request.proposed_limit)
            }
            LoopContinuationDecision::Stop => LoopContinuationOutcome::Stop,
        };
        request
            .sender
            .send(outcome)
            .map_err(|_| LoopContinuationError::NotFound)
    }

    fn cancel(&self, request_id: &str) {
        self.pending
            .lock()
            .expect("tool-loop continuation lock poisoned")
            .remove(request_id);
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, request_id: &str) -> bool {
        self.pending
            .lock()
            .expect("tool-loop continuation lock poisoned")
            .contains_key(request_id)
    }
}

/// Owns cleanup for every exit, including timeout and cancellation of the
/// containing chat response future.
pub struct LoopContinuationWaiter {
    request_id: String,
    receiver: oneshot::Receiver<LoopContinuationOutcome>,
    store: Arc<LoopContinuationStore>,
}

impl LoopContinuationWaiter {
    pub async fn resolve(mut self) -> Option<LoopContinuationOutcome> {
        self.resolve_with_timeout(DECISION_TIMEOUT).await
    }

    pub(crate) async fn resolve_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> Option<LoopContinuationOutcome> {
        tokio::time::timeout(timeout, &mut self.receiver)
            .await
            .ok()
            .and_then(Result::ok)
    }
}

impl Drop for LoopContinuationWaiter {
    fn drop(&mut self) {
        self.store.cancel(&self.request_id);
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_020_continuation_decisions_are_single_use_and_document_bound() {
        // CONFORMANCE: REQ-PAP-021 / UT-PAP-020
        // COUNTEREXAMPLE: a different document, reused id, arbitrary client
        // limit, or dropped waiter wakes or remains resident in another turn.
        let store = Arc::new(LoopContinuationStore::new());
        let (prompt, waiter) = store
            .begin("identity-a", "doc-a", 6)
            .expect("raisable limit");
        assert_eq!(prompt.proposed_limit, 12, "server doubles the limit");
        assert!(store.contains(&prompt.request_id));
        assert_eq!(
            store.decide(
                "identity-a",
                "doc-b",
                &prompt.request_id,
                LoopContinuationDecision::Increase
            ),
            Err(LoopContinuationError::NotFound),
            "another document cannot answer"
        );
        store
            .decide(
                "identity-a",
                "doc-a",
                &prompt.request_id,
                LoopContinuationDecision::Increase,
            )
            .expect("matching decision");
        assert_eq!(
            waiter.resolve().await,
            Some(LoopContinuationOutcome::Increase(12))
        );
        assert_eq!(
            store.decide(
                "identity-a",
                "doc-a",
                &prompt.request_id,
                LoopContinuationDecision::Stop
            ),
            Err(LoopContinuationError::NotFound),
            "decision is single use"
        );

        let (scoped, scoped_waiter) = store
            .begin("identity-a", "doc-a", 12)
            .expect("raisable limit");
        assert_eq!(
            store.decide(
                "identity-b",
                "doc-a",
                &scoped.request_id,
                LoopContinuationDecision::Increase,
            ),
            Err(LoopContinuationError::NotFound),
            "another identity cannot answer"
        );
        drop(scoped_waiter);

        let (dropped, waiter) = store
            .begin("identity-a", "doc-a", 12)
            .expect("raisable limit");
        drop(waiter);
        assert!(
            !store.contains(&dropped.request_id),
            "drop cancels pending id"
        );

        let (timed_out, mut waiter) = store
            .begin("identity-a", "doc-a", 12)
            .expect("raisable limit");
        assert_eq!(
            waiter.resolve_with_timeout(Duration::from_millis(1)).await,
            None,
            "an unanswered decision is bounded"
        );
        drop(waiter);
        assert!(
            !store.contains(&timed_out.request_id),
            "timeout cleanup removes the pending id"
        );
        assert!(store
            .begin("identity-a", "doc-a", MAX_TEMPORARY_LIMIT)
            .is_none());
    }
}
