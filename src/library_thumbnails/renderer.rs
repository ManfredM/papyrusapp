//! The bundled renderer is the only production source of thumbnail pixels.
use base64::Engine;
use serde::Deserialize;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    protocol_version: u32,
    width: Option<u32>,
    height: Option<u32>,
    data_base64: Option<String>,
    error: Option<String>,
}
pub(super) fn validate_png(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return Err("Renderer did not return a PNG".into());
    }
    if u32::from_be_bytes(bytes[16..20].try_into().unwrap()) != 424
        || u32::from_be_bytes(bytes[20..24].try_into().unwrap()) != 600
    {
        return Err("Renderer returned incorrect dimensions".into());
    }
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    if image.width() != 424 || image.height() != 600 {
        return Err("Renderer returned incorrect dimensions".into());
    }
    Ok(())
}
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let response: Response = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if response.protocol_version != 1 {
        return Err("Unsupported thumbnail renderer protocol".into());
    }
    if let Some(error) = response.error {
        return Err(if error.trim().is_empty() {
            "Empty renderer error".into()
        } else {
            error
        });
    }
    if response.width != Some(424) || response.height != Some(600) {
        return Err("Renderer returned incorrect dimensions".into());
    }
    let png = base64::engine::general_purpose::STANDARD
        .decode(response.data_base64.ok_or("Renderer returned no image")?)
        .map_err(|e| e.to_string())?;
    validate_png(&png)?;
    Ok(png)
}
/// Issue #1307: the renderer process ended before it answered (it crashed,
/// for example when it cannot reach the window server). Such a failure says
/// nothing about the document, so the next start tries again.
pub(super) const STOPPED: &str = "Thumbnail renderer stopped before answering";
pub(super) fn stopped_before_answering(error: &str) -> bool {
    error.starts_with(STOPPED)
        // Messages written before #1307 for the same two failures.
        || error.starts_with("Broken pipe (os error 32)")
        || error.starts_with("EOF while parsing a value at line 1 column 0")
}
#[cfg(unix)]
fn killed(status: &std::process::ExitStatus) -> bool {
    std::os::unix::process::ExitStatusExt::signal(status).is_some()
}
#[cfg(not(unix))]
fn killed(_: &std::process::ExitStatus) -> bool {
    false
}
/// The renderer beside the server and its arguments: the bundled helper on
/// macOS, and on Windows the Papyrus app itself in its thumbnail mode, so the
/// signed payload stays two executables (DET-PAP-353, issue #1158).
fn helper() -> Result<(std::path::PathBuf, &'static [&'static str]), String> {
    let (name, arguments): (&str, &'static [&'static str]) = if cfg!(target_os = "macos") {
        ("PapyrusThumbnailRenderer", &[])
    } else if cfg!(windows) {
        ("Papyrus.exe", &["--render-thumbnail"])
    } else {
        return Err("Thumbnail renderer is unavailable on this platform".into());
    };
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let directory = executable.parent().ok_or("No renderer directory")?;
    Ok((directory.join(name), arguments))
}
pub(super) async fn render(html: &str) -> Result<Vec<u8>, String> {
    let (helper, arguments) = helper()?;
    render_with(&helper, arguments, html, std::time::Duration::from_secs(30)).await
}
async fn render_with(
    helper: &std::path::Path,
    arguments: &[&str],
    html: &str,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, String> {
    let mut child = tokio::process::Command::new(helper)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Thumbnail renderer is unavailable: {e}"))?;
    let request = serde_json::to_vec(&serde_json::json!({"protocol_version":1,"html":html}))
        .map_err(|e| e.to_string())?;
    let invoke = async move {
        let mut input = child.stdin.take().ok_or("Renderer input unavailable")?;
        let written = input.write_all(&request).await;
        drop(input);
        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("{STOPPED}: {e}"))?;
        if killed(&output.status) {
            return Err(format!("{STOPPED}: {}", output.status));
        }
        written.map_err(|e| format!("{STOPPED}: {e}"))?;
        let parsed = parse(&output.stdout)?;
        if !output.status.success() {
            return Err("Thumbnail renderer exited unsuccessfully".into());
        }
        Ok(parsed)
    };
    tokio::time::timeout(timeout, invoke)
        .await
        .map_err(|_| "Thumbnail renderer timed out".to_string())?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    fn helper(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    // CONFORMANCE: REQ-PAP-360 / UT-PAP-789
    // COUNTEREXAMPLE: a renderer that aborts at launch is recorded as "Broken
    // pipe" or "EOF while parsing", which nothing recognizes as retryable (#1307).
    #[tokio::test]
    async fn ut_pap_789_a_renderer_that_stops_is_told_apart_from_a_reported_failure() {
        let dir = tempfile::tempdir().unwrap();
        let html = "<p>x</p>".repeat(100_000);
        let aborts = helper(dir.path(), "aborts", "kill -ABRT $$");
        let error = render_with(&aborts, &[], &html, Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(error.starts_with(STOPPED), "{error}");
        assert!(stopped_before_answering(&error));
        let silent = helper(dir.path(), "silent", "cat >/dev/null; kill -ABRT $$");
        let error = render_with(&silent, &[], "<p>x</p>", Duration::from_secs(10))
            .await
            .unwrap_err();
        assert!(stopped_before_answering(&error), "{error}");
        let reports = helper(
            dir.path(),
            "reports",
            r#"cat >/dev/null; printf '{"protocol_version":1,"width":null,"height":null,"data_base64":null,"error":"page too large"}'"#,
        );
        let error = render_with(&reports, &[], "<p>x</p>", Duration::from_secs(10))
            .await
            .unwrap_err();
        assert_eq!(error, "page too large");
        assert!(!stopped_before_answering(&error));
        for legacy in [
            "Broken pipe (os error 32)",
            "EOF while parsing a value at line 1 column 0",
        ] {
            assert!(stopped_before_answering(legacy));
        }
        assert!(!stopped_before_answering(
            "Thumbnail renderer is unavailable"
        ));
    }
}
