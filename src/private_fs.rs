//! Files and folders private to the current user (REQ-PAP-252 / DET-PAP-236,
//! issue #1159).
//!
//! On Unix a private file has mode `0600` and a private folder `0700`. On
//! Windows the same promise is a protected access list with exactly two
//! full-control entries: the user this process runs as, and the operating
//! system (`SYSTEM`). Nothing is inherited from the parent folder, so a library
//! kept in a folder other users can read still keeps these files to itself.

use std::io;
use std::path::Path;

/// Minimum path length on Windows before converting to a `\\?\` verbatim path.
pub(crate) const WINDOWS_MAX_PATH_MARGIN: usize = 240;

/// Normalize a clean absolute Windows drive path (`C:\...`) to `\\?\C:\...`
/// when `raw` does not already begin with `\\` and has no `.` or `..` segments.
#[cfg(any(windows, test))]
pub(crate) fn windows_verbatim_path(raw: &str) -> String {
    if raw.starts_with(r"\\") {
        return raw.to_string();
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return raw.to_string();
    }
    let mut segments = Vec::new();
    for segment in raw[3..].split(['\\', '/']) {
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return raw.to_string();
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        format!(r"\\?\{}:\", &raw[..1])
    } else {
        format!(r"\\?\{}:\{}", &raw[..1], segments.join(r"\"))
    }
}

/// Convert deep Windows paths (`>= 240` characters) to extended-length `\\?\` paths.
pub(crate) fn windows_fs_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(windows)]
    if path.as_os_str().len() >= WINDOWS_MAX_PATH_MARGIN {
        if let Some(raw) = path.to_str() {
            let verbatim = windows_verbatim_path(raw);
            if verbatim != raw {
                return std::borrow::Cow::Owned(std::path::PathBuf::from(verbatim));
            }
        }
    }
    std::borrow::Cow::Borrowed(path)
}

/// Make an existing file readable and writable by the current user only.
pub fn owner_only_file(path: &Path) -> io::Result<()> {
    imp::restrict(path, false)
}

/// Atomically create and persist a private file with owner-only permissions
/// from creation (Unix `create_new` + mode `0600` + `O_NOFOLLOW`; Windows
/// protected owner-only ACL applied before writing bytes) (REQ-PAP-252,
/// REQ-PAP-346, issues #2022 and #2209).
///
/// Checks `library_fs::ensure_write` first and routes directory creation, open,
/// cleanup, and rename through `crate::library_fs` so writes inside a Protected
/// Library enroll in the change journal instead of triggering false quarantine.
pub fn write_owner_only_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    crate::library_fs::ensure_write(path)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        crate::library_fs::create_dir_all(windows_fs_path(parent).as_ref())?;
    }
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let hex: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let temporary = parent.join(format!(".{hex}.tmp"));
    let temp_fs = windows_fs_path(&temporary);
    let target_fs = windows_fs_path(path);

    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(temp_fs.as_ref())?;
    let write_outcome = (|| -> io::Result<()> {
        #[cfg(windows)]
        owner_only_file(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_outcome {
        let _ = crate::library_fs::remove_file(temp_fs.as_ref());
        return Err(error);
    }
    if let Err(error) = crate::library_fs::rename(temp_fs.as_ref(), target_fs.as_ref()) {
        let _ = crate::library_fs::remove_file(temp_fs.as_ref());
        return Err(error);
    }
    Ok(())
}

/// Make an existing folder usable by the current user only; on Windows its
/// entries are inherited by everything later created inside it.
pub fn owner_only_directory(path: &Path) -> io::Result<()> {
    imp::restrict(path, true)
}

/// The access list of `path` for a test's failure message (SDDL).
#[cfg(all(test, windows))]
pub(crate) fn describe_access(path: &Path) -> String {
    imp::access_list_sddl(path).unwrap_or_else(|error| error.to_string())
}

/// The mode of `path` for a test's failure message.
#[cfg(all(test, unix))]
pub(crate) fn describe_access(path: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|metadata| format!("{:o}", metadata.permissions().mode() & 0o777))
        .unwrap_or_else(|error| error.to_string())
}

/// Whether nobody but the current user (and, on Windows, the operating system)
/// can reach the file. A check that refused a group- or world-readable file on
/// Unix refuses, on Windows, a file whose access list grants anyone else.
pub fn is_owner_only(path: &Path) -> io::Result<bool> {
    imp::is_owner_only(path)
}

/// Decide whether an NTFS owner SID is acceptable for a private file.
#[cfg(any(windows, test))]
fn windows_owner_is_allowed(
    has_owner: bool,
    matches_token_user: bool,
    matches_token_owner: bool,
    matches_system: bool,
) -> bool {
    has_owner && (matches_token_user || matches_token_owner || matches_system)
}

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;

    pub(super) fn restrict(path: &Path, directory: bool) -> io::Result<()> {
        let mode = if directory { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }

    pub(super) fn is_owner_only(path: &Path) -> io::Result<bool> {
        let metadata = std::fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink() {
            return Ok(false);
        }
        // SAFETY: geteuid takes no pointers and cannot fail.
        let euid = unsafe { libc::geteuid() };
        Ok(metadata.uid() == euid && (metadata.permissions().mode() & 0o077) == 0)
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, CreateWellKnownSid, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation, TokenOwner,
        TokenUser, WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, TOKEN_INFORMATION_CLASS, TOKEN_OWNER,
        TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// The well-known SDDL alias of `S-1-5-18`.
    const SYSTEM: &str = "SY";

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        super::windows_fs_path(path)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    /// Read a NUL-terminated UTF-16 string that the system allocated, then free it.
    ///
    /// # Safety
    /// `text` must be a non-null string the caller owns and must free with `LocalFree`.
    unsafe fn take_local_string(text: *mut u16) -> String {
        let mut length = 0;
        // SAFETY: the caller guarantees a NUL-terminated string.
        while unsafe { *text.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: `length` units were just read from the same allocation.
        let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
        // SAFETY: the system allocated it with LocalAlloc.
        unsafe { LocalFree(text.cast::<c_void>()) };
        value
    }

    /// Convert a valid SID pointer into its string form (`S-1-5-...`).
    ///
    /// # Safety
    /// `sid` must point to a valid SID for the duration of this call.
    unsafe fn sid_to_string(sid: PSID) -> io::Result<String> {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: caller guarantees `sid` is valid; `ConvertSidToStringSidW`
        // allocates `text` with LocalAlloc on success.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: ConvertSidToStringSidW allocated the string with LocalAlloc.
        Ok(unsafe { take_local_string(text) })
    }

    /// The string SID of the user this process runs as.
    pub(super) fn current_user_sid() -> io::Result<String> {
        let buffer = token_user()?;
        // SAFETY: `token_user` filled a TOKEN_USER at the start of the buffer.
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        // SAFETY: the SID points into `buffer`, which is still alive.
        unsafe { sid_to_string(user.User.Sid) }
    }

    /// The string SID of the token's default owner (`TokenOwner`).
    #[cfg(test)]
    pub(super) fn current_token_owner_sid() -> io::Result<String> {
        let buffer = token_owner()?;
        // SAFETY: `token_owner` filled a TOKEN_OWNER at the start of the buffer.
        let owner = unsafe { &*buffer.as_ptr().cast::<TOKEN_OWNER>() };
        // SAFETY: the SID points into `buffer`, which is still alive.
        unsafe { sid_to_string(owner.Owner) }
    }

    /// The protected access list for this user: `D:P(A;<inherit>;FA;;;<user>)(A;<inherit>;FA;;;SY)`.
    pub(super) fn owner_only_sddl(user: &str, directory: bool) -> String {
        let inherit = if directory { "OICI" } else { "" };
        format!("D:P(A;{inherit};FA;;;{user})(A;{inherit};FA;;;{SYSTEM})")
    }

    pub(super) fn restrict(path: &Path, directory: bool) -> io::Result<()> {
        let sddl = wide(&owner_only_sddl(&current_user_sid()?, directory));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated; the descriptor is freed below.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: `descriptor` is valid until LocalFree.
        let found = unsafe {
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)
        };
        let result = if found == 0 || present == 0 || dacl.is_null() {
            Err(io::Error::other(
                "the owner-only access list could not be built",
            ))
        } else {
            let name = wide_path(path);
            // SAFETY: `name` is NUL-terminated and `dacl` lives inside `descriptor`.
            let status = unsafe {
                SetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                )
            };
            if status == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(status as i32))
            }
        };
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(descriptor) };
        result
    }

    /// The file's access list in SDDL form (`D:...`), for test messages.
    #[cfg(test)]
    pub(super) fn access_list_sddl(path: &Path) -> io::Result<String> {
        use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
        let name = wide_path(path);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; the descriptor is freed below.
        let status = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `descriptor` is valid until LocalFree.
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                std::ptr::null_mut(),
            )
        };
        let error = io::Error::last_os_error();
        // SAFETY: allocated by GetNamedSecurityInfoW.
        unsafe { LocalFree(descriptor) };
        if converted == 0 {
            return Err(error);
        }
        // SAFETY: allocated by the conversion with LocalAlloc.
        Ok(unsafe { take_local_string(text) })
    }

    /// Query one variable-sized `TOKEN_INFORMATION_CLASS` buffer for this process.
    fn token_information(class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle needs no closing; `token` receives a real handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut needed = 0u32;
        // SAFETY: the sizing call writes only `needed`.
        unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        // SAFETY: the buffer holds at least `needed` bytes.
        let read = unsafe {
            GetTokenInformation(
                token,
                class,
                buffer.as_mut_ptr().cast::<c_void>(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        let error = io::Error::last_os_error();
        // SAFETY: `token` came from OpenProcessToken.
        unsafe { CloseHandle(token) };
        if read == 0 {
            return Err(error);
        }
        Ok(buffer)
    }

    /// The token's TOKEN_USER, kept in an aligned buffer the SID points into.
    fn token_user() -> io::Result<Vec<u64>> {
        token_information(TokenUser)
    }

    /// The token's TOKEN_OWNER, kept in an aligned buffer the SID points into.
    fn token_owner() -> io::Result<Vec<u64>> {
        token_information(TokenOwner)
    }

    /// Whether the file is owned by the process user, its default NTFS owner
    /// (`TokenOwner`, equal to `BUILTIN\Administrators` for elevated tokens),
    /// or `SYSTEM`, and its access list is protected (or purely inherited from
    /// an owner-only folder) and allows only the process user and `SYSTEM`.
    /// SIDs are compared with `EqualSid`, never as text: Windows prints some
    /// accounts as aliases (`LA` for the built-in Administrator the GitHub
    /// runner runs as).
    pub(super) fn is_owner_only(path: &Path) -> io::Result<bool> {
        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
        const ACCESS_DENIED_ACE_TYPE: u8 = 1;
        const INHERITED_ACE: u8 = 0x10;
        if std::fs::symlink_metadata(super::windows_fs_path(path).as_ref())?
            .file_type()
            .is_symlink()
        {
            return Ok(false);
        }
        let buffer = token_user()?;
        // SAFETY: `token_user` filled a TOKEN_USER at the start of the buffer.
        let user = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let owner_buffer = token_owner()?;
        // SAFETY: `token_owner` filled a TOKEN_OWNER at the start of `owner_buffer`.
        let default_owner = unsafe { (*owner_buffer.as_ptr().cast::<TOKEN_OWNER>()).Owner };
        let mut system = [0u64; 12];
        let mut system_size = (system.len() * 8) as u32;
        // SAFETY: the buffer is larger than SECURITY_MAX_SID_SIZE (68 bytes).
        if unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                std::ptr::null_mut(),
                system.as_mut_ptr().cast::<c_void>(),
                &mut system_size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let system_sid: PSID = system.as_mut_ptr().cast::<c_void>();

        let name = wide_path(path);
        let mut owner: PSID = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `name` is NUL-terminated; the descriptor is freed below.
        let status = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                std::ptr::null_mut(),
                &mut dacl,
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let verdict = (|| {
            let owner_ok = super::windows_owner_is_allowed(
                !owner.is_null(),
                !owner.is_null() && unsafe { EqualSid(owner, user) != 0 },
                !owner.is_null()
                    && !default_owner.is_null()
                    && unsafe { EqualSid(owner, default_owner) != 0 },
                !owner.is_null() && unsafe { EqualSid(owner, system_sid) != 0 },
            );
            if !owner_ok {
                return Ok(false);
            }
            let mut control = 0u16;
            let mut revision = 0u32;
            // SAFETY: `descriptor` is valid until LocalFree below.
            if unsafe { GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) } == 0
            {
                return Err(io::Error::last_os_error());
            }
            // A missing access list grants everyone everything.
            if dacl.is_null() {
                return Ok(false);
            }
            // An unprotected list is accepted only when every entry came from
            // the parent folder, e.g. a file created inside an owner-only
            // folder; its own entries are checked below either way.
            let protected = control & SE_DACL_PROTECTED != 0;
            let mut info = ACL_SIZE_INFORMATION {
                AceCount: 0,
                AclBytesInUse: 0,
                AclBytesFree: 0,
            };
            // SAFETY: `dacl` points into `descriptor`; `info` is the matching struct.
            if unsafe {
                GetAclInformation(
                    dacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut allows = 0;
            for index in 0..info.AceCount {
                let mut ace: *mut c_void = std::ptr::null_mut();
                // SAFETY: `index` is below the ACL's entry count.
                if unsafe { GetAce(dacl, index, &mut ace) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: every entry starts with an ACE_HEADER.
                let header = unsafe { *ace.cast::<ACE_HEADER>() };
                if !protected && header.AceFlags & INHERITED_ACE == 0 {
                    return Ok(false);
                }
                let kind = header.AceType;
                match kind {
                    // Deny entries only take access away.
                    ACCESS_DENIED_ACE_TYPE => {}
                    ACCESS_ALLOWED_ACE_TYPE => {
                        // SAFETY: an allow entry is an ACCESS_ALLOWED_ACE; its SID starts at SidStart.
                        let sid: PSID = unsafe {
                            (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast::<c_void>()
                        };
                        // SAFETY: all three are valid SIDs for the duration of the calls.
                        let known =
                            unsafe { EqualSid(sid, user) != 0 || EqualSid(sid, system_sid) != 0 };
                        if !known {
                            return Ok(false);
                        }
                        allows += 1;
                    }
                    // Object, callback and audit entries are not Papyrus's list.
                    _ => return Ok(false),
                }
            }
            Ok(allows > 0)
        })();
        // SAFETY: allocated by GetNamedSecurityInfoW.
        unsafe { LocalFree(descriptor) };
        verdict
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::path::Path;

    pub(super) fn restrict(_path: &Path, _directory: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "private files are unavailable on this platform",
        ))
    }

    pub(super) fn is_owner_only(_path: &Path) -> io::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UT-PAP-1026 (traces to DET-PAP-236, REQ-PAP-252; issue #1159)
    #[test]
    fn ut_pap_1026_private_files_belong_to_the_current_user_only() {
        // CONFORMANCE: REQ-PAP-252 / UT-PAP-1026
        // COUNTEREXAMPLE: the runtime record holding the session token inherits a folder's access list that lets every user of the computer read it.
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("private");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("secret.json");
        std::fs::write(&file, b"{}").unwrap();
        owner_only_directory(&folder).unwrap();
        owner_only_file(&file).unwrap();
        #[cfg(windows)]
        let acl = |path: &Path| imp::access_list_sddl(path).unwrap();
        #[cfg(not(windows))]
        let acl = |_: &Path| String::new();
        assert!(is_owner_only(&folder).unwrap(), "{}", acl(&folder));
        assert!(is_owner_only(&file).unwrap(), "{}", acl(&file));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(
                !is_owner_only(&file).unwrap(),
                "a world-readable file is refused"
            );

            // Issue #2022 (D-20): write_owner_only_atomic creates 0600 files and
            // is_owner_only rejects symlinks even when pointing at a 0600 file.
            let atomic_target = folder.join("atomic.json");
            write_owner_only_atomic(&atomic_target, b"{\"secret\":1}").unwrap();
            assert_eq!(std::fs::read(&atomic_target).unwrap(), b"{\"secret\":1}");
            assert_eq!(
                std::fs::symlink_metadata(&atomic_target)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert!(is_owner_only(&atomic_target).unwrap());
            let link = folder.join("atomic-link.json");
            std::os::unix::fs::symlink(&atomic_target, &link).unwrap();
            assert!(
                !is_owner_only(&link).unwrap(),
                "symlink to a 0600 target must be rejected"
            );
        }

        #[cfg(windows)]
        {
            let user = imp::current_user_sid().unwrap();
            assert!(user.starts_with("S-1-5-"), "{user}");
            // Two allow entries, protected from the parent; the user may be
            // printed as an alias (`LA`), so the entries are counted, not read.
            let folder_acl = imp::access_list_sddl(&folder).unwrap();
            let file_acl = imp::access_list_sddl(&file).unwrap();
            assert!(folder_acl.starts_with("D:P"), "{folder_acl}");
            assert!(file_acl.starts_with("D:P"), "{file_acl}");
            assert!(folder_acl.contains("(A;OICI;FA;;;SY)"), "{folder_acl}");
            assert_eq!(folder_acl.matches("(A;").count(), 2, "{folder_acl}");
            assert_eq!(file_acl.matches("(A;").count(), 2, "{file_acl}");

            // A file created later inside the folder inherits only the two entries.
            let child = folder.join("later.json");
            std::fs::write(&child, b"{}").unwrap();
            assert!(is_owner_only(&child).unwrap(), "{}", acl(&child));

            // Real access lists on a real file, checked by SID, not by text.
            let probe = temp.path().join("probe.json");
            std::fs::write(&probe, b"{}").unwrap();
            set_sddl(&probe, &imp::owner_only_sddl(&user, false), true);
            assert!(is_owner_only(&probe).unwrap(), "{}", acl(&probe));
            set_sddl(&probe, &format!("D:P(A;;FA;;;{user})"), true);
            assert!(is_owner_only(&probe).unwrap(), "the user alone is private");
            set_sddl(
                &probe,
                &format!("D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;FR;;;WD)"),
                true,
            );
            assert!(!is_owner_only(&probe).unwrap(), "Everyone may read");
            set_sddl(&probe, &format!("D:P(A;;FA;;;{user})(A;;FA;;;BU)"), true);
            assert!(!is_owner_only(&probe).unwrap(), "every user may read");
            set_sddl(&probe, &format!("D:P(D;;FA;;;WD)(A;;FA;;;{user})"), true);
            assert!(
                is_owner_only(&probe).unwrap(),
                "a deny entry takes nothing away from privacy"
            );
            set_sddl(&probe, &format!("D:(A;;FA;;;{user})"), false);
            assert!(
                !is_owner_only(&probe).unwrap(),
                "an unprotected list inherits the folder's"
            );
        }
    }

    /// UT-PAP-1193 (traces to DET-PAP-236, REQ-PAP-252; issue #2149)
    #[test]
    fn ut_pap_1193_windows_token_owner_sid_accepted_without_relaxing_dacl() {
        // CONFORMANCE: REQ-PAP-252 / UT-PAP-1193
        // COUNTEREXAMPLE: an elevated Windows process's private file owned by TokenOwner (BUILTIN\Administrators) is rejected by is_owner_only, or a foreign owner / BUILTIN\Administrators DACL allow entry is accepted.
        assert!(!windows_owner_is_allowed(false, true, true, true));
        assert!(!windows_owner_is_allowed(false, false, false, false));
        assert!(!windows_owner_is_allowed(true, false, false, false));
        assert!(windows_owner_is_allowed(true, true, false, false));
        assert!(windows_owner_is_allowed(true, false, true, false));
        assert!(windows_owner_is_allowed(true, false, false, true));

        let temp = tempfile::tempdir().unwrap();
        let atomic_file = temp.path().join("atomic.json");
        write_owner_only_atomic(&atomic_file, b"{\"secret\":true}").unwrap();
        assert_eq!(std::fs::read(&atomic_file).unwrap(), b"{\"secret\":true}");
        assert!(
            is_owner_only(&atomic_file).unwrap(),
            "{}",
            describe_access(&atomic_file)
        );

        #[cfg(windows)]
        {
            let user = imp::current_user_sid().unwrap();
            let token_owner = imp::current_token_owner_sid().unwrap();
            assert!(user.starts_with("S-1-5-"), "{user}");
            assert!(token_owner.starts_with("S-1-5-"), "{token_owner}");

            let atomic_acl = imp::access_list_sddl(&atomic_file).unwrap();
            assert!(atomic_acl.starts_with("D:P"), "{atomic_acl}");
            assert_eq!(atomic_acl.matches("(A;").count(), 2, "{atomic_acl}");

            let folder = temp.path().join("elevated-dir");
            std::fs::create_dir(&folder).unwrap();
            owner_only_directory(&folder).unwrap();
            let child = folder.join("inherited.json");
            std::fs::write(&child, b"{}").unwrap();
            assert!(
                is_owner_only(&child).unwrap(),
                "{}",
                describe_access(&child)
            );

            let probe = temp.path().join("ba-dacl.json");
            std::fs::write(&probe, b"{}").unwrap();
            set_sddl(&probe, &format!("D:P(A;;FA;;;{user})(A;;FA;;;BA)"), true);
            assert!(
                !is_owner_only(&probe).unwrap(),
                "BUILTIN\\Administrators must not be allowed in the DACL"
            );
        }
    }

    #[cfg(windows)]
    fn set_sddl(path: &Path, sddl: &str, protected: bool) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{
            GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            UNPROTECTED_DACL_SECURITY_INFORMATION,
        };
        let inheritance = if protected {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: test-only; every pointer is valid for the calls below.
        unsafe {
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    text.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut()
                ),
                0
            );
            assert_ne!(
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted),
                0
            );
            assert_eq!(
                SetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | inheritance,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null()
                ),
                0
            );
            LocalFree(descriptor);
        }
    }
}
