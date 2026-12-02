//! The Papyrus Vault client (SYS-PAP-218, issue #1461): an end-to-end
//! encrypted backup of the whole library at the Papyrus Store, restorable on
//! another computer with a one-time recovery code. Named apart from the
//! plugin credential store `plugins::credentials::vault`.

pub mod backup;
pub mod chunks;
pub mod keys;
pub mod manifest;
pub mod restore;
pub mod service;
pub mod snapshot;
pub mod state;

#[cfg(test)]
pub(crate) mod fake_store;
