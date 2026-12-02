use std::fmt;
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
use core_foundation::data::CFData;
#[cfg(target_os = "macos")]
use security_framework::item::{
    update_item, ItemAddOptions, ItemAddValue, ItemClass, ItemSearchOptions, ItemUpdateOptions,
    ItemUpdateValue, Location, SearchResult,
};
#[cfg(target_os = "macos")]
use security_framework::os::macos::keychain::SecKeychain;

pub const KEYCHAIN_SERVICE: &str = "org.papyrus.agent-plugins";
#[cfg(target_os = "macos")]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25_300;
#[cfg(target_os = "macos")]
const ERR_SEC_DUPLICATE_ITEM: i32 = -25_299;

#[derive(Clone, PartialEq, Eq)]
pub struct CredentialIdentity {
    installation_id: String,
    server_id: String,
    credential_id: String,
}

impl CredentialIdentity {
    pub fn new(
        installation_id: impl Into<String>,
        server_id: impl Into<String>,
        credential_id: impl Into<String>,
    ) -> Result<Self, VaultError> {
        let identity = Self {
            installation_id: installation_id.into(),
            server_id: server_id.into(),
            credential_id: credential_id.into(),
        };
        if identity.installation_id.len() != 32
            || !identity
                .installation_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        {
            return Err(VaultError::invalid("invalid plugin installation id"));
        }
        if identity.server_id.contains('\0') || identity.credential_id.contains('\0') {
            return Err(VaultError::invalid(
                "credential identity components must not contain NUL",
            ));
        }
        if identity.credential_id.is_empty() {
            return Err(VaultError::invalid("credential id must not be empty"));
        }
        Ok(identity)
    }

    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }
}

impl fmt::Debug for CredentialIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CredentialIdentity")
            .field("installation_id", &self.installation_id)
            .field("server_id", &self.server_id)
            .field("credential_id", &self.credential_id)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultErrorKind {
    InvalidIdentity,
    EmptyValue,
    Unavailable,
    Storage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultError {
    pub kind: VaultErrorKind,
    pub message: String,
}

impl VaultError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            kind: VaultErrorKind::InvalidIdentity,
            message: message.into(),
        }
    }

    fn storage(message: impl Into<String>) -> Self {
        Self {
            kind: VaultErrorKind::Storage,
            message: message.into(),
        }
    }
}

pub(crate) fn verify_readback(
    expected: &[u8],
    actual: Option<Zeroizing<Vec<u8>>>,
) -> Result<(), VaultError> {
    if actual.as_ref().map(|value| value.as_slice()) == Some(expected) {
        Ok(())
    } else {
        Err(VaultError::storage(
            "stored plugin credential could not be verified for server launch",
        ))
    }
}

pub(crate) fn configured_from_read(
    value: Result<Option<Zeroizing<Vec<u8>>>, VaultError>,
) -> Result<bool, VaultError> {
    value.map(|value| value.is_some_and(|value| !value.is_empty()))
}

#[cfg(target_os = "macos")]
fn exact_search(keychain: &SecKeychain, account: &str) -> ItemSearchOptions {
    let mut options = ItemSearchOptions::new();
    options
        .keychains(std::slice::from_ref(keychain))
        .class(ItemClass::generic_password())
        .service(KEYCHAIN_SERVICE)
        .account(account);
    options
}

#[cfg(target_os = "macos")]
fn read_data(
    keychain: &SecKeychain,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
    let mut options = exact_search(keychain, account);
    options
        .load_data(true)
        .load_attributes(false)
        .load_refs(false);
    match options.search() {
        Ok(mut items) => match items.len() {
            0 => Ok(None),
            1 => match items.pop() {
                Some(SearchResult::Data(value)) => Ok(Some(Zeroizing::new(value))),
                _ => Err(VaultError::storage(
                    "plugin credential storage returned an unexpected item",
                )),
            },
            _ => Err(VaultError::storage(
                "plugin credential storage returned duplicate items",
            )),
        },
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(VaultError::storage(format!(
            "cannot read plugin credential: {error}"
        ))),
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for VaultError {}

#[cfg(target_os = "macos")]
fn with_resolved_keychain<T>(
    operation: impl FnOnce(&SecKeychain) -> Result<T, VaultError>,
) -> Result<T, VaultError> {
    crate::macos_keychain::with_keychain_lock(|| {
        let keychain = crate::macos_keychain::resolved_keychain().map_err(|error| {
            format!(
                "the macOS Keychain is unavailable; open Keychain Access, make Login the default Keychain, and try again ({error})"
            )
        })?;
        Ok(operation(&keychain))
    })
    .map_err(VaultError::storage)?
}

pub trait CredentialVault: Send + Sync {
    fn set(&self, identity: &CredentialIdentity, value: &[u8]) -> Result<(), VaultError>;
    fn delete(&self, identity: &CredentialIdentity) -> Result<(), VaultError>;
    fn configured(&self, identity: &CredentialIdentity) -> Result<bool, VaultError>;
    fn read_for_launch(
        &self,
        identity: &CredentialIdentity,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct KeychainCredentialVault;

impl CredentialVault for KeychainCredentialVault {
    fn set(&self, identity: &CredentialIdentity, value: &[u8]) -> Result<(), VaultError> {
        if value.is_empty() {
            return Err(VaultError {
                kind: VaultErrorKind::EmptyValue,
                message: "credential value must not be empty".to_string(),
            });
        }
        let account = account_for(identity);
        #[cfg(target_os = "macos")]
        {
            with_resolved_keychain(|keychain| {
                let mut add = ItemAddOptions::new(ItemAddValue::Data {
                    class: ItemClass::generic_password(),
                    data: CFData::from_buffer(value),
                });
                add.set_location(Location::FileKeychain(keychain.clone()))
                    .set_service(KEYCHAIN_SERVICE)
                    .set_account_name(&account)
                    .set_label("Papyrus Agent Plugin credential");
                match add.add() {
                    Ok(()) => {}
                    Err(error) if error.code() == ERR_SEC_DUPLICATE_ITEM => {
                        let search = exact_search(keychain, &account);
                        let mut update = ItemUpdateOptions::new();
                        update.set_value(ItemUpdateValue::Data(CFData::from_buffer(value)));
                        update_item(&search, &update).map_err(|error| {
                            VaultError::storage(format!(
                                "cannot replace plugin credential: {error}"
                            ))
                        })?;
                    }
                    Err(error) => {
                        return Err(VaultError::storage(format!(
                            "cannot store plugin credential: {error}"
                        )))
                    }
                }
                verify_readback(value, read_data(keychain, &account)?)
            })
        }
        #[cfg(target_os = "windows")]
        {
            crate::windows_credentials::write("plugin", &account, value)
                .map_err(VaultError::storage)?;
            let actual = crate::windows_credentials::read("plugin", &account)
                .map_err(VaultError::storage)?;
            verify_readback(value, actual)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (account, value);
            Err(VaultError {
                kind: VaultErrorKind::Unavailable,
                message: "plugin credential storage is unavailable on this platform".to_string(),
            })
        }
    }

    fn delete(&self, identity: &CredentialIdentity) -> Result<(), VaultError> {
        let account = account_for(identity);
        #[cfg(target_os = "macos")]
        {
            with_resolved_keychain(|keychain| {
                let result = exact_search(keychain, &account).delete();
                match result {
                    Ok(()) => Ok(()),
                    Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
                    Err(error) => Err(VaultError::storage(format!(
                        "cannot delete plugin credential: {error}"
                    ))),
                }
            })
        }
        #[cfg(target_os = "windows")]
        {
            crate::windows_credentials::delete("plugin", &account).map_err(VaultError::storage)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = account;
            Err(VaultError {
                kind: VaultErrorKind::Unavailable,
                message: "plugin credential storage is unavailable on this platform".to_string(),
            })
        }
    }

    fn configured(&self, identity: &CredentialIdentity) -> Result<bool, VaultError> {
        let account = account_for(identity);
        #[cfg(target_os = "macos")]
        {
            with_resolved_keychain(|keychain| configured_from_read(read_data(keychain, &account)))
        }
        #[cfg(target_os = "windows")]
        {
            configured_from_read(
                crate::windows_credentials::read("plugin", &account).map_err(VaultError::storage),
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = account;
            Err(VaultError {
                kind: VaultErrorKind::Unavailable,
                message: "plugin credential storage is unavailable on this platform".to_string(),
            })
        }
    }

    fn read_for_launch(
        &self,
        identity: &CredentialIdentity,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        let account = account_for(identity);
        #[cfg(target_os = "macos")]
        {
            with_resolved_keychain(|keychain| read_data(keychain, &account))
        }
        #[cfg(target_os = "windows")]
        {
            crate::windows_credentials::read("plugin", &account).map_err(VaultError::storage)
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = account;
            Err(VaultError {
                kind: VaultErrorKind::Unavailable,
                message: "plugin credential storage is unavailable on this platform".to_string(),
            })
        }
    }
}

pub fn account_for(identity: &CredentialIdentity) -> String {
    format!(
        "plugin:{}:mcp:{}:credential:{}",
        identity.installation_id,
        encode_account_component(&identity.server_id),
        encode_account_component(&identity.credential_id)
    )
}

pub fn encode_account_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(&mut encoded, "%{byte:02X}").expect("writing to String cannot fail");
        }
    }
    encoded
}
