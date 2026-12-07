//! IT-PAP-368 / IT-PAP-369 (issue #1756): the real `papyrus-script` helper,
//! built by Cargo into the target directory, driven through the runner.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio::sync::oneshot;

use super::runner::run_observed;
use super::*;

fn helper() -> PathBuf {
    use_built_helper()
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// Wait, bounded, until the process is gone. Tokio reaps a killed child it
/// no longer owns in the background; this observes that, never a fixed sleep.
async fn gone(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !alive(pid) {
            return true;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(20)).await; // sleep-ok: polling interval of a bounded wait for an OS state
    }
    false
}

/// Answers the first call and signals it; every later call never returns.
struct Barrier {
    reached: Option<oneshot::Sender<()>>,
    answer_first: bool,
}

#[async_trait::async_trait]
impl ScriptHost for Barrier {
    async fn call(&mut self, _: &str, _: Map<String, Value>) -> Result<String, String> {
        if let Some(reached) = self.reached.take() {
            let _ = reached.send(());
            if self.answer_first {
                return Ok("first".into());
            }
        }
        std::future::pending().await
    }
}

struct Nobody;

#[async_trait::async_trait]
impl ScriptHost for Nobody {
    async fn call(&mut self, function: &str, _: Map<String, Value>) -> Result<String, String> {
        Err(format!("{function} was not expected"))
    }
}

#[tokio::test]
async fn it_pap_368_drop_kills_the_helper() {
    // CONFORMANCE: REQ-PAP-431 / IT-PAP-368
    // COUNTEREXAMPLE: a helper that keeps computing or keeps waiting for an
    // answer after the turn that started it was stopped.
    let exe = helper();
    for (script, answer_first) in [
        // Computing: the first call proves the script runs, then it loops.
        ("get_outline()\nwhile True:\n    pass", true),
        // Waiting: the call is never answered.
        ("get_outline()", false),
    ] {
        let (reached_tx, reached_rx) = oneshot::channel();
        let (pid_tx, pid_rx) = std::sync::mpsc::channel();
        let mut host = Barrier {
            reached: Some(reached_tx),
            answer_first,
        };
        let functions = vec!["get_outline".to_string()];
        {
            let run = run_observed(&exe, script, &functions, LIMITS, &mut host, move |pid| {
                pid_tx.send(pid).unwrap()
            });
            tokio::pin!(run);
            tokio::select! {
                outcome = &mut run => panic!("the script ended by itself: {outcome:?}"),
                reached = reached_rx => reached.unwrap(),
            }
            // While computing, give the answer time to arrive at the helper.
            if answer_first {
                let more = tokio::time::timeout(Duration::from_millis(200), &mut run).await;
                assert!(more.is_err(), "the loop must not end: {more:?}");
            }
            // Leaving this block drops the run, as the chat route drops the
            // turn on Stop.
        }
        let pid = pid_rx.recv().unwrap();
        assert!(
            gone(pid).await,
            "{script:?}: helper {pid} still exists after the drop"
        );
    }
}

#[tokio::test]
async fn it_pap_369_memory_and_broken_helper() {
    // CONFORMANCE: REQ-PAP-431 / IT-PAP-369
    // COUNTEREXAMPLE: a script that exhausts memory takes the server's call
    // with it or returns nothing; a missing or misbehaving helper hangs the
    // turn or reports success.
    let exe = helper();
    let mut pids = Vec::new();
    let outcome = run_observed(
        &exe,
        "parts = []\nwhile True:\n    parts.append('x' * 1000000)",
        &[],
        LIMITS,
        &mut Nobody,
        |pid| pids.push(pid),
    )
    .await;
    match &outcome {
        ScriptOutcome::Failed { kind, .. } => assert_eq!(*kind, FailureKind::Memory, "{outcome:?}"),
        other => panic!("not a failure: {other:?}"),
    }
    assert!(
        outcome
            .tool_text()
            .starts_with("error: the script ran out of memory (256 MiB)\n"),
        "{}",
        outcome.tool_text()
    );

    let missing = run(
        std::path::Path::new("/nonexistent/papyrus-script"),
        "1",
        &[],
        &mut Nobody,
    )
    .await;
    match &missing {
        ScriptOutcome::Failed { kind, message, .. } => {
            assert_eq!(*kind, FailureKind::Protocol);
            assert!(message.contains("could not be started"), "{message}");
        }
        other => panic!("not a failure: {other:?}"),
    }

    {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        for (name, body, expected) in [
            (
                "exits",
                "#!/bin/sh\nread start\necho 'gone' >&2\nexit 3\n",
                "ended without a result",
            ),
            (
                "wrong-id",
                "#!/bin/sh\nread start\necho '{\"type\":\"call\",\"id\":7,\"function\":\"get_outline\",\"arguments\":{}}'\nexec sleep 30\n",
                "sent call 7 where call 1 was due",
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            let mut pid = None;
            let outcome = run_observed(
                &path,
                "get_outline()",
                &["get_outline".to_string()],
                LIMITS,
                &mut Nobody,
                |spawned| pid = Some(spawned),
            )
            .await;
            match &outcome {
                ScriptOutcome::Failed { kind, message, .. } => {
                    assert_eq!(*kind, FailureKind::Protocol, "{name}");
                    assert!(message.contains(expected), "{name}: {message}");
                    if name == "exits" {
                        assert!(message.contains("Helper diagnostics: gone"), "{message}");
                    }
                }
                other => panic!("{name}: not a failure: {other:?}"),
            }
            assert!(
                outcome
                    .tool_text()
                    .starts_with("error: the script helper stopped unexpectedly\n")
            );
            assert!(
                gone(pid.unwrap()).await,
                "{name}: the helper is still there"
            );
        }
        for pid in pids {
            assert!(
                gone(pid).await,
                "the memory-exhausted helper is still there"
            );
        }
    }
}

#[tokio::test]
async fn it_pap_369_parent_compute_watchdog_and_seatbelt_confinement() {
    // CONFORMANCE: REQ-PAP-430 / IT-PAP-369
    // COUNTEREXAMPLE: a stalled helper hangs the runner indefinitely past cpu_seconds + grace,
    // a slow host call is killed by a wall-clock timeout, or papyrus-script runs with (allow default).
    let bin_src = include_str!("../bin/papyrus-script.rs");
    assert!(
        bin_src.contains("(deny default)"),
        "papyrus-script macOS Seatbelt profile must start with (deny default)"
    );
    assert!(
        !bin_src.contains("(allow default)"),
        "papyrus-script macOS Seatbelt profile must never use (allow default)"
    );
    assert!(
        bin_src.contains("SetProcessMitigationPolicy"),
        "papyrus-script Windows entry must harden the process with SetProcessMitigationPolicy"
    );
    let runner_src = include_str!("runner.rs");
    assert!(
        runner_src.contains("CreateJobObjectW")
            && runner_src.contains("JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE"),
        "script_tool::runner must confine Windows helpers inside a kill-on-close Job Object"
    );

    // 1. Real papyrus-script binary under strict (deny default) macOS Seatbelt:
    // executes Python + host calls cleanly, ignores slow host wait in watchdog,
    // and rejects host file/OS access.
    let exe = helper();
    struct SlowHost {
        calls: usize,
        delay: Duration,
    }
    #[async_trait::async_trait]
    impl ScriptHost for SlowHost {
        async fn call(&mut self, _: &str, _: Map<String, Value>) -> Result<String, String> {
            self.calls += 1;
            tokio::time::sleep(self.delay).await;
            Ok(format!("ans-{}", self.calls))
        }
    }
    let mut slow_host = SlowHost {
        calls: 0,
        delay: Duration::from_millis(300),
    };
    let ok = super::runner::run_observed_with_grace(
        &exe,
        "a = get_outline()\nb = get_outline()\na + ':' + b",
        &["get_outline".to_string()],
        Limits {
            cpu_seconds: 1,
            ..LIMITS
        },
        Duration::from_millis(250),
        &mut slow_host,
        |_| {},
    )
    .await;
    // Wait: set cpu_seconds: 1 so Monty runs Python; use total host sleep (2 * 300ms = 600ms) > watchdog_grace (250ms),
    // and verify even larger host delay (> cpu_seconds + grace = 1250ms) succeeds below!
    assert_eq!(
        ok,
        ScriptOutcome::Finished {
            value: serde_json::json!("ans-1:ans-2"),
            output: String::new(),
        }
    );

    let mut very_slow_host = SlowHost {
        calls: 0,
        delay: Duration::from_millis(750),
    };
    let ok_slow = super::runner::run_observed_with_grace(
        &exe,
        "a = get_outline()\nb = get_outline()\na + ':' + b",
        &["get_outline".to_string()],
        Limits {
            cpu_seconds: 1,
            ..LIMITS
        },
        Duration::from_millis(200),
        &mut very_slow_host,
        |_| {},
    )
    .await;
    assert_eq!(
        ok_slow,
        ScriptOutcome::Finished {
            value: serde_json::json!("ans-1:ans-2"),
            output: String::new(),
        },
        "host wait exceeding cpu_seconds + watchdog_grace (1500ms > 1200ms) must succeed"
    );

    let denied_fs =
        run_observed(&exe, "open('/etc/hosts')", &[], LIMITS, &mut Nobody, |_| {}).await;
    match &denied_fs {
        ScriptOutcome::Failed { kind, .. } => assert_eq!(*kind, FailureKind::Exception),
        other => panic!("expected Exception opening /etc/hosts, got {other:?}"),
    }

    // 2. Stalled helper is terminated by the parent compute-only watchdog even if it never exits or replies.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let stall_path = dir.path().join("stalls");
    std::fs::write(&stall_path, "#!/bin/sh\nread start\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&stall_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut stalled_pid = None;
    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        super::runner::run_observed_with_grace(
            &stall_path,
            "1 + 1",
            &[],
            Limits {
                cpu_seconds: 0,
                ..LIMITS
            },
            Duration::from_millis(200),
            &mut Nobody,
            |pid| stalled_pid = Some(pid),
        ),
    )
    .await
    .expect("parent compute-only watchdog must terminate a stalled helper within grace");
    match &outcome {
        ScriptOutcome::Failed { kind, .. } => {
            assert_eq!(*kind, FailureKind::Time, "{outcome:?}");
        }
        other => panic!("expected Time failure for stalled helper, got {other:?}"),
    }
    assert!(
        gone(stalled_pid.unwrap()).await,
        "stalled helper pid must be gone after watchdog kill"
    );
}

#[test]
fn ut_pap_1112_enabled_per_model() {
    // CONFORMANCE: REQ-PAP-430 / UT-PAP-1112
    // COUNTEREXAMPLE: a model offered run_script without a passing
    // qualification receipt, or a forced 0 that still offers it.
    let unqualified = "test/unqualified";
    for qualified in QUALIFIED_MODELS {
        assert!(enabled_with(None, qualified), "{qualified}");
        assert!(enabled_with(Some("1"), qualified));
        assert!(!enabled_with(Some("0"), qualified));
        assert!(enabled_with(Some("yes"), qualified));
    }
    assert!(!enabled_with(None, unqualified));
    assert!(enabled_with(Some("1"), unqualified));
    assert!(!enabled_with(Some("0"), unqualified));
    assert!(!enabled_with(Some("yes"), unqualified));

    // The override reaches offered_spec.
    let reading = vec![crate::llm::ToolSpec {
        name: "get_outline".into(),
        description: "Outline".into(),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }];
    {
        let _opt_in = OPT_IN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        helper();
        std::env::remove_var(OPT_IN_ENV);
        assert!(offered_spec(&reading, unqualified).is_none());
        // In this crate's tests an unset override counts as 0, even for a
        // qualified name a fixture model may share.
        if let Some(qualified) = QUALIFIED_MODELS.first() {
            assert!(!enabled_for(qualified));
        }
        std::env::set_var(OPT_IN_ENV, "1");
        let offered = offered_spec(&reading, unqualified).map(|spec| spec.name);
        std::env::set_var(OPT_IN_ENV, "0");
        let forced_off = offered_spec(&reading, unqualified);
        std::env::remove_var(OPT_IN_ENV);
        assert_eq!(offered.as_deref(), Some(TOOL));
        assert!(forced_off.is_none());
    }

    // Every qualified name has its passing receipt.
    let evidence = std::path::Path::new("docs/evidence/issue-1756-script-models");
    let receipts: Vec<Value> = std::fs::read_dir(evidence)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .map(|path| serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
                .collect()
        })
        .unwrap_or_default();
    for qualified in QUALIFIED_MODELS {
        assert!(
            receipts
                .iter()
                .any(|receipt| receipt["client_name"] == *qualified
                    && receipt["verdict"] == "passed"),
            "{qualified} has no passing receipt in {}",
            evidence.display()
        );
    }
}
