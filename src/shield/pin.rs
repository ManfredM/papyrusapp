//! DET-PAP-375: the shield model's pin, readiness and approved preparation.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const SHIPPED_PIN: &str = include_str!("../../docs/shield-checkpoint.json");
pub const UNHOSTED: &str = "The privacy model is not available for download yet.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShieldPin {
    pub schema: u32,
    pub repo: Option<String>,
    pub revision: Option<String>,
    pub filename: String,
    pub bytes: u64,
    pub sha256: String,
    pub license: String,
    pub base: String,
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl ShieldPin {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let pin: ShieldPin = serde_json::from_str(raw)
            .map_err(|error| format!("the privacy shield pin is not valid: {error}"))?;
        if pin.schema != 1 {
            return Err(format!(
                "the privacy shield pin declares unsupported schema {}",
                pin.schema
            ));
        }
        match (&pin.repo, &pin.revision) {
            (None, None) => {}
            (Some(repo), Some(revision)) => {
                let mut parts = repo.split('/');
                let valid_repo = matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None) if !a.is_empty() && !b.is_empty());
                if !valid_repo {
                    return Err(format!(
                        "the privacy shield pin repo '{repo}' is not an owner/name id"
                    ));
                }
                if !lower_hex(revision, 40) {
                    return Err(format!(
                        "the privacy shield pin revision '{revision}' is not a full commit id"
                    ));
                }
            }
            _ => {
                return Err("the privacy shield pin names only half of its hosting location".into())
            }
        }
        if !lower_hex(&pin.sha256, 64) {
            return Err("the privacy shield pin's SHA-256 is not 64 lowercase hex digits".into());
        }
        if pin.filename.is_empty() || pin.filename.contains('/') || pin.filename.contains('\\') {
            return Err(format!(
                "the privacy shield pin file name '{}' is not a plain file name",
                pin.filename
            ));
        }
        if pin.bytes == 0 {
            return Err("the privacy shield pin declares an empty file".into());
        }
        Ok(pin)
    }

    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED_PIN)
    }

    /// The shipped pin, or the test pin `PAPYRUS_SHIELD_TEST_PIN` names when
    /// `secrets::test_overrides_permitted()` holds (REQ-PAP-064, issue #1845).
    pub fn from_env_or_shipped() -> Result<Self, String> {
        if !crate::secrets::test_overrides_permitted() {
            return Self::shipped();
        }
        match std::env::var_os("PAPYRUS_SHIELD_TEST_PIN") {
            Some(path) => crate::library_fs::read_to_string(&path)
                .map_err(|error| {
                    format!(
                        "cannot read PAPYRUS_SHIELD_TEST_PIN at {}: {error}",
                        Path::new(&path).display()
                    )
                })
                .and_then(|raw| Self::parse(&raw)),
            None => Self::shipped(),
        }
    }

    pub fn path(&self, hub: &Path) -> PathBuf {
        hub.join("papyrus-shield")
            .join(&self.sha256[..16])
            .join(&self.filename)
    }

    pub fn hosted(&self) -> bool {
        self.repo.is_some() && self.revision.is_some()
    }

    pub fn url(&self, endpoint: &str) -> Option<String> {
        Some(format!(
            "{}/{}/resolve/{}/{}",
            endpoint.trim_end_matches('/'),
            self.repo.as_ref()?,
            self.revision.as_ref()?,
            self.filename
        ))
    }

    fn pinned_file(&self) -> crate::llm::gguf_pin::PinnedFile {
        crate::llm::gguf_pin::PinnedFile {
            name: self.filename.clone(),
            bytes: self.bytes,
            sha256: Some(self.sha256.clone()),
        }
    }

    /// Exactly the pinned length and digest (cached by file stamp).
    pub fn ready(&self, hub: &Path) -> bool {
        crate::llm::gguf_pin::file_matches(&self.path(hub), &self.pinned_file())
    }
}

pub fn hub_cache_dir() -> PathBuf {
    crate::speech::hub_cache_dir()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Idle,
    Running,
    Ready,
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preparation {
    #[serde(flatten)]
    pub phase: Phase,
    pub done: u64,
    pub total: u64,
}

fn state() -> &'static Mutex<Preparation> {
    static STATE: OnceLock<Mutex<Preparation>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(Preparation {
            phase: Phase::Idle,
            done: 0,
            total: 0,
        })
    })
}

pub fn snapshot() -> Preparation {
    state().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn set(update: impl FnOnce(&mut Preparation)) {
    update(&mut state().lock().unwrap_or_else(|e| e.into_inner()));
}

/// Start the approved preparation and return at once (REQ-PAP-377).
pub fn start(pin: ShieldPin, hub: PathBuf, endpoint: String) -> Preparation {
    {
        let mut current = state().lock().unwrap_or_else(|e| e.into_inner());
        if current.phase == Phase::Running {
            return current.clone();
        }
        if pin.ready(&hub) {
            *current = Preparation {
                phase: Phase::Ready,
                done: pin.bytes,
                total: pin.bytes,
            };
            return current.clone();
        }
        if !pin.hosted() {
            *current = Preparation {
                phase: Phase::Failed {
                    reason: UNHOSTED.into(),
                },
                done: 0,
                total: pin.bytes,
            };
            return current.clone();
        }
        *current = Preparation {
            phase: Phase::Running,
            done: 0,
            total: pin.bytes,
        };
    }
    tokio::spawn(async move {
        let outcome = download(&pin, &hub, &endpoint).await;
        set(|current| {
            current.phase = match outcome {
                Ok(()) => Phase::Ready,
                Err(reason) => Phase::Failed { reason },
            };
        });
    });
    snapshot()
}

/// Wait for a running preparation (tests and the IT).
pub async fn finished() -> Preparation {
    loop {
        let current = snapshot();
        if current.phase != Phase::Running {
            return current;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

struct Partial(PathBuf);
impl Drop for Partial {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn download(pin: &ShieldPin, hub: &Path, endpoint: &str) -> Result<(), String> {
    let target = pin.path(hub);
    let directory = target
        .parent()
        .ok_or("invalid privacy model cache")?
        .to_path_buf();
    tokio::fs::create_dir_all(&directory)
        .await
        .map_err(|e| e.to_string())?;
    crate::space::require(
        &directory,
        crate::space::SpaceNeed {
            needed: pin.bytes,
            purpose: "the privacy model",
        },
    )
    .map_err(|error| error.to_string())?;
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
    let url = pin.url(endpoint).ok_or(UNHOSTED)?;
    let response = crate::http_client::client()
        .get(url)
        .send()
        .await
        .map_err(|e| format!("The privacy model could not be downloaded: {e}"))?
        .error_for_status()
        .map_err(|e| format!("The privacy model could not be downloaded: {e}"))?;
    let mut chunks = response.bytes_stream();
    let mut count = 0u64;
    let mut hash = Sha256::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| format!("The privacy model download stopped: {e}"))?;
        count = count
            .checked_add(chunk.len() as u64)
            .ok_or("invalid privacy model length")?;
        if count > pin.bytes {
            return Err("The privacy model is larger than expected.".into());
        }
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        set(|current| current.done = count);
    }
    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if count != pin.bytes || digest != pin.sha256 {
        return Err("The privacy model failed its integrity check.".into());
    }
    tokio::fs::rename(&partial.0, &target)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    set(|current| {
        *current = Preparation {
            phase: Phase::Idle,
            done: 0,
            total: 0,
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut value: serde_json::Value = serde_json::from_str(SHIPPED_PIN).unwrap();
        edit(&mut value);
        value.to_string()
    }

    /// CONFORMANCE: REQ-PAP-377 / UT-PAP-899
    /// COUNTEREXAMPLE: a half-hosted or malformed pin parses; a wrong-digest
    /// file counts as ready; an unhosted pin guesses a URL.
    #[test]
    fn ut_pap_899_pin_is_validated_and_located() {
        let pin = ShieldPin::shipped().unwrap();
        assert_eq!(pin.bytes, 639_442_944);
        assert!(pin.sha256.starts_with("2e5d51ba"));
        assert_eq!(pin.license, "Apache-2.0");
        assert!(!pin.hosted());
        assert_eq!(pin.url("https://huggingface.co"), None);
        type Edit = Box<dyn Fn(&mut serde_json::Value)>;
        let refused: Vec<Edit> = vec![
            Box::new(|v| v["schema"] = 2.into()),
            Box::new(|v| v["repo"] = "a/b".into()),
            Box::new(|v| v["revision"] = "0".repeat(40).into()),
            Box::new(|v| {
                v["repo"] = "ab".into();
                v["revision"] = "0".repeat(40).into();
            }),
            Box::new(|v| {
                v["repo"] = "a/b".into();
                v["revision"] = "0".repeat(39).into();
            }),
            Box::new(|v| v["sha256"] = "0".repeat(63).into()),
            Box::new(|v| v["sha256"] = "A".repeat(64).into()),
            Box::new(|v| v["filename"] = "a/b.gguf".into()),
            Box::new(|v| v["bytes"] = 0.into()),
            Box::new(|v| v["extra"] = true.into()),
        ];
        for (index, edit) in refused.iter().enumerate() {
            assert!(
                ShieldPin::parse(&raw(|v| edit(v))).is_err(),
                "case {index} must be refused"
            );
        }
        let hosted = ShieldPin::parse(&raw(|v| {
            v["repo"] = "papyrus/shield".into();
            v["revision"] = "a".repeat(40).into();
        }))
        .unwrap();
        assert_eq!(
            hosted.url("http://127.0.0.1:9/").unwrap(),
            format!(
                "http://127.0.0.1:9/papyrus/shield/resolve/{}/{}",
                "a".repeat(40),
                hosted.filename
            )
        );
        let hub = Path::new("/hub");
        assert_eq!(
            pin.path(hub),
            Path::new("/hub/papyrus-shield/2e5d51ba62bdccad").join(&pin.filename)
        );
    }

    fn small_pin(bytes: &[u8], hosted: bool) -> ShieldPin {
        ShieldPin {
            schema: 1,
            repo: hosted.then(|| "papyrus-test/shield".to_string()),
            revision: hosted.then(|| "b".repeat(40)),
            filename: "shield.gguf".into(),
            bytes: bytes.len() as u64,
            sha256: Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            license: "Apache-2.0".into(),
            base: "test".into(),
        }
    }

    async fn serve(body: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().fallback(move || {
            let body = body.clone();
            async move { body }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn ut_pap_899_preparation_verifies_before_placing_the_file() {
        let _guard = crate::shield::TEST_LOCK.lock().await;
        let bytes = b"shield weights".repeat(100);
        let hub = tempfile::tempdir().unwrap();

        reset_for_tests();
        let unhosted = small_pin(&bytes, false);
        assert_eq!(
            start(
                unhosted.clone(),
                hub.path().into(),
                "http://127.0.0.1:9".into()
            )
            .phase,
            Phase::Failed {
                reason: UNHOSTED.into()
            }
        );

        // A wrong body fails and leaves nothing behind.
        let pin = small_pin(&bytes, true);
        let (endpoint, server) = serve(b"wrong".to_vec()).await;
        reset_for_tests();
        start(pin.clone(), hub.path().into(), endpoint);
        assert!(matches!(finished().await.phase, Phase::Failed { .. }));
        server.abort();
        let dir = pin.path(hub.path()).parent().unwrap().to_path_buf();
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "no partial or wrong file"
        );
        assert!(!pin.ready(hub.path()));

        // The right body is verified and placed.
        let (endpoint, server) = serve(bytes.clone()).await;
        reset_for_tests();
        start(pin.clone(), hub.path().into(), endpoint);
        let done = finished().await;
        assert_eq!(done.phase, Phase::Ready);
        assert_eq!(
            (done.done, done.total),
            (bytes.len() as u64, bytes.len() as u64)
        );
        assert!(pin.ready(hub.path()));
        server.abort();

        // A file of the right length but the wrong digest is not ready.
        let other = small_pin(&bytes, true);
        let mut wrong = other.clone();
        wrong.sha256 = "c".repeat(64);
        std::fs::create_dir_all(wrong.path(hub.path()).parent().unwrap()).unwrap();
        std::fs::write(wrong.path(hub.path()), &bytes).unwrap();
        assert!(!wrong.ready(hub.path()));
        reset_for_tests();
    }
}
