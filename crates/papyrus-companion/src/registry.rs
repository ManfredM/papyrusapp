//! Serialized by the server; durable grants precede successful responses.
use crate::{protocol::*, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub fingerprint: String,
    pub name: String,
    pub paired_at: u64,
    pub last_used: u64,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    version: u8,
    secret: String,
    devices: BTreeMap<String, Device>,
}
pub struct Registry {
    root: PathBuf,
    stored: Stored,
    pending: Option<(String, Instant)>,
    faulted: Cell<bool>,
    #[cfg(test)]
    barriers: std::cell::RefCell<Vec<&'static str>>,
    #[cfg(test)]
    fail_at: Cell<Option<&'static str>>,
}
impl Registry {
    pub fn open(root: &Path) -> Result<Self> {
        let path = root.join("registry.json");
        let stored = match fs::read(&path) {
            Ok(bytes) => {
                let value: Stored = serde_json::from_slice(&bytes)
                    .map_err(|_| Error("Companion trust storage is corrupt"))?;
                if value.version != 1
                    || secret_key(&value.secret).is_err()
                    || value.devices.iter().any(|(key, d)| {
                        key != &d.fingerprint
                            || key.parse::<iroh::EndpointId>().is_err()
                            || !valid_name(&d.name)
                    })
                {
                    return Err(Error("Companion trust storage is invalid"));
                }
                value
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !root.parent().is_some_and(Path::is_dir) {
                    return Err(Error("Companion storage parent must already exist"));
                }
                if root.exists()
                    && fs::read_dir(root)
                        .map_err(|_| Error("Cannot inspect companion storage"))?
                        .next()
                        .is_some()
                {
                    return Err(Error("Established companion trust storage is missing"));
                }
                fs::create_dir_all(root).map_err(|_| Error("Cannot create companion storage"))?;
                acl::restrict_directory(root)
                    .map_err(|_| Error("Cannot protect companion storage"))?;
                Stored {
                    version: 1,
                    secret: new_secret()?,
                    devices: BTreeMap::new(),
                }
            }
            Err(_) => return Err(Error("Cannot read companion storage")),
        };
        acl::restrict_directory(root).map_err(|_| Error("Cannot protect companion storage"))?;
        let mut registry = Self {
            root: root.to_owned(),
            stored,
            pending: None,
            faulted: Cell::new(false),
            #[cfg(test)]
            barriers: Default::default(),
            #[cfg(test)]
            fail_at: Cell::new(None),
        };
        registry.sync_directory(root, "initial_directory")?;
        registry.sync_directory(
            root.parent()
                .ok_or(Error("Missing companion storage parent"))?,
            "initial_parent",
        )?;
        registry.save(&registry.stored.clone())?;
        let marker_path = root.join(".initialized");
        let mut marker = OpenOptions::new();
        marker.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            marker.mode(0o600);
        }
        match marker.open(&marker_path) {
            Ok(file) => {
                acl::restrict_file(&marker_path)
                    .map_err(|_| Error("Cannot protect companion initialization"))?;
                file.sync_all()
                    .map_err(|_| Error("Cannot persist companion initialization"))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                acl::restrict_file(&marker_path)
                    .map_err(|_| Error("Cannot protect companion initialization"))?;
            }
            Err(_) => return Err(Error("Cannot persist companion initialization")),
        }
        registry.sync_directory(root, "marker_directory")?;
        Ok(registry)
    }
    pub fn healthy(&self) -> Result<()> {
        if self.faulted.get() {
            Err(Error(
                "Companion storage outcome is uncertain; restart to validate storage",
            ))
        } else {
            Ok(())
        }
    }
    #[cfg(test)]
    pub(crate) fn fail_commit_directory_for_test(&self) {
        self.fail_at.set(Some("commit_directory"));
    }
    pub fn secret(&self) -> Result<iroh::SecretKey> {
        secret_key(&self.stored.secret)
    }
    pub fn devices(&self) -> Vec<Device> {
        self.stored.devices.values().cloned().collect()
    }
    pub fn pairing_active(&self) -> bool {
        self.healthy().is_ok()
            && self
                .pending
                .as_ref()
                .is_some_and(|(_, created)| created.elapsed().as_secs() < PAIR_SECONDS)
    }
    pub fn authorized(&self, id: &str) -> bool {
        self.healthy().is_ok() && self.stored.devices.contains_key(id)
    }
    pub fn begin(&mut self, host: Host) -> Result<PairingCode> {
        self.healthy()?;
        host.address()?;
        let capability = new_secret()?;
        self.pending = Some((capability.clone(), Instant::now()));
        Ok(PairingCode {
            version: 1,
            host,
            capability,
            expires_at: now() + PAIR_SECONDS,
        })
    }
    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn pair(&mut self, id: &str, capability: &str, name: &str) -> Result<Device> {
        self.healthy()?;
        if id.parse::<iroh::EndpointId>().is_err() || !valid_name(name) {
            return Err(Error("Pairing refused"));
        }
        let valid = self.pending.as_ref().is_some_and(|(secret, created)| {
            created.elapsed().as_secs() < PAIR_SECONDS && capability_matches(secret, capability)
        });
        if !valid {
            return Err(Error("Pairing refused"));
        }
        let device = Device {
            fingerprint: id.to_string(),
            name: name.trim().to_string(),
            paired_at: now(),
            last_used: now(),
        };
        let mut next = self.stored.clone();
        next.devices.insert(id.to_owned(), device.clone());
        self.save(&next)?;
        self.stored = next;
        self.pending = None;
        Ok(device)
    }
    pub fn disconnect(&mut self, id: &str) -> Result<()> {
        self.healthy()?;
        if !self.authorized(id) {
            return Err(Error("Companion device is not paired"));
        }
        let mut next = self.stored.clone();
        next.devices.remove(id);
        self.save(&next)?;
        self.stored = next;
        Ok(())
    }
    pub fn touch(&mut self, id: &str) -> Result<()> {
        self.healthy()?;
        let mut next = self.stored.clone();
        let device = next
            .devices
            .get_mut(id)
            .ok_or(Error("Companion device is not paired"))?;
        // One durable update per minute, not a disk write for every small request.
        if now().saturating_sub(device.last_used) < 60 {
            return Ok(());
        }
        device.last_used = now();
        self.save(&next)?;
        self.stored = next;
        Ok(())
    }
    fn save(&mut self, value: &Stored) -> Result<()> {
        self.healthy()?;
        let temp = self.root.join(format!(".registry-{}.tmp", new_secret()?));
        let mut renamed = false;
        let result = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&temp)
                .map_err(|_| Error("Cannot save companion trust"))?;
            acl::restrict_file(&temp).map_err(|_| Error("Cannot protect companion trust"))?;
            file.write_all(
                &serde_json::to_vec(value).map_err(|_| Error("Cannot encode companion trust"))?,
            )
            .map_err(|_| Error("Cannot save companion trust"))?;
            self.barrier("file_flush")?;
            file.sync_all()
                .map_err(|_| Error("Cannot flush companion trust"))?;
            self.barrier("rename")?;
            fs::rename(&temp, self.root.join("registry.json"))
                .map_err(|_| Error("Cannot commit companion trust"))?;
            renamed = true;
            self.sync_directory(&self.root, "commit_directory")?;
            Ok(())
        })();
        if result.is_err() {
            if renamed {
                self.faulted.set(true);
                self.pending = None;
            }
            let _ = fs::remove_file(temp);
        }
        result
    }
    fn barrier(&self, name: &'static str) -> Result<()> {
        #[cfg(test)]
        {
            self.barriers.borrow_mut().push(name);
            if self.fail_at.get() == Some(name) {
                return Err(Error("Injected storage barrier failure"));
            }
        }
        let _ = name;
        Ok(())
    }
    fn sync_directory(&self, path: &Path, phase: &'static str) -> Result<()> {
        self.barrier(phase)?;
        #[cfg(unix)]
        {
            fs::File::open(path)
                .and_then(|directory| directory.sync_all())
                .map_err(|_| Error("Cannot flush companion storage directory"))
        }
        // Issue #1169: Windows cannot open a directory as a file; NTFS
        // journals directory entries, so the directory only has to exist.
        #[cfg(not(unix))]
        {
            fs::metadata(path)
                .map(|_| ())
                .map_err(|_| Error("Cannot flush companion storage directory"))
        }
    }
}

/// Owner-only permissions (`0700`/`0600` on Unix and protected user+SYSTEM DACL
/// on Windows, REQ-PAP-252 / REQ-PAP-276, issue #1856).
mod acl {
    use std::{io, path::Path};

    pub(super) fn restrict_directory(path: &Path) -> io::Result<()> {
        restrict(path, true)
    }

    pub(super) fn restrict_file(path: &Path) -> io::Result<()> {
        restrict(path, false)
    }

    #[cfg(unix)]
    fn restrict(path: &Path, directory: bool) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let mode = if directory { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }

    #[cfg(windows)]
    fn restrict(path: &Path, directory: bool) -> io::Result<()> {
        use std::ffi::c_void;
        use std::os::windows::ffi::OsStrExt;

        #[repr(C)]
        struct SidAndAttributes {
            sid: *mut c_void,
            attributes: u32,
        }
        #[repr(C)]
        struct TokenUser {
            user: SidAndAttributes,
        }
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_USER_CLASS: u32 = 1;
        const SDDL_REVISION_1: u32 = 1;
        const SE_FILE_OBJECT: i32 = 1;
        const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
        const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
            fn LocalFree(mem: *mut c_void) -> *mut c_void;
        }
        #[link(name = "advapi32")]
        extern "system" {
            fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
            fn GetTokenInformation(
                token: *mut c_void,
                class: u32,
                info: *mut c_void,
                length: u32,
                returned: *mut u32,
            ) -> i32;
            fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
            fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl: *const u16,
                revision: u32,
                sd: *mut *mut c_void,
                sd_size: *mut u32,
            ) -> i32;
            fn GetSecurityDescriptorDacl(
                sd: *mut c_void,
                present: *mut i32,
                dacl: *mut *mut c_void,
                defaulted: *mut i32,
            ) -> i32;
            fn SetNamedSecurityInfoW(
                object_name: *const u16,
                object_type: i32,
                security_info: u32,
                owner: *const c_void,
                group: *const c_void,
                dacl: *const c_void,
                sacl: *const c_void,
            ) -> u32;
        }

        unsafe {
            let mut token: *mut c_void = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut needed: u32 = 0;
            let _ = GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                std::ptr::null_mut(),
                0,
                &mut needed,
            );
            if needed == 0 {
                CloseHandle(token);
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0u8; needed as usize];
            if GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) == 0
            {
                CloseHandle(token);
                return Err(io::Error::last_os_error());
            }
            CloseHandle(token);
            let user = &*buf.as_ptr().cast::<TokenUser>();
            let mut sid_ptr: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.user.sid, &mut sid_ptr) == 0 || sid_ptr.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0usize;
            while *sid_ptr.add(len) != 0 {
                len += 1;
            }
            let user_sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_ptr, len));
            LocalFree(sid_ptr.cast());

            let inherit = if directory { "OICI" } else { "" };
            let sddl = format!("D:P(A;{inherit};FA;;;{user_sid})(A;{inherit};FA;;;SY)");
            let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
            let mut descriptor: *mut c_void = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl: *mut c_void = std::ptr::null_mut();
            let ok = GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
            let res = if ok == 0 || present == 0 || dacl.is_null() {
                Err(io::Error::other("owner-only DACL missing"))
            } else {
                let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                let status = SetNamedSecurityInfoW(
                    wide_path.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null(),
                    std::ptr::null(),
                    dacl,
                    std::ptr::null(),
                );
                if status == 0 {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(status as i32))
                }
            };
            LocalFree(descriptor);
            res
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn restrict(_path: &Path, _directory: bool) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_501_directory_barriers_and_uncertain_commit_fail_closed() {
        // CONFORMANCE: REQ-PAP-276 / UT-PAP-501
        // COUNTEREXAMPLE: rename succeeds without a directory flush, a pre-rename
        // failure changes disk state, or an uncertain commit keeps admitting phones.
        let missing_parent = tempfile::tempdir().unwrap();
        let nested = missing_parent.path().join("missing").join("companion");
        assert!(Registry::open(&nested).is_err());
        assert!(!missing_parent.path().join("missing").exists());
        for operation in ["pair", "disconnect"] {
            for failure in ["file_flush", "rename", "commit_directory"] {
                let dir = tempfile::tempdir().unwrap();
                let mut registry = Registry::open(dir.path()).unwrap();
                assert_eq!(
                    *registry.barriers.borrow(),
                    vec![
                        "initial_directory",
                        "initial_parent",
                        "file_flush",
                        "rename",
                        "commit_directory",
                        "marker_directory"
                    ]
                );
                let a = host().endpoint;
                let b = host().endpoint;
                let code = registry.begin(host()).unwrap();
                registry.pair(&a, &code.capability, "A").unwrap();
                let before = fs::read(dir.path().join("registry.json")).unwrap();
                let before_devices = registry.devices();
                let code = registry.begin(host()).unwrap();
                registry.barriers.borrow_mut().clear();
                registry.fail_at.set(Some(failure));
                let result = if operation == "pair" {
                    registry.pair(&b, &code.capability, "B").map(|_| ())
                } else {
                    registry.disconnect(&a)
                };
                assert!(result.is_err(), "{operation}/{failure}");
                assert_eq!(registry.devices(), before_devices, "no memory publication");
                let expected = match failure {
                    "file_flush" => vec!["file_flush"],
                    "rename" => vec!["file_flush", "rename"],
                    _ => vec!["file_flush", "rename", "commit_directory"],
                };
                assert_eq!(*registry.barriers.borrow(), expected);
                if failure == "commit_directory" {
                    assert!(registry.healthy().is_err());
                    assert!(!registry.authorized(&a));
                    assert!(!registry.authorized(&b));
                    assert!(!registry.pairing_active());
                    assert!(registry.pending.is_none());
                    assert!(registry.begin(host()).is_err());
                    assert!(registry.touch(&a).is_err());
                    assert!(registry.disconnect(&a).is_err());
                    assert!(registry.pair(&b, &code.capability, "B").is_err());
                    let reopened = Registry::open(dir.path()).unwrap();
                    assert!(reopened.healthy().is_ok());
                    assert_eq!(reopened.authorized(&a), operation == "pair");
                    assert_eq!(reopened.authorized(&b), operation == "pair");
                } else {
                    assert_eq!(fs::read(dir.path().join("registry.json")).unwrap(), before);
                    assert!(registry.healthy().is_ok());
                    assert!(registry.authorized(&a));
                    assert!(!registry.authorized(&b));
                }
            }
        }
    }
    fn host() -> Host {
        Host {
            endpoint: secret_key(&new_secret().unwrap())
                .unwrap()
                .public()
                .to_string(),
            ips: vec!["127.0.0.1:40001".parse().unwrap()],
            relay: None,
        }
    }
    #[test]
    fn ut_pap_501_pairing_grant_and_durable_device_registry() {
        // CONFORMANCE: REQ-PAP-276 / UT-PAP-501
        // COUNTEREXAMPLE: a cancelled, replayed or expired capability leaves a registered device.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("companion");
        let mut registry = Registry::open(&root).unwrap();
        let endpoint = registry.secret().unwrap().public();
        let phone = host().endpoint;
        let first = registry.begin(host()).unwrap();
        let second = registry.begin(host()).unwrap();
        assert!(registry.pair(&phone, &first.capability, "Phone").is_err());
        assert!(registry.pair(&phone, &second.capability, "").is_err());
        registry.cancel();
        assert!(registry.pair(&phone, &second.capability, "Phone").is_err());
        let expired = registry.begin(host()).unwrap();
        registry.pending.as_mut().unwrap().1 = Instant::now() - std::time::Duration::from_secs(120);
        assert!(registry.pair(&phone, &expired.capability, "Phone").is_err());
        let valid = registry.begin(host()).unwrap();
        let device = registry.pair(&phone, &valid.capability, " Phone ").unwrap();
        assert_eq!(device.fingerprint, phone);
        assert_eq!(device.name, "Phone");
        assert!(device.paired_at > 0);
        assert_eq!(device.last_used, device.paired_at);
        assert!(registry.pair(&phone, &valid.capability, "Again").is_err());
        let reopened = Registry::open(&root).unwrap();
        assert_eq!(reopened.secret().unwrap().public(), endpoint);
        assert_eq!(reopened.devices(), vec![device]);
        assert!(reopened.pending.is_none());
        let status = serde_json::to_string(&reopened.devices()).unwrap();
        assert!(!status.contains(&valid.capability));
        assert!(!status.contains(&registry.stored.secret));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(root.join("registry.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        fs::write(root.join("registry.json"), "bad").unwrap();
        assert!(Registry::open(&root).is_err());
        fs::remove_file(root.join("registry.json")).unwrap();
        fs::write(root.join("established"), "marker").unwrap();
        assert!(Registry::open(&root).is_err());
        let faildir = tempfile::tempdir().unwrap();
        let mut broken = Registry::open(faildir.path()).unwrap();
        let grant = broken.begin(host()).unwrap();
        fs::remove_file(faildir.path().join("registry.json")).unwrap();
        fs::create_dir(faildir.path().join("registry.json")).unwrap();
        assert!(broken.pair(&phone, &grant.capability, "Phone").is_err());
        assert!(!broken.authorized(&phone));
    }
    #[test]
    fn ut_pap_502_disconnect_preserves_other_device_and_key() {
        // CONFORMANCE: REQ-PAP-277 / UT-PAP-502
        // COUNTEREXAMPLE: disconnect is only in memory, or deletes another phone's authorization.
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::open(dir.path()).unwrap();
        let endpoint = registry.secret().unwrap().public();
        let a = host().endpoint;
        let b = host().endpoint;
        for id in [&a, &b] {
            let code = registry.begin(host()).unwrap();
            registry.pair(id, &code.capability, "Phone").unwrap();
        }
        registry.disconnect(&a).unwrap();
        assert!(!registry.authorized(&a));
        assert!(registry.authorized(&b));
        let mut reopened = Registry::open(dir.path()).unwrap();
        assert!(!reopened.authorized(&a));
        assert!(reopened.authorized(&b));
        assert_eq!(reopened.secret().unwrap().public(), endpoint);
        assert!(reopened.disconnect(&a).is_err());
        let code = reopened.begin(host()).unwrap();
        reopened.pair(&a, &code.capability, "New grant").unwrap();
        assert!(reopened.authorized(&a));
    }
}
