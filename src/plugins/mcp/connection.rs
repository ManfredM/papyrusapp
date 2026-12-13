#[cfg(not(target_os = "windows"))]
use std::process::Stdio;
use std::{
    collections::VecDeque,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
#[cfg(not(target_os = "windows"))]
use rmcp::transport::TokioChildProcess;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
    RoleClient, ServiceExt,
};
use serde::Serialize;
use serde_json::Value;
use tokio::{io::AsyncReadExt, sync::Mutex};

use crate::plugins::{
    credentials::{DiagnosticRedactor, LaunchEnvironment},
    package::limits::MAX_MCP_TOOLS,
};

use super::{
    runtime::{
        ConnectionPhase, DiscoveredTool, McpConnector, McpSession, RuntimeConnection,
        RuntimeFailure, RuntimeLaunch, RuntimeStage, StateReporter, SHUTDOWN_TIMEOUT,
        STARTUP_LIMIT, STARTUP_TIMEOUT, STDIO_START_ATTEMPTS,
    },
    ExecutableToken, LaunchTemplate,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct RmcpConnector;

struct RmcpSession {
    service: Mutex<RunningService<RoleClient, ()>>,
    tools: Vec<DiscoveredTool>,
    redactor: DiagnosticRedactor,
}

#[async_trait]
impl McpSession for RmcpSession {
    fn tools(&self) -> &[DiscoveredTool] {
        &self.tools
    }

    async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<CallToolResult, RuntimeFailure> {
        let mut params = CallToolRequestParams::new(tool.to_string());
        if let Value::Object(arguments) = arguments {
            params = params.with_arguments(arguments.clone());
        }
        let result = self
            .service
            .lock()
            .await
            .call_tool(params)
            .await
            .map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Call,
                    self.redactor.redact("tool call failed", &error.to_string()),
                )
            })?;
        redact_tool_result(result, &self.redactor)
    }

    async fn close(&self, timeout: Duration) -> Result<(), RuntimeFailure> {
        let mut service = self.service.lock().await;
        let bounded = timeout.min(SHUTDOWN_TIMEOUT);
        match service.close_with_timeout(bounded).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(RuntimeFailure::new(
                RuntimeStage::Shutdown,
                "MCP server shutdown exceeded five seconds",
            )),
            Err(error) => Err(RuntimeFailure::new(
                RuntimeStage::Shutdown,
                self.redactor
                    .redact("MCP server shutdown failed", &error.to_string()),
            )),
        }
    }
}

pub(crate) fn redact_tool_result(
    result: CallToolResult,
    redactor: &DiagnosticRedactor,
) -> Result<CallToolResult, RuntimeFailure> {
    let encoded = serde_json::to_string(&result)
        .map_err(|_| RuntimeFailure::new(RuntimeStage::Call, "Invalid MCP tool result"))?;
    let safe = redactor.redact_content(&encoded).ok_or_else(|| {
        RuntimeFailure::new(
            RuntimeStage::Call,
            "The result cannot be safely displayed with this short credential. Configure a longer credential before a new operation.",
        )
    })?;
    serde_json::from_str(&safe).map_err(|_| {
        RuntimeFailure::new(
            RuntimeStage::Call,
            "The result was refused because it contained protected credential data",
        )
    })
}

#[async_trait]
impl McpConnector for RmcpConnector {
    async fn connect(
        &self,
        launch: RuntimeLaunch,
        reporter: StateReporter,
    ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
        let RuntimeConnection::Stdio {
            template,
            environment,
        } = launch.connection
        else {
            if let RuntimeConnection::Remote(remote) = launch.connection {
                return super::remote::connect(remote, reporter).await;
            }
            unreachable!();
        };
        let redactor = DiagnosticRedactor::new(environment.sensitive_values());
        create_private_directories(&environment)?;
        // REQ-PAP-222 / DET-PAP-195 (issue #1318): a first start that installs
        // its packages (uv, uvx, npx) can outlast one fixed window, so a start
        // or discovery that stalls is tried again; completed downloads remain
        // in the server's private cache, so each attempt gets further.
        let mut attempt = 1;
        loop {
            match start_stdio(&template, &environment, &redactor, &reporter).await {
                Err(failure)
                    if attempt < STDIO_START_ATTEMPTS && failure.retry_after == Some(0) =>
                {
                    attempt += 1;
                    reporter(ConnectionPhase::Starting);
                    tokio::time::sleep(Duration::from_secs(u64::from(attempt))).await;
                }
                Err(mut failure) => {
                    failure.retry_after = None;
                    return Err(failure);
                }
                Ok(session) => return Ok(session),
            }
        }
    }
}

/// Bytes of a stdio server's stderr kept for its diagnostic.
const STDERR_TAIL_BYTES: usize = 2048;
/// How often a waiting start looks for progress.
const PROGRESS_TICK: Duration = Duration::from_secs(1);

/// One attempt: spawn, MCP initialize, tool discovery. A failed or stalled
/// initialize and a stalled discovery are marked retryable with
/// `retry_after: Some(0)`, which `connect` clears before it returns.
async fn start_stdio(
    template: &LaunchTemplate,
    environment: &LaunchEnvironment,
    redactor: &DiagnosticRedactor,
    reporter: &StateReporter,
) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
    #[cfg(not(target_os = "windows"))]
    let (transport, stderr) = {
        let command = build_command(template, environment)?;
        TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    redactor.redact("MCP server spawn failed", &error.to_string()),
                )
            })?
    };
    #[cfg(target_os = "windows")]
    let (transport, stderr) = {
        let plan = resolve_launch_plan(template, environment)?;
        let args: Vec<std::ffi::OsString> =
            template.args.iter().map(std::ffi::OsString::from).collect();
        let env_vars: Vec<(&str, &str)> = environment.iter().collect();
        let (child, stdout, stdin, stderr) =
            super::confinement::windows::WindowsConfinedChild::spawn(
                &plan.executable,
                &args,
                &plan.cwd,
                &env_vars,
                environment.private_directories(),
                &template.plugin_root,
                &template.plugin_data,
            )
            .map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    redactor.redact("MCP server spawn failed", &error.to_string()),
                )
            })?;
        (
            WindowsConfinedTransport::new(child, stdout, stdin),
            Some(stderr),
        )
    };
    let output = Arc::new(StderrRecord::default());
    let mut reader = None;
    if let Some(mut stderr) = stderr {
        let output = Arc::clone(&output);
        reader = Some(tokio::spawn(async move {
            let mut buffer = [0u8; 4096];
            while let Ok(read) = stderr.read(&mut buffer).await {
                if read == 0 {
                    break;
                }
                output.record(&buffer[..read]);
            }
        }));
    }
    let directories = environment.private_directories().to_vec();
    let progress = {
        let output = Arc::clone(&output);
        move || output.bytes.load(Ordering::Relaxed) + private_bytes(&directories)
    };
    let stalled = |stage: RuntimeStage, what: &str, wait: StartWait| {
        let summary = match wait {
            StartWait::Stalled => format!(
                "{what} stalled: the server showed no progress for {} seconds",
                STARTUP_TIMEOUT.as_secs()
            ),
            StartWait::Limit => format!(
                "{what} did not finish within {} minutes",
                STARTUP_LIMIT.as_secs() / 60
            ),
        };
        let tail = output.tail();
        let message = if tail.is_empty() {
            summary
        } else {
            redactor.redact(&summary, &format!("last output: {tail}"))
        };
        let mut failure = RuntimeFailure::new(stage, message);
        failure.retry_after = Some(0);
        failure
    };
    reporter(ConnectionPhase::Handshaking);
    let service = match until_stalled(
        ().serve(transport),
        progress.clone(),
        STARTUP_TIMEOUT,
        STARTUP_LIMIT,
    )
    .await
    {
        Err(wait) => return Err(stalled(RuntimeStage::Handshake, "MCP handshake", wait)),
        Ok(Ok(service)) => service,
        Ok(Err(error)) => {
            // A server that exits during its first start (a download that
            // failed) is tried again too; only spawn failures are final. Its
            // stderr has ended, so the diagnostic holds all of its tail.
            if let Some(reader) = reader {
                let _ = tokio::time::timeout(Duration::from_secs(1), reader).await;
            }
            let tail = output.tail();
            let detail = if tail.is_empty() {
                error.to_string()
            } else {
                format!("{error}; last output: {tail}")
            };
            let mut failure = RuntimeFailure::new(
                RuntimeStage::Handshake,
                redactor.redact("MCP handshake failed", &detail),
            );
            failure.retry_after = Some(0);
            return Err(failure);
        }
    };
    reporter(ConnectionPhase::Discovering);
    let advertised = until_stalled(
        service.list_all_tools(),
        progress,
        STARTUP_TIMEOUT,
        STARTUP_TIMEOUT,
    )
    .await
    .map_err(|wait| stalled(RuntimeStage::Discovery, "MCP tool discovery", wait))?
    .map_err(|error| {
        RuntimeFailure::new(
            RuntimeStage::Discovery,
            redactor.redact("MCP tool discovery failed", &error.to_string()),
        )
    })?;
    if advertised.len() > MAX_MCP_TOOLS {
        let mut service = service;
        let _ = service.close_with_timeout(SHUTDOWN_TIMEOUT).await;
        return Err(RuntimeFailure::new(
            RuntimeStage::Discovery,
            format!(
                "MCP server advertised {} tools; the maximum is {MAX_MCP_TOOLS}",
                advertised.len()
            ),
        ));
    }
    let tools = advertised
        .iter()
        .map(project_tool)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Arc::new(RmcpSession {
        service: Mutex::new(service),
        tools,
        redactor: redactor.clone(),
    }))
}

/// What a stdio server wrote to stderr: a byte count (progress) and the last
/// `STDERR_TAIL_BYTES` (diagnostic).
#[derive(Default)]
struct StderrRecord {
    bytes: AtomicU64,
    tail: std::sync::Mutex<VecDeque<u8>>,
}

impl StderrRecord {
    fn record(&self, chunk: &[u8]) {
        self.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        if let Ok(mut tail) = self.tail.lock() {
            tail.extend(chunk);
            let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
            tail.drain(..excess);
        }
    }

    fn tail(&self) -> String {
        let bytes: Vec<u8> = self
            .tail
            .lock()
            .map(|tail| tail.iter().copied().collect())
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Total size of the server's private directories; a package manager filling
/// its cache is progress even when it prints nothing.
fn private_bytes(directories: &[PathBuf]) -> u64 {
    fn walk(path: &Path, depth: usize) -> u64 {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return 0;
        };
        if metadata.is_dir() && depth < 32 {
            std::fs::read_dir(path)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|entry| walk(&entry.path(), depth + 1))
                        .sum()
                })
                .unwrap_or(0)
        } else {
            metadata.len()
        }
    }
    directories.iter().map(|directory| walk(directory, 0)).sum()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartWait {
    Stalled,
    Limit,
}

/// Await `future` while `progress` keeps changing: fail after `stall` without
/// a change, or after `limit` in all.
pub(crate) async fn until_stalled<F: Future>(
    future: F,
    mut progress: impl FnMut() -> u64,
    stall: Duration,
    limit: Duration,
) -> Result<F::Output, StartWait> {
    let started = tokio::time::Instant::now();
    let mut seen = progress();
    let mut moved = started;
    tokio::pin!(future);
    loop {
        tokio::select! {
            output = &mut future => return Ok(output),
            _ = tokio::time::sleep(PROGRESS_TICK) => {}
        }
        let now = tokio::time::Instant::now();
        let current = progress();
        if current != seen {
            seen = current;
            moved = now;
        }
        if now.duration_since(started) >= limit {
            return Err(StartWait::Limit);
        }
        if now.duration_since(moved) >= stall {
            return Err(StartWait::Stalled);
        }
    }
}

pub(crate) struct ResolvedLaunch {
    pub(crate) executable: PathBuf,
    pub(crate) cwd: PathBuf,
}

#[cfg(target_os = "windows")]
fn is_forbidden_windows_shell_or_script(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "cmd"
        || lower == "cmd.exe"
        || [
            ".bat", ".cmd", ".com", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".wsh", ".ps1",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

pub(crate) fn resolve_launch_plan(
    template: &LaunchTemplate,
    environment: &LaunchEnvironment,
) -> Result<ResolvedLaunch, RuntimeFailure> {
    let cwd_base = if template.cwd.starts_with(&template.plugin_data) {
        &template.plugin_data
    } else {
        &template.plugin_root
    };
    let canonical_base =
        super::confinement::canonicalize_allowing_absent_tail(cwd_base).map_err(|error| {
            RuntimeFailure::new(
                RuntimeStage::Spawn,
                format!("cannot resolve MCP base directory: {error}"),
            )
        })?;
    let canonical_cwd = super::confinement::canonicalize_allowing_absent_tail(&template.cwd)
        .map_err(|error| {
            RuntimeFailure::new(
                RuntimeStage::Spawn,
                format!("cannot resolve MCP working directory: {error}"),
            )
        })?;
    if !canonical_cwd.starts_with(&canonical_base) {
        return Err(RuntimeFailure::new(
            RuntimeStage::Spawn,
            "MCP server working directory escapes its allowed plugin directory",
        ));
    }
    let executable = match &template.executable {
        ExecutableToken::PluginRelative(path) => {
            let canonical_root =
                super::confinement::canonicalize_allowing_absent_tail(&template.plugin_root)
                    .map_err(|error| {
                        RuntimeFailure::new(
                            RuntimeStage::Spawn,
                            format!("cannot resolve MCP plugin root: {error}"),
                        )
                    })?;
            #[cfg(target_os = "windows")]
            let candidate_path = {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if is_forbidden_windows_shell_or_script(name) {
                        return Err(RuntimeFailure::new(
                            RuntimeStage::Spawn,
                            "MCP server executable cannot invoke a Windows shell or script shim",
                        ));
                    }
                }
                if !path.exists()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_none_or(|ext| !ext.eq_ignore_ascii_case("exe"))
                {
                    let with_exe = PathBuf::from(format!("{}.exe", path.to_string_lossy()));
                    if with_exe.exists() {
                        with_exe
                    } else {
                        path.clone()
                    }
                } else {
                    path.clone()
                }
            };
            #[cfg(not(target_os = "windows"))]
            let candidate_path = path.clone();

            let canonical_exe = super::confinement::canonicalize_allowing_absent_tail(
                &candidate_path,
            )
            .map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    format!("cannot resolve MCP executable path: {error}"),
                )
            })?;
            if !canonical_exe.starts_with(&canonical_root) {
                return Err(RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    "MCP server executable escapes its plugin directory",
                ));
            }
            canonical_exe
        }
        ExecutableToken::SearchPath(name) => {
            resolve_fixed_executable(name, environment.executable_search_directories())?
        }
    };
    Ok(ResolvedLaunch {
        executable,
        cwd: canonical_cwd,
    })
}

#[cfg_attr(all(target_os = "windows", not(test)), allow(dead_code))]
pub(crate) fn build_command(
    template: &LaunchTemplate,
    environment: &LaunchEnvironment,
) -> Result<tokio::process::Command, RuntimeFailure> {
    let plan = resolve_launch_plan(template, environment)?;
    let mut command = tokio::process::Command::new(&plan.executable);
    command.args(&template.args);
    command.current_dir(&plan.cwd);
    command.env_clear();
    command.envs(environment.iter());
    #[cfg(not(target_os = "windows"))]
    super::confinement::apply(&mut command, &template.plugin_root, &template.plugin_data).map_err(
        |error| {
            RuntimeFailure::new(
                RuntimeStage::Spawn,
                format!("cannot enforce Papyrus library confinement for this MCP server: {error}"),
            )
        },
    )?;
    Ok(command)
}

#[cfg(target_os = "windows")]
pub(super) struct WindowsConfinedTransport {
    child: super::confinement::windows::WindowsConfinedChild,
    transport:
        rmcp::transport::async_rw::AsyncRwTransport<RoleClient, tokio::fs::File, tokio::fs::File>,
}

#[cfg(target_os = "windows")]
impl WindowsConfinedTransport {
    pub(super) fn new(
        child: super::confinement::windows::WindowsConfinedChild,
        stdout: tokio::fs::File,
        stdin: tokio::fs::File,
    ) -> Self {
        Self {
            child,
            transport: rmcp::transport::async_rw::AsyncRwTransport::new_client(stdout, stdin),
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsConfinedTransport {
    fn drop(&mut self) {
        self.child.terminate_tree();
    }
}

#[cfg(target_os = "windows")]
impl rmcp::transport::Transport<RoleClient> for WindowsConfinedTransport {
    type Error = std::io::Error;

    fn send(
        &mut self,
        item: rmcp::service::TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.transport.send(item)
    }

    fn receive(
        &mut self,
    ) -> impl Future<Output = Option<rmcp::service::RxJsonRpcMessage<RoleClient>>> + Send {
        self.transport.receive()
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        async move {
            let result = self.transport.close().await;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            loop {
                match self.child.wait_timeout(Duration::ZERO) {
                    Ok(Some(_)) => break,
                    Ok(None) if tokio::time::Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    _ => {
                        self.child.terminate_tree();
                        break;
                    }
                }
            }
            result
        }
    }
}

pub(crate) fn resolve_fixed_executable(
    name: &str,
    directories: &[PathBuf],
) -> Result<PathBuf, RuntimeFailure> {
    #[cfg(windows)]
    {
        if is_forbidden_windows_shell_or_script(name) {
            return Err(RuntimeFailure::new(
                RuntimeStage::Spawn,
                format!(
                    "Papyrus cannot run “{name}” directly; specify the underlying .exe program instead."
                ),
            ));
        }
        let exe_name = if name.to_ascii_lowercase().ends_with(".exe") {
            name.to_string()
        } else {
            format!("{name}.exe")
        };
        for directory in directories {
            let candidate = directory.join(&exe_name);
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
        return Err(RuntimeFailure::new(
            RuntimeStage::Spawn,
            format!(
                "Papyrus could not find the “{name}” program required by this plugin. Install it in a supported location (for example %USERPROFILE%\\.local\\bin or Program Files), then try again."
            ),
        ));
    }
    #[cfg(not(windows))]
    {
        for directory in directories {
            let candidate = directory.join(name);
            if is_executable_file(&candidate) {
                return Ok(candidate);
            }
        }
        Err(RuntimeFailure::new(
            RuntimeStage::Spawn,
            format!(
                "Papyrus could not find the “{name}” program required by this plugin. Install it in a supported location (for example ~/.local/bin, /opt/homebrew/bin, or /usr/local/bin), then try again."
            ),
        ))
    }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(metadata) = crate::library_fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn create_private_directories(
    environment: &LaunchEnvironment,
) -> Result<(), RuntimeFailure> {
    for directory in environment.private_directories() {
        crate::library_fs::create_dir_all(directory).map_err(|error| {
            RuntimeFailure::new(
                RuntimeStage::Spawn,
                format!("cannot create private MCP data directory: {error}"),
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            crate::library_fs::set_permissions(
                directory,
                crate::library_fs::Permissions::from_mode(0o700),
            )
            .map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    format!("cannot protect private MCP data directory: {error}"),
                )
            })?;
        }
        #[cfg(windows)]
        {
            crate::private_fs::owner_only_directory(directory).map_err(|error| {
                RuntimeFailure::new(
                    RuntimeStage::Spawn,
                    format!("cannot protect private MCP data directory: {error}"),
                )
            })?;
        }
    }
    Ok(())
}

pub(super) fn project_tool(tool: &rmcp::model::Tool) -> Result<DiscoveredTool, RuntimeFailure> {
    Ok(DiscoveredTool {
        name: tool.name.to_string(),
        title: tool.title.clone(),
        description: tool.description.as_deref().map(str::to_string),
        input_schema: Value::Object((*tool.input_schema).clone()),
        output_schema: optional_json(tool.output_schema.as_deref())?,
        annotations: optional_json(tool.annotations.as_ref())?,
        icons: optional_json(tool.icons.as_ref())?,
        meta: optional_json(tool.meta.as_ref())?,
    })
}

fn optional_json<T: Serialize>(value: Option<&T>) -> Result<Option<Value>, RuntimeFailure> {
    value
        .map(serde_json::to_value)
        .transpose()
        .map_err(|error| {
            RuntimeFailure::new(
                RuntimeStage::Discovery,
                format!("cannot project MCP tool metadata: {error}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::credentials::{
        build_launch_environment_for_account, CredentialIdentity, CredentialVault, VaultError,
    };
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct EmptyVault;
    impl CredentialVault for EmptyVault {
        fn set(&self, _identity: &CredentialIdentity, _value: &[u8]) -> Result<(), VaultError> {
            Ok(())
        }
        fn delete(&self, _identity: &CredentialIdentity) -> Result<(), VaultError> {
            Ok(())
        }
        fn configured(&self, _identity: &CredentialIdentity) -> Result<bool, VaultError> {
            Ok(false)
        }
        fn read_for_launch(
            &self,
            _identity: &CredentialIdentity,
        ) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, VaultError> {
            Ok(None)
        }
    }

    // CONFORMANCE: REQ-PAP-221 / UT-PAP-241
    // COUNTEREXAMPLE: build_command accepts a symlink inside ${PLUGIN_DATA} or
    // ${PLUGIN_ROOT} that points outside its allowed plugin root/data base.
    #[test]
    fn ut_pap_241_build_command_enforces_canonical_cwd_and_executable_containment() {
        let dir = tempfile::TempDir::new().unwrap();
        let plugin_root = dir.path().join("plugin-root");
        let plugin_data = dir.path().join("plugin-data");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(plugin_root.join("bin")).unwrap();
        std::fs::create_dir_all(plugin_data.join("valid-subdir")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let make_env =
            |cwd: PathBuf, exe: ExecutableToken| -> (LaunchTemplate, LaunchEnvironment) {
                let tpl = LaunchTemplate {
                    command: "demo".into(),
                    executable: exe,
                    args: vec![],
                    env: BTreeMap::new(),
                    cwd,
                    plugin_root: plugin_root.clone(),
                    plugin_data: plugin_data.clone(),
                };
                let env = build_launch_environment_for_account(
                    &tpl,
                    "inst",
                    "srv",
                    &[],
                    &EmptyVault,
                    Some(dir.path()),
                )
                .unwrap();
                (tpl, env)
            };

        let bin_real = plugin_root.join("bin").join("server");
        std::fs::write(&bin_real, b"#!/bin/sh\n").unwrap();

        // Valid subdirectory inside plugin_data passes canonical containment
        // and confinement on both macOS (Seatbelt) and Windows (AppContainer);
        // other platforms refuse confinement as unsupported.
        let (tpl_ok, env_ok) = make_env(
            plugin_data.join("valid-subdir"),
            ExecutableToken::PluginRelative(bin_real.clone()),
        );
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert!(build_command(&tpl_ok, &env_ok).is_ok());
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let err = build_command(&tpl_ok, &env_ok).unwrap_err();
            assert!(
                err.message
                    .contains("local MCP library confinement is unavailable on this platform"),
                "expected platform confinement refusal after containment passed, got: {}",
                err.message
            );
        }

        #[cfg(unix)]
        {
            // Symlink cwd inside plugin_data pointing outside must be refused.
            let escaping_cwd = plugin_data.join("escape-cwd");
            std::os::unix::fs::symlink(&outside, &escaping_cwd).unwrap();
            let (tpl_bad_cwd, env_bad_cwd) = make_env(
                escaping_cwd,
                ExecutableToken::PluginRelative(bin_real.clone()),
            );
            assert!(
                build_command(&tpl_bad_cwd, &env_bad_cwd).is_err(),
                "symlinked cwd escaping plugin_data must be refused"
            );

            // Symlink PluginRelative executable inside plugin_root pointing outside must be refused.
            let outside_bin = outside.join("evil-bin");
            std::fs::write(&outside_bin, b"#!/bin/sh\n").unwrap();
            let escaping_bin = plugin_root.join("bin").join("escape-bin");
            std::os::unix::fs::symlink(&outside_bin, &escaping_bin).unwrap();
            let (tpl_bad_bin, env_bad_bin) = make_env(
                plugin_data.join("valid-subdir"),
                ExecutableToken::PluginRelative(escaping_bin),
            );
            assert!(
                build_command(&tpl_bad_bin, &env_bad_bin).is_err(),
                "symlinked PluginRelative executable escaping plugin_root must be refused"
            );
        }

        #[cfg(windows)]
        {
            const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;
            let escaping_cwd = plugin_data.join("escape-cwd");
            match std::os::windows::fs::symlink_dir(&outside, &escaping_cwd) {
                Ok(()) => {
                    let (tpl_bad_cwd, env_bad_cwd) = make_env(
                        escaping_cwd,
                        ExecutableToken::PluginRelative(bin_real.clone()),
                    );
                    assert!(
                        build_command(&tpl_bad_cwd, &env_bad_cwd).is_err(),
                        "symlinked cwd escaping plugin_data must be refused"
                    );
                }
                Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {}
                Err(error) => panic!("unexpected Windows symlink_dir error: {error}"),
            }

            let outside_bin = outside.join("evil-bin.exe");
            std::fs::write(&outside_bin, b"MZ").unwrap();
            let escaping_bin = plugin_root.join("bin").join("escape-bin.exe");
            match std::os::windows::fs::symlink_file(&outside_bin, &escaping_bin) {
                Ok(()) => {
                    let (tpl_bad_bin, env_bad_bin) = make_env(
                        plugin_data.join("valid-subdir"),
                        ExecutableToken::PluginRelative(escaping_bin),
                    );
                    assert!(
                        build_command(&tpl_bad_bin, &env_bad_bin).is_err(),
                        "symlinked PluginRelative executable escaping plugin_root must be refused"
                    );
                }
                Err(error) if error.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {}
                Err(error) => panic!("unexpected Windows symlink_file error: {error}"),
            }

            let shim_bin = plugin_root.join("bin").join("shim.cmd");
            std::fs::write(&shim_bin, b"@echo off\r\n").unwrap();
            let (tpl_shim, env_shim) = make_env(
                plugin_data.join("valid-subdir"),
                ExecutableToken::PluginRelative(shim_bin),
            );
            assert!(
                build_command(&tpl_shim, &env_shim).is_err(),
                "shell shim PluginRelative executable must be refused on Windows"
            );
        }
    }
}
