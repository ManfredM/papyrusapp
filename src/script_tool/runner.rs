//! DET-PAP-440 (issue #1756): start the `papyrus-script` helper for one call,
//! answer its calls through the tool loop, and turn how it ended into the
//! tool result. Dropping the run future kills the helper (Stop, REQ-PAP-431).

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

use super::protocol::{self, FailureKind, FromHelper, Limits, ToHelper, PROTOCOL_VERSION};
use super::ScriptOutcome;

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
            )
        }
    };
    if let Some(pid) = child.id() {
        spawned(pid);
    }
    let stderr = drain_stderr(&mut child);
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
    let mut expected: u64 = 1;
    loop {
        let line = match read_bounded_line(&mut reader, MAX_HELPER_LINE_BYTES).await {
            Ok(Some(Ok(line))) => line,
            Ok(Some(Err(reason))) => return finish_broken(child, stderr, reason).await,
            Ok(None) => {
                return finish_broken(
                    child,
                    stderr,
                    "the script helper ended without a result".into(),
                )
                .await
            }
            Err(error) => {
                return finish_broken(
                    child,
                    stderr,
                    format!("reading the script helper failed: {error}"),
                )
                .await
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
