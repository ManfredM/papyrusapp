//! REQ-PAP-278 / DET-PAP-273: explicit, non-creating companion profile access.
use super::*;

impl IdentityRegistry {
    /// The opaque cross-identity arrival token (REQ-PAP-140): it changes when
    /// a non-active profile receives a document, and says nothing else.
    pub fn arrival_token(&self) -> String {
        self.arrival_token
            .lock()
            .expect("arrival token lock poisoned")
            .clone()
    }

    pub(crate) async fn companion_profile(
        &self,
        fingerprint: &str,
    ) -> Result<(PathBuf, tokio::sync::OwnedRwLockReadGuard<()>), IdentitiesError> {
        let guard = self.gate.clone().read_owned().await;
        let fingerprint = validate_fingerprint(fingerprint)?;
        let exists = self
            .index
            .lock()
            .expect("index lock poisoned")
            .profiles
            .iter()
            .any(|p| p.fingerprint == fingerprint);
        let path = if exists {
            profile_dir(&self.data_dir, &fingerprint)
        } else {
            self.retired_profile_path(&fingerprint)?
        };
        Ok((path, guard))
    }

    pub(crate) fn companion_root(&self) -> PathBuf {
        self.data_dir.join("companion")
    }

    pub(crate) fn companion_local_only(&self) -> bool {
        self.transport != Transport::Network
    }
}
