//! REQ-PAP-351 / DET-PAP-344: pinned listening assets, independent of Voxtral's ledger.
use futures::StreamExt;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(serde::Deserialize)]
pub struct Pin {
    pub repo: String,
    pub revision: String,
    pub filename: String,
    pub bytes: u64,
    pub sha256: String,
}
pub fn pin() -> Pin {
    serde_json::from_str(include_str!("../../docs/nemotron-checkpoint.json"))
        .expect("compiled listening pin")
}
pub fn model_path() -> PathBuf {
    let pin = pin();
    super::hub_cache_dir()
        .join("papyrus-listening")
        .join(pin.revision)
        .join(pin.filename)
}
pub fn library_path() -> Result<PathBuf, String> {
    if !cfg!(all(target_os = "macos", feature = "native-inference")) {
        return Err("Speaker-aware listening requires a native macOS build.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = exe.parent().ok_or("cannot locate listening runtime")?;
    let directory = if parent.file_name().is_some_and(|n| n == "MacOS") {
        parent.join("../Frameworks/nemotron")
    } else {
        parent.join("nemotron")
    };
    let library = directory.join("libnemo_speech_asr_c.dylib");
    if !library.is_file() {
        return Err("This build is missing the local speaker-listening runtime.".into());
    }
    Ok(library)
}
pub fn verify(path: &Path) -> Result<(), String> {
    verify_pin(path, &pin())
}
fn verify_pin(path: &Path, pin: &Pin) -> Result<(), String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("Listening model unavailable: {e}"))?;
    if file.metadata().map_err(|e| e.to_string())?.len() != pin.bytes {
        return Err("Listening model has the wrong size; prepare listening again.".into());
    }
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let n = file.read(&mut bytes).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&bytes[..n]);
    }
    if hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        != pin.sha256
    {
        return Err("Listening model failed its integrity check; prepare listening again.".into());
    }
    Ok(())
}

// Cancellation drops the unique partial file as well as the download.
struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
static ACQUIRE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub async fn prepare() -> Result<(), String> {
    library_path()?;
    tokio::time::timeout(std::time::Duration::from_secs(120), async {
        let _guard = ACQUIRE.lock().await;
        let path = model_path();
        let candidate = path.clone();
        if tokio::task::spawn_blocking(move || verify(&candidate))
            .await
            .map_err(|e| e.to_string())?
            .is_ok()
        {
            return Ok(());
        }
        let pin = pin();
        let directory = path.parent().ok_or("invalid listening cache")?;
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(|e| e.to_string())?;
        let partial = Partial(directory.join(format!(
            ".download-{}",
            crate::security::SessionToken::generate().as_str()
        )));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial.0)
            .await
            .map_err(|e| e.to_string())?;
        let url = format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            pin.repo, pin.revision, pin.filename
        );
        let response = crate::http_client::client()
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .error_for_status()
            .map_err(|e| e.to_string())?;
        let mut chunks = response.bytes_stream();
        let mut count = 0u64;
        let mut hash = Sha256::new();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            count = count
                .checked_add(chunk.len() as u64)
                .ok_or("invalid listening model length")?;
            if count > pin.bytes {
                return Err("Listening model exceeds its pinned size.".into());
            }
            hash.update(&chunk);
            file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        if count != pin.bytes
            || hash
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                != pin.sha256
        {
            return Err("Downloaded listening model failed its integrity check.".into());
        }
        file.sync_all().await.map_err(|e| e.to_string())?;
        drop(file);
        tokio::fs::rename(&partial.0, &path)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|_| "Listening preparation timed out; please retry.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_635_checkpoint_integrity() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: a same-length changed file is admitted as the pinned speaker checkpoint.
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("model");
        let mut pin = pin();
        pin.bytes = 3;
        pin.sha256 = Sha256::digest(b"abc")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(verify_pin(&path, &pin).is_err());
        std::fs::write(&path, b"abc").unwrap();
        assert!(verify_pin(&path, &pin).is_ok());
        std::fs::write(&path, b"abd").unwrap();
        assert!(verify_pin(&path, &pin).unwrap_err().contains("integrity"));
        std::fs::write(&path, b"abcd").unwrap();
        assert!(verify_pin(&path, &pin).unwrap_err().contains("size"));
        let partial_path = root.path().join("partial");
        std::fs::write(&partial_path, b"partial").unwrap();
        {
            let _guard = Partial(partial_path.clone());
        }
        assert!(!partial_path.exists());
        assert!(path.exists());
    }
}
