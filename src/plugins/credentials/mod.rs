//! Scoped Agent Plugin credential declarations and launch isolation (DET-PAP-196).

mod environment;
mod extension;
mod redaction;
mod vault;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use environment::build_launch_environment_for_account;
#[cfg(windows)]
pub(crate) use environment::{account_home_directory, windows_system_root};
pub use environment::{build_launch_environment, EnvironmentError, LaunchEnvironment};
pub use extension::{
    manual_binding, parse_papyrus_extension, CredentialDescriptor, CredentialSource,
    PapyrusExtensionDiagnostic, PapyrusExtensionValidation, PAPYRUS_EXTENSION_NAMESPACE,
};
pub use redaction::DiagnosticRedactor;
pub use vault::{
    account_for, encode_account_component, CredentialIdentity, CredentialVault,
    KeychainCredentialVault, VaultError, KEYCHAIN_SERVICE,
};
#[cfg(test)]
pub(crate) use vault::{configured_from_read, verify_readback, VaultErrorKind};
