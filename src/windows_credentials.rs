//! Current-user Windows Credential Manager adapter (DET-PAP-237).

#[cfg(target_os = "windows")]
use zeroize::Zeroizing;

/// `ERROR_NOT_FOUND`: no credential exists under the target name.
#[cfg(target_os = "windows")]
const NOT_FOUND: i32 = 1168;

/// The Credential Manager target for one secret. Scope is `provider` or
/// `plugin`; neither part may be empty or contain NUL, and the scope may not
/// contain the separator.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn target(scope: &str, account: &str) -> Result<String, String> {
    if scope.is_empty()
        || account.is_empty()
        || scope.contains('/')
        || scope.contains('\0')
        || account.contains('\0')
    {
        return Err("invalid credential identity".into());
    }
    Ok(format!("ManfredM.Papyrus/{scope}/{account}"))
}

#[cfg(target_os = "windows")]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

#[cfg(target_os = "windows")]
pub fn read(scope: &str, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };

    let target = wide(&target(scope, account)?);
    let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: the target is NUL-terminated; a successful result is freed by CredFree.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(NOT_FOUND) => Ok(None),
            _ => Err(format!("cannot read the Windows credential: {error}")),
        };
    }
    // SAFETY: CredReadW returned a valid structure whose blob holds
    // CredentialBlobSize bytes; it is copied before CredFree.
    let value = unsafe {
        let row = &*credential;
        let bytes = if row.CredentialBlob.is_null() || row.CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(row.CredentialBlob, row.CredentialBlobSize as usize).to_vec()
        };
        CredFree(credential as *const core::ffi::c_void);
        Zeroizing::new(bytes)
    };
    Ok(Some(value))
}

#[cfg(target_os = "windows")]
pub fn write(scope: &str, account: &str, value: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    if value.is_empty() {
        return Err("a credential value must not be empty".into());
    }
    let mut target = wide(&target(scope, account)?);
    let mut user = wide(account);
    // SAFETY: an all-zero CREDENTIALW is a valid empty structure.
    let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
    credential.Type = CRED_TYPE_GENERIC;
    credential.TargetName = target.as_mut_ptr();
    credential.UserName = user.as_mut_ptr();
    credential.CredentialBlobSize = value
        .len()
        .try_into()
        .map_err(|_| "the credential is too large")?;
    credential.CredentialBlob = value.as_ptr().cast_mut();
    // Kept for this user on this computer; never roamed to other computers.
    credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
    // SAFETY: every pointer stays valid for the duration of the call.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err(format!(
            "cannot save the Windows credential: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn delete(scope: &str, account: &str) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};

    let target = wide(&target(scope, account)?);
    // SAFETY: the target is a valid NUL-terminated UTF-16 string.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(NOT_FOUND) {
            return Err(format!("cannot remove the Windows credential: {error}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-253 / UT-PAP-373
    /// COUNTEREXAMPLE: deleting a key that was never saved reports an error in
    /// Settings, or a replaced key still returns the old value.
    #[test]
    fn ut_pap_373_credential_manager_round_trip_and_failures() {
        assert_eq!(
            target("provider", "xai").as_deref(),
            Ok("ManfredM.Papyrus/provider/xai")
        );
        for (scope, account) in [
            ("", "xai"),
            ("provider", ""),
            ("pro/vider", "xai"),
            ("provider", "x\0ai"),
            ("pro\0vider", "xai"),
        ] {
            assert!(
                target(scope, account).is_err(),
                "identity accepted: {scope:?}/{account:?}"
            );
        }
        assert_eq!(
            crate::secrets::metadata_source(true).0,
            crate::platform::secure_store_name()
        );
        assert_eq!(crate::secrets::metadata_source(false).0, "missing");

        #[cfg(target_os = "windows")]
        {
            struct Cleanup(String);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = delete("provider", &self.0);
                }
            }
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let account = format!("PapyrusTest-{}-{nanos}", std::process::id());
            let _cleanup = Cleanup(account.clone());

            assert_eq!(read("provider", &account).unwrap(), None);
            write("provider", &account, b"first-secret").unwrap();
            assert_eq!(
                read("provider", &account)
                    .unwrap()
                    .as_deref()
                    .map(Vec::as_slice),
                Some(&b"first-secret"[..])
            );
            write("provider", &account, b"second-secret").unwrap();
            assert_eq!(
                read("provider", &account)
                    .unwrap()
                    .as_deref()
                    .map(Vec::as_slice),
                Some(&b"second-secret"[..])
            );
            assert!(
                read("plugin", &account).unwrap().is_none(),
                "scopes must not share secrets"
            );
            assert!(write("provider", &account, b"").is_err());
            delete("provider", &account).unwrap();
            assert_eq!(read("provider", &account).unwrap(), None);
            delete("provider", &account).expect("removing an absent credential succeeds");
        }
    }
}
