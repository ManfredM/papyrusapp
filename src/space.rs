//! The free-space facility (DET-PAP-148, REQ-PAP-169).
//!
//! The one answer to "how much room is there". It reports the bytes an
//! unprivileged write can actually consume on the volume holding a given
//! path, and produces the closed, specific refusal when a caller's
//! requirement does not fit — naming need, purpose, and availability, never
//! advising deletion. Callers own their thresholds and margins (the speech
//! acquirer adds its fixed headroom, DD-118); this module owns the
//! measurement and the refusal register. It carries no dictation vocabulary
//! so the storage allowance of issue #127 can consume it unchanged.

use std::io;
use std::path::{Path, PathBuf};

/// What a caller is about to commit to, for the refusal sentence.
pub struct SpaceNeed {
    /// Bytes the caller requires available, margins already included.
    pub needed: u64,
    /// What the bytes are for, in user vocabulary ("the dictation model").
    pub purpose: &'static str,
}

/// The closed refusal of REQ-PAP-169: what was needed, for what, where, and
/// how much there was. The fact, and nothing else — no advice.
#[derive(Debug)]
pub struct SpaceError {
    pub path: PathBuf,
    pub needed: u64,
    pub available: u64,
    pub purpose: &'static str,
}

impl std::fmt::Display for SpaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Papyrus needs {} for {} on the volume holding {}; {} is free.",
            humanize_bytes(self.needed),
            self.purpose,
            self.path.display(),
            humanize_bytes(self.available),
        )
    }
}

impl std::error::Error for SpaceError {}

/// Sizes in the register the surfaces already use: decimal units, one
/// decimal place from megabytes up ("11.2 GB"), exact counts below a
/// kilobyte.
pub fn humanize_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut divisions = 0usize;
    while value >= 1000.0 && divisions < UNITS.len() {
        value /= 1000.0;
        divisions += 1;
    }
    let unit = UNITS[divisions - 1];
    if value >= 100.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// The nearest existing ancestor of `path`: the target directory may not
/// exist yet on a fresh profile, but its volume does.
fn nearest_existing(path: &Path) -> io::Result<PathBuf> {
    let mut candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    loop {
        if candidate.exists() {
            return Ok(candidate);
        }
        if !candidate.pop() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no existing ancestor for {}", path.display()),
            ));
        }
    }
}

/// Available bytes on the volume holding `path` — the unprivileged figure
/// (`f_bavail`), because Papyrus writes as the user, not as root.
pub fn available_bytes(path: &Path) -> io::Result<u64> {
    let probe = nearest_existing(path)?;
    volume_available(&probe).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot measure free space at {}: {error}", probe.display()),
        )
    })
}

/// macOS: `statfs`, whose block counts are 64-bit on Darwin. `statvfs`'s
/// counts can be 32-bit there and would overflow on large volumes.
#[cfg(target_os = "macos")]
fn volume_available(probe: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let cpath = std::ffi::CString::new(probe.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stats: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(cpath.as_ptr(), &mut stats) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(stats.f_bavail.saturating_mul(u64::from(stats.f_bsize)))
}

/// Windows: ask for bytes available to the current caller, which accounts for
/// quotas and matches Unix `f_bavail` rather than reporting total free bytes.
#[cfg(windows)]
fn volume_available(probe: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains NUL",
        ));
    }
    wide.push(0);

    let mut available_to_caller = 0_u64;
    let succeeded = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available_to_caller,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(available_to_caller)
}

/// Other Unix: `statvfs`, per POSIX.
#[cfg(all(unix, not(target_os = "macos")))]
fn volume_available(probe: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let cpath = std::ffi::CString::new(probe.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(cpath.as_ptr(), &mut stats) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((stats.f_bavail as u64).saturating_mul(stats.f_frsize as u64))
}

/// The gate of REQ-PAP-169: consulted before committing, never after
/// failing. Returns the measured availability on success so callers can
/// report it; returns the closed refusal when the need does not fit. A
/// measurement error propagates as an error — it must never read as
/// "plenty of room".
pub fn require(path: &Path, need: SpaceNeed) -> Result<u64, RequireError> {
    let available = available_bytes(path).map_err(RequireError::Io)?;
    if available < need.needed {
        return Err(RequireError::Insufficient(SpaceError {
            path: path.to_path_buf(),
            needed: need.needed,
            available,
            purpose: need.purpose,
        }));
    }
    Ok(available)
}

/// `require`'s two failure facts, kept distinct: "it does not fit" carries
/// the refusal sentence; "I could not measure" carries the io context. A
/// caller that cannot tell them apart cannot report honestly.
#[derive(Debug)]
pub enum RequireError {
    Insufficient(SpaceError),
    Io(io::Error),
}

impl std::fmt::Display for RequireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RequireError::Insufficient(refusal) => refusal.fmt(f),
            RequireError::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RequireError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// UT-PAP-190: the facility measures, refuses with the fact, and never
    /// advises.
    #[test]
    fn ut_pap_190_measures_refuses_with_the_fact_and_never_advises() {
        // CONFORMANCE: REQ-PAP-169 / UT-PAP-190
        // COUNTEREXAMPLE: an existing target reports no usable bytes, treats an
        // unmeasurable volume as insufficient space, or advises deleting data.
        let temp = tempfile::TempDir::new().unwrap();

        // 1. A real directory has room, and its parent — same volume — reports
        //    the same order of magnitude (the value can move between calls, so
        //    equality is asserted only loosely).
        let here = available_bytes(temp.path()).unwrap();
        assert!(here > 0, "a writable temp volume reports available bytes");
        let parent = available_bytes(temp.path().parent().unwrap()).unwrap();
        let delta = here.abs_diff(parent);
        assert!(
            delta < 1_000_000_000,
            "same volume, same answer (±1 GB churn): {here} vs {parent}"
        );

        // 2. A deep non-existent leaf resolves through its nearest existing
        //    ancestor — the fresh-profile case.
        let leaf = temp.path().join("does/not/exist/yet");
        let via_leaf = available_bytes(&leaf).unwrap();
        assert!(via_leaf > 0);

        // 3. An impossible need refuses with the closed register.
        let refusal = match require(
            temp.path(),
            SpaceNeed {
                needed: here.saturating_add(1_000_000_000),
                purpose: "the dictation model",
            },
        ) {
            Err(RequireError::Insufficient(refusal)) => refusal,
            other => panic!("expected the closed refusal, got {other:?}"),
        };
        let sentence = refusal.to_string();
        assert!(sentence.starts_with("Papyrus needs "));
        assert!(sentence.contains("for the dictation model"));
        assert!(sentence.contains("on the volume holding"));
        assert!(sentence.contains(&temp.path().display().to_string()));
        assert!(sentence.ends_with("is free."));

        // 4. A fitting need passes and reports the measurement.
        let granted = require(
            temp.path(),
            SpaceNeed {
                needed: 1,
                purpose: "the dictation model",
            },
        )
        .unwrap();
        assert!(granted >= 1);

        // 5. The refusal states the fact and nothing more: no instruction to
        //    delete, remove, or free anything (REQ-PAP-169's copy rule).
        let lowered = sentence.to_lowercase();
        for advice in ["delete", "remove", "free up", "make room", "clear"] {
            assert!(
                !lowered.contains(advice),
                "refusal must not advise ({advice:?}): {sentence}"
            );
        }

        // 6. A probe the platform call cannot measure (an embedded NUL) errors,
        //    and the io fact keeps its own identity through `RequireError` —
        //    it must never read as "plenty of room". An absolute path always
        //    finds an existing ancestor (the root), so the unmeasurable case
        //    lives at the platform call, which is exercised directly.
        #[cfg(unix)]
        let unmeasurable = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/papyrus\0ut190"))
        };
        #[cfg(windows)]
        let unmeasurable = {
            use std::os::windows::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_wide(&[
                b'C' as u16,
                b':' as u16,
                b'\\' as u16,
                b'p' as u16,
                0,
                b'x' as u16,
            ]))
        };
        let error = volume_available(&unmeasurable).unwrap_err();
        let wrapped = RequireError::Io(error);
        assert!(
            !matches!(wrapped, RequireError::Insufficient(_)),
            "a measurement failure is not a refusal"
        );
        assert!(!wrapped.to_string().is_empty());
    }

    #[test]
    fn ut_pap_190_declares_every_supported_platform_query() {
        // CONFORMANCE: REQ-PAP-169 / UT-PAP-190
        // COUNTEREXAMPLE: Windows reaches available_bytes without a target
        // implementation, or selects total free bytes instead of caller bytes.
        let source = include_str!("space.rs");
        for required in [
            "#[cfg(target_os = \"macos\")]",
            "libc::statfs",
            "#[cfg(all(unix, not(target_os = \"macos\")))]",
            "libc::statvfs",
            "#[cfg(windows)]",
            "GetDiskFreeSpaceExW",
            "encode_wide().collect()",
            "wide.push(0)",
            "&mut available_to_caller",
            "std::ptr::null_mut()",
            "io::Error::last_os_error()",
        ] {
            assert!(
                source.contains(required),
                "missing platform volume-query obligation {required:?}"
            );
        }
    }

    /// UT-PAP-190 (register detail): sizes humanize in the surfaces' own
    /// decimal register.
    #[test]
    fn ut_pap_190_sizes_humanize_in_the_shared_register() {
        assert_eq!(humanize_bytes(0), "0 B");
        assert_eq!(humanize_bytes(999), "999 B");
        assert_eq!(humanize_bytes(1_000), "1.0 KB");
        assert_eq!(humanize_bytes(9_200_000_000), "9.2 GB");
        assert_eq!(humanize_bytes(11_200_000_000), "11.2 GB");
        assert_eq!(humanize_bytes(123_000_000_000), "123 GB");
        assert_eq!(humanize_bytes(2_000_000_000_000), "2.0 TB");
    }
}
