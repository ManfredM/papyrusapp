use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

use crate::plugins::credentials::{
    build_launch_environment, build_launch_environment_for_account, CredentialIdentity,
    CredentialVault, VaultError,
};
use crate::plugins::package::limits::MAX_MCP_TOOLS;

use super::{
    connection::{build_command, create_private_directories, resolve_fixed_executable},
    runtime::{SHUTDOWN_TIMEOUT, STARTUP_TIMEOUT},
    *,
};

struct EmptyVault;

impl CredentialVault for EmptyVault {
    fn set(&self, _: &CredentialIdentity, _: &[u8]) -> Result<(), VaultError> {
        unreachable!("no credential descriptor is used")
    }

    fn delete(&self, _: &CredentialIdentity) -> Result<(), VaultError> {
        unreachable!("no credential descriptor is used")
    }

    fn configured(&self, _: &CredentialIdentity) -> Result<bool, VaultError> {
        Ok(false)
    }

    fn read_for_launch(
        &self,
        _: &CredentialIdentity,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        Ok(None)
    }
}

struct FakeSession {
    tools: Vec<DiscoveredTool>,
    calls: AtomicUsize,
    return_tool_error: AtomicBool,
    fail_call: AtomicBool,
    crash_call: AtomicBool,
    close_count: AtomicUsize,
    block_close: AtomicBool,
    close_started: Semaphore,
    close_release: Semaphore,
    seen_arguments: Mutex<Vec<Value>>,
}

impl FakeSession {
    fn new(tools: Vec<DiscoveredTool>) -> Arc<Self> {
        Arc::new(Self {
            tools,
            calls: AtomicUsize::new(0),
            return_tool_error: AtomicBool::new(false),
            fail_call: AtomicBool::new(false),
            crash_call: AtomicBool::new(false),
            close_count: AtomicUsize::new(0),
            block_close: AtomicBool::new(false),
            close_started: Semaphore::new(0),
            close_release: Semaphore::new(0),
            seen_arguments: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl McpSession for FakeSession {
    fn tools(&self) -> &[DiscoveredTool] {
        &self.tools
    }

    async fn call_tool(
        &self,
        _: &str,
        arguments: &Value,
    ) -> Result<CallToolResult, RuntimeFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_arguments.lock().unwrap().push(arguments.clone());
        if self.crash_call.load(Ordering::SeqCst) {
            return Err(RuntimeFailure::new(
                RuntimeStage::Crash,
                "planted process crash",
            ));
        }
        if self.fail_call.load(Ordering::SeqCst) {
            return Err(RuntimeFailure::new(
                RuntimeStage::Call,
                "planted call failure",
            ));
        }
        if self.return_tool_error.load(Ordering::SeqCst) {
            Ok(CallToolResult::error(vec![ContentBlock::text(
                "result-error-sentinel",
            )]))
        } else {
            Ok(CallToolResult::structured(json!({
                "result": "result-success-sentinel"
            })))
        }
    }

    async fn close(&self, _: Duration) -> Result<(), RuntimeFailure> {
        self.close_count.fetch_add(1, Ordering::SeqCst);
        if self.block_close.load(Ordering::SeqCst) {
            self.close_started.add_permits(1);
            self.close_release.acquire().await.unwrap().forget();
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeConnector {
    outcomes: Mutex<VecDeque<Result<Arc<dyn McpSession>, RuntimeFailure>>>,
    connections: AtomicUsize,
}

impl FakeConnector {
    fn push_session(&self, session: Arc<dyn McpSession>) {
        self.outcomes.lock().unwrap().push_back(Ok(session));
    }

    fn push_failure(&self, stage: RuntimeStage) {
        self.outcomes.lock().unwrap().push_back(Err(RuntimeFailure {
            stage,
            message: format!("redacted {stage:?} failure"),
            exit_code: Some(17),
            signal: Some(9),
            retry_after: None,
        }));
    }
}

#[async_trait]
impl McpConnector for FakeConnector {
    async fn connect(
        &self,
        _: RuntimeLaunch,
        reporter: StateReporter,
    ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
        self.connections.fetch_add(1, Ordering::SeqCst);
        reporter(ConnectionPhase::Handshaking);
        reporter(ConnectionPhase::Discovering);
        self.outcomes
            .lock()
            .unwrap()
            .pop_front()
            .expect("fake connector outcome")
    }
}

fn tool(name: &str) -> DiscoveredTool {
    DiscoveredTool {
        name: name.to_string(),
        title: Some(format!("{name} title")),
        description: Some(format!("{name} description")),
        input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
        output_schema: Some(json!({"type": "object"})),
        annotations: Some(json!({"readOnlyHint": true})),
        icons: Some(json!([{"src": "data:image/svg+xml;base64,AA=="}])),
        meta: Some(json!({"sentinel": true})),
    }
}

fn template(plugin_data: std::path::PathBuf) -> LaunchTemplate {
    LaunchTemplate {
        command: "./bin/echo".to_string(),
        executable: ExecutableToken::PluginRelative(std::path::PathBuf::from("/bin/echo")),
        args: vec!["first arg".to_string(), ";literal".to_string()],
        env: BTreeMap::from([("VISIBLE".to_string(), "visible-value".to_string())]),
        cwd: std::path::PathBuf::from("/tmp"),
        plugin_root: std::path::PathBuf::from("/"),
        plugin_data,
    }
}

fn launch(server: &str, content: &str, generation: u64) -> RuntimeLaunch {
    let template = template(std::path::PathBuf::from(format!(
        "/tmp/plugin-data-{server}-{generation}"
    )));
    let environment = build_launch_environment(
        &template,
        "0123456789abcdef0123456789abcdef",
        server,
        &[],
        &EmptyVault,
    )
    .unwrap();
    RuntimeLaunch {
        installation_id: "0123456789abcdef0123456789abcdef".to_string(),
        server_id: server.to_string(),
        content_id: content.to_string(),
        generation,
        connection: super::RuntimeConnection::Stdio {
            template,
            environment,
        },
    }
}

/// CONFORMANCE: REQ-PAP-043 / UT-PAP-245
/// CONFORMANCE: REQ-PAP-216 / UT-PAP-245
/// COUNTEREXAMPLE: the maintained Springer publication tool is exposed under
/// the 65-byte name that Anthropic rejects, or bounding changes a short name,
/// drops digest bytes, emits foreign characters, or aliases readable prefixes.
#[tokio::test]
async fn ut_pap_245_external_tool_names_are_provider_neutral_and_bounded() {
    let connector = Arc::new(FakeConnector::default());
    connector.push_session(FakeSession::new(vec![tool("get_issue")]));
    connector.push_session(FakeSession::new(vec![tool("get_publication")]));
    connector.push_session(FakeSession::new(vec![tool(
        "lookup_publication_with_a_very_long_shared_prefix_alpha",
    )]));
    connector.push_session(FakeSession::new(vec![tool(
        "lookup_publication_with_a_very_long_shared_prefix_beta",
    )]));
    connector.push_session(FakeSession::new(vec![tool(
        "出版物を検索する――with punctuation and an intentionally long tail",
    )]));
    let supervisor = McpSupervisor::new(connector);

    supervisor
        .enable(launch("github", "short", 1))
        .await
        .unwrap();
    supervisor
        .enable(launch("springer_nature", "springer", 1))
        .await
        .unwrap();
    supervisor
        .enable(launch(
            "collision_prefix_that_is_shared_alpha",
            "collision-a",
            1,
        ))
        .await
        .unwrap();
    supervisor
        .enable(launch(
            "collision_prefix_that_is_shared_beta",
            "collision-b",
            1,
        ))
        .await
        .unwrap();
    supervisor
        .enable(launch("論文――springer nature server", "unicode", 1))
        .await
        .unwrap();

    let routes = supervisor.routes();
    let short = routes
        .iter()
        .find(|route| route.key.server_id == "github")
        .unwrap();
    assert_eq!(
        short.external_name,
        "mcp__0123456789ab__github__get_issue__2d26010ddab8"
    );

    let springer = routes
        .iter()
        .find(|route| route.key.server_id == "springer_nature")
        .unwrap();
    assert_eq!(springer.tool_name, "get_publication");
    assert_eq!(
        springer.external_name, "mcp__0123456789ab__springer_nature__get_publicatio__f783c4c1fa16",
        "the exact observed 65-byte identifier must lose only one readable byte"
    );
    assert_eq!(springer.external_name.len(), 64);

    for route in &routes {
        assert!((1..=64).contains(&route.external_name.len()));
        assert!(route
            .external_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'));
        let suffix = route.external_name.rsplit("__").next().unwrap();
        assert_eq!(suffix.len(), 12);
        assert!(suffix.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    let collision_names = routes
        .iter()
        .filter(|route| route.key.server_id.starts_with("collision_prefix"))
        .map(|route| route.external_name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(collision_names.len(), 2);
    assert!(collision_names.iter().all(|name| name.len() == 64));
    assert_ne!(collision_names[0], collision_names[1]);

    let repeated_connector = Arc::new(FakeConnector::default());
    repeated_connector.push_session(FakeSession::new(vec![tool("get_publication")]));
    let repeated_supervisor = McpSupervisor::new(repeated_connector);
    repeated_supervisor
        .enable(launch("springer_nature", "springer-repeated", 7))
        .await
        .unwrap();
    let repeated = repeated_supervisor.routes().into_iter().next().unwrap();
    assert_eq!(
        repeated.external_name, springer.external_name,
        "repeated route-name generation must be byte-identical"
    );
}

/// CONFORMANCE: REQ-PAP-216 / UT-PAP-245
/// CONFORMANCE: REQ-PAP-222 / UT-PAP-245
/// COUNTEREXAMPLE: a dependency-only rmcp major update erases a tool field rmcp still models,
/// routes lose descriptor fields or ownership, call telemetry retains
/// arguments/results, or one server failure withdraws a healthy sibling.
#[tokio::test]
async fn ut_pap_245_routes_states_calls_and_failures_are_field_complete() {
    let connector = Arc::new(FakeConnector::default());
    let first_session = FakeSession::new(vec![tool("get_issue")]);
    connector.push_session(first_session.clone());
    let supervisor = McpSupervisor::new(connector.clone());
    let fact = supervisor
        .enable(launch("github", "content-a", 7))
        .await
        .unwrap();
    assert_eq!(fact.key.installation_id, "0123456789abcdef0123456789abcdef");
    assert_eq!(fact.key.server_id, "github");
    assert_eq!(fact.content_id.as_deref(), Some("content-a"));
    assert_eq!(fact.generation, Some(7));
    assert_eq!(fact.state, ServerState::Connected);
    assert!(fact.last_attempt_at.is_some());
    assert_eq!(fact.diagnostic, None);
    assert_eq!(fact.tool_count, 1);

    let route = supervisor.routes().into_iter().next().unwrap();
    assert_eq!(route.key, fact.key);
    assert_eq!(route.content_id, "content-a");
    assert_eq!(route.generation, 7);
    assert_eq!(route.tool_name, "get_issue");
    assert!(route
        .external_name
        .starts_with("mcp__0123456789ab__github__get_issue__"));
    assert_eq!(route.title.as_deref(), Some("get_issue title"));
    assert_eq!(route.description.as_deref(), Some("get_issue description"));
    assert_eq!(route.input_schema["type"], "object");
    assert_eq!(route.output_schema.as_ref().unwrap()["type"], "object");
    assert_eq!(route.annotations.as_ref().unwrap()["readOnlyHint"], true);
    assert!(route.icons.as_ref().unwrap().is_array());
    assert_eq!(route.meta.as_ref().unwrap()["sentinel"], true);

    let arguments = json!({"argument-secret-sentinel": true});
    let result = supervisor.call(&route, &arguments).await.unwrap();
    assert_eq!(
        result.structured_content.unwrap()["result"],
        "result-success-sentinel"
    );
    first_session
        .return_tool_error
        .store(true, Ordering::SeqCst);
    assert_eq!(
        supervisor.call(&route, &arguments).await.unwrap().is_error,
        Some(true)
    );
    let telemetry = supervisor.telemetry();
    assert_eq!(telemetry.len(), 1);
    assert_eq!(telemetry[0].key, route.key);
    assert_eq!(telemetry[0].generation, 7);
    assert_eq!(telemetry[0].tool_name, "get_issue");
    assert_eq!(telemetry[0].calls, 2);
    assert_eq!(telemetry[0].successes, 1);
    assert_eq!(telemetry[0].failures, 1);
    assert!(telemetry[0].last_called_at.is_some());
    let retained = format!(
        "{:?}{:?}",
        supervisor.telemetry(),
        supervisor.fact(&route.key)
    );
    assert!(!retained.contains("argument-secret-sentinel"));
    assert!(!retained.contains("result-success-sentinel"));
    assert!(!retained.contains("result-error-sentinel"));

    let second_session = FakeSession::new(vec![tool("get_issue")]);
    connector.push_session(second_session);
    let second = launch("github-copy", "content-b", 1);
    supervisor.enable(second).await.unwrap();
    let routes = supervisor.routes();
    assert_eq!(routes.len(), 2);
    assert_ne!(routes[0].external_name, routes[1].external_name);

    connector.push_failure(RuntimeStage::Handshake);
    let failure = supervisor
        .enable(launch("broken", "content-c", 1))
        .await
        .unwrap_err();
    assert_eq!(failure.stage, RuntimeStage::Handshake);
    let broken_key = ServerRouteKey {
        installation_id: "0123456789abcdef0123456789abcdef".to_string(),
        server_id: "broken".to_string(),
    };
    let broken = supervisor.fact(&broken_key).unwrap();
    assert_eq!(
        broken.state,
        ServerState::Failed {
            stage: RuntimeStage::Handshake
        }
    );
    assert_eq!(broken.diagnostic.unwrap().exit_code, Some(17));
    assert_eq!(
        supervisor.routes().len(),
        2,
        "healthy siblings remain published"
    );

    first_session.fail_call.store(true, Ordering::SeqCst);
    let first_route = supervisor
        .routes()
        .into_iter()
        .find(|candidate| candidate.key.server_id == "github")
        .unwrap();
    let call_failure = supervisor.call(&first_route, &json!({})).await.unwrap_err();
    assert_eq!(call_failure.stage, RuntimeStage::Call);
    assert_eq!(
        supervisor.routes().len(),
        2,
        "an ordinary call failure is not a process crash"
    );
    first_session.fail_call.store(false, Ordering::SeqCst);

    for state in [
        ServerState::Disabled,
        ServerState::WaitingCredential,
        ServerState::Unsupported,
        ServerState::Invalid,
    ] {
        let key = ServerRouteKey {
            installation_id: "inactive-installation".to_string(),
            server_id: format!("{state:?}"),
        };
        supervisor
            .set_inactive_fact(ServerFact {
                key: key.clone(),
                content_id: None,
                generation: None,
                state: state.clone(),
                last_attempt_at: None,
                diagnostic: None,
                tool_count: 0,
            })
            .unwrap();
        assert_eq!(supervisor.fact(&key).unwrap().state, state);
    }
}

/// CONFORMANCE: REQ-PAP-216 / UT-PAP-245
/// COUNTEREXAMPLE: disable waits for process shutdown before route withdrawal,
/// a stale generation calls the replacement, or a probe publishes its tools.
#[tokio::test]
async fn ut_pap_245_withdrawal_generation_probe_and_bounds_are_exact() {
    let connector = Arc::new(FakeConnector::default());
    let session = FakeSession::new(vec![tool("read")]);
    connector.push_session(session.clone());
    let supervisor = Arc::new(McpSupervisor::new(connector.clone()));
    supervisor
        .enable(launch("server", "content-a", 1))
        .await
        .unwrap();
    let stale = supervisor.routes()[0].clone();
    session.block_close.store(true, Ordering::SeqCst);
    let key = stale.key.clone();
    let disabling = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.disable(&key).await })
    };
    session.close_started.acquire().await.unwrap().forget();
    assert!(
        supervisor.routes().is_empty(),
        "route withdraws before close completes"
    );
    assert!(supervisor
        .call(&stale, &json!({"stale": true}))
        .await
        .is_err());
    session.close_release.add_permits(1);
    assert_eq!(disabling.await.unwrap().state, ServerState::Stopped);

    let replacement = FakeSession::new(vec![tool("read")]);
    connector.push_session(replacement.clone());
    supervisor
        .enable(launch("server", "content-b", 2))
        .await
        .unwrap();
    assert!(supervisor.call(&stale, &json!({})).await.is_err());
    let current = supervisor.routes()[0].clone();
    assert_eq!(current.content_id, "content-b");
    assert_eq!(current.generation, 2);

    let probe_session = FakeSession::new(vec![tool("probe-only")]);
    connector.push_session(probe_session.clone());
    let before = supervisor.routes();
    let probe = supervisor.probe(launch("probe", "probe-content", 3)).await;
    assert_eq!(probe.fact.state, ServerState::Connected);
    assert_eq!(probe.tool_count, 1);
    assert_eq!(probe_session.close_count.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.routes(), before, "probe never publishes");

    let too_many = FakeSession::new(
        (0..=MAX_MCP_TOOLS)
            .map(|i| tool(&format!("t{i}")))
            .collect(),
    );
    connector.push_session(too_many.clone());
    let limited = supervisor.probe(launch("limit", "limit-content", 4)).await;
    assert_eq!(
        limited.fact.state,
        ServerState::Failed {
            stage: RuntimeStage::Discovery
        }
    );
    assert_eq!(limited.tool_count, MAX_MCP_TOOLS + 1);
    assert_eq!(too_many.close_count.load(Ordering::SeqCst), 1);
    assert!(supervisor
        .routes()
        .iter()
        .all(|route| route.key.server_id != "limit"));

    assert_eq!(STARTUP_TIMEOUT, Duration::from_secs(30));
    assert_eq!(SHUTDOWN_TIMEOUT, Duration::from_secs(5));

    let empty = FakeSession::new(vec![]);
    connector.push_session(empty);
    let empty_fact = supervisor
        .enable(launch("empty", "empty-content", 1))
        .await
        .unwrap();
    assert_eq!(empty_fact.tool_count, 0);
    assert!(supervisor
        .routes()
        .iter()
        .all(|route| route.key.server_id != "empty"));

    let maximum = FakeSession::new(
        (0..MAX_MCP_TOOLS)
            .map(|index| tool(&format!("maximum-{index}")))
            .collect(),
    );
    connector.push_session(maximum);
    let maximum_fact = supervisor
        .enable(launch("maximum", "maximum-content", 1))
        .await
        .unwrap();
    assert_eq!(maximum_fact.tool_count, MAX_MCP_TOOLS);
    assert_eq!(
        supervisor
            .routes()
            .iter()
            .filter(|route| route.key.server_id == "maximum")
            .count(),
        MAX_MCP_TOOLS
    );

    let crashing = FakeSession::new(vec![tool("crash")]);
    crashing.crash_call.store(true, Ordering::SeqCst);
    connector.push_session(crashing);
    supervisor
        .enable(launch("crashing", "crash-content", 1))
        .await
        .unwrap();
    let crash_route = supervisor
        .routes()
        .into_iter()
        .find(|route| route.key.server_id == "crashing")
        .unwrap();
    let crash = supervisor.call(&crash_route, &json!({})).await.unwrap_err();
    assert_eq!(crash.stage, RuntimeStage::Crash);
    assert!(supervisor
        .routes()
        .iter()
        .all(|route| route.key.server_id != "crashing"));
    let crash_fact = supervisor.fact(&crash_route.key).unwrap();
    assert_eq!(crash_fact.state, ServerState::Crashed);
    assert_eq!(
        crash_fact.diagnostic.unwrap().message,
        "planted process crash"
    );
}

/// CONFORMANCE: REQ-PAP-222 / UT-PAP-245
/// CONFORMANCE: REQ-PAP-413 / UT-PAP-245
/// COUNTEREXAMPLE: production command construction retains a parent variable,
/// invokes a shell, splits argv, skips private modes, or loses authoritative roots.
#[test]
fn ut_pap_245_production_command_is_env_clear_token_exact_and_private() {
    let data = tempfile::TempDir::new().unwrap();
    let plugin_root = data.path().join("root");
    let plugin_cwd = plugin_root.join("cwd");
    std::fs::create_dir_all(plugin_root.join("bin")).unwrap();
    std::fs::create_dir_all(&plugin_cwd).unwrap();
    let exe_path = if cfg!(windows) {
        plugin_root.join("bin").join("echo.exe")
    } else {
        plugin_root.join("bin").join("echo")
    };
    std::fs::write(&exe_path, b"MZ-or-elf").unwrap();
    let mut template = template(data.path().join("plugin"));
    template.plugin_root = plugin_root.clone();
    template.cwd = plugin_cwd.clone();
    template.executable = ExecutableToken::PluginRelative(exe_path.clone());
    let environment = build_launch_environment(
        &template,
        "0123456789abcdef0123456789abcdef",
        "server",
        &[],
        &EmptyVault,
    )
    .unwrap();
    create_private_directories(&environment).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for directory in environment.private_directories() {
            assert_eq!(
                crate::library_fs::metadata(directory)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }
    #[cfg(windows)]
    {
        for directory in environment.private_directories() {
            assert!(
                crate::private_fs::is_owner_only(directory).unwrap(),
                "{}",
                directory.display()
            );
        }
    }
    let command = build_command(&template, &environment).unwrap();
    let command = command.as_std();
    assert_eq!(
        command.get_program(),
        exe_path.canonicalize().unwrap().as_os_str()
    );
    assert_eq!(
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().to_string())
            .collect::<Vec<_>>(),
        ["first arg", ";literal"]
    );
    assert_eq!(
        command.get_current_dir().unwrap(),
        plugin_cwd.canonicalize().unwrap()
    );
    let projected: BTreeMap<_, _> = command
        .get_envs()
        .map(|(name, value)| {
            (
                name.to_string_lossy().to_string(),
                value.map(|value| value.to_string_lossy().to_string()),
            )
        })
        .collect();
    assert_eq!(projected.len(), environment.names().count());
    for (name, value) in environment.iter() {
        assert_eq!(projected[name].as_deref(), Some(value));
    }
    for forbidden in ["PAPYRUS_OPENAI_API_KEY", "SHELL", "SSH_AUTH_SOCK"] {
        assert!(!projected.contains_key(forbidden));
    }
    assert_eq!(
        projected["PLUGIN_ROOT"].as_deref(),
        Some(plugin_root.to_str().unwrap())
    );
    assert_eq!(
        projected["PLUGIN_DATA"].as_deref(),
        Some(template.plugin_data.to_str().unwrap())
    );
    #[cfg(windows)]
    {
        assert!(projected.contains_key("USERPROFILE"));
        assert!(projected.contains_key("TEMP"));
        assert!(projected.contains_key("TMP"));
        assert!(projected.contains_key("APPDATA"));
        assert!(projected.contains_key("LOCALAPPDATA"));
        assert!(projected.contains_key("SYSTEMROOT"));
        assert_eq!(projected["PATHEXT"].as_deref(), Some(".EXE"));
    }
}

/// CONFORMANCE: REQ-PAP-220 / UT-PAP-245
/// COUNTEREXAMPLE: `uv` exists only in the account's conventional local bin
/// but Papyrus reports internal `bare executable` / `fixed PATH` terminology,
/// or Windows executes a `.cmd`/`.bat` shim or `cmd.exe`.
#[test]
fn ut_pap_245_resolves_account_local_programs_and_explains_missing_ones() {
    let account = tempfile::TempDir::new().unwrap();
    let bin = account.path().join(".local").join("bin");
    crate::library_fs::create_dir_all(&bin).unwrap();
    let uv = if cfg!(windows) {
        let path = bin.join("uv.exe");
        crate::library_fs::write(&path, b"MZ").unwrap();
        let bad_cmd = bin.join("evil.cmd");
        crate::library_fs::write(&bad_cmd, b"@echo off\r\n").unwrap();
        let bad_bat = bin.join("evil.bat");
        crate::library_fs::write(&bad_bat, b"@echo off\r\n").unwrap();
        path
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.join("uv");
            crate::library_fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
            crate::library_fs::set_permissions(
                &path,
                crate::library_fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            path
        }
        #[cfg(not(unix))]
        unreachable!()
    };

    let launch = template(account.path().join("plugin-data"));
    let environment = build_launch_environment_for_account(
        &launch,
        "0123456789abcdef0123456789abcdef",
        "springer-nature",
        &[],
        &EmptyVault,
        Some(account.path()),
    )
    .unwrap();
    assert_eq!(
        resolve_fixed_executable("uv", environment.executable_search_directories()).unwrap(),
        uv
    );

    #[cfg(windows)]
    {
        assert!(
            resolve_fixed_executable("evil.cmd", environment.executable_search_directories())
                .is_err()
        );
        assert!(
            resolve_fixed_executable("evil.bat", environment.executable_search_directories())
                .is_err()
        );
        assert!(
            resolve_fixed_executable("cmd", environment.executable_search_directories()).is_err()
        );
        assert!(
            resolve_fixed_executable("cmd.exe", environment.executable_search_directories())
                .is_err()
        );
    }

    let mut reserved_launch = launch.clone();
    reserved_launch.env.insert(
        "PATH".to_string(),
        "/plugin-controlled-path-must-not-resolve".to_string(),
    );
    let err = build_launch_environment_for_account(
        &reserved_launch,
        "0123456789abcdef0123456789abcdef",
        "springer-nature",
        &[],
        &EmptyVault,
        Some(account.path()),
    )
    .unwrap_err();
    assert_eq!(err.code, "environment.visible.reserved");
    assert_eq!(err.target.as_deref(), Some("PATH"));

    let failure = resolve_fixed_executable(
        "missing-springer-program",
        environment.executable_search_directories(),
    )
    .unwrap_err();
    assert_eq!(failure.stage, RuntimeStage::Spawn);
    if cfg!(windows) {
        assert_eq!(
            failure.message,
            "Papyrus could not find the “missing-springer-program” program required by this plugin. Install it in a supported location (for example %USERPROFILE%\\.local\\bin or Program Files), then try again."
        );
    } else {
        assert_eq!(
            failure.message,
            "Papyrus could not find the “missing-springer-program” program required by this plugin. Install it in a supported location (for example ~/.local/bin, /opt/homebrew/bin, or /usr/local/bin), then try again."
        );
    }
    assert!(!failure.message.contains("bare executable"));
    assert!(!failure.message.contains("fixed PATH"));
}

/// CONFORMANCE: REQ-PAP-221 / UT-PAP-241
/// COUNTEREXAMPLE: Windows AppContainer profile naming keeps `\\?\` or case
/// differences, MSVC command-line quoting drops spaces/quotes/backslashes, or
/// the Unicode environment block is unsorted or lacks double-NUL termination.
#[test]
fn ut_pap_241_windows_confinement_encoding_helpers_are_exact() {
    assert_eq!(
        confinement::strip_windows_verbatim_prefix(std::path::Path::new(
            r"\\?\C:\Users\Ada\AppData\Local"
        )),
        std::path::PathBuf::from(r"C:\Users\Ada\AppData\Local")
    );
    assert_eq!(
        confinement::strip_windows_verbatim_prefix(std::path::Path::new(
            r"\\?\UNC\server\share\dir"
        )),
        std::path::PathBuf::from(r"\\?\UNC\server\share\dir")
    );

    let p1 = confinement::windows_appcontainer_profile_name(std::path::Path::new(
        r"\\?\C:\Users\Ada\PluginData",
    ));
    let p2 = confinement::windows_appcontainer_profile_name(std::path::Path::new(
        r"c:\users\ada\plugindata",
    ));
    let p3 = confinement::windows_appcontainer_profile_name(std::path::Path::new(
        r"c:\users\ada\otherdata",
    ));
    assert_eq!(p1, p2);
    assert_ne!(p1, p3);
    assert!(p1.starts_with("Papyrus.Mcp."));
    assert_eq!(p1.len(), 44);

    let cmd_u16 = confinement::encode_windows_command_line(
        std::ffi::OsStr::new(r"C:\Program Files\Python\python.exe"),
        &[
            std::ffi::OsString::from(""),
            std::ffi::OsString::from("simple"),
            std::ffi::OsString::from("two words"),
            std::ffi::OsString::from(r#"a"b\"#),
            std::ffi::OsString::from(r"trail\"),
        ],
    );
    assert_eq!(cmd_u16.last(), Some(&0));
    let cmd = String::from_utf16(&cmd_u16[..cmd_u16.len() - 1]).unwrap();
    assert_eq!(
        cmd,
        r#""C:\Program Files\Python\python.exe" "" simple "two words" "a\"b\\" trail\"#
    );

    let empty_env = confinement::encode_windows_environment_block(&[]);
    assert_eq!(empty_env, vec![0, 0]);

    let env_u16 = confinement::encode_windows_environment_block(&[
        ("zeta", "1"),
        ("Alpha", "2"),
        ("beta", "three"),
    ]);
    assert_eq!(env_u16.last(), Some(&0));
    let env_str = String::from_utf16(&env_u16[..env_u16.len() - 1]).unwrap();
    assert_eq!(env_str, "Alpha=2\0beta=three\0zeta=1\0");
}

/// CONFORMANCE: REQ-PAP-222 / UT-PAP-825
/// COUNTEREXAMPLE: a first start that installs its packages for longer than a
/// fixed 30 seconds fails ("MCP handshake timed out after 30 seconds") although
/// it kept making progress, or a start without progress waits without end.
#[tokio::test(start_paused = true)]
async fn ut_pap_825_a_start_may_last_while_it_makes_progress() {
    use super::connection::{until_stalled, StartWait};
    use super::runtime::{STARTUP_LIMIT, STARTUP_TIMEOUT};
    assert_eq!(STARTUP_TIMEOUT, Duration::from_secs(30));
    assert_eq!(STARTUP_LIMIT, Duration::from_secs(600));
    let started = tokio::time::Instant::now();
    let since = move || started.elapsed().as_secs();

    // No progress: stalled after the 30-second window.
    let quiet = until_stalled(
        std::future::pending::<()>(),
        || 7,
        STARTUP_TIMEOUT,
        STARTUP_LIMIT,
    )
    .await;
    assert_eq!(quiet, Err(StartWait::Stalled));
    assert!((30..=31).contains(&since()), "{}", since());

    // Progress for 45 seconds, then silence: stalled 30 seconds after the last.
    let started = tokio::time::Instant::now();
    let installing = move || started.elapsed().as_secs().min(45);
    let paused = until_stalled(
        std::future::pending::<()>(),
        installing,
        STARTUP_TIMEOUT,
        STARTUP_LIMIT,
    )
    .await;
    assert_eq!(paused, Err(StartWait::Stalled));
    assert!(
        (75..=77).contains(&started.elapsed().as_secs()),
        "{:?}",
        started.elapsed()
    );

    // Progress without end: the 10-minute limit.
    let started = tokio::time::Instant::now();
    let endless = until_stalled(
        std::future::pending::<()>(),
        move || started.elapsed().as_secs(),
        STARTUP_TIMEOUT,
        STARTUP_LIMIT,
    )
    .await;
    assert_eq!(endless, Err(StartWait::Limit));
    assert!(
        (600..=601).contains(&started.elapsed().as_secs()),
        "{:?}",
        started.elapsed()
    );

    // A start that finishes after 100 seconds of progress succeeds.
    let started = tokio::time::Instant::now();
    let finished = until_stalled(
        async {
            tokio::time::sleep(Duration::from_secs(100)).await;
            "ready"
        },
        move || started.elapsed().as_secs(),
        STARTUP_TIMEOUT,
        STARTUP_LIMIT,
    )
    .await;
    assert_eq!(finished, Ok("ready"));
}

/// CONFORMANCE: REQ-PAP-222 / UT-PAP-825
/// COUNTEREXAMPLE: a stdio server that exits during its first start gets one
/// attempt and is marked failed, and its stderr went to null, so the failure
/// names nothing the server said.
// Starts a local plugin server; Windows defers local plugin servers
// (REQ-PAP-413, issue #1165).
#[cfg(not(windows))]
#[tokio::test]
async fn ut_pap_825_a_stdio_first_start_is_retried_and_keeps_its_output() {
    use super::runtime::{McpConnector, STDIO_START_ATTEMPTS};
    assert_eq!(STDIO_START_ATTEMPTS, 3);
    let data = tempfile::TempDir::new().unwrap();
    let mut failing = template(data.path().join("plugin"));
    failing.executable = ExecutableToken::SearchPath("sh".to_string());
    // A one-character value (the shared template's "/" root) makes every
    // diagnostic category-only, which would hide the output this test reads.
    failing.plugin_root = data.path().join("plugin-root");
    std::fs::create_dir_all(&failing.plugin_root).unwrap();
    failing.cwd = failing.plugin_root.clone();
    failing.args = vec![
        "-c".to_string(),
        "echo attempt >> \"$TMPDIR/attempts\"; echo 'Downloading mcp (1.2MiB)' >&2; exit 3"
            .to_string(),
    ];
    let environment = build_launch_environment(
        &failing,
        "0123456789abcdef0123456789abcdef",
        "server",
        &[],
        &EmptyVault,
    )
    .unwrap();
    // The server's private TMPDIR outlives each attempt; the confinement keeps
    // it from writing anywhere else.
    let attempts = environment.private_directories()[2].join("attempts");
    let launch = RuntimeLaunch {
        installation_id: "0123456789abcdef0123456789abcdef".to_string(),
        server_id: "server".to_string(),
        content_id: "content".to_string(),
        generation: 1,
        connection: super::RuntimeConnection::Stdio {
            template: failing,
            environment,
        },
    };
    let phases = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reporter: super::runtime::StateReporter = {
        let phases = Arc::clone(&phases);
        Arc::new(move |phase| phases.lock().unwrap().push(phase))
    };
    let failure = match super::connection::RmcpConnector
        .connect(launch, reporter)
        .await
    {
        Err(failure) => failure,
        Ok(_) => panic!("a server that exits never connects"),
    };
    assert_eq!(failure.stage, RuntimeStage::Handshake);
    assert!(
        failure.message.starts_with("MCP handshake failed: "),
        "{}",
        failure.message
    );
    assert!(
        failure
            .message
            .ends_with("last output: Downloading mcp (1.2MiB)"),
        "{}",
        failure.message
    );
    assert_eq!(
        failure.retry_after, None,
        "the retry marker never leaves the connector"
    );
    assert_eq!(
        std::fs::read_to_string(&attempts).unwrap(),
        "attempt\n".repeat(3)
    );
    assert_eq!(
        *phases.lock().unwrap(),
        [
            ConnectionPhase::Handshaking,
            ConnectionPhase::Starting,
            ConnectionPhase::Handshaking,
            ConnectionPhase::Starting,
            ConnectionPhase::Handshaking
        ]
    );

    // A spawn failure stays final: one attempt.
    let mut missing = template(data.path().join("plugin-2"));
    missing.executable = ExecutableToken::PluginRelative(data.path().join("missing-server"));
    let environment = build_launch_environment(
        &missing,
        "0123456789abcdef0123456789abcdef",
        "server-2",
        &[],
        &EmptyVault,
    )
    .unwrap();
    let launch = RuntimeLaunch {
        installation_id: "0123456789abcdef0123456789abcdef".to_string(),
        server_id: "server-2".to_string(),
        content_id: "content".to_string(),
        generation: 1,
        connection: super::RuntimeConnection::Stdio {
            template: missing,
            environment,
        },
    };
    let spawn = match super::connection::RmcpConnector
        .connect(launch, Arc::new(|_| {}))
        .await
    {
        Err(failure) => failure,
        Ok(_) => panic!("a missing executable never connects"),
    };
    assert_eq!(spawn.stage, RuntimeStage::Spawn);
}

/// CONFORMANCE: REQ-PAP-216 / UT-PAP-919
/// COUNTEREXAMPLE: a legacy field makes discovery fail, a field rmcp still models is
/// lost, or Papyrus fabricates an `execution` value.
#[test]
fn ut_pap_919_a_legacy_tool_execution_field_is_accepted_and_ignored() {
    let listed = json!({
        "name": "search_articles",
        "title": "Search articles",
        "description": "Find articles by keyword",
        "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"hits": {"type": "array"}}},
        "annotations": {"readOnlyHint": true, "openWorldHint": true},
        "icons": [{"src": "data:image/svg+xml;base64,AA=="}],
        "_meta": {"sentinel": "legacy-server"},
        "execution": {"taskSupport": "required"}
    });
    let tool: rmcp::model::Tool = serde_json::from_value(listed).expect("rmcp accepts the tool");
    let projected = super::connection::project_tool(&tool).expect("projection succeeds");

    assert_eq!(projected.name, "search_articles", "name");
    assert_eq!(projected.title.as_deref(), Some("Search articles"), "title");
    assert_eq!(
        projected.description.as_deref(),
        Some("Find articles by keyword"),
        "description"
    );
    assert_eq!(
        projected.input_schema,
        json!({"type": "object", "properties": {"query": {"type": "string"}}}),
        "input schema"
    );
    assert_eq!(
        projected.output_schema,
        Some(json!({"type": "object", "properties": {"hits": {"type": "array"}}})),
        "output schema"
    );
    assert_eq!(
        projected.annotations,
        Some(json!({"readOnlyHint": true, "openWorldHint": true})),
        "annotations"
    );
    assert_eq!(
        projected.icons,
        Some(json!([{"src": "data:image/svg+xml;base64,AA=="}])),
        "icons"
    );
    assert_eq!(
        projected.meta,
        Some(json!({"sentinel": "legacy-server"})),
        "_meta"
    );
    let serialized = serde_json::to_value(&projected).unwrap();
    assert!(
        serialized.get("execution").is_none(),
        "no fabricated execution: {serialized}"
    );
}
