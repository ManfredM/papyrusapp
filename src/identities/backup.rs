//! Identity recovery export and verification capability.

use std::time::Instant;

use crate::ledger::identity::{self, NodeIdentity, RecoveryExport};

use super::lifecycle::{profile_dir, sha256_hex, validate_fingerprint};
use super::{IdentitiesError, IdentityRegistry};

/// Result of a per-profile backup export, digest included so a later
/// retirement can prove it verified exactly this envelope.
pub struct BackupExport {
    pub export: RecoveryExport,
    pub digest: String,
}

/// Recoverability evidence for retirement (DET-PAP-060): either a freshly
/// verified backup digest or the exact separate continuity-loss text.
pub enum RetireEvidence {
    VerifiedBackup { digest: String },
    LoseContinuity { acknowledgement: String },
}

impl IdentityRegistry {
    /// Export one profile's encrypted recovery backup (REQ-PAP-071 boundary).
    pub fn backup(&self, fingerprint: &str) -> Result<BackupExport, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        self.require_established(&fingerprint)?;
        let identity = NodeIdentity::load_established(
            &profile_dir(&self.data_dir, &fingerprint).join("node.key"),
        )?;
        let export = identity.export_recovery()?;
        let digest = sha256_hex(export.backup.as_bytes());
        Ok(BackupExport { export, digest })
    }

    /// Prove a backup decrypts with its code and restores this fingerprint;
    /// remember the digest briefly as retirement recoverability evidence.
    pub fn verify_backup(
        &self,
        fingerprint: &str,
        backup: &[u8],
        recovery_code: &str,
    ) -> Result<String, IdentitiesError> {
        let fingerprint = validate_fingerprint(fingerprint)?;
        self.require_established(&fingerprint)?;
        let recovered = identity::verify_recovery(backup, recovery_code)?;
        if recovered != fingerprint {
            return Err(IdentitiesError::Conflict(
                "this backup restores a different identity".into(),
            ));
        }
        let digest = sha256_hex(backup);
        self.verified_backups
            .lock()
            .expect("verification lock poisoned")
            .insert(fingerprint, (digest.clone(), Instant::now()));
        Ok(digest)
    }
}
