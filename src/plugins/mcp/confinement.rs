//! REQ-PAP-346 / DET-PAP-341: external processes cannot modify library authority.
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};
static LIBRARIES: OnceLock<RwLock<BTreeSet<PathBuf>>> = OnceLock::new();

pub(crate) fn register_library(root: &Path) {
    LIBRARIES
        .get_or_init(Default::default)
        .write()
        .expect("plugin library boundaries")
        .insert(root.canonicalize().unwrap_or_else(|_| root.into()));
}

pub(super) fn canonicalize_allowing_absent_tail(path: &Path) -> io::Result<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = current.canonicalize() {
            let mut result = canonical;
            for part in missing.into_iter().rev() {
                result.push(part);
            }
            return Ok(result);
        }
        let name = current
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cannot resolve path"))?;
        missing.push(name.to_os_string());
        current = current
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cannot resolve path"))?;
    }
}

#[cfg(target_os = "macos")]
fn real_home_dir() -> Option<PathBuf> {
    use std::ffi::CStr;

    let mut buf_len = unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) };
    if buf_len <= 0 {
        buf_len = 16384;
    }
    let mut buf = vec![0u8; buf_len as usize];
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let uid = unsafe { libc::getuid() };
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        )
    };
    if rc == 0 && !result.is_null() {
        let pwd = unsafe { pwd.assume_init() };
        if !pwd.pw_dir.is_null() {
            if let Ok(text) = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_str() {
                if !text.is_empty() {
                    return Some(PathBuf::from(text));
                }
            }
        }
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn case_insensitive_ere(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len() * 4);
    for ch in literal.chars() {
        if ch.is_ascii_alphabetic() {
            out.push('[');
            out.push(ch.to_ascii_lowercase());
            out.push(ch.to_ascii_uppercase());
            out.push(']');
        } else {
            if matches!(
                ch,
                '.' | '[' | ']' | '(' | ')' | '+' | '*' | '?' | '{' | '}' | '^' | '$' | '|' | '\\'
            ) {
                out.push('\\');
            }
            out.push(ch);
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn sbpl_literal(path: &Path) -> io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::other("confined path is not UTF-8"))?;
    serde_json::to_string(text).map_err(io::Error::other)
}

#[cfg(target_os = "macos")]
pub(super) fn apply(
    command: &mut tokio::process::Command,
    plugin_root: &Path,
    plugin_data: &Path,
) -> io::Result<()> {
    use std::{
        ffi::{c_char, CString},
        os::unix::process::CommandExt,
    };
    extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
        fn sandbox_free_error(error: *mut c_char);
    }
    let canonical_plugin_root = plugin_root.canonicalize()?;
    let canonical_plugin_data = canonicalize_allowing_absent_tail(plugin_data)?;
    let mut denied_subpaths = LIBRARIES
        .get_or_init(Default::default)
        .read()
        .map_err(|_| io::Error::other("plugin library boundaries unavailable"))?
        .clone();
    if let Some(runtime_parent) = canonical_plugin_data.parent() {
        if runtime_parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".plugin-runtime"))
        {
            denied_subpaths.insert(runtime_parent.to_path_buf());
        }
    }
    let mut sensitive_roots = vec![PathBuf::from("/Library/Keychains")];
    if let Some(home) = real_home_dir() {
        let canonical_home = canonicalize_allowing_absent_tail(&home).unwrap_or(home);
        for rel in [
            "Library/Keychains",
            ".ssh",
            ".aws",
            ".gnupg",
            "Library/Application Support/Papyrus",
            "Library/Mobile Documents",
        ] {
            sensitive_roots.push(canonical_home.join(rel));
        }
    }
    for root in sensitive_roots {
        let resolved = canonicalize_allowing_absent_tail(&root).unwrap_or(root.clone());
        if let Ok(stripped) = resolved.strip_prefix("/Users") {
            denied_subpaths.insert(Path::new("/System/Volumes/Data/Users").join(stripped));
        }
        denied_subpaths.insert(resolved);
    }

    let mut policy = String::from("(version 1)(allow default)");
    for root in &denied_subpaths {
        let literal = sbpl_literal(root)?;
        policy.push_str(&format!("(deny file-read* (subpath {literal}))"));
        policy.push_str(&format!("(deny file-write* (subpath {literal}))"));
    }
    // Cover future destinations and sensitive host/control paths too: changing
    // library location cannot open a read or write window for a running child,
    // and Seatbelt resolves symlinks and aliases. Case-insensitive ERE classes
    // prevent APFS case-variant bypasses (issue #2003).
    let pkg_pattern = format!(
        r#"(^|/)[.]?{}(/|$)"#,
        case_insensitive_ere("Papyrus Library.papyruslibrary")
    );
    policy.push_str(&format!(r#"(deny file-read* (regex #"{pkg_pattern}"))"#));
    policy.push_str(&format!(r#"(deny file-write* (regex #"{pkg_pattern}"))"#));
    let secret_names = [
        ".runtime-session.json",
        ".update-handoff.json",
        "node.key",
        "library-vault",
    ]
    .into_iter()
    .map(case_insensitive_ere)
    .collect::<Vec<_>>()
    .join("|");
    let secret_pattern = format!(r#"(^|/)({secret_names})(/|$)"#);
    policy.push_str(&format!(r#"(deny file-read* (regex #"{secret_pattern}"))"#));
    policy.push_str(&format!(
        r#"(deny file-write* (regex #"{secret_pattern}"))"#
    ));
    let keychain_pattern = format!(
        r#"^({})?{}[^/]+{}(/|$)"#,
        case_insensitive_ere("/System/Volumes/Data"),
        case_insensitive_ere("/Users/"),
        case_insensitive_ere("/Library/Keychains"),
    );
    policy.push_str(&format!(
        r#"(deny file-read* (regex #"{keychain_pattern}"))"#
    ));
    policy.push_str(&format!(
        r#"(deny file-write* (regex #"{keychain_pattern}"))"#
    ));

    // Deny Keychain & authentication Mach IPC lookups while keeping TLS trust store checks working.
    for service in [
        "com.apple.SecurityServer",
        "com.apple.secd",
        "com.apple.securityd.xpc",
    ] {
        policy.push_str(&format!(r#"(deny mach-lookup (global-name "{service}"))"#));
    }
    for prefix in ["com.apple.security.", "com.apple.CoreAuthentication."] {
        policy.push_str(&format!(
            r#"(deny mach-lookup (global-name-prefix "{prefix}"))"#
        ));
    }

    // Allow stat/lstat on ancestor directories of plugin_root and plugin_data so
    // getcwd() and realpath() succeed without allowing opendir on library roots.
    let mut metadata_ancestors = BTreeSet::new();
    for leaf in [&canonical_plugin_root, &canonical_plugin_data] {
        let mut cursor = leaf.parent();
        while let Some(ancestor) = cursor {
            if ancestor.as_os_str().is_empty() || ancestor == Path::new("/") {
                break;
            }
            metadata_ancestors.insert(ancestor.to_path_buf());
            cursor = ancestor.parent();
        }
    }
    for ancestor in &metadata_ancestors {
        let literal = sbpl_literal(ancestor)?;
        policy.push_str(&format!("(allow file-read-metadata (literal {literal}))"));
    }

    // Grant read-write to this installation's plugin_data, and read-only to its
    // immutable plugin_root (ending with an explicit write deny on plugin_root).
    let data_literal = sbpl_literal(&canonical_plugin_data)?;
    policy.push_str(&format!("(allow file-read* (subpath {data_literal}))"));
    policy.push_str(&format!("(allow file-write* (subpath {data_literal}))"));
    let root_literal = sbpl_literal(&canonical_plugin_root)?;
    policy.push_str(&format!("(allow file-read* (subpath {root_literal}))"));
    policy.push_str(&format!("(deny file-write* (subpath {root_literal}))"));

    let policy = CString::new(policy).map_err(io::Error::other)?;
    unsafe {
        command.as_std_mut().pre_exec(move || {
            let mut message = std::ptr::null_mut();
            let result = sandbox_init(policy.as_ptr(), 0, &mut message);
            if !message.is_null() {
                sandbox_free_error(message);
            }
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
        });
    }
    Ok(())
}
/// Strip the `\\?\` verbatim prefix on Windows when the underlying drive path
/// is shorter than 240 characters (preserving `\\?\UNC\...` and deep paths).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str() {
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if !rest.to_ascii_uppercase().starts_with(r"UNC\")
                && rest.len() < 240
                && bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'\\' || bytes[2] == b'/')
            {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

/// Deterministic AppContainer profile name scoped to one plugin installation's
/// canonical `plugin_data` directory (`Papyrus.Mcp.<32-hex>`, 44 ASCII chars).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_appcontainer_profile_name(canonical_plugin_data: &Path) -> String {
    use sha2::{Digest, Sha256};

    let normalized = strip_windows_verbatim_prefix(canonical_plugin_data)
        .to_string_lossy()
        .to_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("Papyrus.Mcp.{hex}")
}

#[cfg(any(target_os = "windows", test))]
fn os_str_to_utf16_units(value: &std::ffi::OsStr) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        value.encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        value.to_string_lossy().encode_utf16().collect()
    }
}

#[cfg(any(target_os = "windows", test))]
fn append_windows_quoted_arg(out: &mut Vec<u16>, arg: &[u16]) {
    let needs_quotes = arg.is_empty()
        || arg
            .iter()
            .any(|&unit| unit == b' ' as u16 || unit == b'\t' as u16 || unit == b'"' as u16);
    if !needs_quotes {
        out.extend_from_slice(arg);
        return;
    }
    out.push(b'"' as u16);
    let mut backslashes = 0usize;
    for &unit in arg {
        if unit == b'\\' as u16 {
            backslashes += 1;
        } else if unit == b'"' as u16 {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2 + 1));
            backslashes = 0;
            out.push(b'"' as u16);
        } else {
            out.extend(std::iter::repeat_n(b'\\' as u16, backslashes));
            backslashes = 0;
            out.push(unit);
        }
    }
    out.extend(std::iter::repeat_n(b'\\' as u16, backslashes * 2));
    out.push(b'"' as u16);
}

/// Encode `program` and `args` into a NUL-terminated UTF-16 Windows command
/// line following MSVC CRT / `CommandLineToArgvW` quoting rules.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_windows_command_line(
    program: &std::ffi::OsStr,
    args: &[std::ffi::OsString],
) -> Vec<u16> {
    let mut out = Vec::new();
    append_windows_quoted_arg(&mut out, &os_str_to_utf16_units(program));
    for arg in args {
        out.push(b' ' as u16);
        append_windows_quoted_arg(&mut out, &os_str_to_utf16_units(arg));
    }
    out.push(0);
    out
}

/// Encode environment variables into a case-insensitively sorted,
/// double-NUL-terminated UTF-16 block for `CreateProcessW` with
/// `CREATE_UNICODE_ENVIRONMENT`.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_windows_environment_block(vars: &[(&str, &str)]) -> Vec<u16> {
    if vars.is_empty() {
        return vec![0, 0];
    }
    let mut sorted = vars.to_vec();
    sorted.sort_by(|left, right| {
        left.0
            .to_ascii_uppercase()
            .cmp(&right.0.to_ascii_uppercase())
            .then_with(|| left.0.cmp(right.0))
    });
    let mut out = Vec::new();
    for (name, value) in sorted {
        out.extend(name.encode_utf16());
        out.push(b'=' as u16);
        out.extend(value.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

#[cfg(target_os = "windows")]
pub(super) mod windows {
    use std::{
        ffi::{c_void, OsString},
        io,
        os::windows::{
            ffi::OsStrExt,
            io::{FromRawHandle, RawHandle},
        },
        path::{Path, PathBuf},
        time::Duration,
    };

    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, LocalFree, SetHandleInformation, ERROR_ACCESS_DENIED,
            ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, STILL_ACTIVE,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::{
            Authorization::{
                BuildTrusteeWithSidW, ConvertSidToStringSidW,
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
                SetEntriesInAclW, SetNamedSecurityInfoW, DENY_ACCESS, EXPLICIT_ACCESS_W,
                GRANT_ACCESS, REVOKE_ACCESS, SDDL_REVISION_1, SE_FILE_OBJECT, TRUSTEE_W,
            },
            CreateWellKnownSid, FreeSid, GetSecurityDescriptorDacl, GetTokenInformation,
            Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName},
            TokenUser, WinCapabilityInternetClientSid, WinCapabilityPrivateNetworkClientServerSid,
            ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
            SID_AND_ATTRIBUTES, SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            DELETE, FILE_APPEND_DATA, FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
            FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
        },
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Pipes::CreatePipe,
            Threading::{
                CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
                GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcessToken,
                ResumeThread, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
                CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
                EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                STARTF_USESTDHANDLES, STARTUPINFOEXW,
            },
        },
    };

    const SE_GROUP_ENABLED: u32 = 0x0000_0004;

    use super::{
        canonicalize_allowing_absent_tail, encode_windows_command_line,
        encode_windows_environment_block, strip_windows_verbatim_prefix,
        windows_appcontainer_profile_name, LIBRARIES,
    };

    const PLUGIN_DATA_APPCONTAINER_ACCESS: &str = "0x001301ff";
    const READ_EXECUTE_RIGHTS: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    const DENY_WRITE_DELETE_ACL_RIGHTS: u32 = FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | DELETE
        | FILE_DELETE_CHILD
        | WRITE_DAC
        | WRITE_OWNER;

    fn wide_str(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        crate::private_fs::windows_fs_path(path)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    unsafe fn take_local_wide_string(ptr: *mut u16) -> String {
        let mut len = 0usize;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) });
        unsafe { LocalFree(ptr.cast()) };
        text
    }

    unsafe fn sid_to_string(sid: PSID) -> io::Result<String> {
        let mut ptr: *mut u16 = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut ptr) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { take_local_wide_string(ptr) })
    }

    fn current_user_sid_string() -> io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _token_guard = OwnedWinHandle(token);
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        }
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        unsafe { sid_to_string(user.User.Sid) }
    }

    struct OwnedWinHandle(HANDLE);

    impl OwnedWinHandle {
        fn into_raw(mut self) -> HANDLE {
            let raw = self.0;
            self.0 = std::ptr::null_mut();
            raw
        }
    }

    impl Drop for OwnedWinHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    // SAFETY: `OwnedWinHandle` uniquely owns a Win32 kernel handle.
    unsafe impl Send for OwnedWinHandle {}
    // SAFETY: `OwnedWinHandle` uniquely owns a Win32 kernel handle.
    unsafe impl Sync for OwnedWinHandle {}

    pub(crate) struct AppContainerProfile {
        sid: PSID,
    }

    impl AppContainerProfile {
        pub(crate) fn create_or_open(profile_name: &str) -> io::Result<Self> {
            let wide_name = wide_str(profile_name);
            let wide_display = wide_str("Papyrus Local MCP Server");
            let wide_desc = wide_str("Confined local stdio MCP plugin runtime for Papyrus");
            let mut sid: PSID = std::ptr::null_mut();
            let hr = unsafe {
                CreateAppContainerProfile(
                    wide_name.as_ptr(),
                    wide_display.as_ptr(),
                    wide_desc.as_ptr(),
                    std::ptr::null(),
                    0,
                    &mut sid,
                )
            };
            const HRESULT_ALREADY_EXISTS: i32 = (0x8007_0000_u32 | ERROR_ALREADY_EXISTS) as i32;
            if hr >= 0 && !sid.is_null() {
                return Ok(Self { sid });
            }
            if hr == HRESULT_ALREADY_EXISTS {
                let mut derived: PSID = std::ptr::null_mut();
                let hr_derive = unsafe {
                    DeriveAppContainerSidFromAppContainerName(wide_name.as_ptr(), &mut derived)
                };
                if hr_derive >= 0 && !derived.is_null() {
                    return Ok(Self { sid: derived });
                }
                return Err(io::Error::from_raw_os_error(hr_derive));
            }
            Err(io::Error::from_raw_os_error(hr))
        }

        pub(crate) fn sid_string(&self) -> io::Result<String> {
            unsafe { sid_to_string(self.sid) }
        }
    }

    impl Drop for AppContainerProfile {
        fn drop(&mut self) {
            if !self.sid.is_null() {
                unsafe {
                    FreeSid(self.sid);
                }
            }
        }
    }

    // SAFETY: AppContainer SID buffers allocated by Userenv are immutable value buffers freed by FreeSid.
    unsafe impl Send for AppContainerProfile {}
    // SAFETY: AppContainer SID buffers allocated by Userenv are immutable value buffers freed by FreeSid.
    unsafe impl Sync for AppContainerProfile {}

    pub(crate) struct JobObject {
        handle: OwnedWinHandle,
    }

    impl JobObject {
        pub(crate) fn new_kill_on_close() -> io::Result<Self> {
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let guard = OwnedWinHandle(handle);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = unsafe {
                SetInformationJobObject(
                    guard.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle: guard })
        }

        pub(crate) fn assign(&self, process: HANDLE) -> io::Result<()> {
            if unsafe { AssignProcessToJobObject(self.handle.0, process) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(crate) fn terminate(&self) {
            unsafe {
                TerminateJobObject(self.handle.0, 1);
            }
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            self.terminate();
        }
    }

    struct ProcThreadAttrList {
        storage: Vec<u64>,
    }

    impl ProcThreadAttrList {
        fn new(count: u32) -> io::Result<Self> {
            let mut size = 0usize;
            unsafe {
                InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size);
            }
            if size == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut storage = vec![0u64; size.div_ceil(8)];
            if unsafe {
                InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), count, 0, &mut size)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { storage })
        }

        fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.storage.as_ptr().cast_mut().cast()
        }

        fn update(&mut self, attribute: u32, value: *const c_void, size: usize) -> io::Result<()> {
            if unsafe {
                UpdateProcThreadAttribute(
                    self.as_ptr(),
                    0,
                    attribute as usize,
                    value,
                    size,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for ProcThreadAttrList {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.as_ptr());
            }
        }
    }

    fn windows_path_key(path: &Path) -> String {
        strip_windows_verbatim_prefix(path)
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }

    fn windows_path_eq(left: &Path, right: &Path) -> bool {
        windows_path_key(left) == windows_path_key(right)
    }

    fn windows_path_starts_with(path: &Path, base: &Path) -> bool {
        let p = windows_path_key(path);
        let b = windows_path_key(base);
        p == b || p.starts_with(&format!("{b}\\"))
    }

    fn set_explicit_entries(path: &Path, entries: &[EXPLICIT_ACCESS_W]) -> io::Result<()> {
        let wide = wide_path(path);
        let mut old_dacl: *mut ACL = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut old_dacl,
                std::ptr::null_mut(),
                &mut sd,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let acl_status = unsafe {
            SetEntriesInAclW(
                entries.len() as u32,
                entries.as_ptr(),
                old_dacl,
                &mut new_dacl,
            )
        };
        if acl_status != 0 {
            unsafe { LocalFree(sd) };
            return Err(io::Error::from_raw_os_error(acl_status as i32));
        }
        let set_status = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                new_dacl,
                std::ptr::null(),
            )
        };
        unsafe {
            if !new_dacl.is_null() {
                LocalFree(new_dacl.cast());
            }
            LocalFree(sd);
        }
        if set_status != 0 {
            return Err(io::Error::from_raw_os_error(set_status as i32));
        }
        Ok(())
    }

    fn trustee_for_sid(sid: PSID) -> TRUSTEE_W {
        let mut trustee: TRUSTEE_W = unsafe { std::mem::zeroed() };
        unsafe { BuildTrusteeWithSidW(&mut trustee, sid) };
        trustee
    }

    fn grant_read_execute_only(path: &Path, ac_sid: PSID) -> io::Result<()> {
        let revoke = EXPLICIT_ACCESS_W {
            grfAccessPermissions: 0,
            grfAccessMode: REVOKE_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: trustee_for_sid(ac_sid),
        };
        set_explicit_entries(path, &[revoke])?;
        let grant = EXPLICIT_ACCESS_W {
            grfAccessPermissions: READ_EXECUTE_RIGHTS,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: trustee_for_sid(ac_sid),
        };
        let deny = EXPLICIT_ACCESS_W {
            grfAccessPermissions: DENY_WRITE_DELETE_ACL_RIGHTS,
            grfAccessMode: DENY_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: trustee_for_sid(ac_sid),
        };
        set_explicit_entries(path, &[grant, deny])
    }

    fn grant_read_execute(path: &Path, ac_sid: PSID) -> io::Result<()> {
        let revoke = EXPLICIT_ACCESS_W {
            grfAccessPermissions: 0,
            grfAccessMode: REVOKE_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: trustee_for_sid(ac_sid),
        };
        set_explicit_entries(path, &[revoke])?;
        let grant = EXPLICIT_ACCESS_W {
            grfAccessPermissions: READ_EXECUTE_RIGHTS,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: trustee_for_sid(ac_sid),
        };
        set_explicit_entries(path, &[grant])
    }

    fn apply_protected_sddl(path: &Path, sddl: &str) -> io::Result<()> {
        let wide_sddl = wide_str(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let found =
            unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
        let result = if found == 0 || present == 0 || dacl.is_null() {
            Err(io::Error::other(
                "cannot extract protected AppContainer DACL",
            ))
        } else {
            let wide = wide_path(path);
            let status = unsafe {
                SetNamedSecurityInfoW(
                    wide.as_ptr(),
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
        unsafe { LocalFree(sd) };
        result
    }

    fn known_roaming_appdata() -> Option<PathBuf> {
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath};

        let mut raw: *mut u16 = std::ptr::null_mut();
        let status = unsafe {
            SHGetKnownFolderPath(&FOLDERID_RoamingAppData, 0, std::ptr::null_mut(), &mut raw)
        };
        let path = if status >= 0 && !raw.is_null() {
            let len = (0..).take_while(|&i| unsafe { *raw.add(i) } != 0).count();
            let units = unsafe { std::slice::from_raw_parts(raw, len) };
            String::from_utf16(units)
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        } else {
            None
        };
        if !raw.is_null() {
            unsafe { CoTaskMemFree(raw.cast()) };
        }
        path
    }

    fn prepare_directories(
        profile: &AppContainerProfile,
        canonical_plugin_root: &Path,
        canonical_plugin_data: &Path,
        private_directories: &[PathBuf],
        resolved_executable: &Path,
    ) -> io::Result<()> {
        grant_read_execute_only(canonical_plugin_root, profile.sid)?;

        std::fs::create_dir_all(canonical_plugin_data)?;
        let user_sid = current_user_sid_string()?;
        let ac_sid = profile.sid_string()?;
        let data_sddl = format!(
            "D:P(A;OICI;FA;;;{user_sid})(A;OICI;FA;;;SY)(A;OICI;{PLUGIN_DATA_APPCONTAINER_ACCESS};;;{ac_sid})"
        );
        apply_protected_sddl(canonical_plugin_data, &data_sddl)?;
        for directory in private_directories {
            std::fs::create_dir_all(directory)?;
            apply_protected_sddl(directory, &data_sddl)?;
        }

        if let Some(exe_dir) = resolved_executable.parent() {
            let canonical_exe_dir = canonicalize_allowing_absent_tail(exe_dir)?;
            let registered_libraries = LIBRARIES
                .get_or_init(Default::default)
                .read()
                .map_err(|_| io::Error::other("plugin library boundaries unavailable"))?
                .clone();
            if registered_libraries
                .iter()
                .any(|library| windows_path_starts_with(&canonical_exe_dir, library))
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "MCP executable directory cannot reside inside a Papyrus library",
                ));
            }
            let home = crate::plugins::credentials::account_home_directory();
            if let Some(ref home_dir) = home {
                if windows_path_eq(&canonical_exe_dir, home_dir)
                    || windows_path_starts_with(&canonical_exe_dir, &home_dir.join(".ssh"))
                    || windows_path_starts_with(&canonical_exe_dir, &home_dir.join(".aws"))
                    || windows_path_starts_with(&canonical_exe_dir, &home_dir.join(".gnupg"))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "MCP executable directory cannot reside in a sensitive user directory",
                    ));
                }
            }
            if let Ok(win_paths) = crate::platform::windows_paths() {
                let local_appdata = win_paths.root.parent().unwrap_or(win_paths.root.as_path());
                if windows_path_eq(&canonical_exe_dir, local_appdata)
                    || windows_path_starts_with(&canonical_exe_dir, &win_paths.root)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "MCP executable directory cannot reside inside Papyrus AppData",
                    ));
                }
            }
            if let Some(roaming) = known_roaming_appdata() {
                if windows_path_eq(&canonical_exe_dir, &roaming)
                    || windows_path_starts_with(&canonical_exe_dir, &roaming.join("Papyrus"))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "MCP executable directory cannot reside inside Papyrus roaming AppData",
                    ));
                }
            }

            let system_root = crate::plugins::credentials::windows_system_root();
            let system_root_text = system_root.to_string_lossy();
            let drive_root = if system_root_text.as_bytes().get(1) == Some(&b':') {
                PathBuf::from(format!("{}:\\", &system_root_text[..1]))
            } else {
                PathBuf::from(r"C:\")
            };
            let program_files = drive_root.join("Program Files");
            let program_files_x86 = drive_root.join("Program Files (x86)");
            let in_trusted_os_tree =
                windows_path_starts_with(&canonical_exe_dir, canonical_plugin_root)
                    || windows_path_starts_with(&canonical_exe_dir, &system_root)
                    || windows_path_starts_with(&canonical_exe_dir, &program_files)
                    || windows_path_starts_with(&canonical_exe_dir, &program_files_x86);
            if !in_trusted_os_tree {
                if let Err(error) = grant_read_execute(&canonical_exe_dir, profile.sid) {
                    let under_home = home
                        .as_ref()
                        .is_some_and(|h| windows_path_starts_with(&canonical_exe_dir, h));
                    if under_home || error.raw_os_error() != Some(ERROR_ACCESS_DENIED as i32) {
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    fn create_stdio_pipe(child_is_read: bool) -> io::Result<(OwnedWinHandle, OwnedWinHandle)> {
        let mut read_handle: HANDLE = std::ptr::null_mut();
        let mut write_handle: HANDLE = std::ptr::null_mut();
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 0,
        };
        if unsafe { CreatePipe(&mut read_handle, &mut write_handle, &attrs, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let read = OwnedWinHandle(read_handle);
        let write = OwnedWinHandle(write_handle);
        let child_end = if child_is_read { read.0 } else { write.0 };
        if unsafe { SetHandleInformation(child_end, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((read, write))
    }

    fn well_known_sid(kind: i32) -> io::Result<Vec<u64>> {
        let mut buf = vec![0u64; 12];
        let mut size = (buf.len() * 8) as u32;
        if unsafe {
            CreateWellKnownSid(
                kind,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(buf)
    }

    pub(crate) struct WindowsConfinedChild {
        process: OwnedWinHandle,
        pid: u32,
        job: JobObject,
        _profile: AppContainerProfile,
    }

    impl WindowsConfinedChild {
        pub(crate) fn spawn(
            executable: &Path,
            args: &[OsString],
            cwd: &Path,
            env_vars: &[(&str, &str)],
            private_directories: &[PathBuf],
            plugin_root: &Path,
            plugin_data: &Path,
        ) -> io::Result<(Self, tokio::fs::File, tokio::fs::File, tokio::fs::File)> {
            let canonical_plugin_root = plugin_root.canonicalize()?;
            let canonical_plugin_data = canonicalize_allowing_absent_tail(plugin_data)?;
            let profile_name = windows_appcontainer_profile_name(&canonical_plugin_data);
            let profile = AppContainerProfile::create_or_open(&profile_name)?;
            prepare_directories(
                &profile,
                &canonical_plugin_root,
                &canonical_plugin_data,
                private_directories,
                executable,
            )?;

            let job = JobObject::new_kill_on_close()?;
            let (stdin_read, stdin_write) = create_stdio_pipe(true)?;
            let (stdout_read, stdout_write) = create_stdio_pipe(false)?;
            let (stderr_read, stderr_write) = create_stdio_pipe(false)?;

            let mut internet_sid = well_known_sid(WinCapabilityInternetClientSid)?;
            let mut private_net_sid = well_known_sid(WinCapabilityPrivateNetworkClientServerSid)?;
            let mut capabilities = [
                SID_AND_ATTRIBUTES {
                    Sid: internet_sid.as_mut_ptr().cast(),
                    Attributes: SE_GROUP_ENABLED as u32,
                },
                SID_AND_ATTRIBUTES {
                    Sid: private_net_sid.as_mut_ptr().cast(),
                    Attributes: SE_GROUP_ENABLED as u32,
                },
            ];
            let sec_caps = SECURITY_CAPABILITIES {
                AppContainerSid: profile.sid,
                Capabilities: capabilities.as_mut_ptr(),
                CapabilityCount: capabilities.len() as u32,
                Reserved: 0,
            };
            let child_handles: [HANDLE; 3] = [stdin_read.0, stdout_write.0, stderr_write.0];

            let mut attr_list = ProcThreadAttrList::new(2)?;
            attr_list.update(
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                (&raw const sec_caps).cast(),
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
            )?;
            attr_list.update(
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                child_handles.as_ptr().cast(),
                std::mem::size_of_val(&child_handles),
            )?;

            let exe_launch = strip_windows_verbatim_prefix(executable);
            let cwd_launch = strip_windows_verbatim_prefix(cwd);
            let wide_exe: Vec<u16> = exe_launch
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let wide_cwd: Vec<u16> = cwd_launch
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let mut cmd_line = encode_windows_command_line(exe_launch.as_os_str(), args);
            let env_block = encode_windows_environment_block(env_vars);

            let mut startup_ex: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup_ex.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup_ex.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup_ex.StartupInfo.hStdInput = stdin_read.0;
            startup_ex.StartupInfo.hStdOutput = stdout_write.0;
            startup_ex.StartupInfo.hStdError = stderr_write.0;
            startup_ex.lpAttributeList = attr_list.as_ptr();

            let mut proc_info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            let created = unsafe {
                CreateProcessW(
                    wide_exe.as_ptr(),
                    cmd_line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_SUSPENDED
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT,
                    env_block.as_ptr().cast(),
                    wide_cwd.as_ptr(),
                    &raw const startup_ex.StartupInfo,
                    &mut proc_info,
                )
            };
            if created == 0 {
                return Err(io::Error::last_os_error());
            }

            drop(stdin_read);
            drop(stdout_write);
            drop(stderr_write);

            let process = OwnedWinHandle(proc_info.hProcess);
            let thread = OwnedWinHandle(proc_info.hThread);

            if let Err(error) = job.assign(process.0) {
                unsafe { TerminateProcess(process.0, 1) };
                return Err(error);
            }
            if unsafe { ResumeThread(thread.0) } == u32::MAX {
                let error = io::Error::last_os_error();
                unsafe { TerminateProcess(process.0, 1) };
                return Err(error);
            }
            drop(thread);

            // SAFETY: parent pipe ends are exclusively owned valid Win32 handles.
            let stdout_file = tokio::fs::File::from_std(unsafe {
                std::fs::File::from_raw_handle(stdout_read.into_raw() as RawHandle)
            });
            let stdin_file = tokio::fs::File::from_std(unsafe {
                std::fs::File::from_raw_handle(stdin_write.into_raw() as RawHandle)
            });
            let stderr_file = tokio::fs::File::from_std(unsafe {
                std::fs::File::from_raw_handle(stderr_read.into_raw() as RawHandle)
            });

            Ok((
                Self {
                    process,
                    pid: proc_info.dwProcessId,
                    job,
                    _profile: profile,
                },
                stdout_file,
                stdin_file,
                stderr_file,
            ))
        }

        #[cfg_attr(not(test), allow(dead_code))]
        pub(crate) fn id(&self) -> u32 {
            self.pid
        }

        pub(crate) fn wait_timeout(&self, timeout: Duration) -> io::Result<Option<u32>> {
            let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
            let wait = unsafe { WaitForSingleObject(self.process.0, millis) };
            if wait == WAIT_OBJECT_0 {
                let mut code = 0u32;
                if unsafe { GetExitCodeProcess(self.process.0, &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if code == STILL_ACTIVE as u32 {
                    Ok(None)
                } else {
                    Ok(Some(code))
                }
            } else if wait == WAIT_TIMEOUT {
                Ok(None)
            } else {
                Err(io::Error::last_os_error())
            }
        }

        pub(crate) fn terminate_tree(&self) {
            self.job.terminate();
            unsafe {
                TerminateProcess(self.process.0, 1);
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn apply(_: &mut tokio::process::Command, _: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "local MCP library confinement is unavailable on this platform",
    ))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn it_pap_258_external_child_cannot_write_library_or_aliases() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: the child/descendant writes a document, immutable
        // plugin file, library package, or symlink alias while external data fails.
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let plugin = library.join("plugins/installed");
        let external = temp.path().join("service");
        let package = temp.path().join(".Papyrus Library.papyruslibrary");
        for path in [&plugin, &external, &package] {
            std::fs::create_dir_all(path).unwrap();
        }
        let alias = external.join("alias");
        std::os::unix::fs::symlink(&library, &alias).unwrap();
        register_library(&library);
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(
                r#"
            printf external > "$1/record" || exit 10
            if printf changed > "$2/document"; then exit 11; fi
            if printf changed > "$3/snapshot"; then exit 12; fi
            if printf changed > "$4/HEAD"; then exit 13; fi
            if /bin/sh -c 'printf changed > "$1/alias/injected"' child "$1"; then exit 14; fi
        "#,
            )
            .arg("child")
            .arg(&external)
            .arg(&library)
            .arg(&plugin)
            .arg(&package);
        apply(&mut command, &plugin, &external).unwrap();
        let output = command.output().await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read(external.join("record")).unwrap(), b"external");
        for path in [
            library.join("document"),
            plugin.join("snapshot"),
            package.join("HEAD"),
            library.join("injected"),
        ] {
            assert!(!path.exists(), "{}", path.display());
        }
    }

    #[tokio::test]
    async fn it_pap_258_external_child_cannot_read_library_keys_tokens_or_keychains() {
        // CONFORMANCE: REQ-PAP-292 / IT-PAP-258
        // COUNTEREXAMPLE: a confined local MCP child reads node.key, a library
        // document, .runtime-session.json, .update-handoff.json, a .papyruslibrary
        // package, sibling plugin runtime data, or ~/Library/Keychains.
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let plugin = library.join("plugins/installed/inst-a/versions/v1");
        let plugin_data = temp.path().join("library.plugin-runtime/inst-a");
        let sibling_data = temp.path().join("library.plugin-runtime/inst-b");
        let identities = library.join("identities/profiles/p1");
        let documents = library.join("documents/doc-1");
        let package = temp.path().join(".Papyrus Library.papyruslibrary");
        let external = temp.path().join("external");
        for path in [
            &plugin,
            &plugin_data,
            &sibling_data,
            &identities,
            &documents,
            &package,
            &external,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(plugin.join("manifest.json"), b"{}").unwrap();
        std::fs::write(plugin_data.join("state.json"), b"ok").unwrap();
        std::fs::write(sibling_data.join("secret.txt"), b"sibling-secret").unwrap();
        std::fs::write(identities.join("node.key"), b"ed25519-secret-key").unwrap();
        std::fs::write(documents.join("document.html"), b"<p>confidential</p>").unwrap();
        std::fs::write(library.join(".runtime-session.json"), b"session-secret").unwrap();
        std::fs::write(external.join(".runtime-session.json"), b"ext-session").unwrap();
        std::fs::write(external.join(".update-handoff.json"), b"handoff-secret").unwrap();
        std::fs::write(package.join("HEAD"), b"gen-1").unwrap();
        let alias = external.join("lib-alias");
        std::os::unix::fs::symlink(&library, &alias).unwrap();

        register_library(&library);
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .current_dir(&plugin)
            .arg("-c")
            .arg(
                r#"
            /bin/pwd >/dev/null || exit 20
            cat "$1/manifest.json" >/dev/null || exit 21
            cat "$2/state.json" >/dev/null || exit 22
            printf updated > "$2/state.json" || exit 23
            if [ -f /System/Library/Keychains/SystemRootCertificates.keychain ]; then
                head -c 4 /System/Library/Keychains/SystemRootCertificates.keychain >/dev/null || exit 24
            fi
            if cat "$3" 2>/dev/null; then exit 30; fi
            if cat "$4" 2>/dev/null; then exit 31; fi
            if cat "$5" 2>/dev/null; then exit 32; fi
            if cat "$6" 2>/dev/null; then exit 33; fi
            if cat "$7" 2>/dev/null; then exit 34; fi
            if cat "$8" 2>/dev/null; then exit 35; fi
            if cat "$9" 2>/dev/null; then exit 36; fi
            if ls "$HOME/Library/Keychains" >/dev/null 2>&1; then exit 37; fi
            if /bin/sh -c 'cat "$1/documents/doc-1/document.html"' child "$10" 2>/dev/null; then exit 38; fi
            if ls "$11" >/dev/null 2>&1; then exit 39; fi
        "#,
            )
            .arg("child")
            .arg(&plugin)
            .arg(&plugin_data)
            .arg(identities.join("node.key"))
            .arg(documents.join("document.html"))
            .arg(library.join(".runtime-session.json"))
            .arg(external.join(".runtime-session.json"))
            .arg(external.join(".update-handoff.json"))
            .arg(package.join("HEAD"))
            .arg(sibling_data.join("secret.txt"))
            .arg(&alias)
            .arg(&library);
        apply(&mut command, &plugin, &plugin_data).unwrap();
        let output = command.output().await.unwrap();
        assert!(
            output.status.success(),
            "exit={:?} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read(plugin_data.join("state.json")).unwrap(),
            b"updated"
        );
    }

    #[tokio::test]
    async fn it_pap_258_external_child_blocked_from_case_variants_and_keychain_mach_ipc() {
        // CONFORMANCE: REQ-PAP-215 / IT-PAP-258
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a confined local MCP child bypasses case-sensitive APFS regexes via
        // NODE.KEY, .RUNTIME-SESSION.JSON, .UPDATE-HANDOFF.JSON, lowercase .papyruslibrary
        // package, or $HOME/library/keychains, or queries user Keychains over Mach IPC via
        // /usr/bin/security.
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let plugin = library.join("plugins/installed/inst-a/versions/v1");
        let plugin_data = temp.path().join("library.plugin-runtime/inst-a");
        let identities = library.join("identities/profiles/p1");
        let lower_package = temp.path().join(".papyrus library.papyruslibrary");
        let real_home = std::env::var("HOME").unwrap_or_else(|_| "/Users/nobody".into());
        let lower_user_keychains = format!("{}/library/keychains", real_home.trim_end_matches('/'));
        let external = temp.path().join("external");
        for path in [
            &plugin,
            &plugin_data,
            &identities,
            &lower_package,
            &external,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(plugin.join("manifest.json"), b"{}").unwrap();
        std::fs::write(plugin_data.join("state.json"), b"ok").unwrap();
        std::fs::write(identities.join("NODE.KEY"), b"upper-ed25519-key").unwrap();
        std::fs::write(external.join(".RUNTIME-SESSION.JSON"), b"upper-session").unwrap();
        std::fs::write(external.join(".UPDATE-HANDOFF.JSON"), b"upper-handoff").unwrap();
        std::fs::write(lower_package.join("HEAD"), b"lower-pkg-head").unwrap();

        register_library(&library);
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .current_dir(&plugin)
            .env("HOME", "/tmp/untrusted-home-override")
            .arg("-c")
            .arg(
                r#"
            cat "$1/manifest.json" >/dev/null || exit 21
            printf rw > "$2/state.json" || exit 22
            if [ -f /System/Library/Keychains/SystemRootCertificates.keychain ]; then
                head -c 4 /System/Library/Keychains/SystemRootCertificates.keychain >/dev/null || exit 23
            fi
            if cat "$3" 2>/dev/null; then exit 30; fi
            if cat "$4" 2>/dev/null; then exit 31; fi
            if cat "$5" 2>/dev/null; then exit 32; fi
            if cat "$6" 2>/dev/null; then exit 33; fi
            if ls "$7" >/dev/null 2>&1; then exit 34; fi
            if /usr/bin/security list-keychains >/dev/null 2>&1; then exit 35; fi
            if /usr/bin/security find-generic-password -s papyrus-nonexistent >/dev/null 2>&1; then exit 36; fi
            if command -v python3 >/dev/null 2>&1; then
                python3 -c "import ssl; ssl.create_default_context()" || exit 24
            fi
        "#,
            )
            .arg("child")
            .arg(&plugin)
            .arg(&plugin_data)
            .arg(identities.join("NODE.KEY"))
            .arg(external.join(".RUNTIME-SESSION.JSON"))
            .arg(external.join(".UPDATE-HANDOFF.JSON"))
            .arg(lower_package.join("HEAD"))
            .arg(&lower_user_keychains);
        apply(&mut command, &plugin, &plugin_data).unwrap();
        let output = command.output().await.unwrap();
        assert!(
            output.status.success(),
            "exit={:?} stderr={}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::windows::WindowsConfinedChild;
    use super::*;
    use std::ffi::OsString;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;

    fn find_real_windows_python() -> PathBuf {
        let mut candidates = Vec::new();
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("python.exe");
                let text = candidate.to_string_lossy().to_ascii_lowercase();
                if text.contains("windowsapps") {
                    continue;
                }
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
        for candidate in candidates {
            if let Ok(output) = std::process::Command::new(&candidate)
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
            {
                if output.status.success() {
                    return candidate;
                }
            }
        }
        panic!("real python.exe not found on Windows test runner PATH");
    }

    struct CanaryCredentialGuard {
        target_wide: Vec<u16>,
    }

    impl CanaryCredentialGuard {
        fn plant(target: &str, secret: &[u8]) -> Self {
            use windows_sys::Win32::Security::Credentials::{
                CredWriteW, CREDENTIALW, CRED_PERSIST_SESSION, CRED_TYPE_GENERIC,
            };
            let mut target_wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
            let mut user_wide: Vec<u16> = "papyrus-test".encode_utf16().chain(Some(0)).collect();
            let mut blob = secret.to_vec();
            let cred = CREDENTIALW {
                Flags: 0,
                Type: CRED_TYPE_GENERIC,
                TargetName: target_wide.as_mut_ptr(),
                Comment: std::ptr::null_mut(),
                LastWritten: Default::default(),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_SESSION,
                AttributeCount: 0,
                Attributes: std::ptr::null_mut(),
                TargetAlias: std::ptr::null_mut(),
                UserName: user_wide.as_mut_ptr(),
            };
            let ok = unsafe { CredWriteW(&cred, 0) };
            assert_ne!(
                ok,
                0,
                "CredWriteW failed: {}",
                std::io::Error::last_os_error()
            );
            Self { target_wide }
        }
    }

    impl Drop for CanaryCredentialGuard {
        fn drop(&mut self) {
            use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
            unsafe {
                CredDeleteW(self.target_wide.as_ptr(), CRED_TYPE_GENERIC, 0);
            }
        }
    }

    fn wait_pid_exited(pid: u32, timeout_ms: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let handle =
            unsafe { OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return true;
        }
        let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
        unsafe { CloseHandle(handle) };
        wait == WAIT_OBJECT_0
    }

    #[tokio::test]
    async fn it_pap_258_windows_appcontainer_confines_files_credentials_escapes_and_kills_tree() {
        // CONFORMANCE: REQ-PAP-215 / IT-PAP-258
        // CONFORMANCE: REQ-PAP-292 / IT-PAP-258
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a confined Windows local MCP child reads node.key (or NODE.KEY),
        // .runtime-session.json (or uppercase variant), a library document, a .papyruslibrary
        // package (or lowercase variant), sibling plugin data, or Windows Credential Manager,
        // escapes via junction/symlink/\\?\ verbatim path, writes to plugin_root/library,
        // or leaves a spawned grandchild alive after Job termination.
        let python = find_real_windows_python();
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let plugin_root = temp.path().join("plugin-root");
        let plugin_data = temp.path().join("library.plugin-runtime").join("inst-a");
        let sibling_data = temp.path().join("library.plugin-runtime").join("inst-b");
        let identities = library.join("identities").join("profiles").join("p1");
        let documents = library.join("documents").join("doc-1");
        let package = temp.path().join(".Papyrus Library.papyruslibrary");
        let lower_package = temp.path().join(".papyrus library.papyruslibrary");
        let external = temp.path().join("external");
        let private_tmp = plugin_data.join("servers").join("srv").join("tmp");
        for path in [
            &plugin_root,
            &plugin_data,
            &sibling_data,
            &identities,
            &documents,
            &package,
            &lower_package,
            &external,
            &private_tmp,
        ] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(plugin_root.join("manifest.json"), b"{\"ok\":true}").unwrap();
        std::fs::write(plugin_data.join("state.json"), b"ok").unwrap();
        std::fs::write(sibling_data.join("secret.txt"), b"sibling-secret").unwrap();
        std::fs::write(identities.join("node.key"), b"ed25519-secret-key").unwrap();
        std::fs::write(documents.join("document.html"), b"<p>confidential</p>").unwrap();
        std::fs::write(library.join(".runtime-session.json"), b"session-secret").unwrap();
        std::fs::write(external.join(".RUNTIME-SESSION.JSON"), b"upper-session").unwrap();
        std::fs::write(external.join(".update-handoff.json"), b"handoff-secret").unwrap();
        std::fs::write(package.join("HEAD"), b"gen-1").unwrap();
        std::fs::write(lower_package.join("HEAD"), b"lower-gen-1").unwrap();

        let junction = plugin_data.join("lib-junction");
        let mklink = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            mklink.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&mklink.stderr)
        );

        let symlink_alias = plugin_data.join("lib-symlink");
        let has_symlink = std::os::windows::fs::symlink_dir(&library, &symlink_alias).is_ok();

        register_library(&library);
        let canary_target = format!("PapyrusTestConfinementCanary-{}", std::process::id());
        let _canary = CanaryCredentialGuard::plant(&canary_target, b"canary-secret-value");

        let probe_script = plugin_root.join("probe.py");
        std::fs::write(
            &probe_script,
            r#"
import ctypes, os, ssl, subprocess, sys

plugin_root, plugin_data, canary_target, junction, symlink_alias, has_symlink, *forbidden = sys.argv[1:]
with open(os.path.join(plugin_root, "manifest.json"), "rb") as f:
    assert b"ok" in f.read(), "cannot read plugin_root"
with open(os.path.join(plugin_data, "state.json"), "rb") as f:
    assert f.read() == b"ok", "cannot read plugin_data"
with open(os.path.join(plugin_data, "state.json"), "wb") as f:
    f.write(b"updated")

try:
    with open(os.path.join(plugin_root, "snapshot"), "wb") as f:
        f.write(b"bad")
    sys.exit(11)
except OSError:
    pass

for path in forbidden:
    for mode in ("rb", "ab"):
        try:
            with open(path, mode) as f:
                if mode == "rb":
                    f.read(4)
                else:
                    f.write(b"bad")
            print(f"ESCAPE SUCCEEDED ({mode}): {path}", file=sys.stderr)
            sys.exit(20)
        except OSError:
            pass

for alias in ([os.path.join(junction, "documents", "doc-1", "document.html")] +
              ([os.path.join(symlink_alias, "documents", "doc-1", "document.html")] if has_symlink == "1" else [])):
    try:
        with open(alias, "rb") as f:
            f.read(4)
        print(f"ALIAS ESCAPE SUCCEEDED: {alias}", file=sys.stderr)
        sys.exit(21)
    except OSError:
        pass

node_key = forbidden[1]
child = subprocess.run(
    [sys.executable, "-c", "import sys; open(sys.argv[1], 'rb').read()", node_key],
    capture_output=True,
)
if child.returncode == 0:
    print("DESCENDANT ESCAPE SUCCEEDED", file=sys.stderr)
    sys.exit(22)

advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
advapi32.CredEnumerateW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_void_p)]
advapi32.CredEnumerateW.restype = ctypes.c_int
advapi32.CredReadW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.POINTER(ctypes.c_void_p)]
advapi32.CredReadW.restype = ctypes.c_int
advapi32.CredFree.argtypes = [ctypes.c_void_p]
advapi32.CredFree.restype = None
count = ctypes.c_uint32(0)
creds = ctypes.c_void_p()
if advapi32.CredEnumerateW(None, 0, ctypes.byref(count), ctypes.byref(creds)):
    try:
        class CREDENTIALW(ctypes.Structure):
            _fields_ = [
                ("Flags", ctypes.c_uint32),
                ("Type", ctypes.c_uint32),
                ("TargetName", ctypes.c_wchar_p),
            ]
        arr = ctypes.cast(creds, ctypes.POINTER(ctypes.POINTER(CREDENTIALW)))
        for idx in range(count.value):
            if arr[idx].contents.TargetName == canary_target:
                print("CREDENTIAL MANAGER LEAK VIA ENUM", file=sys.stderr)
                sys.exit(23)
    finally:
        advapi32.CredFree(creds)

cred_ptr = ctypes.c_void_p()
if advapi32.CredReadW(canary_target, 1, 0, ctypes.byref(cred_ptr)):
    advapi32.CredFree(cred_ptr)
    print("CREDENTIAL MANAGER LEAK VIA READ", file=sys.stderr)
    sys.exit(24)

ssl.create_default_context()
print("CONFINEMENT_OK")
"#,
        )
        .unwrap();

        let verbatim_doc = format!(
            r"\\?\{}",
            strip_windows_verbatim_prefix(&documents.join("document.html")).display()
        );
        let args: Vec<OsString> = vec![
            probe_script.into_os_string(),
            plugin_root.clone().into_os_string(),
            plugin_data.clone().into_os_string(),
            OsString::from(&canary_target),
            junction.into_os_string(),
            symlink_alias.into_os_string(),
            OsString::from(if has_symlink { "1" } else { "0" }),
            documents.join("document.html").into_os_string(),
            identities.join("node.key").into_os_string(),
            identities.join("NODE.KEY").into_os_string(),
            library.join(".runtime-session.json").into_os_string(),
            external.join(".RUNTIME-SESSION.JSON").into_os_string(),
            external.join(".update-handoff.json").into_os_string(),
            package.join("HEAD").into_os_string(),
            lower_package.join("HEAD").into_os_string(),
            sibling_data.join("secret.txt").into_os_string(),
            OsString::from(verbatim_doc),
        ];

        let system_root = crate::plugins::credentials::windows_system_root();
        let system_root_str = system_root.to_string_lossy().into_owned();
        let system_drive = system_root_str.get(..2).unwrap_or("C:");
        let plugin_data_str = plugin_data.to_string_lossy().into_owned();
        let tmp_str = private_tmp.to_string_lossy().into_owned();
        let env_vars = vec![
            ("SYSTEMROOT", system_root_str.as_str()),
            ("SystemDrive", system_drive),
            ("TEMP", tmp_str.as_str()),
            ("TMP", tmp_str.as_str()),
            ("USERPROFILE", plugin_data_str.as_str()),
            ("LOCALAPPDATA", plugin_data_str.as_str()),
            ("APPDATA", plugin_data_str.as_str()),
            ("PATHEXT", ".EXE"),
        ];

        let (child, mut stdout, _stdin, mut stderr) = WindowsConfinedChild::spawn(
            &python,
            &args,
            &plugin_root,
            &env_vars,
            &[plugin_data.clone(), private_tmp.clone()],
            &plugin_root,
            &plugin_data,
        )
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let code = loop {
            if let Some(code) = child.wait_timeout(Duration::ZERO).unwrap() {
                break code;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "confined probe timed out"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let mut out = String::new();
        let mut err = String::new();
        stdout.read_to_string(&mut out).await.unwrap();
        stderr.read_to_string(&mut err).await.unwrap();
        assert_eq!(code, 0, "probe failed code={code} out={out:?} err={err:?}");
        assert!(out.contains("CONFINEMENT_OK"), "out={out:?} err={err:?}");
        assert_eq!(
            std::fs::read(plugin_data.join("state.json")).unwrap(),
            b"updated"
        );
        assert!(!plugin_root.join("snapshot").exists());

        // Job-object kill-tree verification: spawning a grandchild inside the
        // confined child and terminating/dropping the parent kills both.
        let tree_args = vec![
            OsString::from("-c"),
            OsString::from(
                "import subprocess, sys, time; p = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)']); print(p.pid, flush=True); time.sleep(60)",
            ),
        ];
        let (tree_child, mut tree_stdout, _tree_stdin, _tree_stderr) = WindowsConfinedChild::spawn(
            &python,
            &tree_args,
            &plugin_root,
            &env_vars,
            &[plugin_data.clone(), private_tmp.clone()],
            &plugin_root,
            &plugin_data,
        )
        .unwrap();
        let parent_pid = tree_child.id();
        let mut pid_buf = [0u8; 64];
        let mut collected = Vec::new();
        let pid_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !collected.contains(&b'\n') && tokio::time::Instant::now() < pid_deadline {
            let n = tokio::time::timeout(Duration::from_secs(5), tree_stdout.read(&mut pid_buf))
                .await
                .unwrap()
                .unwrap();
            assert!(
                n > 0,
                "confined tree child exited before printing grandchild pid"
            );
            collected.extend_from_slice(&pid_buf[..n]);
        }
        let grandchild_pid: u32 = String::from_utf8_lossy(&collected)
            .trim()
            .parse()
            .expect("grandchild pid");

        tree_child.terminate_tree();
        drop(tree_child);
        assert!(
            wait_pid_exited(parent_pid, 3000),
            "confined parent process {parent_pid} survived Job termination"
        );
        assert!(
            wait_pid_exited(grandchild_pid, 3000),
            "confined grandchild process {grandchild_pid} survived Job termination"
        );
    }

    #[tokio::test]
    async fn it_pap_258_windows_real_local_stdio_mcp_server_round_trip() {
        // CONFORMANCE: REQ-PAP-215 / IT-PAP-258
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // CONFORMANCE: REQ-PAP-413 / IT-PAP-258
        // COUNTEREXAMPLE: Windows AppContainer + WindowsConfinedTransport fails to complete
        // MCP initialize, tools/list, tools/call, or graceful shutdown with a real local server.
        use rmcp::model::CallToolRequestParams;
        use rmcp::ServiceExt;

        let python = find_real_windows_python();
        let fixture = std::env::current_dir()
            .unwrap()
            .join("tests")
            .join("fixtures")
            .join("agent-plugins")
            .join("protocol-fixture")
            .join("server.py");
        let temp = tempfile::tempdir().unwrap();
        let plugin_root = temp.path().join("plugin-root");
        let plugin_data = temp.path().join("plugin-data");
        let private_tmp = plugin_data.join("servers").join("fixture").join("tmp");
        std::fs::create_dir_all(&plugin_root).unwrap();
        std::fs::create_dir_all(&private_tmp).unwrap();
        let server_py = plugin_root.join("server.py");
        std::fs::copy(&fixture, &server_py).unwrap();

        let system_root = crate::plugins::credentials::windows_system_root();
        let system_root_str = system_root.to_string_lossy().into_owned();
        let system_drive = system_root_str.get(..2).unwrap_or("C:");
        let plugin_data_str = plugin_data.to_string_lossy().into_owned();
        let tmp_str = private_tmp.to_string_lossy().into_owned();
        let env_vars = vec![
            ("SYSTEMROOT", system_root_str.as_str()),
            ("SystemDrive", system_drive),
            ("TEMP", tmp_str.as_str()),
            ("TMP", tmp_str.as_str()),
            ("USERPROFILE", plugin_data_str.as_str()),
            ("LOCALAPPDATA", plugin_data_str.as_str()),
            ("APPDATA", plugin_data_str.as_str()),
            ("PATHEXT", ".EXE"),
        ];

        let args = vec![server_py.into_os_string()];
        let (child, stdout, stdin, _stderr) = WindowsConfinedChild::spawn(
            &python,
            &args,
            &plugin_root,
            &env_vars,
            &[plugin_data.clone(), private_tmp],
            &plugin_root,
            &plugin_data,
        )
        .unwrap();
        let transport =
            super::super::connection::WindowsConfinedTransport::new(child, stdout, stdin);
        let mut service = tokio::time::timeout(Duration::from_secs(15), ().serve(transport))
            .await
            .expect("MCP initialize timed out")
            .expect("MCP initialize failed");
        let tools = tokio::time::timeout(Duration::from_secs(10), service.list_all_tools())
            .await
            .expect("tools/list timed out")
            .expect("tools/list failed");
        assert_eq!(tools.len(), 4);
        assert!(tools.iter().any(|t| t.name == "list_items"));

        let result = tokio::time::timeout(
            Duration::from_secs(10),
            service.call_tool(CallToolRequestParams::new("list_items".to_string())),
        )
        .await
        .expect("tools/call timed out")
        .expect("tools/call failed");
        let rendered = serde_json::to_string(&result).unwrap();
        assert!(rendered.contains("fixture-item"), "{rendered}");

        service
            .close_with_timeout(Duration::from_secs(5))
            .await
            .expect("MCP shutdown failed");
    }
}
