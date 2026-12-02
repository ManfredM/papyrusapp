//! REQ-PAP-047 / DET-PAP-015 (issue #1048): server-confirmed Stop.
//!
//! A Stop used to be only the browser aborting its request. The server learnt
//! of it when it next wrote to the dropped connection, and until then the
//! turn's provider request stayed in flight, so a retry sent at once could be
//! refused. Every live conversation turn now registers here, keyed by its
//! owner (a document, style workspace or Library conversation) within one
//! identity. A Stop cancels the owner's live turns and resolves only after
//! each has finished, which is after every provider request guard it held has
//! been released.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

#[derive(Default)]
pub struct TurnStops {
    live: Mutex<HashMap<String, Vec<Arc<Live>>>>,
}

struct Live {
    cancel: watch::Sender<bool>,
    finished: watch::Sender<bool>,
}

/// Held by a running turn for its whole lifetime. Dropping it reports the
/// turn finished, so the turn must drop it after everything it owns.
pub struct TurnStopHandle {
    registry: Arc<TurnStops>,
    owner: String,
    live: Arc<Live>,
}

impl TurnStops {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn register(self: &Arc<Self>, owner: &str) -> TurnStopHandle {
        let live = Arc::new(Live {
            cancel: watch::channel(false).0,
            finished: watch::channel(false).0,
        });
        self.live
            .lock()
            .unwrap()
            .entry(owner.to_string())
            .or_default()
            .push(live.clone());
        TurnStopHandle {
            registry: self.clone(),
            owner: owner.to_string(),
            live,
        }
    }

    /// REQ-PAP-392 (issue #1488): whether `owner` has a running turn; a
    /// document busy with a conversation cannot move to another identity.
    pub fn is_live(&self, owner: &str) -> bool {
        self.live
            .lock()
            .unwrap()
            .get(owner)
            .is_some_and(|turns| !turns.is_empty())
    }

    /// Cancel every live turn of `owner`. `None` when it has none; otherwise a
    /// future that resolves once each of those turns has finished. It has no
    /// deadline: a cancelled turn finishes as soon as it next runs.
    pub fn stop(&self, owner: &str) -> Option<impl Future<Output = ()> + Send + 'static> {
        let waits: Vec<watch::Receiver<bool>> = {
            let live = self.live.lock().unwrap();
            let turns = live.get(owner).filter(|turns| !turns.is_empty())?;
            turns
                .iter()
                .map(|turn| {
                    turn.cancel.send_replace(true);
                    turn.finished.subscribe()
                })
                .collect()
        };
        Some(async move {
            for mut finished in waits {
                // A dropped sender also means the turn is gone.
                let _ = finished.wait_for(|done| *done).await;
            }
        })
    }

    #[cfg(test)]
    fn owners(&self) -> Vec<String> {
        self.live.lock().unwrap().keys().cloned().collect()
    }
}

impl TurnStopHandle {
    /// Resolves when a Stop for this turn's owner arrives.
    pub async fn cancelled(&self) {
        let mut cancel = self.live.cancel.subscribe();
        let _ = cancel.wait_for(|stopped| *stopped).await;
    }
}

impl Drop for TurnStopHandle {
    fn drop(&mut self) {
        {
            let mut live = self.registry.live.lock().unwrap();
            if let Some(turns) = live.get_mut(&self.owner) {
                turns.retain(|turn| !Arc::ptr_eq(turn, &self.live));
                if turns.is_empty() {
                    live.remove(&self.owner);
                }
            }
        }
        self.live.finished.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // TEST-EVIDENCE: UT-PAP-685
    #[tokio::test]
    async fn ut_pap_685_stop_resolves_only_after_the_owners_turns_finish() {
        // CONFORMANCE: REQ-PAP-047 / UT-PAP-685
        // COUNTEREXAMPLE: Stop is acknowledged while a turn of that owner
        // still holds its provider request, or it cancels another owner's turn.
        let stops = TurnStops::new();
        let first = stops.register("doc-a");
        let second = stops.register("doc-a");
        let other = stops.register("doc-b");
        let mut stop = Box::pin(stops.stop("doc-a").expect("doc-a has live turns"));

        tokio::time::timeout(Duration::from_millis(50), first.cancelled())
            .await
            .expect("first is cancelled");
        tokio::time::timeout(Duration::from_millis(50), second.cancelled())
            .await
            .expect("second is cancelled");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), other.cancelled())
                .await
                .is_err(),
            "another owner keeps running"
        );

        assert!(
            futures::poll!(stop.as_mut()).is_pending(),
            "not acknowledged while both run"
        );
        drop(first);
        assert!(
            futures::poll!(stop.as_mut()).is_pending(),
            "not acknowledged while one runs"
        );
        drop(second);
        tokio::time::timeout(Duration::from_millis(50), stop)
            .await
            .expect("acknowledged after the last finished");

        assert_eq!(
            stops.owners(),
            vec!["doc-b".to_string()],
            "finished turns leave no entry"
        );
        assert!(
            stops.stop("doc-a").is_none(),
            "an owner with no live turn reports none"
        );
        drop(other);
        assert!(stops.owners().is_empty());
    }

    #[tokio::test]
    async fn ut_pap_685_registries_are_per_identity() {
        let first_identity = TurnStops::new();
        let second_identity = TurnStops::new();
        let theirs = second_identity.register("doc-a");
        assert!(first_identity.stop("doc-a").is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), theirs.cancelled())
                .await
                .is_err(),
            "the same owner id under another identity is untouched"
        );
    }
}
