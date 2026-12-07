//! Private runtime-session handoff for Finder reactivation (DET-PAP-001).

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const RUNTIME_FILE: &str = ".runtime-session.json";

#[derive(Serialize, Deserialize)]
struct RuntimeRecord {
    port: u16,
    token: String,
    pid: u32,
}

/// A validated activation candidate. The token intentionally has no Debug
/// representation so routine error reporting cannot print it.
pub struct RuntimeSession {
    port: u16,
    token: String,
    pid: u32,
}

impl RuntimeSession {
    pub fn launch_url(&self) -> String {
        format!("http://127.0.0.1:{}/#token={}", self.port, self.token)
    }

    pub fn process_id(&self) -> u32 {
        self.pid
    }

    /// Confirm that the recorded token authenticates to Papyrus on the loopback
    /// endpoint named by the record's own port before opening its browser URL.
    /// The host is always `127.0.0.1`; only the port comes from the record, so a
    /// fallback-port instance (REQ-PAP-116) is probed on the port it actually
    /// bound.
    pub async fn is_live(&self) -> bool {
        let client = match crate::http_client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
        {
            Ok(client) => client,
            Err(_) => return false,
        };
        let url = format!("http://127.0.0.1:{}/api/node", self.port);
        match client.get(url).bearer_auth(&self.token).send().await {
            Ok(response) if response.status().is_success() => response
                .json::<serde_json::Value>()
                .await
                .is_ok_and(|value| {
                    value.get("algorithm").and_then(|item| item.as_str()) == Some("ed25519")
                        && value
                            .get("fingerprint")
                            .and_then(|item| item.as_str())
                            .is_some()
                }),
            _ => false,
        }
    }
}

fn runtime_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RUNTIME_FILE)
}

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Read a runtime record when its file is private and its token has the right
/// shape. The recorded port is trusted as-is (REQ-PAP-116): a running instance
/// may have fallen back to a non-configured loopback port, and the caller's
/// liveness probe authenticates against that recorded port. Requiring the
/// record to match a configured port would defeat reactivation of a fallback
/// instance and is not a security boundary — the file is owner-only, the pid is
/// validated against the exact bundled executable by the AppKit host, and the
/// token authenticates. Liveness/authentication remains a separate probe.
pub fn read(data_dir: &Path) -> Option<RuntimeSession> {
    let path = runtime_path(data_dir);
    if !crate::private_fs::is_owner_only(&path).ok()? {
        return None;
    }
    let bytes = crate::library_fs::read(path).ok()?;
    let record: RuntimeRecord = serde_json::from_slice(&bytes).ok()?;
    if record.pid == 0 || !valid_token(&record.token) {
        return None;
    }
    Some(RuntimeSession {
        port: record.port,
        token: record.token,
        pid: record.pid,
    })
}

/// Atomically publish the current process's activation data after its listener
/// has bound. The file is private even when the caller's umask is permissive.
pub fn write(data_dir: &Path, port: u16, token: &str) -> std::io::Result<()> {
    use std::io::Write;

    if !valid_token(token) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "runtime session token has an invalid shape",
        ));
    }
    crate::library_fs::create_dir_all(data_dir)?;
    let target = runtime_path(data_dir);
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|error| std::io::Error::other(error.to_string()))?;
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let temporary = data_dir.join(format!(".runtime-session.{hex}.tmp"));
    let bytes = serde_json::to_vec(&RuntimeRecord {
        port,
        token: token.to_string(),
        pid: std::process::id(),
    })?;

    crate::library_fs::ensure_write(&temporary)?;
    let mut options = crate::library_fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&temporary)?;
    let write_outcome = (|| -> std::io::Result<()> {
        #[cfg(windows)]
        crate::private_fs::owner_only_file(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(error) = write_outcome {
        let _ = crate::library_fs::remove_file(&temporary);
        return Err(error);
    }
    if target.exists() {
        crate::library_fs::remove_file(&target)?;
    }
    if let Err(error) = crate::library_fs::rename(&temporary, &target) {
        let _ = crate::library_fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UT-PAP-048: only strict private records can become activation targets.
    #[test]
    fn ut_pap_048_runtime_record_is_private_and_strict() {
        let temp = tempfile::TempDir::new().unwrap();
        let token = "ab".repeat(32);
        write(temp.path(), 7407, &token).unwrap();
        let session = read(temp.path()).expect("valid runtime record");
        assert_eq!(session.process_id(), std::process::id());
        assert_eq!(
            session.launch_url(),
            format!("http://127.0.0.1:7407/#token={token}")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = crate::library_fs::metadata(runtime_path(temp.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        // REQ-PAP-116: a record written on a non-configured fallback port is
        // accepted as-is, and its recorded port drives the reactivation URL —
        // reopen keys on the recorded port, not a configured one.
        write(temp.path(), 61834, &token).unwrap();
        let fallback = read(temp.path()).expect("fallback-port record is valid");
        assert_eq!(
            fallback.launch_url(),
            format!("http://127.0.0.1:61834/#token={token}"),
            "recorded fallback port drives the reactivation URL"
        );
        write(temp.path(), 7407, &token).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            crate::library_fs::set_permissions(
                runtime_path(temp.path()),
                crate::library_fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            assert!(read(temp.path()).is_none(), "public record rejected");
            crate::library_fs::set_permissions(
                runtime_path(temp.path()),
                crate::library_fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }

        for invalid in [
            "not json".to_string(),
            r#"{"port":7407,"token":"short","pid":1}"#.to_string(),
            format!(r#"{{"port":7407,"token":"{}","pid":1}}"#, "AB".repeat(32)),
            format!(r#"{{"port":7407,"token":"{}","pid":1}}"#, "zz".repeat(32)),
            format!(r#"{{"port":7407,"token":"{}","pid":0}}"#, "ab".repeat(32)),
        ] {
            crate::library_fs::write(runtime_path(temp.path()), invalid).unwrap();
            assert!(read(temp.path()).is_none());
        }
        crate::library_fs::remove_file(runtime_path(temp.path())).unwrap();
        assert!(read(temp.path()).is_none());

        // CONFORMANCE: REQ-PAP-004 / UT-PAP-048
        // COUNTEREXAMPLE: runtime_session::read follows a symlinked .runtime-session.json
        // pointing at an owner-only target, trusting an indirection outside the profile.
        #[cfg(unix)]
        {
            let real_target = temp.path().join("elsewhere-runtime.json");
            std::fs::write(
                &real_target,
                serde_json::to_vec(&serde_json::json!({
                    "port": 7407,
                    "token": "ab".repeat(32),
                    "pid": std::process::id(),
                }))
                .unwrap(),
            )
            .unwrap();
            crate::private_fs::owner_only_file(&real_target).unwrap();
            std::os::unix::fs::symlink(&real_target, runtime_path(temp.path())).unwrap();
            assert!(
                read(temp.path()).is_none(),
                "symlinked runtime session record must be rejected"
            );
        }
    }

    /// UT-PAP-048: a structurally valid record still needs a successful bearer
    /// exchange with the Papyrus node endpoint before it may be activated.
    #[tokio::test]
    async fn ut_pap_048_runtime_probe_requires_authentication() {
        use axum::http::{header, HeaderMap, StatusCode};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::{Json, Router};

        let token = "cd".repeat(32);
        let expected = format!("Bearer {token}");
        let router = Router::new().route(
            "/api/node",
            get(move |headers: HeaderMap| {
                let expected = expected.clone();
                async move {
                    if headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        == Some(expected.as_str())
                    {
                        Json(serde_json::json!({
                            "fingerprint": "ef".repeat(32),
                            "algorithm": "ed25519"
                        }))
                        .into_response()
                    } else {
                        StatusCode::UNAUTHORIZED.into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let valid = RuntimeSession {
            port,
            token: token.clone(),
            pid: std::process::id(),
        };
        assert!(valid.is_live().await);
        let invalid = RuntimeSession {
            port,
            token: "ab".repeat(32),
            pid: std::process::id(),
        };
        assert!(!invalid.is_live().await);
        server.abort();
    }
}
