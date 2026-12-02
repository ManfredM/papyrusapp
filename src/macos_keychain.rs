//! Shared macOS Keychain targeting (DET-PAP-038, DET-PAP-196).
//!
//! Production uses the login/default Keychain. Unattended tests name a
//! throwaway file Keychain with `PAPYRUS_TEST_KEYCHAIN` and never search login.

pub const TEST_KEYCHAIN_ENV: &str = "PAPYRUS_TEST_KEYCHAIN";

#[cfg(target_os = "macos")]
const TEST_KEYCHAIN_PASSWORD: &str = "papyrus-test-keychain";

#[cfg(target_os = "macos")]
use std::cell::Cell;
#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::{Mutex, OnceLock};

#[cfg(target_os = "macos")]
thread_local! {
    static KEYCHAIN_LOCK_HELD: Cell<bool> = const { Cell::new(false) };
}

#[cfg(target_os = "macos")]
use core_foundation::data::CFData;
#[cfg(target_os = "macos")]
use security_framework::item::{
    update_item, ItemAddOptions, ItemAddValue, ItemClass, ItemSearchOptions, ItemUpdateOptions,
    ItemUpdateValue, Location, SearchResult,
};
#[cfg(target_os = "macos")]
use security_framework::os::macos::keychain::{CreateOptions, KeychainSettings, SecKeychain};

#[cfg(target_os = "macos")]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25_300;
#[cfg(target_os = "macos")]
const ERR_SEC_DUPLICATE_ITEM: i32 = -25_299;

#[cfg(target_os = "macos")]
pub(crate) static KEYCHAIN_OPERATION: Mutex<()> = Mutex::new(());

#[cfg(target_os = "macos")]
static PROCESS_TEST_KEYCHAIN: OnceLock<PathBuf> = OnceLock::new();

/// Create a process-private file Keychain and export `PAPYRUS_TEST_KEYCHAIN`
/// when the variable is not already set. Integration tests call this from
/// `test_app` before any secret or vault operation.
#[cfg(target_os = "macos")]
pub fn ensure_process_test_keychain() {
    PROCESS_TEST_KEYCHAIN.get_or_init(|| {
        if let Ok(existing) = std::env::var(TEST_KEYCHAIN_ENV) {
            let path = PathBuf::from(existing);
            if !path.as_os_str().is_empty() {
                return path;
            }
        }
        let path =
            std::env::temp_dir().join(format!("papyrus-test-{}.keychain-db", std::process::id()));
        std::env::set_var(TEST_KEYCHAIN_ENV, &path);
        path
    });
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_process_test_keychain() {}

#[cfg(target_os = "macos")]
pub(crate) fn with_keychain_lock<T>(body: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if KEYCHAIN_LOCK_HELD.with(Cell::get) {
        return body();
    }
    let _guard = KEYCHAIN_OPERATION
        .lock()
        .map_err(|_| "Keychain storage is unavailable".to_string())?;
    KEYCHAIN_LOCK_HELD.with(|held| held.set(true));
    let result = body();
    KEYCHAIN_LOCK_HELD.with(|held| held.set(false));
    result
}

#[cfg(target_os = "macos")]
pub(crate) fn resolved_keychain() -> Result<SecKeychain, String> {
    #[cfg(test)]
    ensure_process_test_keychain();
    // REQ-PAP-064 / DET-PAP-038 (issue #1845): ignore ambient PAPYRUS_TEST_KEYCHAIN
    // in shipping release launches unless --test-keychain or --test-provider-environment
    // was explicitly passed on argv.
    if crate::secrets::test_keychain_permitted() {
        if let Some(value) = std::env::var_os(TEST_KEYCHAIN_ENV).filter(|v| !v.is_empty()) {
            return open_or_create_file_keychain(Path::new(&value));
        }
    }
    SecKeychain::default()
        .map_err(|error| format!("the default macOS Keychain is unavailable ({error})"))
}

#[cfg(target_os = "macos")]
fn open_or_create_file_keychain(path: &Path) -> Result<SecKeychain, String> {
    if path.as_os_str().is_empty() {
        return Err("PAPYRUS_TEST_KEYCHAIN must be a non-empty path".into());
    }
    if let Some(parent) = path.parent() {
        crate::library_fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create test Keychain directory: {error}"))?;
    }
    let mut keychain = if path.exists() {
        SecKeychain::open(path)
            .map_err(|error| format!("cannot open test Keychain {}: {error}", path.display()))?
    } else {
        CreateOptions::new()
            .password(TEST_KEYCHAIN_PASSWORD)
            .prompt_user(false)
            .create(path)
            .map_err(|error| format!("cannot create test Keychain {}: {error}", path.display()))?
    };
    keychain
        .unlock(Some(TEST_KEYCHAIN_PASSWORD))
        .map_err(|error| format!("cannot unlock test Keychain: {error}"))?;
    let mut settings = KeychainSettings::new();
    settings.set_lock_on_sleep(false);
    settings.set_lock_interval(None);
    keychain
        .set_settings(&settings)
        .map_err(|error| format!("cannot configure test Keychain: {error}"))?;
    Ok(keychain)
}

#[cfg(target_os = "macos")]
fn exact_search(keychain: &SecKeychain, service: &str, account: &str) -> ItemSearchOptions {
    let mut options = ItemSearchOptions::new();
    options
        .keychains(std::slice::from_ref(keychain))
        .class(ItemClass::generic_password())
        .service(service)
        .account(account);
    options
}

#[cfg(target_os = "macos")]
fn read_generic(
    keychain: &SecKeychain,
    service: &str,
    account: &str,
) -> Result<Option<String>, String> {
    let mut options = exact_search(keychain, service, account);
    options
        .load_data(true)
        .load_attributes(false)
        .load_refs(false);
    match options.search() {
        Ok(mut items) => match items.len() {
            0 => Ok(None),
            1 => match items.pop() {
                Some(SearchResult::Data(value)) => String::from_utf8(value)
                    .map(Some)
                    .map_err(|error| format!("Keychain item for {account} is not UTF-8: {error}")),
                _ => Err(format!(
                    "Keychain item for {account} has an unexpected shape"
                )),
            },
            _ => Err(format!("Keychain returned duplicate items for {account}")),
        },
        Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
        Err(error) => Err(format!("cannot read Keychain item {account}: {error}")),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn get_generic_password(service: &str, account: &str) -> Result<Option<String>, String> {
    with_keychain_lock(|| {
        let keychain = resolved_keychain()?;
        read_generic(&keychain, service, account)
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn set_generic_password(
    service: &str,
    account: &str,
    value: &[u8],
) -> Result<(), String> {
    with_keychain_lock(|| {
        let keychain = resolved_keychain()?;
        let mut add = ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: CFData::from_buffer(value),
        });
        add.set_location(Location::FileKeychain(keychain.clone()))
            .set_service(service)
            .set_account_name(account)
            .set_label("Papyrus provider credential");
        match add.add() {
            Ok(()) => {}
            Err(error) if error.code() == ERR_SEC_DUPLICATE_ITEM => {
                let search = exact_search(&keychain, service, account);
                let mut update = ItemUpdateOptions::new();
                update.set_value(ItemUpdateValue::Data(CFData::from_buffer(value)));
                update_item(&search, &update)
                    .map_err(|error| format!("cannot replace Keychain item {account}: {error}"))?;
            }
            Err(error) => return Err(format!("cannot store Keychain item {account}: {error}")),
        }
        match read_generic(&keychain, service, account)? {
            Some(stored) if stored.as_bytes() == value => Ok(()),
            _ => Err(format!(
                "stored Keychain item {account} could not be verified"
            )),
        }
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn delete_generic_password(service: &str, account: &str) -> Result<(), String> {
    with_keychain_lock(|| {
        let keychain = resolved_keychain()?;
        match exact_search(&keychain, service, account).delete() {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(error) => Err(format!("cannot remove Keychain item {account}: {error}")),
        }
    })
}

#[cfg(all(test, target_os = "macos"))]
fn with_isolated_file_keychain<T>(path: &Path, body: impl FnOnce() -> T) -> T {
    with_keychain_lock(|| {
        let previous = std::env::var_os(TEST_KEYCHAIN_ENV);
        std::env::set_var(TEST_KEYCHAIN_ENV, path);
        let result = body();
        match previous {
            Some(value) => std::env::set_var(TEST_KEYCHAIN_ENV, value),
            None => std::env::remove_var(TEST_KEYCHAIN_ENV),
        }
        Ok(result)
    })
    .expect("test Keychain lock")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-064 / UT-PAP-316
    /// CONFORMANCE: REQ-PAP-219 / UT-PAP-316
    /// COUNTEREXAMPLE: an empty PAPYRUS_TEST_KEYCHAIN file still returns the
    /// login OpenAI key, check-all.sh skips it_pap_024, or release preparation
    /// starts a separate unisolated Cargo test.
    #[test]
    fn ut_pap_316_test_keychain_isolates_login_items() {
        let check_all = crate::library_fs::read_to_string("scripts/check-all.sh")
            .expect("check-all.sh at package root");
        assert!(
            check_all.contains("PAPYRUS_TEST_KEYCHAIN"),
            "check-all.sh must export the throwaway file Keychain"
        );
        assert!(
            !check_all.contains("--skip it_pap_024"),
            "check-all.sh must not skip IT-PAP-024 once the test Keychain exists"
        );
        let release = crate::library_fs::read_to_string("scripts/release-macos.sh")
            .expect("release-macos.sh at package root");
        assert!(
            release.contains(
                "run_qualification_suite release-gate python3 scripts/release-gate.py run --in-release"
            ),
            "release-macos.sh must inherit the release gate's throwaway Keychain instead of running Cargo separately"
        );
        assert!(
            !release.contains("cargo test"),
            "release-macos.sh must not duplicate the mirror's Cargo test boundary"
        );

        #[cfg(target_os = "macos")]
        {
            isolate_live_keychain();
        }
    }

    #[cfg(target_os = "macos")]
    fn isolate_live_keychain() {
        use crate::plugins::credentials::{
            account_for, CredentialIdentity, CredentialVault, KeychainCredentialVault,
        };
        use crate::secrets::{self, PROVIDER_KEYS};

        let root = tempfile::TempDir::new().expect("tempdir");
        let path = root.path().join("isolated.keychain-db");
        with_isolated_file_keychain(&path, || {
            for (_, account) in PROVIDER_KEYS {
                assert!(
                    !secrets::keychain_configured(account),
                    "{account} must be missing on an empty test Keychain even if login holds it"
                );
                assert_eq!(
                    secrets::get(account),
                    None,
                    "{account} must not resolve from login or the process environment"
                );
            }
            secrets::set("openai", "disposable-ut-pap-316")
                .expect("write disposable provider item to the test Keychain");
            assert_eq!(
                secrets::get("PAPYRUS_OPENAI_API_KEY").as_deref(),
                Some("disposable-ut-pap-316")
            );
            assert!(secrets::keychain_configured("PAPYRUS_OPENAI_API_KEY"));
            secrets::delete("openai").expect("delete disposable provider item");
            assert!(!secrets::keychain_configured("PAPYRUS_OPENAI_API_KEY"));
            assert_eq!(secrets::get("PAPYRUS_OPENAI_API_KEY"), None);

            let identity =
                CredentialIdentity::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "github", "ut-pap-316")
                    .expect("vault identity");
            let vault = KeychainCredentialVault;
            vault
                .set(&identity, b"plugin-disposable-ut-pap-316")
                .expect("write disposable plugin item");
            let read = vault
                .read_for_launch(&identity)
                .expect("read plugin item")
                .expect("plugin item present");
            assert_eq!(read.as_slice(), b"plugin-disposable-ut-pap-316");
            vault.delete(&identity).expect("delete plugin item");
            assert!(!vault
                .configured(&identity)
                .expect("configured after delete"));
            let _ = account_for(&identity);
        });

        let other = root.path().join("other.keychain-db");
        with_isolated_file_keychain(&other, || {
            assert_eq!(
                crate::secrets::get("PAPYRUS_OPENAI_API_KEY"),
                None,
                "a second empty file Keychain must not see the first file's items"
            );
        });

        let listed = std::process::Command::new("security")
            .args(["list-keychains"])
            .output()
            .expect("security list-keychains");
        let stdout = String::from_utf8_lossy(&listed.stdout);
        assert!(
            !stdout.contains(path.file_name().unwrap().to_string_lossy().as_ref()),
            "the test file Keychain must not join the default search list: {stdout}"
        );
    }
}
