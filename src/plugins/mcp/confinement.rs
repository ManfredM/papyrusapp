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
#[cfg(not(target_os = "macos"))]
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
