//! DET-PAP-440 (issue #1756): start the `papyrus-script` helper for one call,
//! answer its calls through the tool loop, and turn how it ended into the
//! tool result. Dropping the run future kills the helper (Stop, REQ-PAP-431).

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

use super::protocol::{self, FailureKind, FromHelper, Limits, ToHelper, PROTOCOL_VERSION};
use super::ScriptOutcome;

/// Default slack above the child's cumulative `cpu_seconds` before the parent
/// watchdog terminates an unresponsive child (issue #2011).
const DEFAULT_WATCHDOG_GRACE: Duration = Duration::from_secs(5);

/// What a failure message keeps of the helper's standard error.
const STDERR_TAIL: usize = 4096;

/// Maximum single JSON line read from the helper channel (64 MiB, issue #1855).
const MAX_HELPER_LINE_BYTES: usize = 64 << 20;

/// The server side of a script's calls: one call at a time, in order.
#[async_trait::async_trait]
pub trait ScriptHost: Send {
    /// The tool's text result, or its error text without `error: `.
    async fn call(
        &mut self,
        function: &str,
        arguments: Map<String, Value>,
    ) -> Result<String, String>;
}

/// Run `script` in a fresh helper. Never fails: every way it can end is an
/// outcome the model reads.
pub async fn run(
    executable: &Path,
    script: &str,
    functions: &[String],
    host: &mut dyn ScriptHost,
) -> ScriptOutcome {
    run_observed(executable, script, functions, super::LIMITS, host, |_| {}).await
}

/// `run`, with explicit limits and a callback that learns the helper's pid
/// (for tests that check the process is gone).
pub async fn run_observed(
    executable: &Path,
    script: &str,
    functions: &[String],
    limits: Limits,
    host: &mut dyn ScriptHost,
    spawned: impl FnOnce(u32),
) -> ScriptOutcome {
    run_observed_with_grace(
        executable,
        script,
        functions,
        limits,
        DEFAULT_WATCHDOG_GRACE,
        host,
        spawned,
    )
    .await
}

pub(crate) async fn run_observed_with_grace(
    executable: &Path,
    script: &str,
    functions: &[String],
    limits: Limits,
    watchdog_grace: Duration,
    host: &mut dyn ScriptHost,
    spawned: impl FnOnce(u32),
) -> ScriptOutcome {
    let mut child = match Command::new(executable)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return ScriptOutcome::failed(
                FailureKind::Protocol,
                format!("the script helper could not be started: {error}"),
            );
        }
    };
    if let Some(pid) = child.id() {
        spawned(pid);
    }
    let stderr = drain_stderr(&mut child);
    #[cfg(target_os = "windows")]
    let _job = match windows_job::attach(&child) {
        Ok(job) => job,
        Err(reason) => return finish_broken(child, stderr, reason).await,
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return finish_broken(child, stderr, "the script helper has no channel".into()).await;
    };
    let mut reader = BufReader::new(stdout);

    let start = ToHelper::Start {
        protocol: PROTOCOL_VERSION,
        script: script.to_string(),
        functions: functions.to_vec(),
        limits,
    };
    if write(&mut stdin, &start).await.is_err() {
        return finish_broken(child, stderr, "the script helper closed its input".into()).await;
    }
    let compute_budget = Duration::from_secs(limits.cpu_seconds).saturating_add(watchdog_grace);
    let mut compute_elapsed = Duration::ZERO;
    let mut expected: u64 = 1;
    loop {
        let remaining_wait = compute_budget.saturating_sub(compute_elapsed);
        if remaining_wait.is_zero() {
            return finish_timed_out(child, stderr, limits.cpu_seconds).await;
        }
        let wait_started = Instant::now();
        let line_result = tokio::time::timeout(
            remaining_wait,
            read_bounded_line(&mut reader, MAX_HELPER_LINE_BYTES),
        )
        .await;
        compute_elapsed = compute_elapsed.saturating_add(wait_started.elapsed());
        let line = match line_result {
            Err(_) => return finish_timed_out(child, stderr, limits.cpu_seconds).await,
            Ok(Ok(Some(Ok(line)))) => line,
            Ok(Ok(Some(Err(reason)))) => return finish_broken(child, stderr, reason).await,
            Ok(Ok(None)) => {
                return finish_broken(
                    child,
                    stderr,
                    "the script helper ended without a result".into(),
                )
                .await;
            }
            Ok(Err(error)) => {
                return finish_broken(
                    child,
                    stderr,
                    format!("reading the script helper failed: {error}"),
                )
                .await;
            }
        };
        match protocol::decode::<FromHelper>(&line) {
            Ok(FromHelper::Call {
                id,
                function,
                arguments,
            }) if id == expected => {
                expected += 1;
                let answer = match host.call(&function, arguments).await {
                    Ok(value) => ToHelper::Result { id, value },
                    Err(message) => ToHelper::Error { id, message },
                };
                if write(&mut stdin, &answer).await.is_err() {
                    return finish_broken(
                        child,
                        stderr,
                        "the script helper closed its input".into(),
                    )
                    .await;
                }
            }
            Ok(FromHelper::Call { id, .. }) => {
                let _ = child.kill().await;
                return with_stderr(
                    ScriptOutcome::failed(
                        FailureKind::Protocol,
                        format!("the script helper sent call {id} where call {expected} was due"),
                    ),
                    &stderr,
                );
            }
            Ok(FromHelper::Finished { value, output }) => {
                let _ = child.wait().await;
                return ScriptOutcome::Finished { value, output };
            }
            Ok(FromHelper::Failed {
                kind,
                message,
                output,
            }) => {
                let _ = child.wait().await;
                let mut stderr = stderr;
                stderr.settle().await;
                return with_stderr(
                    ScriptOutcome::Failed {
                        kind,
                        message,
                        output,
                    },
                    &stderr,
                );
            }
            Err(error) => {
                let _ = child.kill().await;
                return with_stderr(
                    ScriptOutcome::failed(
                        FailureKind::Protocol,
                        format!("the script helper sent something unexpected: {error}"),
                    ),
                    &stderr,
                );
            }
        }
    }
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<Result<String, String>>> {
    let mut bytes = Vec::new();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(newline) = chunk.iter().position(|&b| b == b'\n') {
            let take_len = newline + 1;
            if bytes.len().saturating_add(take_len) > max_bytes {
                reader.consume(take_len);
                return Ok(Some(Err(format!(
                    "the script helper sent a message larger than {} MiB",
                    max_bytes >> 20
                ))));
            }
            bytes.extend_from_slice(&chunk[..take_len]);
            reader.consume(take_len);
            break;
        }
        let len = chunk.len();
        if bytes.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Ok(Some(Err(format!(
                "the script helper sent a message larger than {} MiB",
                max_bytes >> 20
            ))));
        }
        bytes.extend_from_slice(chunk);
        reader.consume(len);
    }
    if bytes.ends_with(b"\n") {
        bytes.pop();
        if bytes.ends_with(b"\r") {
            bytes.pop();
        }
    }
    match String::from_utf8(bytes) {
        Ok(line) => Ok(Some(Ok(line))),
        Err(_) => Ok(Some(Err(
            "the script helper sent non-UTF-8 output".to_string()
        ))),
    }
}

async fn write(stdin: &mut ChildStdin, message: &ToHelper) -> std::io::Result<()> {
    stdin
        .write_all(protocol::encode(message).as_bytes())
        .await?;
    stdin.flush().await
}

/// Keep the last `STDERR_TAIL` bytes the helper writes to standard error.
fn drain_stderr(child: &mut Child) -> Stderr {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let mut done = None;
    if let Some(mut stderr) = child.stderr.take() {
        let tail = tail.clone();
        done = Some(tokio::spawn(async move {
            let mut buffer = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut buffer).await {
                if read == 0 {
                    break;
                }
                let mut tail = tail.lock().unwrap();
                tail.extend_from_slice(&buffer[..read]);
                let excess = tail.len().saturating_sub(STDERR_TAIL);
                tail.drain(..excess);
            }
        }));
    }
    Stderr { tail, done }
}

/// The helper's standard error as it is being collected.
struct Stderr {
    tail: Arc<Mutex<Vec<u8>>>,
    done: Option<tokio::task::JoinHandle<()>>,
}

impl Stderr {
    /// After the helper exited: let the collector read to the end of the pipe.
    /// Bounded, because a process the helper started could hold the pipe open.
    async fn settle(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), done).await;
        }
    }
}

/// The helper exceeded the parent compute-only watchdog budget: kill it and
/// return a `Time` failure without counting host tool waits.
async fn finish_timed_out(mut child: Child, mut stderr: Stderr, cpu_seconds: u64) -> ScriptOutcome {
    let _ = child.start_kill();
    let _ = child.wait().await;
    stderr.settle().await;
    with_stderr(
        ScriptOutcome::failed(
            FailureKind::Time,
            format!("the helper exceeded its {cpu_seconds}s cumulative compute budget"),
        ),
        &stderr,
    )
}

#[cfg(target_os = "windows")]
mod windows_job {
    use std::ffi::c_void;
    use tokio::process::Child;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_ACTIVE_PROCESS: u32 = 0x0000_0008;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(
            job: isize,
            info_class: u32,
            info: *const c_void,
            length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn CloseHandle(object: isize) -> i32;
    }

    pub(super) struct JobGuard(isize);

    impl Drop for JobGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` is an owned Job Object handle created by `CreateJobObjectW`.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub(super) fn attach(child: &Child) -> Result<JobGuard, String> {
        let Some(process_handle) = child.raw_handle() else {
            return Err("script helper handle unavailable for job assignment".into());
        };
        // SAFETY: `CreateJobObjectW`, `SetInformationJobObject`, and `AssignProcessToJobObject`
        // receive valid stack buffers and live kernel handles; `JobGuard` owns and closes `job`.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job == 0 {
                return Err(format!(
                    "CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let guard = JobGuard(job);
            let mut info = JobObjectExtendedLimitInformation::default();
            info.basic_limit_information.limit_flags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            info.basic_limit_information.active_process_limit = 1;
            let ok = SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&raw const info).cast(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
            if ok == 0 {
                return Err(format!(
                    "SetInformationJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if AssignProcessToJobObject(job, process_handle as isize) == 0 {
                return Err(format!(
                    "AssignProcessToJobObject failed: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(guard)
        }
    }
}

/// The helper broke off: end it, and say why as well as its exit tells.
async fn finish_broken(mut child: Child, mut stderr: Stderr, reason: String) -> ScriptOutcome {
    // A helper that already exited is reaped; one that still runs is ended.
    let status = match child.try_wait() {
        Ok(Some(status)) => Some(status),
        _ => {
            let _ = child.start_kill();
            child.wait().await.ok()
        }
    };
    let out_of_memory = status
        .and_then(|status| status.code())
        .is_some_and(|code| code == monty_types::OOM_EXIT_CODE);
    let outcome = if out_of_memory {
        ScriptOutcome::failed(
            FailureKind::Memory,
            format!(
                "the script used more than {} MiB",
                super::LIMITS.memory_bytes >> 20
            ),
        )
    } else {
        let status = status.map_or_else(|| "unknown".to_string(), |status| status.to_string());
        ScriptOutcome::failed(
            FailureKind::Protocol,
            format!("{reason} (exit status: {status})"),
        )
    };
    stderr.settle().await;
    with_stderr(outcome, &stderr)
}

fn with_stderr(outcome: ScriptOutcome, stderr: &Stderr) -> ScriptOutcome {
    let tail = String::from_utf8_lossy(&stderr.tail.lock().unwrap())
        .trim()
        .to_string();
    match outcome {
        ScriptOutcome::Failed {
            kind,
            mut message,
            output,
        } if !tail.is_empty() => {
            message.push_str("\nHelper diagnostics: ");
            message.push_str(&tail);
            ScriptOutcome::Failed {
                kind,
                message,
                output,
            }
        }
        other => other,
    }
}
