//! Papyrus-llama child lifecycle (DET-PAP-215, REQ-PAP-231).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use super::{LlmError, TokenUsage};

/// Executable the production supervisor looks for next to Papyrus.
pub const HELPER_NAME: &str = "Papyrus-llama";

/// Reviewed `third_party/llama.cpp` revision (DET-PAP-217). The build script
/// must refuse any other HEAD.
pub const REVIEWED_SOURCE_SHA: &str = "eab7ba7ffcc21ecc0ec05004cf14c7ebdfc3cb2d";

/// REQ-PAP-341 / DET-PAP-336: separate executable, shared transport and residency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeKind {
    Upstream,
    Prism,
    /// REQ-PAP-377 / DD-182: the privacy shield role of the upstream binary.
    Shield,
}
impl RuntimeKind {
    pub fn for_model(model: &str) -> Self {
        if model == super::gguf_pin::PRISM_MODEL {
            Self::Prism
        } else {
            Self::Upstream
        }
    }
    /// The role's name in every message about it.
    pub fn helper_name(self) -> &'static str {
        match self {
            Self::Upstream => HELPER_NAME,
            Self::Prism => "Papyrus-prism",
            Self::Shield => "Papyrus-shield",
        }
    }
    /// The executable beside Papyrus: the shield runs the reviewed upstream
    /// binary a second time (DD-182).
    pub fn executable_name(self) -> &'static str {
        match self {
            Self::Upstream | Self::Shield => HELPER_NAME,
            Self::Prism => "Papyrus-prism",
        }
    }
    pub fn override_variable(self) -> &'static str {
        match self {
            Self::Upstream => "PAPYRUS_LLAMA_SERVER",
            Self::Prism => "PAPYRUS_PRISM_SERVER",
            Self::Shield => "PAPYRUS_SHIELD_SERVER",
        }
    }
}
pub const PRISM_SOURCE_SHA: &str = "5d80cff0b8cb9f2bf823cfc4e71e3abb97f290d6";

/// Owned so a returned token stream holds the lease until consumption or cancellation.
pub async fn request_lease() -> tokio::sync::OwnedMutexGuard<()> {
    static LEASE: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
    LEASE
        .get_or_init(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
        .lock_owned()
        .await
}

/// Environment the child is allowed to see. Constructed, not inherited
/// wholesale (DET-PAP-215): Papyrus secrets and engine switches stay in
/// the parent.
const HELPER_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "SHELL",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "DYLD_FRAMEWORK_PATH",
    "GGML_METAL_PATH_RESOURCES",
    // Test fixture only: delay / access log / pid file. Never the engine switch.
    "PAPYRUS_LLAMA_FIXTURE_DELAY_MS",
    // IT-PAP-356: the scripted helper's prompt size and failing restore.
    "PAPYRUS_LLAMA_FIXTURE_PROMPT_TOKENS",
    "PAPYRUS_LLAMA_FIXTURE_RESTORE_FAIL",
    "PAPYRUS_LLAMA_FIXTURE_LOG",
    "PAPYRUS_LLAMA_FIXTURE_PID",
    // Test stand-in only (scripts/papyrus-shield-fixture.py, DET-PAP-375).
    "PAPYRUS_SHIELD_FIXTURE_ITEMS",
    "PAPYRUS_SHIELD_FIXTURE_LOG",
    "PAPYRUS_SHIELD_FIXTURE_PID",
    "PAPYRUS_SHIELD_FIXTURE_EXIT_AFTER",
    "PAPYRUS_SHIELD_FIXTURE_FLOOD",
];

pub fn helper_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    HELPER_ENV_ALLOWLIST
        .iter()
        .filter_map(|key| std::env::var_os(key).map(|value| ((*key).into(), value)))
        .collect()
}

pub fn resolve_executable() -> Result<PathBuf, String> {
    resolve_runtime_executable(RuntimeKind::Upstream)
}
pub fn resolve_runtime_executable(runtime: RuntimeKind) -> Result<PathBuf, String> {
    let helper_name = runtime.executable_name();
    let override_variable = runtime.override_variable();
    // REQ-PAP-064 / DET-PAP-038 (issue #1845): ignore ambient helper overrides
    // in shipping release launches without --test-provider-environment.
    if crate::secrets::test_overrides_permitted() {
        if let Some(path) = std::env::var_os(override_variable) {
            let path = PathBuf::from(path);
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!(
                "{override_variable} is set to {} but that path is not a file",
                path.display()
            ));
        }
    }
    let exe = std::env::current_exe()
        .map_err(|error| format!("cannot locate the Papyrus executable: {error}"))?;
    let candidate = exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(helper_name);
    if candidate.is_file() {
        return Ok(candidate);
    }
    Err(format!(
        "this build has no {helper_name} helper next to {}",
        exe.display()
    ))
}

#[derive(Clone)]
pub struct SpawnPlan {
    pub runtime: RuntimeKind,
    pub executable: PathBuf,
    pub host: String,
    pub port: u16,
    pub api_key: String,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
    pub args: Vec<String>,
    /// DET-PAP-416: the folder passed as `--slot-save-path`, if any.
    pub saved_reads: Option<PathBuf>,
}

/// Optional speculative-decoding drafter GGUF paired with the target pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Drafter {
    /// DET-PAP-215 / issue #1833: DFlash block-diffusion drafter.
    DFlash(PathBuf),
    /// DET-PAP-215 / issue #2450: Multi-Token Prediction (MTP) drafter, paired
    /// with n-gram lookup at depth 2 and confidence threshold 0.5.
    Mtp(PathBuf),
}

impl SpawnPlan {
    pub fn new(
        executable: PathBuf,
        model: PathBuf,
        mmproj: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::for_runtime(RuntimeKind::Upstream, executable, model, mmproj)
    }
    pub fn for_runtime(
        runtime: RuntimeKind,
        executable: PathBuf,
        model: PathBuf,
        mmproj: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::for_pin(runtime, executable, model, mmproj, &[])
    }
    /// DET-PAP-215 / issue #1676: `launch` is the pin's `launch_args()`; the
    /// Prism runtime keeps its own validated profile and ignores it.
    pub fn for_pin(
        runtime: RuntimeKind,
        executable: PathBuf,
        model: PathBuf,
        mmproj: Option<PathBuf>,
        launch: &[String],
    ) -> Result<Self, String> {
        Self::for_pin_with_dflash(runtime, executable, model, mmproj, None, launch)
    }

    /// DET-PAP-215 / issue #1833: upstream spawns with a pinned DFlash drafter
    /// use `-md <dflash> --spec-type draft-dflash` instead of `ngram-map-k`.
    pub fn for_pin_with_dflash(
        runtime: RuntimeKind,
        executable: PathBuf,
        model: PathBuf,
        mmproj: Option<PathBuf>,
        dflash: Option<PathBuf>,
        launch: &[String],
    ) -> Result<Self, String> {
        Self::for_pin_with_drafter(
            runtime,
            executable,
            model,
            mmproj,
            dflash.map(Drafter::DFlash),
            launch,
        )
    }

    /// DET-PAP-215 / issues #1833 & #2450: upstream spawns with a pinned DFlash
    /// or MTP drafter configure `-md` and the corresponding `--spec-type`.
    pub fn for_pin_with_drafter(
        runtime: RuntimeKind,
        executable: PathBuf,
        model: PathBuf,
        mmproj: Option<PathBuf>,
        drafter: Option<Drafter>,
        launch: &[String],
    ) -> Result<Self, String> {
        if runtime == RuntimeKind::Prism && mmproj.is_none() {
            return Err("Bonsai 2 requires its pinned vision projector; prepare both files".into());
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("cannot reserve a loopback port: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("cannot read reserved loopback port: {error}"))?
            .port();
        drop(listener);
        let api_key = random_bearer()?;
        let mut args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--api-key".into(),
            api_key.clone(),
            "-m".into(),
            model.display().to_string(),
            // Gemma 4's chat template owns tool-call formatting.
            "--jinja".into(),
            // Trained GGUF window (n_ctx 0); shrink if this Mac hasn't enough memory.
            "--fit".into(),
            "on".into(),
            // No reply-length cap: generate until EOS or remaining context.
            "-n".into(),
            "-1".into(),
            // Close thinking so the reply can start; -n -1 still applies after.
            "--reasoning-budget".into(),
            "32768".into(),
        ];
        if runtime == RuntimeKind::Prism {
            // REQ-PAP-343 (issue #2156): fit context to available memory with a
            // 32768-token floor and 8-bit KV cache; upstream profile stays unchanged.
            args.truncate(9); // common host/port/key/model pairs and Jinja
            args.extend(
                [
                    "-ngl",
                    "999",
                    "-np",
                    "1",
                    "-fa",
                    "on",
                    "--fit",
                    "on",
                    "--fit-ctx",
                    "32768",
                    "-ctk",
                    "q8_0",
                    "-ctv",
                    "q8_0",
                    "-n",
                    "-1",
                    "--reasoning-budget",
                    "32768",
                    "--image-max-tokens",
                    "4096",
                    "--temp",
                    "1.0",
                    "--top-p",
                    "0.95",
                    "--top-k",
                    "20",
                    "--min-p",
                    "0",
                    "--presence-penalty",
                    "0",
                    "--repeat-penalty",
                    "1",
                ]
                .into_iter()
                .map(str::to_owned),
            );
        } else {
            // DET-PAP-215 (issues #1828, #1833, #2450): lossless speculative decoding
            // — DFlash block-diffusion drafter or confidence-gated hybrid MTP + n-gram
            // when pinned, else zero-RAM n-gram.
            match &drafter {
                Some(Drafter::DFlash(path)) => {
                    args.push("-md".into());
                    args.push(path.display().to_string());
                    args.push("--spec-type".into());
                    args.push("draft-dflash".into());
                }
                Some(Drafter::Mtp(path)) => {
                    args.push("-md".into());
                    args.push(path.display().to_string());
                    args.push("--spec-type".into());
                    args.push("draft-mtp,ngram-map-k".into());
                    args.push("--spec-draft-n-max".into());
                    args.push("2".into());
                    args.push("--spec-draft-p-min".into());
                    args.push("0.5".into());
                }
                None => {
                    args.push("--spec-type".into());
                    args.push("ngram-map-k".into());
                }
            }
            args.extend(launch.iter().cloned());
        }
        // REQ-PAP-412 / DET-PAP-416: saved reads for the upstream engine only; Prism keeps
        // its validated profile. No folder, no saved reads.
        let saved_reads = (runtime != RuntimeKind::Prism)
            .then(crate::llm::llama_saved_reads::prepare_folder)
            .flatten();
        if let Some(dir) = &saved_reads {
            args.push("--slot-save-path".into());
            args.push(crate::llm::llama_saved_reads::slot_save_path_arg(dir));
        }
        if let Some(mmproj) = &mmproj {
            args.push("--mmproj".into());
            args.push(mmproj.display().to_string());
        }
        if args.iter().any(|argument| {
            argument == "0.0.0.0" || argument == "--rpc" || argument.starts_with("--rpc=")
        }) {
            return Err("Papyrus-llama must not listen on all interfaces or enable RPC".into());
        }
        Ok(Self {
            runtime,
            executable,
            host: "127.0.0.1".into(),
            port,
            api_key,
            model,
            mmproj,
            args,
            saved_reads,
        })
    }

    /// DET-PAP-416: what a saved read must match to be restored into this
    /// helper. Reads the helper executable once per spawn.
    pub fn read_identity(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        let executable = std::fs::read(&self.executable).ok()?;
        let executable_sha = Sha256::digest(&executable)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let model_bytes = std::fs::metadata(&self.model)
            .map(|meta| meta.len())
            .unwrap_or(0);
        Some(crate::llm::llama_saved_reads::identity(
            &self.model,
            model_bytes,
            &executable_sha,
            &self.args,
        ))
    }

    /// REQ-PAP-377 / DET-PAP-375: the `Papyrus-shield` plan. Plain
    /// `/completion` prompts, so no chat template; 4 slots of 1,024 tokens;
    /// no thinking; a 512-token reply cap.
    pub fn shield(executable: PathBuf, model: PathBuf) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("cannot reserve a loopback port: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("cannot read reserved loopback port: {error}"))?
            .port();
        drop(listener);
        let api_key = random_bearer()?;
        let args: Vec<String> = [
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--api-key",
            &api_key,
            "-m",
            &model.display().to_string(),
            "-np",
            "4",
            "-c",
            "4096",
            "-fa",
            "on",
            "--reasoning-budget",
            "0",
            "-n",
            "512",
            "--no-warmup",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        if args
            .iter()
            .any(|a| a == "0.0.0.0" || a == "--rpc" || a.starts_with("--rpc="))
        {
            return Err("Papyrus-shield must not listen on all interfaces or enable RPC".into());
        }
        Ok(Self {
            runtime: RuntimeKind::Shield,
            executable,
            host: "127.0.0.1".into(),
            port,
            api_key,
            model,
            mmproj: None,
            args,
            saved_reads: None,
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.args(&self.args);
        command.env_clear();
        command.envs(helper_environment());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.kill_on_drop(true);
        command
    }
}

fn random_bearer() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("cannot create helper bearer token: {e}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Last characters retained from a helper pipe for failed-health copy.
/// DET-PAP-215.
const STDIO_TAIL_CHARS: usize = 800;

#[derive(Clone, Default)]
struct StdioTail {
    last: Arc<Mutex<Vec<u8>>>,
    received: Arc<std::sync::atomic::AtomicU64>,
}

impl StdioTail {
    fn push(&self, bytes: &[u8]) {
        self.received
            .fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        last.extend_from_slice(bytes);
        let max_bytes = STDIO_TAIL_CHARS.saturating_mul(4);
        if last.len() > max_bytes {
            let overflow = last.len() - max_bytes;
            last.drain(..overflow);
        }
    }

    fn snapshot(&self) -> String {
        let last = self
            .last
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        String::from_utf8_lossy(&last)
            .chars()
            .rev()
            .take(STDIO_TAIL_CHARS)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }
}

struct StdioDrains {
    stdout: StdioTail,
    stderr: StdioTail,
    _join: JoinHandle<()>,
}

fn attach_stdio_drains(child: &mut Child) -> StdioDrains {
    let stdout_tail = StdioTail::default();
    let stderr_tail = StdioTail::default();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out = stdout_tail.clone();
    let err = stderr_tail.clone();
    let join = tokio::spawn(async move {
        tokio::join!(drain_pipe(stdout, out), drain_pipe(stderr, err));
    });
    StdioDrains {
        stdout: stdout_tail,
        stderr: stderr_tail,
        _join: join,
    }
}

async fn drain_pipe<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>, tail: StdioTail) {
    let Some(mut reader) = pipe else {
        return;
    };
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => tail.push(&buf[..n]),
        }
    }
}

pub struct LlamaChild {
    child: Child,
    pub base_url: String,
    pub api_key: String,
    drains: Option<StdioDrains>,
}

impl LlamaChild {
    pub fn id(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn kill(&mut self) -> Result<(), String> {
        self.child
            .kill()
            .await
            .map_err(|error| format!("cannot stop {HELPER_NAME}: {error}"))
    }

    /// True when the child has already exited (so the next turn must respawn).
    pub fn exited(&mut self) -> bool {
        self.child
            .try_wait()
            .map(|status| status.is_some())
            .unwrap_or(true)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResidentIdentity {
    runtime: RuntimeKind,
    executable: PathBuf,
    model: PathBuf,
    mmproj: Option<PathBuf>,
}
impl From<&SpawnPlan> for ResidentIdentity {
    fn from(plan: &SpawnPlan) -> Self {
        Self {
            runtime: plan.runtime,
            executable: plan.executable.clone(),
            model: plan.model.clone(),
            mmproj: plan.mmproj.clone(),
        }
    }
}

struct ResidentChild {
    identity: ResidentIdentity,
    child: LlamaChild,
    reads: Option<SharedReads>,
    slots: Option<SharedSlots>,
    n_ctx: Option<u64>,
}

/// DET-PAP-416: one helper's saved-read state, shared with the client.
pub type SharedReads = Arc<Mutex<crate::llm::llama_saved_reads::ReadState>>;

/// A resident helper's address, key and saved-read state.
pub struct Acquired {
    pub base_url: String,
    pub api_key: String,
    pub reads: Option<SharedReads>,
    /// DET-PAP-451: present when the helper holds two or more slots.
    pub slots: Option<SharedSlots>,
    /// REQ-PAP-123 (issue #2156): live per-slot context window told by the helper.
    pub n_ctx: Option<u64>,
}

/// DET-PAP-451: which slot each opening holds in one helper, shared with the client.
pub type SharedSlots = Arc<Mutex<crate::llm::llama_saved_reads::SlotBook>>;

fn resident_slot() -> &'static tokio::sync::Mutex<Option<ResidentChild>> {
    static SLOT: OnceLock<tokio::sync::Mutex<Option<ResidentChild>>> = OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// Issue #1699 / DET-PAP-222: the resident helper's most recent output, for
/// the log when a reply fails. `None` while the slot is busy (never waits, so
/// a failure report cannot hold up another request) or no helper runs.
pub fn resident_output_tail() -> Option<String> {
    let slot = resident_slot().try_lock().ok()?;
    let resident = slot.as_ref()?;
    let drains = resident.child.drains.as_ref()?;
    let key = &resident.child.api_key;
    Some(format!(
        "stderr: {}\nstdout: {}",
        drains.stderr.snapshot().replace(key.as_str(), "[redacted]"),
        drains.stdout.snapshot().replace(key.as_str(), "[redacted]")
    ))
}

/// DET-PAP-107 / DET-PAP-215: stop the resident child on process termination.
pub async fn shutdown_resident() {
    {
        let mut slot = resident_slot().lock().await;
        if let Some(mut resident) = slot.take() {
            let _ = resident.child.kill().await;
        }
    }
    // REQ-PAP-377: process termination stops the shield child too.
    crate::shield::helper::stop().await;
}

/// DET-PAP-216: at most one child. A different model path replaces the resident.
pub async fn acquire(plan: SpawnPlan) -> Result<(String, String), LlmError> {
    let acquired = acquire_with_reads(plan).await?;
    Ok((acquired.base_url, acquired.api_key))
}

/// DET-PAP-216 / DET-PAP-416: `acquire`, plus the helper's saved-read state,
/// which starts empty for every newly spawned helper.
pub async fn acquire_with_reads(plan: SpawnPlan) -> Result<Acquired, LlmError> {
    let identity = ResidentIdentity::from(&plan);
    let mut slot = resident_slot().lock().await;
    if let Some(resident) = slot.as_mut() {
        if resident.identity == identity && !resident.child.exited() {
            return Ok(Acquired {
                base_url: resident.child.base_url.clone(),
                api_key: resident.child.api_key.clone(),
                reads: resident.reads.clone(),
                slots: resident.slots.clone(),
                n_ctx: resident.n_ctx,
            });
        }
    }
    if let Some(mut old) = slot.take() {
        old.child.kill().await.map_err(LlmError::Unavailable)?;
    }
    let reads = plan.saved_reads.clone().and_then(|folder| {
        let identity = plan.read_identity()?;
        Some(Arc::new(Mutex::new(
            crate::llm::llama_saved_reads::ReadState::new(identity, Some(folder)),
        )))
    });
    let child = spawn_and_wait(plan.clone()).await?;
    let info = inspect_server(&child.base_url, &child.api_key).await;
    // DET-PAP-451: the Prism runtime keeps its validated one-slot profile.
    let slots = if plan.runtime == RuntimeKind::Prism {
        None
    } else {
        info.slot_count
            .and_then(crate::llm::llama_saved_reads::SlotBook::new)
            .map(|book| Arc::new(Mutex::new(book)))
    };
    let n_ctx = info.n_ctx;
    let acquired = Acquired {
        base_url: child.base_url.clone(),
        api_key: child.api_key.clone(),
        reads: reads.clone(),
        slots: slots.clone(),
        n_ctx,
    };
    *slot = Some(ResidentChild {
        identity,
        child,
        reads,
        slots,
        n_ctx,
    });
    Ok(acquired)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ServerInfo {
    slot_count: Option<usize>,
    n_ctx: Option<u64>,
}

/// DET-PAP-451 & REQ-PAP-123 (issue #2156): inspect a started helper once for
/// its slot count (`/slots`) and live per-slot context window (`/slots`,
/// falling back to `/props` `default_generation_settings.n_ctx`).
async fn inspect_server(base_url: &str, api_key: &str) -> ServerInfo {
    let client =
        loopback_http_client(crate::http_client::builder().timeout(Duration::from_secs(5)));
    let mut info = ServerInfo::default();
    if let Ok(response) = client
        .get(format!("{base_url}/slots"))
        .bearer_auth(api_key)
        .send()
        .await
    {
        if response.status().is_success() {
            if let Ok(slots) = response.json::<serde_json::Value>().await {
                if let Some(arr) = slots.as_array() {
                    info.slot_count = Some(arr.len());
                    info.n_ctx = arr
                        .first()
                        .and_then(|slot| slot.get("n_ctx"))
                        .and_then(|value| value.as_u64())
                        .filter(|&n| n > 0);
                }
            }
        }
    }
    if info.n_ctx.is_none() {
        if let Ok(response) = client
            .get(format!("{base_url}/props"))
            .bearer_auth(api_key)
            .send()
            .await
        {
            if response.status().is_success() {
                if let Ok(props) = response.json::<serde_json::Value>().await {
                    info.n_ctx = props
                        .get("default_generation_settings")
                        .and_then(|settings| settings.get("n_ctx"))
                        .and_then(|value| value.as_u64())
                        .filter(|&n| n > 0);
                }
            }
        }
    }
    info
}

pub async fn spawn_and_wait(plan: SpawnPlan) -> Result<LlamaChild, LlmError> {
    let base_url = plan.base_url();
    let api_key = plan.api_key.clone();
    let executable = plan.executable.clone();
    let helper_name = plan.runtime.helper_name();
    let mut command = plan.command();
    let mut child = command.spawn().map_err(|error| {
        LlmError::Unavailable(format!(
            "cannot start {helper_name} from {}: {error}",
            executable.display()
        ))
    })?;
    let drains = attach_stdio_drains(&mut child);
    let mut started = LlamaChild {
        child,
        base_url: base_url.clone(),
        api_key: api_key.clone(),
        drains: Some(drains),
    };
    if let Err(error) = wait_for_health(&mut started, plan.runtime, READINESS_STALL).await {
        let stderr = started
            .drains
            .as_ref()
            .map(|drains| drains.stderr.snapshot())
            .unwrap_or_default()
            .replace(&api_key, "[redacted]");
        let stdout = started
            .drains
            .as_ref()
            .map(|drains| drains.stdout.snapshot())
            .unwrap_or_default()
            .replace(&api_key, "[redacted]");
        let _ = started.child.kill().await;
        return Err(LlmError::Unavailable(format!(
            "{error}; helper={}; stderr={stderr}; stdout={stdout}",
            executable.display()
        )));
    }
    Ok(started)
}

/// REQ-PAP-341 / UT-PAP-616: bundled-helper requests cannot leave loopback through proxy or redirect defaults.
pub(crate) fn loopback_http_client(builder: reqwest::ClientBuilder) -> reqwest::Client {
    builder
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("bundled helper HTTP client")
}

/// REQ-PAP-231 / DET-PAP-215 (issue #1316): how long a starting helper may go
/// without progress. Loading has no total limit, the same for every runtime.
const READINESS_STALL: Duration = Duration::from_secs(30);

/// Resident bytes of a helper process. llama.cpp writes nothing while it maps
/// the tensors, so this is what shows a silent load is still progressing.
#[cfg(target_os = "macos")]
fn resident_bytes(pid: u32) -> Option<u64> {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    let written = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTASKINFO,
            0,
            (&mut info as *mut libc::proc_taskinfo).cast(),
            size,
        )
    };
    (written == size).then_some(info.pti_resident_size)
}

#[cfg(not(target_os = "macos"))]
fn resident_bytes(_pid: u32) -> Option<u64> {
    None
}

async fn wait_for_health(
    started: &mut LlamaChild,
    runtime: RuntimeKind,
    stall: Duration,
) -> Result<(), LlmError> {
    let base_url = &started.base_url.clone();
    let api_key = &started.api_key.clone();
    let helper_name = runtime.helper_name();
    let client =
        loopback_http_client(crate::http_client::builder().timeout(Duration::from_secs(2)));
    let mut last_progress = tokio::time::Instant::now();
    let (mut resident, mut output, mut answered) = (0, 0, false);
    loop {
        if started.exited() {
            return Err(LlmError::Unavailable(format!(
                "{helper_name} exited while loading the model"
            )));
        }
        match client
            .get(format!("{base_url}/health"))
            .bearer_auth(api_key)
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(_) if !answered => {
                answered = true;
                last_progress = tokio::time::Instant::now();
            }
            _ => {}
        }
        let now_resident = started.id().and_then(resident_bytes).unwrap_or(0);
        let now_output = started.drains.as_ref().map_or(0, |drains| {
            drains
                .stdout
                .received
                .load(std::sync::atomic::Ordering::Relaxed)
                + drains
                    .stderr
                    .received
                    .load(std::sync::atomic::Ordering::Relaxed)
        });
        if now_resident > resident || now_output > output {
            resident = resident.max(now_resident);
            output = now_output;
            last_progress = tokio::time::Instant::now();
        }
        if last_progress.elapsed() >= stall {
            return Err(LlmError::Unavailable(format!(
                "{helper_name} did not become ready at {base_url}"
            )));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn map_usage(object: &serde_json::Value) -> Option<TokenUsage> {
    // CONFORMANCE: REQ-PAP-426 / UT-PAP-1069
    // DET-PAP-431: what the engine did not read again is kept apart from
    // `cached`, which means a provider's discounted cache read.
    let reused = object
        .get("prompt_tokens_details")
        .and_then(|details| crate::llm::token_count(details, "cached_tokens"));
    let stated = TokenUsage::from_fields(
        object,
        "prompt_tokens",
        "completion_tokens",
        Some("total_tokens"),
        None,
    );
    let Some(reused) = reused else {
        return stated;
    };
    let mut usage = stated.unwrap_or_default();
    usage.details = Some(crate::llm::ProviderUsageDetails {
        reused_prompt_tokens: Some(reused),
        ..Default::default()
    });
    Some(usage)
}

/// DET-PAP-450 (issue #1810): one call's usage with the engine's own times.
/// `timings` is the reply's top-level object; a time that is absent, negative
/// or not a finite number is not stated.
pub fn map_step_usage(
    usage: Option<&serde_json::Value>,
    timings: Option<&serde_json::Value>,
) -> Option<TokenUsage> {
    let mut mapped = usage.and_then(map_usage)?;
    let millis = |key: &str| {
        timings
            .and_then(|timings| timings.get(key))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value.round() as u64)
    };
    let (read_ms, write_ms) = (millis("prompt_ms"), millis("predicted_ms"));
    if read_ms.is_some() || write_ms.is_some() {
        let details = mapped.details.get_or_insert_with(Default::default);
        details.read_ms = read_ms;
        details.write_ms = write_ms;
    }
    Some(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    static SAVED_READS_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Serializes `PAPYRUS_SAVED_READS_DIR` reads and writes across parallel unit
    /// tests and restores the prior value on drop (even on panic).
    struct SavedReadsEnvGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: Option<std::ffi::OsString>,
    }

    impl SavedReadsEnvGuard {
        fn hold() -> Self {
            let lock = SAVED_READS_ENV_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = std::env::var_os("PAPYRUS_SAVED_READS_DIR");
            Self {
                _lock: lock,
                previous,
            }
        }

        fn set(path: &Path) -> Self {
            let guard = Self::hold();
            std::env::set_var("PAPYRUS_SAVED_READS_DIR", path);
            guard
        }
    }

    impl Drop for SavedReadsEnvGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var("PAPYRUS_SAVED_READS_DIR", value),
                None => std::env::remove_var("PAPYRUS_SAVED_READS_DIR"),
            }
        }
    }

    /// CONFORMANCE: REQ-PAP-426 / UT-PAP-1069
    /// COUNTEREXAMPLE: the reused count is dropped, enters `cached`, or a
    /// malformed count unmeasures the call.
    #[test]
    fn ut_pap_1069_reused_prompt_tokens_are_recorded_apart_from_cached() {
        use serde_json::json;
        let full = map_usage(&json!({
            "prompt_tokens": 10701, "completion_tokens": 37, "total_tokens": 10738,
            "prompt_tokens_details": {"cached_tokens": 10690}
        }))
        .expect("stated usage");
        assert_eq!(full.input, Some(10701), "input");
        assert_eq!(full.output, Some(37), "output");
        assert_eq!(full.total, Some(10738), "total");
        assert!(!full.total_required, "total_required");
        assert_eq!(
            full.cached, None,
            "a local reuse is not a priced cache read"
        );
        assert_eq!(full.cache_creation, None, "cache_creation");
        let details = full.details.clone().expect("details");
        assert_eq!(
            details.reused_prompt_tokens,
            Some(10690),
            "reused_prompt_tokens"
        );
        assert_eq!(details.cache_creation_5m, None, "cache_creation_5m");
        assert_eq!(details.cache_creation_1h, None, "cache_creation_1h");
        assert_eq!(details.thinking_tokens, None, "thinking_tokens");
        assert!(!details.thinking_tokens_partial, "thinking_tokens_partial");
        assert_eq!(details.web_search_requests, None, "web_search_requests");
        assert_eq!(details.web_fetch_requests, None, "web_fetch_requests");
        assert_eq!(details.service_tier, None, "service_tier");
        assert_eq!(details.inference_geo, None, "inference_geo");
        assert_eq!(details.read_ms, None, "read_ms");
        assert_eq!(details.write_ms, None, "write_ms");

        let zero = map_usage(&json!({
            "prompt_tokens": 430, "completion_tokens": 5, "total_tokens": 435,
            "prompt_tokens_details": {"cached_tokens": 0}
        }))
        .unwrap();
        assert_eq!(
            zero.details.unwrap().reused_prompt_tokens,
            Some(0),
            "a stated reuse of nothing is recorded as 0, not as unstated"
        );

        for (label, malformed) in [
            (
                "absent",
                json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}),
            ),
            (
                "string",
                json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18,
                "prompt_tokens_details": {"cached_tokens": "9"}}),
            ),
            (
                "float",
                json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18,
                "prompt_tokens_details": {"cached_tokens": 9.5}}),
            ),
            (
                "negative",
                json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18,
                "prompt_tokens_details": {"cached_tokens": -1}}),
            ),
            (
                "empty details",
                json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18,
                "prompt_tokens_details": {}}),
            ),
        ] {
            let usage = map_usage(&malformed).unwrap_or_else(|| panic!("{label} stays measured"));
            assert_eq!(usage.details, None, "{label}");
            assert_eq!(
                (usage.input, usage.output, usage.total, usage.cached),
                (Some(11), Some(7), Some(18), None),
                "{label}"
            );
        }
        assert!(
            map_usage(&json!({})).is_none(),
            "nothing stated is not a usage"
        );

        // Never a priced cache read; where it is shown is UT-PAP-1115.
        let mut turn = crate::llm::TurnUsage::default();
        turn.record(Some(full.clone()));
        assert_eq!(turn.cached(), Some(0));
        assert_eq!(turn.tokens(), Some(10738));
    }

    /// CONFORMANCE: REQ-PAP-231 / UT-PAP-304
    /// CONFORMANCE: REQ-PAP-234 / UT-PAP-304
    /// COUNTEREXAMPLE: the supervisor searches PATH for llama-server, or listens
    /// on 0.0.0.0, or a signed package signs Sparkle/PapyrusServer/Papyrus/the
    /// .app while leaving Papyrus-llama unsigned.
    #[test]
    fn ut_pap_304_supervisor_loopback_and_death() {
        let _saved_reads_env = SavedReadsEnvGuard::hold();
        let exe = std::env::current_exe().unwrap();
        let model = PathBuf::from("model.gguf");
        let plan = SpawnPlan::new(exe, model, None).expect("loopback plan");
        assert_eq!(plan.host, "127.0.0.1");
        assert!(plan
            .args
            .windows(2)
            .any(|pair| pair[0] == "--host" && pair[1] == "127.0.0.1"));
        assert!(plan
            .args
            .windows(2)
            .any(|pair| pair[0] == "--api-key" && !pair[1].is_empty()));
        assert!(plan.args.iter().any(|argument| argument == "--jinja"));
        assert!(plan
            .args
            .windows(2)
            .any(|pair| pair[0] == "--fit" && pair[1] == "on"));
        assert!(plan
            .args
            .windows(2)
            .any(|pair| pair[0] == "-n" && pair[1] == "-1"));
        assert!(plan
            .args
            .windows(2)
            .any(|pair| pair[0] == "--reasoning-budget" && pair[1] == "32768"));
        assert!(!plan.args.iter().any(|argument| argument == "-c"));
        assert!(!plan.args.iter().any(|argument| argument == "--ctx-size"));
        assert!(!plan.args.iter().any(|argument| argument == "0.0.0.0"));
        assert!(!plan.args.iter().any(|argument| argument == "--rpc"));
        assert_eq!(HELPER_NAME, "Papyrus-llama");
        assert_eq!(REVIEWED_SOURCE_SHA.len(), 40);

        let previous = std::env::var_os("PAPYRUS_NATIVE_ENGINE");
        std::env::set_var("PAPYRUS_NATIVE_ENGINE", "llamacpp");
        let env = helper_environment();
        match previous {
            Some(value) => std::env::set_var("PAPYRUS_NATIVE_ENGINE", value),
            None => std::env::remove_var("PAPYRUS_NATIVE_ENGINE"),
        }
        assert!(
            !env.iter()
                .any(|(key, _)| key == "PAPYRUS_NATIVE_ENGINE" || key == "PAPYRUS_LLAMA_SERVER"),
            "the child must not inherit Papyrus engine switches"
        );
        assert!(
            env.iter().any(|(key, _)| key == "PATH"),
            "the child still needs PATH"
        );

        let missing = {
            let previous = std::env::var_os("PAPYRUS_LLAMA_SERVER");
            std::env::set_var("PAPYRUS_LLAMA_SERVER", "/no/such/papyrus-llama");
            let result = resolve_executable();
            match previous {
                Some(value) => std::env::set_var("PAPYRUS_LLAMA_SERVER", value),
                None => std::env::remove_var("PAPYRUS_LLAMA_SERVER"),
            }
            result
        };
        let fact = missing.unwrap_err();
        assert!(
            fact.contains("not a file") || fact.contains("Papyrus-llama"),
            "{fact}"
        );

        let script = PathBuf::from("scripts/build-papyrus-llama.sh");
        let source = crate::library_fs::read_to_string(&script).expect("build script present");
        assert!(
            source.contains("third_party/llama.cpp"),
            "must compile from pinned source"
        );
        assert!(
            !source.contains("curl ") && !source.contains("wget "),
            "must not download a prebuilt helper"
        );
        assert!(source.contains("Papyrus-llama"));
        assert!(
            source.contains(REVIEWED_SOURCE_SHA),
            "the build must refuse any llama.cpp HEAD other than the reviewed pin"
        );
        assert!(
            source.contains("BUILD_SHARED_LIBS=OFF"),
            "Papyrus-llama must be a single static helper, not a dylib tree"
        );
        assert!(
            source.contains("CMAKE_OSX_ARCHITECTURES")
                && source.contains("papyrus-llama-build${arch:+-$arch}"),
            "the llama build must target the package architecture in its own CMake tree"
        );
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-315
        // COUNTEREXAMPLE: an x86_64 compile uses -mcpu=native / apple-m3,
        // CMake builds llama.cpp's Svelte playground, or the helper links
        // Homebrew OpenSSL.
        // TEST-EVIDENCE: UT-PAP-315
        assert!(
            source.contains("LLAMA_BUILD_UI=OFF")
                && source.contains("LLAMA_USE_PREBUILT_UI=OFF")
                && source.contains("LLAMA_OPENSSL=OFF"),
            "Papyrus-llama must not embed llama.cpp's web playground or link host OpenSSL"
        );
        assert!(
            source.contains("GGML_NATIVE=OFF"),
            "a packaged architecture must not compile as the host CPU"
        );

        // CONFORMANCE: REQ-PAP-234 / UT-PAP-314
        // COUNTEREXAMPLE: an x86_64 package copies a host-native arm64 helper.
        // TEST-EVIDENCE: UT-PAP-314
        let package =
            crate::library_fs::read_to_string("scripts/package-macos.sh").expect("package script");
        assert!(
            package.contains("scripts/build-papyrus-llama.sh \"$macos/Papyrus-llama\" \"$arch\""),
            "the installer must build Papyrus-llama for the package architecture"
        );
        let llama_sign =
            "codesign --force --timestamp --options runtime --sign \"$sign_identity\" \"$macos/Papyrus-llama\"";
        let server_sign =
            "codesign --force --timestamp --options runtime --sign \"$sign_identity\" \"$macos/PapyrusServer\"";
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-304
        // COUNTEREXAMPLE: the helper is unsigned or signed after the final entitled bundle.
        let app_sign =
            "codesign --force --timestamp --options runtime --entitlements packaging/macos/Papyrus.entitlements --sign \"$sign_identity\" \"$app\"";
        let llama_at = package
            .find(llama_sign)
            .expect("Papyrus-llama must be codesigned as its own Mach-O");
        let server_at = package
            .find(server_sign)
            .expect("PapyrusServer remains codesigned");
        let app_at = package
            .find(app_sign)
            .expect("the app bundle is codesigned");
        assert!(
            server_at < llama_at && llama_at < app_at,
            "Papyrus-llama is signed after PapyrusServer and before the app bundle"
        );

        let package_test = crate::library_fs::read_to_string("scripts/test-macos-package.sh")
            .expect("package test");
        assert!(
            package_test.contains("Contents/MacOS/Papyrus-llama"),
            "the package test must require the helper"
        );
        assert!(
            package_test.contains("lipo -archs \"$app/Contents/MacOS/Papyrus-llama\""),
            "the helper architecture must match the package"
        );
        assert!(
            package_test
                .contains("codesign --verify --strict \"$app/Contents/MacOS/Papyrus-llama\""),
            "a signed host must force a signed helper"
        );
        assert!(
            package_test.contains("flags=.*runtime")
                && package_test.contains("Timestamp=")
                && package_test.contains("Developer ID Application"),
            "the signed helper must carry runtime, timestamp, and Developer ID"
        );
    }

    #[test]
    fn ut_pap_717_llamacpp_pin_records_agree() {
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-717
        // COUNTEREXAMPLE: issue #1123 moves the submodule gitlink to a new
        // llama.cpp tag but leaves this constant, the builder pin or the
        // supply-chain citation on the old commit; only the installer notices.
        let staged = std::process::Command::new("git")
            .args(["ls-files", "-s", "--", "third_party/llama.cpp"])
            .output()
            .expect("git is available to read the llama.cpp gitlink");
        let staged = String::from_utf8_lossy(&staged.stdout);
        let gitlink = staged.split_whitespace().nth(1).unwrap_or_default();
        assert_eq!(
            gitlink, REVIEWED_SOURCE_SHA,
            "the third_party/llama.cpp gitlink must be the reviewed pin"
        );
        let evidence =
            crate::library_fs::read_to_string(PathBuf::from("docs/supply-chain-evidence.md"))
                .expect("supply-chain evidence present");
        assert!(
            evidence.contains(REVIEWED_SOURCE_SHA),
            "the supply-chain evidence must cite the reviewed llama.cpp pin"
        );
        let builder =
            crate::library_fs::read_to_string(PathBuf::from("scripts/build-papyrus-llama.sh"))
                .expect("build script present");
        assert!(
            builder.contains(&format!("reviewed=\"{REVIEWED_SOURCE_SHA}\"")),
            "the builder's reviewed pin must be REVIEWED_SOURCE_SHA"
        );
    }

    // Local models are not part of the first Windows release (issue #1172).
    #[cfg(not(windows))]
    #[test]
    fn ut_pap_1011_pinned_llamacpp_provides_inkling2_loop() {
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-1011
        // COUNTEREXAMPLE: every pin record agrees on b11760 (UT-PAP-717 passes),
        // but that source has no inkling2_loop, so Inkling 2 Mini cannot load.
        let source = PathBuf::from("third_party/llama.cpp/src");
        let arch = crate::library_fs::read_to_string(source.join("llama-arch.cpp"))
            .expect("the pinned llama.cpp source is checked out");
        assert!(
            arch.contains("\"inkling2_loop\""),
            "the pinned llama.cpp must name the inkling2_loop architecture"
        );
        for key in ["%s.loop.start", "%s.loop.end", "%s.loop.count"] {
            assert!(
                arch.contains(key),
                "the pinned llama.cpp must define the GGUF key {key}"
            );
        }
        let model = crate::library_fs::read_to_string(source.join("models/inkling2-loop.cpp"))
            .expect("the pinned llama.cpp has the inkling2_loop model");
        for key in ["LLM_KV_LOOP_START", "LLM_KV_LOOP_END", "LLM_KV_LOOP_COUNT"] {
            assert!(
                model.contains(&format!("ml.get_key({key},")),
                "inkling2_loop must read {key} so the model runs its declared passes"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn ut_pap_1183_pinned_llamacpp_provides_qwen4_35b() {
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-1183
        // COUNTEREXAMPLE: every pin record agrees on b12611 (UT-PAP-717 and
        // UT-PAP-1011 pass), but that source lacks LLM_TYPE_35B_A3B,
        // tokenizer_pre == "qwen4", "<|im_start|>tool\n" and Qwen4-35B-A3B.jinja.
        let root = PathBuf::from("third_party/llama.cpp");
        let arch = crate::library_fs::read_to_string(root.join("src/llama-arch.cpp"))
            .expect("the pinned llama.cpp source is checked out");
        assert!(
            arch.contains("\"qwen4exp\""),
            "the pinned llama.cpp must name the qwen4exp architecture"
        );
        let model = crate::library_fs::read_to_string(root.join("src/models/qwen4exp.cpp"))
            .expect("the pinned llama.cpp has the qwen4exp model");
        assert!(
            model.contains("LLM_TYPE_35B_A3B"),
            "qwen4exp must define the 35B-A3B variant"
        );
        let vocab = crate::library_fs::read_to_string(root.join("src/llama-vocab.cpp"))
            .expect("the pinned llama.cpp has llama-vocab.cpp");
        assert!(
            vocab.contains("tokenizer_pre == \"qwen4\""),
            "llama-vocab must recognize the qwen4 pre-tokenizer"
        );
        let parser = crate::library_fs::read_to_string(root.join("common/parsers/qwen3-coder.cpp"))
            .expect("the pinned llama.cpp has the qwen3-coder parser");
        assert!(
            parser.contains("\"<|im_start|>tool\\n\""),
            "qwen3-coder parser must recognize Qwen 4 tool messages"
        );
        let template =
            crate::library_fs::read_to_string(root.join("models/templates/Qwen4-35B-A3B.jinja"))
                .expect("the pinned llama.cpp ships Qwen4-35B-A3B.jinja");
        assert!(
            !template.trim().is_empty(),
            "Qwen4-35B-A3B.jinja must be non-empty"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn ut_pap_1280_pinned_llamacpp_provides_nemochonk() {
        // CONFORMANCE: REQ-PAP-234 / UT-PAP-1280
        // COUNTEREXAMPLE: every pin record agrees on b13004 (UT-PAP-717,
        // UT-PAP-1011, and UT-PAP-1183 pass), but that source lacks "nemochonk",
        // src/models/nemochonk.cpp, and conversion/nemochonk.py.
        let root = PathBuf::from("third_party/llama.cpp");
        let arch = crate::library_fs::read_to_string(root.join("src/llama-arch.cpp"))
            .expect("the pinned llama.cpp source is checked out");
        assert!(
            arch.contains("\"nemochonk\""),
            "the pinned llama.cpp must name the nemochonk architecture"
        );
        let model = crate::library_fs::read_to_string(root.join("src/models/nemochonk.cpp"))
            .expect("the pinned llama.cpp has the nemochonk model");
        for symbol in [
            "llama_model_nemochonk::load_arch_hparams",
            "llama_model_nemochonk::load_arch_tensors",
            "llama_model_nemochonk::build_arch_graph",
            "llama_model_nemochonk::graph::build_mtp",
        ] {
            assert!(model.contains(symbol), "nemochonk.cpp must define {symbol}");
        }
        let converter = crate::library_fs::read_to_string(root.join("conversion/nemochonk.py"))
            .expect("the pinned llama.cpp ships conversion/nemochonk.py");
        assert!(
            !converter.trim().is_empty(),
            "conversion/nemochonk.py must be non-empty"
        );
    }

    #[test]
    fn ut_pap_1013_launch_profile_reaches_only_its_spawn_plan() {
        // CONFORMANCE: REQ-PAP-233 / UT-PAP-1013
        // COUNTEREXAMPLE: Inkling starts from its 1M trained window with four
        // slots and the default micro-batch (155 GB), or Gemma inherits
        // Inkling's 8-bit cache.
        use crate::llm::gguf_pin::GgufPin;
        let _saved_reads_env = SavedReadsEnvGuard::hold();
        let plan = |runtime, pin: &GgufPin| {
            SpawnPlan::for_pin(
                runtime,
                "helper".into(),
                "model.gguf".into(),
                Some("mmproj.gguf".into()),
                // 64 GiB: below Inkling's large-memory batch (UT-PAP-1024).
                &pin.launch_args_for(64 << 30),
            )
            .expect("loopback plan")
            .args
        };
        let without_ports = |args: Vec<String>| -> Vec<String> {
            let mut kept = Vec::new();
            let mut skip = false;
            for arg in args {
                if skip {
                    skip = false;
                } else if arg == "--port" || arg == "--api-key" {
                    skip = true;
                } else {
                    kept.push(arg);
                }
            }
            kept
        };
        let inkling = GgufPin::for_model("ggml-org/Inkling-2-Mini-GGUF").unwrap();
        let args = plan(RuntimeKind::Upstream, &inkling);
        let budget = args
            .iter()
            .position(|arg| arg == "--reasoning-budget")
            .expect("reasoning budget");
        assert_eq!(args[budget + 1], "32768");
        assert_eq!(args[budget + 2..budget + 4], ["--spec-type", "ngram-map-k"]);
        assert_eq!(
            args[budget + 4..budget + 14],
            [
                "-np",
                "1",
                "-ub",
                "64",
                "-ctk",
                "q8_0",
                "-ctv",
                "q8_0",
                "--fit-ctx",
                "524288"
            ]
        );
        assert!(args.windows(2).any(|pair| pair == ["--fit", "on"]));
        assert!(args.windows(2).any(|pair| pair == ["-n", "-1"]));
        assert!(!args.iter().any(|arg| arg == "-c" || arg == "--ctx-size"));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--mmproj", "mmproj.gguf"]));

        // CONFORMANCE: REQ-PAP-233 / UT-PAP-1013
        // COUNTEREXAMPLE: Qwen with a pinned DFlash drafter omits `-md` or falls
        // back to `ngram-map-k`, Gemma inherits Inkling's `-ub`/`--fit-ctx`, or
        // Prism receives `-md` / `--spec-type`.
        let inkling_only_flags = ["-ub", "--fit-ctx"];
        let gemma = GgufPin::for_model("ggml-org/gemma-4-31B-it-GGUF").unwrap();
        let gemma_args = plan(RuntimeKind::Upstream, &gemma);
        assert!(!gemma_args
            .iter()
            .any(|arg| inkling_only_flags.contains(&arg.as_str())));
        assert!(gemma_args
            .windows(2)
            .any(|pair| pair == ["--spec-type", "ngram-map-k"]));
        assert!(!gemma_args.iter().any(|arg| arg == "-md"));
        assert!(gemma_args
            .windows(6)
            .any(|w| w == ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]));
        assert!(!gemma_args.windows(2).any(|w| w == ["-np", "2"]));
        let gemma_96_args = SpawnPlan::for_pin(
            RuntimeKind::Upstream,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            &gemma.launch_args_for(96 << 30),
        )
        .expect("loopback plan")
        .args;
        assert!(gemma_96_args
            .windows(8)
            .any(|w| w == ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]));

        let qwen = GgufPin::for_model("ggml-org/Qwen3.8-27B-GGUF").unwrap();
        let qwen_dflash = qwen
            .dflash(Path::new("/cache"))
            .expect("Qwen DFlash drafter");
        let qwen_args = SpawnPlan::for_pin_with_dflash(
            RuntimeKind::Upstream,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            Some(qwen_dflash.clone()),
            &qwen.launch_args_for(96 << 30),
        )
        .unwrap()
        .args;
        assert!(!qwen_args
            .iter()
            .any(|arg| inkling_only_flags.contains(&arg.as_str())));
        assert!(qwen_args.windows(4).any(|w| {
            w == [
                "-md",
                &qwen_dflash.display().to_string(),
                "--spec-type",
                "draft-dflash",
            ]
        }));
        assert!(!qwen_args.iter().any(|arg| arg == "ngram-map-k"));
        assert!(qwen_args
            .windows(8)
            .any(|w| w == ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]));
        let nano = GgufPin::for_model("ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF").unwrap();
        let nano_mtp = nano
            .mtp(Path::new("/cache"))
            .expect("Mistral 5 Nano MTP drafter");
        let nano_args = SpawnPlan::for_pin_with_drafter(
            RuntimeKind::Upstream,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            Some(Drafter::Mtp(nano_mtp.clone())),
            &nano.launch_args_for(128 << 30),
        )
        .unwrap()
        .args;
        // CONFORMANCE: REQ-PAP-233 / UT-PAP-1013
        // COUNTEREXAMPLE: Mistral 5 Nano omits -md/draft-mtp,ngram-map-k/
        // --spec-draft-n-max 2/--spec-draft-p-min 0.5 or -b 4096, or Prism
        // receives MTP flags.
        assert!(nano_args.windows(20).any(|w| {
            w == [
                "-md",
                &nano_mtp.display().to_string(),
                "--spec-type",
                "draft-mtp,ngram-map-k",
                "--spec-draft-n-max",
                "2",
                "--spec-draft-p-min",
                "0.5",
                "-np",
                "1",
                "-ub",
                "2048",
                "-b",
                "4096",
                "-fa",
                "on",
                "-ctk",
                "q8_0",
                "-ctv",
                "q8_0",
            ]
        }));
        assert!(!nano_args
            .iter()
            .any(|arg| arg == "-c" || arg == "--ctx-size" || arg == "--fit-ctx"));

        let muse = GgufPin::for_model("meta-models/Muse-Glimmer-30B-GGUF").unwrap();
        let muse_args = plan(RuntimeKind::Upstream, &muse);
        let expected_muse = SpawnPlan::for_pin(
            RuntimeKind::Upstream,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            &["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"].map(str::to_owned),
        )
        .unwrap()
        .args;
        assert_eq!(without_ports(muse_args), without_ports(expected_muse));

        let prism_default = SpawnPlan::for_runtime(
            RuntimeKind::Prism,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
        )
        .unwrap()
        .args;
        assert!(!prism_default.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-md" | "--spec-type" | "--spec-draft-n-max" | "--spec-draft-p-min"
            )
        }));
        let prism_with_mtp = SpawnPlan::for_pin_with_drafter(
            RuntimeKind::Prism,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            Some(Drafter::Mtp(nano_mtp)),
            &nano.launch_args_for(128 << 30),
        )
        .unwrap()
        .args;
        assert_eq!(
            without_ports(prism_with_mtp),
            without_ports(prism_default.clone()),
            "the Prism runtime keeps its own profile and ignores MTP drafters"
        );
        assert_eq!(
            without_ports(plan(RuntimeKind::Prism, &inkling)),
            without_ports(prism_default),
            "the Prism runtime keeps its own profile"
        );
    }

    #[test]
    fn ut_pap_1286_mistral5_nano_mtp_drafter_and_launch_profile() {
        // CONFORMANCE: REQ-PAP-233 / UT-PAP-1286
        // COUNTEREXAMPLE: Mistral 5 Nano omits -md/draft-mtp,ngram-map-k/--spec-draft-n-max 2/--spec-draft-p-min 0.5 or -b 4096, Prism accepts MTP flags, or invalid launch batch parses.
        use crate::llm::gguf_pin::GgufPin;
        let _saved_reads_env = SavedReadsEnvGuard::hold();
        let without_ports = |args: Vec<String>| -> Vec<String> {
            let mut kept = Vec::new();
            let mut skip = false;
            for arg in args {
                if skip {
                    skip = false;
                } else if arg == "--port" || arg == "--api-key" {
                    skip = true;
                } else {
                    kept.push(arg);
                }
            }
            kept
        };
        let nano = GgufPin::mistral5_nano().expect("Mistral 5 Nano pin");
        let nano_mtp = nano
            .mtp(Path::new("/cache"))
            .expect("Mistral 5 Nano MTP drafter");
        let expected_tail = [
            "-md",
            &nano_mtp.display().to_string(),
            "--spec-type",
            "draft-mtp,ngram-map-k",
            "--spec-draft-n-max",
            "2",
            "--spec-draft-p-min",
            "0.5",
            "-np",
            "1",
            "-ub",
            "2048",
            "-b",
            "4096",
            "-fa",
            "on",
            "-ctk",
            "q8_0",
            "-ctv",
            "q8_0",
        ];
        for mem_gib in [64_u64, 128_u64] {
            let args = SpawnPlan::for_pin_with_drafter(
                RuntimeKind::Upstream,
                "helper".into(),
                "model.gguf".into(),
                Some("mmproj.gguf".into()),
                Some(Drafter::Mtp(nano_mtp.clone())),
                &nano.launch_args_for(mem_gib << 30),
            )
            .expect("upstream Mistral 5 Nano plan")
            .args;
            assert!(
                args.windows(expected_tail.len())
                    .any(|w| w == expected_tail),
                "{mem_gib} GiB: {args:?}"
            );
            assert!(
                !args
                    .iter()
                    .any(|arg| arg == "-c" || arg == "--ctx-size" || arg == "--fit-ctx"),
                "{mem_gib} GiB must not fix context size"
            );
        }
        let prism_default = SpawnPlan::for_runtime(
            RuntimeKind::Prism,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
        )
        .unwrap()
        .args;
        let prism_with_mtp = SpawnPlan::for_pin_with_drafter(
            RuntimeKind::Prism,
            "helper".into(),
            "model.gguf".into(),
            Some("mmproj.gguf".into()),
            Some(Drafter::Mtp(nano_mtp)),
            &nano.launch_args_for(128 << 30),
        )
        .unwrap()
        .args;
        assert!(!prism_with_mtp.iter().any(|arg| {
            matches!(
                arg.as_str(),
                "-md" | "--spec-type" | "--spec-draft-n-max" | "--spec-draft-p-min"
            )
        }));
        assert_eq!(without_ports(prism_with_mtp), without_ports(prism_default));

        let raw: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/mistral5-nano-checkpoint.json"
        ))
        .unwrap();
        let mut zero_batch = raw.clone();
        zero_batch["launch"]["batch"] = serde_json::json!(0);
        assert!(GgufPin::parse(&zero_batch.to_string()).is_err());
        let mut small_batch = raw;
        small_batch["launch"]["batch"] = serde_json::json!(1024);
        assert!(GgufPin::parse(&small_batch.to_string()).is_err());
    }

    fn stdio_flood_script() -> &'static str {
        "import sys\n\
         sys.stderr.write('E' * (256 * 1024 - 8) + 'ERR_END\\n')\n\
         sys.stderr.flush()\n\
         sys.stdout.write('O' * (256 * 1024 - 8) + 'OUT_END\\n')\n\
         sys.stdout.flush()\n"
    }

    /// Scripted helper for UT-PAP-804: `grow` stays silent and unanswering
    /// for 2 s while its resident memory grows, then answers 200; `flat`
    /// answers 503 at once and never grows; `exit` ends at once.
    fn readiness_helper_script() -> &'static str {
        r#"
import http.server, sys, time
port, mode = int(sys.argv[1]), sys.argv[2]
start = time.monotonic()
if mode == "exit":
    sys.exit(3)
keep = []
while mode == "grow" and time.monotonic() - start < 2.0:
    keep.append(b"\x01" * (16 << 20))
    time.sleep(0.1)
class Health(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if mode == "grow" else 503)
        self.end_headers()
    def log_message(self, *args):
        pass
http.server.HTTPServer(("127.0.0.1", port), Health).serve_forever()
"#
    }

    async fn scripted_readiness(
        mode: &str,
        runtime: RuntimeKind,
    ) -> (Result<(), LlmError>, Duration) {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut child = tokio::process::Command::new("python3")
            .args(["-c", readiness_helper_script(), &port.to_string(), mode])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("python3 child");
        let drains = attach_stdio_drains(&mut child);
        let mut started = LlamaChild {
            child,
            base_url: format!("http://127.0.0.1:{port}"),
            api_key: "test-bearer".into(),
            drains: Some(drains),
        };
        let clock = std::time::Instant::now();
        let result = wait_for_health(&mut started, runtime, Duration::from_millis(500)).await;
        let elapsed = clock.elapsed();
        let _ = started.kill().await;
        (result, elapsed)
    }

    /// CONFORMANCE: REQ-PAP-231 / UT-PAP-804
    /// COUNTEREXAMPLE: a cold 18 GB model on a slower disk or a Mac under
    /// memory pressure is cut off at 30 seconds while it is still loading, or
    /// a hung helper that keeps answering 503 holds the start forever.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_804_readiness_waits_while_the_helper_progresses() {
        for runtime in [RuntimeKind::Upstream, RuntimeKind::Prism] {
            let (result, elapsed) = scripted_readiness("grow", runtime).await;
            assert!(result.is_ok(), "{runtime:?}: {result:?}");
            assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");

            let (result, elapsed) = scripted_readiness("flat", runtime).await;
            let message = format!("{:?}", result.unwrap_err());
            assert!(message.contains("did not become ready"), "{message}");
            assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
            // Python's own start grows its memory, which counts as progress, so
            // on a busy Mac the cut-off lands well after 500 ms; the bound only
            // has to tell a stall cut-off from a start held forever.
            assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");

            let (result, _) = scripted_readiness("exit", runtime).await;
            let message = format!("{:?}", result.unwrap_err());
            assert!(
                message.contains("exited while loading the model"),
                "{message}"
            );
        }
    }

    /// CONFORMANCE: REQ-PAP-231 / UT-PAP-325
    /// COUNTEREXAMPLE: unread piped stderr, the child blocks after ~16–64 KiB,
    /// and generation never continues.
    #[tokio::test]
    async fn ut_pap_325_helper_stdio_is_drained_so_the_child_cannot_block_on_a_full_pipe() {
        let mut blocked = tokio::process::Command::new("python3")
            .args(["-c", stdio_flood_script()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("python3 child");
        let hung = tokio::time::timeout(Duration::from_millis(400), blocked.wait()).await;
        let _ = blocked.kill().await;
        assert!(
            hung.is_err(),
            "unread pipes must stall a 256 KiB helper write: {hung:?}"
        );

        let mut drained = tokio::process::Command::new("python3")
            .args(["-c", stdio_flood_script()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("python3 child");
        let tails = attach_stdio_drains(&mut drained);
        let status = tokio::time::timeout(Duration::from_secs(2), drained.wait())
            .await
            .expect("drain must let the child finish")
            .expect("child wait");
        assert!(status.success(), "{status:?}");
        let err = tails.stderr.snapshot();
        assert!(err.contains("ERR_END"), "stderr tail {err:?}");
        let out = tails.stdout.snapshot();
        assert!(out.contains("OUT_END"), "stdout tail {out:?}");
    }
    /// CONFORMANCE: REQ-PAP-341 / UT-PAP-616
    /// COUNTEREXAMPLE: Bonsai uses Papyrus-llama, a missing projector is accepted, or the dedicated package helper is unsigned.
    #[test]
    fn ut_pap_616_prism_launch_and_packaging() {
        assert_eq!(
            RuntimeKind::for_model(super::super::gguf_pin::PRISM_MODEL),
            RuntimeKind::Prism
        );
        assert_eq!(
            RuntimeKind::for_model("ggml-org/Qwen3.8-27B-GGUF"),
            RuntimeKind::Upstream
        );
        assert_eq!(RuntimeKind::Prism.helper_name(), "Papyrus-prism");
        assert_eq!(
            RuntimeKind::Prism.override_variable(),
            "PAPYRUS_PRISM_SERVER"
        );
        let p = SpawnPlan::for_runtime(
            RuntimeKind::Prism,
            "/bundle/Papyrus-prism".into(),
            "/cache/model.gguf".into(),
            Some("/cache/mmproj.gguf".into()),
        )
        .unwrap();
        assert_eq!(p.host, "127.0.0.1");
        assert!(p.port > 0);
        assert_eq!(p.api_key.len(), 64);
        let expected: Vec<String> = vec![
            "--host",
            "127.0.0.1",
            "--port",
            &p.port.to_string(),
            "--api-key",
            &p.api_key,
            "-m",
            "/cache/model.gguf",
            "--jinja",
            "-ngl",
            "999",
            "-np",
            "1",
            "-fa",
            "on",
            "--fit",
            "on",
            "--fit-ctx",
            "32768",
            "-ctk",
            "q8_0",
            "-ctv",
            "q8_0",
            "-n",
            "-1",
            "--reasoning-budget",
            "32768",
            "--image-max-tokens",
            "4096",
            "--temp",
            "1.0",
            "--top-p",
            "0.95",
            "--top-k",
            "20",
            "--min-p",
            "0",
            "--presence-penalty",
            "0",
            "--repeat-penalty",
            "1",
            "--mmproj",
            "/cache/mmproj.gguf",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(p.args, expected);
        assert_eq!(p.runtime, RuntimeKind::Prism);
        assert!(
            SpawnPlan::for_runtime(RuntimeKind::Prism, "x".into(), "m".into(), None)
                .err()
                .unwrap()
                .contains("projector")
        );
        assert_ne!(random_bearer().unwrap(), random_bearer().unwrap());
        let build = include_str!("../../../../scripts/build-papyrus-prism.sh");
        for required in [
            PRISM_SOURCE_SHA,
            "third_party/prism-llama.cpp",
            "-DGGML_METAL_EMBED_LIBRARY=ON",
            "-DLLAMA_BUILD_UI=OFF",
            "-DLLAMA_OPENSSL=OFF",
            "-DGGML_RPC=OFF",
            "-DBUILD_SHARED_LIBS=OFF",
            "CMAKE_OSX_ARCHITECTURES",
        ] {
            assert!(build.contains(required), "{required}");
        }
        let package = include_str!("../../../../scripts/package-macos.sh");
        assert!(
            package.contains("scripts/build-papyrus-prism.sh \"$macos/Papyrus-prism\" \"$arch\"")
        );
        assert!(package.contains("codesign --force --timestamp --options runtime --sign \"$sign_identity\" \"$macos/Papyrus-prism\""));
        let check = include_str!("../../../../scripts/test-macos-package.sh");
        for required in [
            "Papyrus-prism",
            "lipo -archs",
            "Timestamp=",
            "Authority=Developer ID Application:",
            "codesign --verify --strict",
        ] {
            assert!(check.contains(required));
        }
        assert!(!HELPER_ENV_ALLOWLIST.contains(&"PAPYRUS_PRISM_SERVER"));
    }
    /// CONFORMANCE: REQ-PAP-341 / UT-PAP-617
    /// COUNTEREXAMPLE: another model acquires the residency lease during an active request, or a cancelled holder strands it.
    #[tokio::test]
    async fn ut_pap_617_shared_request_lease_and_identity() {
        let lease = request_lease().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(30), request_lease())
                .await
                .is_err()
        );
        drop(lease);
        let lease = tokio::time::timeout(Duration::from_secs(2), request_lease())
            .await
            .unwrap();
        let p = SpawnPlan::new("upstream".into(), "model".into(), None).unwrap();
        let original = ResidentIdentity::from(&p);
        assert_eq!(original, ResidentIdentity::from(&p));
        for mut other in [p.clone(), p.clone(), p.clone(), p.clone()]
            .into_iter()
            .enumerate()
        {
            match other.0 {
                0 => other.1.runtime = RuntimeKind::Prism,
                1 => other.1.executable = "prism".into(),
                2 => other.1.model = "other".into(),
                _ => other.1.mmproj = Some("projector".into()),
            }
            assert_ne!(original, ResidentIdentity::from(&other.1));
        }
        drop(lease);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let holder = tokio::spawn(async move {
            let _lease = request_lease().await;
            tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        rx.await.unwrap();
        holder.abort();
        let _ = holder.await;
        let _next = tokio::time::timeout(Duration::from_secs(2), request_lease())
            .await
            .unwrap();
    }
    /// CONFORMANCE: REQ-PAP-341 / UT-PAP-616
    /// COUNTEREXAMPLE: a configured proxy captures a helper request, or a 307 response forwards its bearer/document request to another origin.
    #[tokio::test]
    async fn ut_pap_616_loopback_transport_bypasses_proxy_and_redirect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let capture = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let capture_addr = capture.local_addr().unwrap();
        let helper = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let helper_addr = helper.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for redirect in [false, true] {
                let (mut socket, _) = helper.accept().await.unwrap();
                let mut bytes = [0u8; 4096];
                let count = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..count]);
                assert!(request.contains(if redirect { "/redirect" } else { "/direct" }));
                assert!(request
                    .to_lowercase()
                    .contains("authorization: bearer fixture-key"));
                let response = if redirect {
                    format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{capture_addr}/capture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect"
                        .to_string()
                };
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let client = loopback_http_client(
            crate::http_client::builder()
                .proxy(reqwest::Proxy::all(format!("http://{capture_addr}")).unwrap())
                .redirect(reqwest::redirect::Policy::limited(10))
                .timeout(Duration::from_secs(2)),
        );
        let direct = client
            .get(format!("http://{helper_addr}/direct"))
            .bearer_auth("fixture-key")
            .send()
            .await
            .unwrap();
        assert_eq!(direct.status(), reqwest::StatusCode::OK);
        assert_eq!(direct.text().await.unwrap(), "direct");
        let redirect = client
            .get(format!("http://{helper_addr}/redirect"))
            .bearer_auth("fixture-key")
            .send()
            .await
            .unwrap();
        assert_eq!(redirect.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(
            redirect.headers()["location"],
            format!("http://{capture_addr}/capture")
        );
        assert_eq!(redirect.text().await.unwrap(), "");
        server.await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), capture.accept())
                .await
                .is_err(),
            "helper traffic reached the capture listener"
        );
    }

    #[test]
    fn ut_pap_1024_saved_read_folder_and_batch_by_memory() {
        // CONFORMANCE: REQ-PAP-412 / UT-PAP-1024
        // COUNTEREXAMPLE: a 64 GB Mac starts Inkling at batch 128 and loses its
        // long window, or the Prism runtime gets a flag its profile never validated.
        use crate::llm::gguf_pin::GgufPin;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("saved-reads");
        let _saved_reads_env = SavedReadsEnvGuard::set(&folder);
        let plan = |runtime| {
            SpawnPlan::for_pin(
                runtime,
                "helper".into(),
                "model.gguf".into(),
                Some("mmproj.gguf".into()),
                &[],
            )
            .expect("loopback plan")
        };
        let upstream = plan(RuntimeKind::Upstream);
        let at = upstream
            .args
            .iter()
            .position(|arg| arg == "--slot-save-path")
            .expect("upstream plan names a saved-read folder");
        let expected = format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR);
        assert_eq!(
            upstream.args[at + 1],
            expected,
            "llama.cpp appends file names directly"
        );
        assert_eq!(upstream.saved_reads.as_deref(), Some(folder.as_path()));
        assert!(folder.is_dir(), "the folder is created");
        let prism = plan(RuntimeKind::Prism);
        assert!(
            !prism.args.iter().any(|arg| arg == "--slot-save-path"),
            "{:?}",
            prism.args
        );
        assert!(prism.saved_reads.is_none());
        drop(_saved_reads_env);

        let inkling = GgufPin::for_model("ggml-org/Inkling-2-Mini-GGUF").unwrap();
        let ub = |bytes: u64| {
            let args = inkling.launch_args_for(bytes);
            let at = args.iter().position(|arg| arg == "-ub").unwrap();
            (args[at + 1].clone(), args)
        };
        let (large, large_args) = ub(96 << 30);
        let (small, small_args) = ub((96 << 30) - 1);
        assert_eq!(large, "256");
        assert_eq!(small, "64");
        let without_ub = |args: Vec<String>| -> Vec<String> {
            args.into_iter()
                .filter(|arg| arg != "256" && arg != "64")
                .collect()
        };
        assert_eq!(
            without_ub(large_args),
            without_ub(small_args),
            "only the batch changes"
        );
        let gemma = GgufPin::for_model("ggml-org/gemma-4-31B-it-GGUF").unwrap();
        // No batch for Gemma at any size; its own two-slot + Q8 KV cache start is UT-PAP-1118.
        for bytes in [0, 32 << 30, 64 << 30] {
            assert_eq!(
                gemma.launch_args_for(bytes),
                ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
            );
        }
        for bytes in [96 << 30, 512 << 30] {
            assert_eq!(
                gemma.launch_args_for(bytes),
                ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
            );
        }
    }

    /// CONFORMANCE: REQ-PAP-123 / UT-PAP-304
    /// COUNTEREXAMPLE: live n_ctx from /slots or /props fallback is discarded.
    #[tokio::test]
    async fn ut_pap_304_inspect_server_reads_live_n_ctx_from_slots_and_props() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn serve_once(
            slots_body: Option<&'static str>,
            props_body: Option<&'static str>,
        ) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                for _ in 0..2 {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body) = match path {
                        "/slots" => match slots_body {
                            Some(b) => ("200 OK", b),
                            None => ("404 Not Found", "{}"),
                        },
                        "/props" => match props_body {
                            Some(b) => ("200 OK", b),
                            None => ("404 Not Found", "{}"),
                        },
                        _ => ("404 Not Found", "{}"),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                    if slots_body.is_some() && path == "/slots" && props_body.is_none() {
                        break;
                    }
                }
            });
            format!("http://{addr}")
        }

        // /slots carries n_ctx directly.
        let url1 = serve_once(
            Some(r#"[{"id":0,"n_ctx":196608},{"id":1,"n_ctx":196608}]"#),
            None,
        )
        .await;
        let info1 = inspect_server(&url1, "test-key").await;
        assert_eq!(info1.slot_count, Some(2));
        assert_eq!(info1.n_ctx, Some(196_608));

        // /slots omits n_ctx; falls back to /props default_generation_settings.n_ctx.
        let url2 = serve_once(
            Some(r#"[{"id":0}]"#),
            Some(r#"{"default_generation_settings":{"n_ctx":524288}}"#),
        )
        .await;
        let info2 = inspect_server(&url2, "test-key").await;
        assert_eq!(info2.slot_count, Some(1));
        assert_eq!(info2.n_ctx, Some(524_288));

        // /slots fails; /props still supplies live n_ctx.
        let url3 = serve_once(
            None,
            Some(r#"{"default_generation_settings":{"n_ctx":131072}}"#),
        )
        .await;
        let info3 = inspect_server(&url3, "test-key").await;
        assert_eq!(info3.slot_count, None);
        assert_eq!(info3.n_ctx, Some(131_072));
    }
}
