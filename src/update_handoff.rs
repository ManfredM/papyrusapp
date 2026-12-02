//! Update-relaunch continuity handoff (DET-PAP-108).
//!
//! Written by the server's graceful shutdown (DET-PAP-107) just before the
//! iroh endpoint closes, and consumed exactly once by the next app launch. A
//! fresh handoff carries the session token AND the loopback port the previous
//! server bound: the relaunch re-uses the token so an already-open editor tab
//! still authenticates against the new server (DD-079), and suppresses opening
//! a second browser tab (DD-080) — but only when it comes back on the *same*
//! port the surviving tab is watching. It is owner-only, never transmitted,
//! never placed in argv or logs, consumed once, and honoured only while fresh,
//! so a carried token's lifetime is bounded to the relaunch transition and the
//! same-machine, owner-only boundary of REQ-PAP-004 is unchanged.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const HANDOFF_FILE: &str = ".update-handoff.json";

/// A carried token is honoured only within this window of the graceful
/// shutdown that wrote it. A graceful relaunch (Sparkle install, or a quit
/// immediately followed by reopen) happens within seconds; anything older is a
/// stale artifact and must not re-use a token or suppress the editor.
const MAX_AGE_SECS: i64 = 120;

#[derive(Serialize, Deserialize)]
struct Handoff {
    token: String,
    port: u16,
    at: i64,
}

/// What a fresh handoff carries forward: the previous server's session token
/// and the loopback port it bound. The port is the origin the surviving editor
/// tab is watching, so the relaunch suppresses a duplicate tab only when it
/// re-binds that exact port.
pub struct Carried {
    pub token: String,
    pub port: u16,
}

fn handoff_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HANDOFF_FILE)
}

/// The same 64-lowercase-hex shape `SessionToken::generate` produces and
/// `runtime_session` validates. A carried value that is not exactly this shape
/// is rejected so a malformed handoff degrades to a fresh token, never a weak
/// one.
fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Persist the current session token and bound port so the next graceful
/// relaunch can carry them forward. Owner-only (`0600`) and atomic (temp file +
/// rename), the same shape as the runtime record. A wrong-shaped token is
/// rejected before any file is created, so the handoff can never carry a value
/// that would not authenticate.
pub fn write(data_dir: &Path, token: &str, port: u16) -> std::io::Result<()> {
    use std::io::Write;

    if !valid_token(token) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "update handoff token has an invalid shape",
        ));
    }
    crate::library_fs::create_dir_all(data_dir)?;
    let target = handoff_path(data_dir);
    let temporary = data_dir.join(format!("{HANDOFF_FILE}.tmp"));
    let bytes = serde_json::to_vec(&Handoff {
        token: token.to_string(),
        port,
        at: unix_now(),
    })?;

    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    crate::library_fs::set_permissions(&temporary, {
        use std::os::unix::fs::PermissionsExt;
        crate::library_fs::Permissions::from_mode(0o600)
    })?;
    if target.exists() {
        crate::library_fs::remove_file(&target)?;
    }
    crate::library_fs::rename(temporary, target)
}

/// Consume the handoff exactly once. The file is deleted whether or not it is
/// honoured, so a stale or malformed handoff can never linger or be replayed.
/// Returns the carried token and port only when the token is well-shaped and
/// the handoff is fresh; a missing, unreadable, malformed, or stale handoff
/// returns `None`.
pub fn take(data_dir: &Path) -> Option<Carried> {
    let path = handoff_path(data_dir);
    let bytes = crate::library_fs::read(&path).ok()?;
    // Consume-once: remove before validating so even a rejected handoff goes.
    let _ = crate::library_fs::remove_file(&path);
    let handoff: Handoff = serde_json::from_slice(&bytes).ok()?;
    if !valid_token(&handoff.token) {
        return None;
    }
    // `saturating_sub` keeps a future-dated handoff (clock skew) at age 0 rather
    // than a large negative; only genuinely old handoffs are dropped.
    if unix_now().saturating_sub(handoff.at) > MAX_AGE_SECS {
        return None;
    }
    Some(Carried {
        token: handoff.token,
        port: handoff.port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UT-PAP-129: the handoff carries a token and port across exactly one
    /// graceful relaunch, only while fresh, from an owner-only file that is
    /// always consumed.
    #[test]
    fn ut_pap_129_handoff_is_owner_only_fresh_bounded_and_consume_once() {
        let temp = tempfile::TempDir::new().unwrap();
        let token = "ab".repeat(32);

        // 1. write -> take carries the token and the bound port.
        write(temp.path(), &token, 7407).unwrap();
        let carried = take(temp.path()).expect("a fresh handoff carries forward");
        assert_eq!(carried.token, token);
        assert_eq!(carried.port, 7407);
        // 2. a second take is None: the file was consumed on the first take.
        assert!(take(temp.path()).is_none());

        // 3. a stale `at` is not honoured and the file is still removed.
        let stale = serde_json::to_vec(&Handoff {
            token: token.clone(),
            port: 7407,
            at: unix_now() - (MAX_AGE_SECS + 5),
        })
        .unwrap();
        crate::library_fs::write(handoff_path(temp.path()), &stale).unwrap();
        assert!(take(temp.path()).is_none(), "stale handoff is not honoured");
        assert!(
            !handoff_path(temp.path()).exists(),
            "stale handoff is removed"
        );

        // 4. malformed JSON and a wrong-shaped token are rejected and removed;
        //    write refuses a wrong-shaped token without creating a file.
        crate::library_fs::write(handoff_path(temp.path()), b"not json").unwrap();
        assert!(take(temp.path()).is_none());
        assert!(!handoff_path(temp.path()).exists());
        let bad_shape = serde_json::to_vec(&Handoff {
            token: "AB".repeat(32),
            port: 7407,
            at: unix_now(),
        })
        .unwrap();
        crate::library_fs::write(handoff_path(temp.path()), &bad_shape).unwrap();
        assert!(take(temp.path()).is_none());
        assert!(!handoff_path(temp.path()).exists());
        assert!(write(temp.path(), "too-short", 7407).is_err());
        assert!(!handoff_path(temp.path()).exists());

        // 5. a non-configured fallback port is carried verbatim, so suppression
        //    can be keyed to the surviving tab's real origin.
        write(temp.path(), &token, 61834).unwrap();
        assert_eq!(take(temp.path()).unwrap().port, 61834);

        // 6. on Unix the handoff file is owner-only, like the runtime record.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            write(temp.path(), &token, 7407).unwrap();
            let mode = crate::library_fs::metadata(handoff_path(temp.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
