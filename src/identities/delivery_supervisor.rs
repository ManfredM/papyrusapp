//! Keep identities with unsettled outgoing work bound (SYS-PAP-133).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use super::lifecycle::profile_dir;
use super::runtime::{arrival_hook, build_runtime, IdentityRuntime};
use super::{IdentitiesError, IdentityRegistry, ProfileState};

pub(super) struct Outgoing {
    background_runtimes: Mutex<HashMap<String, Arc<IdentityRuntime>>>,
    wakers: Mutex<HashMap<String, Arc<tokio::sync::Notify>>>,
    pumps: Mutex<HashSet<String>>,
}

impl Outgoing {
    pub(super) fn new() -> Self {
        Self {
            background_runtimes: Mutex::new(HashMap::new()),
            wakers: Mutex::new(HashMap::new()),
            pumps: Mutex::new(HashSet::new()),
        }
    }
}

impl IdentityRegistry {
    pub(super) async fn park_outgoing_identity(
        &self,
        previous: Arc<IdentityRuntime>,
        incoming: &str,
    ) {
        let opted_in = self
            .index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .any(|p| p.fingerprint == previous.fingerprint && p.background_reception);
        let unsettled = previous.deliveries.has_unsettled().unwrap_or(false);
        if unsettled {
            self.outgoing
                .background_runtimes
                .lock()
                .expect("background runtimes lock poisoned")
                .insert(previous.fingerprint.clone(), previous.clone());
        }
        self.outgoing
            .background_runtimes
            .lock()
            .expect("background runtimes lock poisoned")
            .remove(incoming);
        if !opted_in && !unsettled {
            self.unbind(&previous.fingerprint).await;
        }
    }

    pub fn runtime_for(&self, fingerprint: &str) -> Option<Arc<IdentityRuntime>> {
        let current = self.current();
        if current.fingerprint == fingerprint {
            return Some(current);
        }
        self.outgoing
            .background_runtimes
            .lock()
            .expect("background runtimes lock poisoned")
            .get(fingerprint)
            .cloned()
    }

    pub fn notify_deliveries(&self, fingerprint: &str) -> Arc<tokio::sync::Notify> {
        self.outgoing
            .wakers
            .lock()
            .expect("delivery wakers lock poisoned")
            .entry(fingerprint.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Notify::new()))
            .clone()
    }

    pub fn claim_delivery_pump(&self, fingerprint: &str) -> bool {
        self.outgoing
            .pumps
            .lock()
            .expect("delivery pumps lock poisoned")
            .insert(fingerprint.to_string())
    }

    pub fn profile_has_unsettled(&self, fingerprint: &str) -> bool {
        crate::deliveries::DeliveryStore::new(&profile_dir(&self.data_dir, fingerprint))
            .has_unsettled()
            .unwrap_or(false)
    }

    pub fn delivery_pump_targets(&self) -> Vec<String> {
        let mut targets = vec![self.current().fingerprint.clone()];
        let parked = self
            .outgoing
            .background_runtimes
            .lock()
            .expect("background runtimes lock poisoned");
        for fingerprint in parked.keys() {
            if !targets.iter().any(|known| known == fingerprint) {
                targets.push(fingerprint.clone());
            }
        }
        targets
    }

    pub fn established_fingerprints(&self) -> Vec<String> {
        self.index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .filter(|profile| profile.state == ProfileState::Established)
            .map(|profile| profile.fingerprint.clone())
            .collect()
    }

    pub async fn reconcile_delivery_binds(&self) -> Result<(), IdentitiesError> {
        let active = self.current().fingerprint.clone();
        for fingerprint in self.established_fingerprints() {
            let store =
                crate::deliveries::DeliveryStore::new(&profile_dir(&self.data_dir, &fingerprint));
            let _ = store.recover_interrupted();
            if fingerprint == active || !store.has_unsettled().unwrap_or(false) {
                continue;
            }
            if let Err(error) = self.bind_background(&fingerprint).await {
                self.bind_failures
                    .lock()
                    .expect("bind-failure lock poisoned")
                    .insert(fingerprint.clone(), error.to_string());
                continue;
            }
            if self.runtime_for(&fingerprint).is_some() {
                continue;
            }
            let derived_dir = self.derived_dir(&fingerprint);
            let runtime = build_runtime(
                &profile_dir(&self.data_dir, &fingerprint),
                derived_dir.as_deref(),
                &fingerprint,
                self.transport,
                self.bound_endpoint(&fingerprint),
                Some(arrival_hook(
                    &fingerprint,
                    &self.transport_active,
                    &self.arrival_token,
                )),
                self.stored_accept_requests(&fingerprint),
                self.document_runtimes
                    .lock()
                    .await
                    .get(&fingerprint)
                    .cloned(),
            )
            .await?;
            self.outgoing
                .background_runtimes
                .lock()
                .expect("background runtimes lock poisoned")
                .insert(fingerprint, runtime);
        }
        Ok(())
    }

    pub async fn unbind_if_idle(&self, fingerprint: &str) {
        let active = self.current().fingerprint.clone();
        if fingerprint == active {
            return;
        }
        let opted_in = self
            .index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .any(|profile| profile.fingerprint == fingerprint && profile.background_reception);
        if opted_in || self.profile_has_unsettled(fingerprint) {
            return;
        }
        self.outgoing
            .background_runtimes
            .lock()
            .expect("background runtimes lock poisoned")
            .remove(fingerprint);
        self.unbind(fingerprint).await;
    }
}
