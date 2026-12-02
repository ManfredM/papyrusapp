//! Offline FLUX.2 Klein 4B illustration backend driven by the bundled
//! `stable-diffusion.cpp` helper (`Papyrus-sd`) and SHA-256 pinned Apache-2.0
//! GGUF/Safetensors weights (REQ-PAP-440, SYS-PAP-243, DET-PAP-456, issue #1895).

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedSender;

use super::{
    IllustrationBackend, IllustrationError, IllustrationRequest, IllustrationResult, ReferenceImage,
};
use crate::doc_images::{sniff, Sniffed};
use crate::space::{self, SpaceError, SpaceNeed};
use crate::tool_controls::IllustrationProvider;

const SHIPPED_FLUX_PIN: &str = include_str!("../../docs/flux2-klein-4b-checkpoint.json");
const HELPER_NAME: &str = if cfg!(windows) {
    "Papyrus-sd.exe"
} else {
    "Papyrus-sd"
};
const FLUX_MODEL_ID: &str = "flux-2-klein-4b";
const HELPER_TIMEOUT: Duration = Duration::from_secs(600);
const LOCK_POLL: Duration = Duration::from_millis(200);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FluxArtifact {
    pub repo: String,
    pub revision: String,
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FluxCheckpointManifest {
    pub schema: u32,
    pub diffusion: FluxArtifact,
    pub llm: FluxArtifact,
    pub vae: FluxArtifact,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalModelPaths {
    pub diffusion: PathBuf,
    pub llm: PathBuf,
    pub vae: PathBuf,
}

pub type DownloadProgressFn = Arc<dyn Fn(u64, u64) + Send + Sync>;

impl FluxCheckpointManifest {
    pub fn parse(raw: &str) -> Result<Self, IllustrationError> {
        let manifest: Self = serde_json::from_str(raw).map_err(|error| {
            IllustrationError::HelperFailed(format!("invalid FLUX.2 checkpoint manifest: {error}"))
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load() -> Result<Self, IllustrationError> {
        #[cfg(any(test, debug_assertions, feature = "development-build"))]
        let override_json = std::env::var("PAPYRUS_FLUX_CHECKPOINT_OVERRIDE").ok();
        #[cfg(not(any(test, debug_assertions, feature = "development-build")))]
        let override_json = if crate::secrets::test_overrides_permitted() {
            std::env::var("PAPYRUS_FLUX_CHECKPOINT_OVERRIDE").ok()
        } else {
            None
        };
        if let Some(raw_or_path) = override_json.filter(|s| !s.trim().is_empty()) {
            let trimmed = raw_or_path.trim();
            if trimmed.starts_with('{') {
                return Self::parse(trimmed);
            }
            let raw = fs::read_to_string(trimmed).map_err(|error| {
                IllustrationError::HelperFailed(format!(
                    "cannot read FLUX.2 checkpoint override {trimmed}: {error}"
                ))
            })?;
            return Self::parse(&raw);
        }
        Self::parse(SHIPPED_FLUX_PIN)
    }

    fn validate(&self) -> Result<(), IllustrationError> {
        if self.schema != 1 {
            return Err(IllustrationError::HelperFailed(format!(
                "unsupported FLUX.2 checkpoint manifest schema {}",
                self.schema
            )));
        }
        let mut sum = 0u64;
        for (role, artifact) in [
            ("diffusion", &self.diffusion),
            ("llm", &self.llm),
            ("vae", &self.vae),
        ] {
            if artifact.repo.trim().is_empty()
                || artifact.revision.trim().is_empty()
                || artifact.name.trim().is_empty()
                || artifact.bytes == 0
            {
                return Err(IllustrationError::HelperFailed(format!(
                    "FLUX.2 checkpoint {role} artifact is incomplete"
                )));
            }
            if !valid_sha256_hex(&artifact.sha256) {
                return Err(IllustrationError::HelperFailed(format!(
                    "FLUX.2 checkpoint {role} has invalid sha256 digest"
                )));
            }
            if !safe_relative_artifact_name(&artifact.name) {
                return Err(IllustrationError::HelperFailed(format!(
                    "FLUX.2 checkpoint {role} path '{}' escapes cache",
                    artifact.name
                )));
            }
            sum = sum.saturating_add(artifact.bytes);
        }
        if sum != self.total_bytes {
            return Err(IllustrationError::HelperFailed(format!(
                "FLUX.2 checkpoint total_bytes ({}) does not match artifact sum ({sum})",
                self.total_bytes
            )));
        }
        Ok(())
    }

    fn roles(&self) -> [(&'static str, &FluxArtifact); 3] {
        [
            ("diffusion", &self.diffusion),
            ("llm", &self.llm),
            ("vae", &self.vae),
        ]
    }
}

fn valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn safe_relative_artifact_name(name: &str) -> bool {
    let path = Path::new(name);
    !path.is_absolute()
        && path
            .components()
            .all(|comp| matches!(comp, Component::Normal(_)))
        && path.file_name().is_some()
}

pub fn cache_root_from_env() -> PathBuf {
    if crate::secrets::test_overrides_permitted() {
        if let Some(dir) = std::env::var_os("PAPYRUS_FLUX_CACHE_DIR").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir);
        }
    }
    crate::speech::hub_cache_dir()
}

pub fn resolve_helper_binary() -> Result<PathBuf, IllustrationError> {
    if crate::secrets::test_overrides_permitted() {
        if let Some(path) = std::env::var_os("PAPYRUS_SD_BIN").filter(|v| !v.is_empty()) {
            let candidate = PathBuf::from(path);
            if candidate.is_file() {
                return Ok(candidate);
            }
            return Err(IllustrationError::LocalRuntimeUnavailable);
        }
    }
    let exe = std::env::current_exe().map_err(|_| IllustrationError::LocalRuntimeUnavailable)?;
    let sibling = exe
        .parent()
        .ok_or(IllustrationError::LocalRuntimeUnavailable)?
        .join(HELPER_NAME);
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(IllustrationError::LocalRuntimeUnavailable)
    }
}

pub fn dimensions_for_aspect_ratio(ratio: Option<&str>) -> Result<(u32, u32), IllustrationError> {
    match ratio {
        None | Some("1:1") => Ok((1024, 1024)),
        Some("3:2") => Ok((1152, 768)),
        Some("2:3") => Ok((768, 1152)),
        Some("4:3") => Ok((1024, 768)),
        Some("3:4") => Ok((768, 1024)),
        Some("16:9") => Ok((1280, 720)),
        Some("9:16") => Ok((720, 1280)),
        Some(other) => Err(IllustrationError::InvalidArgument(format!(
            "unsupported aspect_ratio '{other}'"
        ))),
    }
}

fn artifact_path(base_dir: &Path, role: &str, artifact: &FluxArtifact) -> PathBuf {
    let basename = Path::new(&artifact.name)
        .file_name()
        .expect("validated artifact file_name");
    base_dir.join(role).join(&artifact.revision).join(basename)
}

fn digest_marker_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".sha256");
    PathBuf::from(os)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn file_sha256_hex(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn artifact_is_verified(dest: &Path, artifact: &FluxArtifact) -> bool {
    let Ok(meta) = fs::metadata(dest) else {
        return false;
    };
    if !meta.is_file() || meta.len() != artifact.bytes {
        return false;
    }
    let marker = digest_marker_path(dest);
    if let Ok(recorded) = fs::read_to_string(&marker) {
        if recorded.trim() == artifact.sha256 {
            return true;
        }
    }
    match file_sha256_hex(dest) {
        Ok(actual) if actual == artifact.sha256 => {
            let _ = fs::write(&marker, format!("{actual}\n"));
            true
        }
        _ => false,
    }
}

struct DownloadLock(#[allow(dead_code)] File);

async fn acquire_download_lock(lock_path: &Path) -> Result<DownloadLock, IllustrationError> {
    let start = Instant::now();
    loop {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|error| {
                IllustrationError::HelperFailed(format!(
                    "cannot open download lock {}: {error}",
                    lock_path.display()
                ))
            })?;
        match file.try_lock() {
            Ok(()) => return Ok(DownloadLock(file)),
            Err(std::fs::TryLockError::WouldBlock) => {
                if start.elapsed() >= LOCK_WAIT_TIMEOUT {
                    return Err(IllustrationError::HelperFailed(
                        "timed out waiting for another FLUX.2 weight download to finish".into(),
                    ));
                }
                tokio::time::sleep(LOCK_POLL).await;
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(IllustrationError::HelperFailed(format!(
                    "cannot lock {}: {error}",
                    lock_path.display()
                )));
            }
        }
    }
}

fn check_available_space(
    base_dir: &Path,
    needed_bytes: u64,
    available_bytes_override: Option<u64>,
) -> Result<(), IllustrationError> {
    let env_override = if crate::secrets::test_overrides_permitted() {
        std::env::var("PAPYRUS_TEST_FLUX_AVAILABLE_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
    } else {
        None
    };
    if let Some(available) = available_bytes_override.or(env_override) {
        if available < needed_bytes {
            return Err(IllustrationError::InsufficientSpace(
                SpaceError {
                    path: base_dir.to_path_buf(),
                    needed: needed_bytes,
                    available,
                    purpose: "the local FLUX.2 Klein 4B illustration model",
                }
                .to_string(),
            ));
        }
        return Ok(());
    }
    space::require(
        base_dir,
        SpaceNeed {
            needed: needed_bytes,
            purpose: "the local FLUX.2 Klein 4B illustration model",
        },
    )
    .map(|_| ())
    .map_err(|error| IllustrationError::InsufficientSpace(error.to_string()))
}

pub async fn ensure_weights_cached(
    manifest: &FluxCheckpointManifest,
    cache_root: &Path,
    hf_endpoint: &str,
    available_bytes_override: Option<u64>,
    progress_cb: Option<DownloadProgressFn>,
) -> Result<LocalModelPaths, IllustrationError> {
    manifest.validate()?;
    let base_dir = cache_root
        .join("papyrus-illustrations")
        .join("flux2-klein-4b");

    let diffusion_path = artifact_path(&base_dir, "diffusion", &manifest.diffusion);
    let llm_path = artifact_path(&base_dir, "llm", &manifest.llm);
    let vae_path = artifact_path(&base_dir, "vae", &manifest.vae);

    let all_ready_fast = artifact_is_verified(&diffusion_path, &manifest.diffusion)
        && artifact_is_verified(&llm_path, &manifest.llm)
        && artifact_is_verified(&vae_path, &manifest.vae);
    if all_ready_fast {
        return Ok(LocalModelPaths {
            diffusion: diffusion_path,
            llm: llm_path,
            vae: vae_path,
        });
    }

    fs::create_dir_all(&base_dir).map_err(|error| {
        IllustrationError::HelperFailed(format!(
            "cannot create illustration cache {}: {error}",
            base_dir.display()
        ))
    })?;
    let _lock = acquire_download_lock(&base_dir.join(".download.lock")).await?;

    let mut missing: Vec<(&str, &FluxArtifact, PathBuf)> = Vec::new();
    let mut needed_bytes = 0u64;
    for (role, artifact) in manifest.roles() {
        let dest = artifact_path(&base_dir, role, artifact);
        if !artifact_is_verified(&dest, artifact) {
            needed_bytes = needed_bytes.saturating_add(artifact.bytes);
            missing.push((role, artifact, dest));
        }
    }

    if !missing.is_empty() {
        check_available_space(&base_dir, needed_bytes, available_bytes_override)?;
        if let Some(cb) = &progress_cb {
            cb(0, needed_bytes);
        }

        let client = crate::http_client::builder()
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| {
                IllustrationError::HelperFailed(format!("failed to build download client: {error}"))
            })?;
        let base_url = hf_endpoint.trim_end_matches('/');
        let mut cumulative_done = 0u64;

        for (_role, artifact, dest) in missing {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    IllustrationError::HelperFailed(format!(
                        "cannot create artifact folder {}: {error}",
                        parent.display()
                    ))
                })?;
            }
            let part = part_path(&dest);
            let _ = fs::remove_file(&part);
            let url = format!(
                "{base_url}/{}/resolve/{}/{}",
                artifact.repo, artifact.revision, artifact.name
            );
            let mut response = client
                .get(&url)
                .header(reqwest::header::ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(|error| {
                    IllustrationError::ProviderHttp(format!(
                        "failed to download local illustration weights ({}): {error}",
                        artifact.name
                    ))
                })?;
            if !response.status().is_success() {
                return Err(IllustrationError::ProviderHttp(format!(
                    "illustration weights request failed ({}) for {}",
                    response.status().as_u16(),
                    artifact.name
                )));
            }

            let mut file = File::create(&part).map_err(|error| {
                IllustrationError::HelperFailed(format!("cannot write {}: {error}", part.display()))
            })?;
            let mut hasher = Sha256::new();
            let mut written = 0u64;
            let mut last_report = Instant::now();
            while let Some(chunk) = response.chunk().await.map_err(|error| {
                let _ = fs::remove_file(&part);
                IllustrationError::ProviderHttp(format!(
                    "interrupted while downloading {}: {error}",
                    artifact.name
                ))
            })? {
                written = written.saturating_add(chunk.len() as u64);
                if written > artifact.bytes {
                    let _ = fs::remove_file(&part);
                    return Err(IllustrationError::HelperFailed(format!(
                        "downloaded {} exceeded expected size ({} bytes)",
                        artifact.name, artifact.bytes
                    )));
                }
                if let Err(error) = file.write_all(&chunk) {
                    let _ = fs::remove_file(&part);
                    return Err(IllustrationError::HelperFailed(format!(
                        "failed writing {}: {error}",
                        part.display()
                    )));
                }
                hasher.update(&chunk);
                if let Some(cb) = &progress_cb {
                    if last_report.elapsed() >= Duration::from_millis(120) {
                        cb(cumulative_done.saturating_add(written), needed_bytes);
                        last_report = Instant::now();
                    }
                }
            }
            if written != artifact.bytes {
                let _ = fs::remove_file(&part);
                return Err(IllustrationError::HelperFailed(format!(
                    "incomplete download for {} (got {written} bytes, expected {})",
                    artifact.name, artifact.bytes
                )));
            }
            let actual_sha = hex_lower(&hasher.finalize());
            if actual_sha != artifact.sha256 {
                let _ = fs::remove_file(&part);
                return Err(IllustrationError::HelperFailed(format!(
                    "SHA-256 verification failed for {} (expected {}, got {actual_sha})",
                    artifact.name, artifact.sha256
                )));
            }
            if let Err(error) = file.sync_all() {
                let _ = fs::remove_file(&part);
                return Err(IllustrationError::HelperFailed(format!(
                    "failed syncing {}: {error}",
                    part.display()
                )));
            }
            drop(file);
            if let Err(error) = fs::rename(&part, &dest) {
                let _ = fs::remove_file(&part);
                return Err(IllustrationError::HelperFailed(format!(
                    "failed committing {}: {error}",
                    dest.display()
                )));
            }
            let _ = fs::write(digest_marker_path(&dest), format!("{actual_sha}\n"));
            cumulative_done = cumulative_done.saturating_add(written);
            if let Some(cb) = &progress_cb {
                cb(cumulative_done, needed_bytes);
            }
        }
    }

    Ok(LocalModelPaths {
        diffusion: diffusion_path,
        llm: llm_path,
        vae: vae_path,
    })
}

pub fn build_sd_cli_args(
    paths: &LocalModelPaths,
    request: &IllustrationRequest,
    ref_paths: &[PathBuf],
    output_path: &Path,
) -> Result<Vec<OsString>, IllustrationError> {
    let (width, height) = dimensions_for_aspect_ratio(request.aspect_ratio.as_deref())?;
    let mut args = Vec::with_capacity(22 + ref_paths.len() * 2);
    args.push("--diffusion-model".into());
    args.push(paths.diffusion.as_os_str().to_os_string());
    args.push("--vae".into());
    args.push(paths.vae.as_os_str().to_os_string());
    args.push("--llm".into());
    args.push(paths.llm.as_os_str().to_os_string());
    args.push("-p".into());
    args.push(OsString::from(&request.prompt));
    args.push("-W".into());
    args.push(OsString::from(width.to_string()));
    args.push("-H".into());
    args.push(OsString::from(height.to_string()));
    args.push("--cfg-scale".into());
    args.push("1.0".into());
    args.push("--sampling-method".into());
    args.push("euler".into());
    args.push("--steps".into());
    args.push("4".into());
    args.push("--offload-to-cpu".into());
    for ref_path in ref_paths {
        args.push("-r".into());
        args.push(ref_path.as_os_str().to_os_string());
    }
    args.push("-o".into());
    args.push(output_path.as_os_str().to_os_string());
    Ok(args)
}

fn image_extension(media_type: &str) -> &'static str {
    match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

fn write_reference_image(
    dir: &Path,
    index: usize,
    image: &ReferenceImage,
) -> Result<PathBuf, IllustrationError> {
    let ext = image_extension(&image.media_type);
    let path = dir.join(format!("ref-{index}.{ext}"));
    fs::write(&path, &image.bytes).map_err(|error| {
        IllustrationError::HelperFailed(format!(
            "cannot stage reference image {}: {error}",
            path.display()
        ))
    })?;
    Ok(path)
}

pub struct LocalFluxIllustrationBackend {
    helper_bin: PathBuf,
    manifest: FluxCheckpointManifest,
    cache_root: PathBuf,
    hf_endpoint: String,
    available_bytes_override: Option<u64>,
    events: Option<UnboundedSender<serde_json::Value>>,
}

impl LocalFluxIllustrationBackend {
    pub fn from_env(
        events: Option<UnboundedSender<serde_json::Value>>,
    ) -> Result<Self, IllustrationError> {
        let helper_bin = resolve_helper_binary()?;
        let manifest = FluxCheckpointManifest::load()?;
        let cache_root = cache_root_from_env();
        let hf_endpoint = crate::speech::acquire::endpoint_from_env();
        Ok(Self {
            helper_bin,
            manifest,
            cache_root,
            hf_endpoint,
            available_bytes_override: None,
            events,
        })
    }

    pub fn with_config(
        helper_bin: PathBuf,
        manifest: FluxCheckpointManifest,
        cache_root: PathBuf,
        hf_endpoint: String,
        available_bytes_override: Option<u64>,
        events: Option<UnboundedSender<serde_json::Value>>,
    ) -> Self {
        Self {
            helper_bin,
            manifest,
            cache_root,
            hf_endpoint,
            available_bytes_override,
            events,
        }
    }
}

#[async_trait]
impl IllustrationBackend for LocalFluxIllustrationBackend {
    async fn generate(
        &self,
        request: &IllustrationRequest,
    ) -> Result<IllustrationResult, IllustrationError> {
        let progress_cb = self.events.clone().map(|sender| -> DownloadProgressFn {
            Arc::new(move |done, total| {
                let _ = sender.send(json!({
                    "type": "illustration_progress",
                    "stage": "downloading",
                    "provider": IllustrationProvider::Local.as_str(),
                    "model": FLUX_MODEL_ID,
                    "bytes_done": done,
                    "bytes_total": total,
                }));
            })
        });

        let paths = ensure_weights_cached(
            &self.manifest,
            &self.cache_root,
            &self.hf_endpoint,
            self.available_bytes_override,
            progress_cb,
        )
        .await?;

        if let Some(sender) = &self.events {
            let _ = sender.send(json!({
                "type": "illustration_progress",
                "stage": "generating",
                "provider": IllustrationProvider::Local.as_str(),
                "model": FLUX_MODEL_ID,
            }));
        }

        struct ScratchDir(PathBuf);
        impl ScratchDir {
            fn new() -> Result<Self, IllustrationError> {
                static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(1);
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!(
                    "papyrus-flux-{}-{}-{}",
                    std::process::id(),
                    nanos,
                    seq
                ));
                fs::create_dir_all(&dir).map_err(|error| {
                    IllustrationError::HelperFailed(format!(
                        "cannot create illustration scratch {}: {error}",
                        dir.display()
                    ))
                })?;
                Ok(Self(dir))
            }

            fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for ScratchDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let scratch = ScratchDir::new()?;
        let mut ref_paths = Vec::with_capacity(
            usize::from(request.edit_image.is_some()) + request.reference_images.len(),
        );
        if let Some(edit) = &request.edit_image {
            ref_paths.push(write_reference_image(scratch.path(), 0, edit)?);
        }
        for (offset, reference) in request.reference_images.iter().enumerate() {
            ref_paths.push(write_reference_image(
                scratch.path(),
                offset + usize::from(request.edit_image.is_some()),
                reference,
            )?);
        }
        let output_path = scratch.path().join("output.png");
        let args = build_sd_cli_args(&paths, request, &ref_paths, &output_path)?;

        let mut command = tokio::process::Command::new(&self.helper_bin);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let output = tokio::time::timeout(HELPER_TIMEOUT, command.output())
            .await
            .map_err(|_| {
                IllustrationError::HelperFailed(
                    "local FLUX.2 Klein 4B generation timed out before producing an image".into(),
                )
            })?
            .map_err(|error| {
                IllustrationError::HelperFailed(format!(
                    "failed running {}: {error}",
                    self.helper_bin.display()
                ))
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("unknown helper error");
            return Err(IllustrationError::HelperFailed(format!(
                "local FLUX.2 Klein 4B helper exited with status {}: {detail}",
                output
                    .status
                    .code()
                    .map_or_else(|| "signal".into(), |c| c.to_string())
            )));
        }

        let bytes = fs::read(&output_path).map_err(|error| {
            IllustrationError::NoImageReturned(format!(
                "local FLUX.2 Klein 4B produced no output image at {}: {error}",
                output_path.display()
            ))
        })?;
        match sniff(&bytes) {
            Some(Sniffed::Png | Sniffed::Jpeg | Sniffed::Webp | Sniffed::Gif) => {}
            _ => {
                return Err(IllustrationError::InvalidImage(
                    "local FLUX.2 Klein 4B helper output is not a supported raster image".into(),
                ));
            }
        }

        Ok(IllustrationResult {
            bytes,
            model_id: FLUX_MODEL_ID.to_owned(),
            provider: IllustrationProvider::Local,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn sample_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([24, 96, 168, 255]));
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    fn sha256_of(bytes: &[u8]) -> String {
        hex_lower(&Sha256::digest(bytes))
    }

    #[tokio::test]
    async fn ut_pap_1128_local_flux_manifest_space_gate_and_args() {
        // CONFORMANCE: REQ-PAP-440 / UT-PAP-1128
        // COUNTEREXAMPLE: insufficient disk space initiates downloads, a corrupt
        // SHA-256 weight file commits into the cache, or corrupt helper output embeds.
        let shipped = FluxCheckpointManifest::parse(SHIPPED_FLUX_PIN).unwrap();
        assert_eq!(shipped.schema, 1);
        assert_eq!(
            shipped.diffusion.bytes + shipped.llm.bytes + shipped.vae.bytes,
            shipped.total_bytes
        );

        let diffusion_bytes = b"diffusion-weights".to_vec();
        let llm_bytes = b"qwen3-4b-weights".to_vec();
        let vae_bytes = b"vae-weights".to_vec();
        let manifest = FluxCheckpointManifest {
            schema: 1,
            diffusion: FluxArtifact {
                repo: "test/diff".into(),
                revision: "a".repeat(40),
                name: "diff.gguf".into(),
                bytes: diffusion_bytes.len() as u64,
                sha256: sha256_of(&diffusion_bytes),
            },
            llm: FluxArtifact {
                repo: "test/llm".into(),
                revision: "b".repeat(40),
                name: "llm.gguf".into(),
                bytes: llm_bytes.len() as u64,
                sha256: sha256_of(&llm_bytes),
            },
            vae: FluxArtifact {
                repo: "test/vae".into(),
                revision: "c".repeat(40),
                name: "nested/vae.safetensors".into(),
                bytes: vae_bytes.len() as u64,
                sha256: sha256_of(&vae_bytes),
            },
            total_bytes: (diffusion_bytes.len() + llm_bytes.len() + vae_bytes.len()) as u64,
        };

        // 1. Insufficient disk space refuses before creating artifact files.
        let low_space_dir = tempfile::tempdir().unwrap();
        let err = ensure_weights_cached(
            &manifest,
            low_space_dir.path(),
            "http://127.0.0.1:9",
            Some(manifest.total_bytes - 1),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, IllustrationError::InsufficientSpace(_)));
        assert!(!low_space_dir
            .path()
            .join("papyrus-illustrations/flux2-klein-4b/diffusion")
            .exists());

        // 2. Aspect ratio mapping covers every documented ratio.
        for (ratio, dims) in [
            (None, (1024, 1024)),
            (Some("1:1"), (1024, 1024)),
            (Some("3:2"), (1152, 768)),
            (Some("2:3"), (768, 1152)),
            (Some("4:3"), (1024, 768)),
            (Some("3:4"), (768, 1024)),
            (Some("16:9"), (1280, 720)),
            (Some("9:16"), (720, 1280)),
        ] {
            assert_eq!(dimensions_for_aspect_ratio(ratio).unwrap(), dims);
        }
        assert!(matches!(
            dimensions_for_aspect_ratio(Some("21:9")),
            Err(IllustrationError::InvalidArgument(_))
        ));

        // 3. CLI builder includes diffusion, vae, llm, bounded size, and repeatable -r refs.
        let paths = LocalModelPaths {
            diffusion: PathBuf::from("/models/diff.gguf"),
            llm: PathBuf::from("/models/llm.gguf"),
            vae: PathBuf::from("/models/vae.safetensors"),
        };
        let req = IllustrationRequest {
            prompt: "editorial ink sketch".into(),
            aspect_ratio: Some("4:3".into()),
            edit_image: None,
            reference_images: Vec::new(),
        };
        let args = build_sd_cli_args(
            &paths,
            &req,
            &[
                PathBuf::from("/tmp/ref-0.png"),
                PathBuf::from("/tmp/ref-1.png"),
            ],
            Path::new("/tmp/out.png"),
        )
        .unwrap();
        let strs: Vec<String> = args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(strs
            .windows(2)
            .any(|w| w == ["--diffusion-model", "/models/diff.gguf"]));
        assert!(strs
            .windows(2)
            .any(|w| w == ["--vae", "/models/vae.safetensors"]));
        assert!(strs.windows(2).any(|w| w == ["--llm", "/models/llm.gguf"]));
        assert!(strs.windows(2).any(|w| w == ["-W", "1024"]));
        assert!(strs.windows(2).any(|w| w == ["-H", "768"]));
        assert!(strs.windows(2).any(|w| w == ["-r", "/tmp/ref-0.png"]));
        assert!(strs.windows(2).any(|w| w == ["-r", "/tmp/ref-1.png"]));
        assert!(strs.windows(2).any(|w| w == ["-o", "/tmp/out.png"]));

        // 4. SHA-256 mismatch rejects corrupt weight bytes cleanly.
        let bad_payload = diffusion_bytes.clone();
        let router = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let payload = bad_payload.clone();
            async move {
                if uri.path().contains("diff.gguf") {
                    (axum::http::StatusCode::OK, b"CORRUPT-DIFFUSION".to_vec())
                } else {
                    (axum::http::StatusCode::OK, payload)
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut corrupt_manifest = manifest.clone();
        corrupt_manifest.diffusion.bytes = b"CORRUPT-DIFFUSION".len() as u64;
        corrupt_manifest.total_bytes = corrupt_manifest.diffusion.bytes
            + corrupt_manifest.llm.bytes
            + corrupt_manifest.vae.bytes;
        let bad_cache = tempfile::tempdir().unwrap();
        let sha_err = ensure_weights_cached(
            &corrupt_manifest,
            bad_cache.path(),
            &base_url,
            Some(1_000_000),
            None,
        )
        .await
        .unwrap_err();
        assert!(sha_err.to_string().contains("SHA-256 verification failed"));
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn it_pap_383_local_flux_helper_lifecycle() {
        // CONFORMANCE: REQ-PAP-440 / IT-PAP-383
        // COUNTEREXAMPLE: cached second run makes outbound network calls, drops -r
        // reference arguments on edit/multi-reference runs, or embeds non-raster bytes.
        use std::os::unix::fs::PermissionsExt;

        let diffusion_bytes = b"diffusion-weights-ok".to_vec();
        let llm_bytes = b"llm-weights-ok".to_vec();
        let vae_bytes = b"vae-weights-ok".to_vec();
        let manifest = FluxCheckpointManifest {
            schema: 1,
            diffusion: FluxArtifact {
                repo: "unsloth/FLUX.2-klein-4B-GGUF".into(),
                revision: "a".repeat(40),
                name: "flux-2-klein-4b-Q4_K_M.gguf".into(),
                bytes: diffusion_bytes.len() as u64,
                sha256: sha256_of(&diffusion_bytes),
            },
            llm: FluxArtifact {
                repo: "unsloth/Qwen3-4B-GGUF".into(),
                revision: "b".repeat(40),
                name: "Qwen3-4B-Q4_K_M.gguf".into(),
                bytes: llm_bytes.len() as u64,
                sha256: sha256_of(&llm_bytes),
            },
            vae: FluxArtifact {
                repo: "Comfy-Org/flux2-klein-4B".into(),
                revision: "c".repeat(40),
                name: "split_files/vae/flux2-vae.safetensors".into(),
                bytes: vae_bytes.len() as u64,
                sha256: sha256_of(&vae_bytes),
            },
            total_bytes: (diffusion_bytes.len() + llm_bytes.len() + vae_bytes.len()) as u64,
        };

        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let reqs_clone = requests.clone();
        let (d_b, l_b, v_b) = (diffusion_bytes, llm_bytes, vae_bytes);
        let router = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let reqs = reqs_clone.clone();
            let (d_b, l_b, v_b) = (d_b.clone(), l_b.clone(), v_b.clone());
            async move {
                let p = uri.path().to_owned();
                reqs.lock().unwrap().push(p.clone());
                if p.ends_with("flux-2-klein-4b-Q4_K_M.gguf") {
                    (axum::http::StatusCode::OK, d_b)
                } else if p.ends_with("Qwen3-4B-Q4_K_M.gguf") {
                    (axum::http::StatusCode::OK, l_b)
                } else if p.ends_with("flux2-vae.safetensors") {
                    (axum::http::StatusCode::OK, v_b)
                } else {
                    (axum::http::StatusCode::NOT_FOUND, Vec::new())
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let png = sample_png();
        let fixture_png = dir.path().join("fixture.png");
        fs::write(&fixture_png, &png).unwrap();
        let args_log = dir.path().join("helper-args.txt");
        let helper_script = dir.path().join("fake-sd");
        fs::write(
            &helper_script,
            format!(
                "#!/bin/sh\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  printf '%s\\n' \"$1\" >> \"{}\"\n  if [ \"$1\" = \"-o\" ]; then out=\"$2\"; fi\n  shift\ndone\ncp \"{}\" \"$out\"\n",
                args_log.display(),
                fixture_png.display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&helper_script, fs::Permissions::from_mode(0o755)).unwrap();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let backend = LocalFluxIllustrationBackend::with_config(
            helper_script.clone(),
            manifest.clone(),
            dir.path().to_path_buf(),
            base_url.clone(),
            Some(1_000_000),
            Some(tx.clone()),
        );

        let result1 = backend
            .generate(&IllustrationRequest {
                prompt: "minimalist alpine valley".into(),
                aspect_ratio: Some("3:2".into()),
                edit_image: None,
                reference_images: Vec::new(),
            })
            .await
            .unwrap();
        assert_eq!(result1.bytes, png);
        assert_eq!(result1.provider, IllustrationProvider::Local);
        assert_eq!(requests.lock().unwrap().len(), 3);

        let mut stages = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            stages.push(ev["stage"].as_str().unwrap().to_owned());
        }
        assert!(stages.contains(&"downloading".to_owned()));
        assert_eq!(stages.last().map(String::as_str), Some("generating"));

        // Shut down mock HF server: second run with edit + reference images must stay offline.
        server.abort();
        let offline_backend = LocalFluxIllustrationBackend::with_config(
            helper_script,
            manifest,
            dir.path().to_path_buf(),
            "http://127.0.0.1:9".into(),
            Some(1_000_000),
            Some(tx),
        );
        let result2 = offline_backend
            .generate(&IllustrationRequest {
                prompt: "add warm sunset lighting".into(),
                aspect_ratio: None,
                edit_image: Some(ReferenceImage {
                    media_type: "image/png".into(),
                    bytes: png.clone(),
                }),
                reference_images: vec![ReferenceImage {
                    media_type: "image/png".into(),
                    bytes: png.clone(),
                }],
            })
            .await
            .unwrap();
        assert_eq!(result2.bytes, png);
        let logged = fs::read_to_string(&args_log).unwrap();
        assert_eq!(logged.lines().filter(|l| *l == "-r").count(), 2);
    }
}
