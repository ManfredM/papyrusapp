use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use rmcp::model::CallToolResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::plugins::package::limits::MAX_MCP_TOOLS;

use super::runtime::{
    ConnectionPhase, DiscoveredTool, McpConnector, McpSession, RuntimeFailure, RuntimeLaunch,
    RuntimeStage, StateReporter, SHUTDOWN_TIMEOUT,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ServerRouteKey {
    pub installation_id: String,
    pub server_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum ServerState {
    Disabled,
    Unsupported,
    Invalid,
    WaitingCredential,
    Starting,
    Handshaking,
    Discovering,
    Connected,
    Stopping,
    Stopped,
    Failed { stage: RuntimeStage },
    Crashed,
    Replacing,
    Reconnecting,
    AwaitingAuthorization,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeDiagnostic {
    pub stage: RuntimeStage,
    pub message: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}

impl From<&RuntimeFailure> for RuntimeDiagnostic {
    fn from(value: &RuntimeFailure) -> Self {
        Self {
            stage: value.stage,
            message: value.message.clone(),
            exit_code: value.exit_code,
            signal: value.signal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerFact {
    pub key: ServerRouteKey,
    pub content_id: Option<String>,
    pub generation: Option<u64>,
    pub state: ServerState,
    pub last_attempt_at: Option<String>,
    pub diagnostic: Option<RuntimeDiagnostic>,
    pub tool_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolRoute {
    pub key: ServerRouteKey,
    pub content_id: String,
    pub generation: u64,
    pub tool_name: String,
    pub external_name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Option<Value>,
    pub icons: Option<Value>,
    pub meta: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTelemetry {
    pub key: ServerRouteKey,
    pub generation: u64,
    pub tool_name: String,
    pub calls: u64,
    pub successes: u64,
    pub failures: u64,
    pub last_called_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    pub fact: ServerFact,
    pub tool_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesiredGeneration {
    content_id: String,
    generation: u64,
}

struct PublishedSession {
    content_id: String,
    generation: u64,
    session: Arc<dyn McpSession>,
}

type TelemetryKey = (ServerRouteKey, u64, String);

#[derive(Clone)]
pub struct McpSupervisor {
    connector: Arc<dyn McpConnector>,
    desired: Arc<Mutex<BTreeMap<ServerRouteKey, DesiredGeneration>>>,
    routes: Arc<Mutex<BTreeMap<ServerRouteKey, PublishedSession>>>,
    facts: Arc<Mutex<BTreeMap<ServerRouteKey, ServerFact>>>,
    telemetry: Arc<Mutex<BTreeMap<TelemetryKey, ToolTelemetry>>>,
    cancellations: Arc<Mutex<BTreeMap<ServerRouteKey, tokio::sync::watch::Sender<bool>>>>,
}

impl McpSupervisor {
    pub fn new(connector: Arc<dyn McpConnector>) -> Self {
        Self {
            connector,
            desired: Arc::new(Mutex::new(BTreeMap::new())),
            routes: Arc::new(Mutex::new(BTreeMap::new())),
            facts: Arc::new(Mutex::new(BTreeMap::new())),
            telemetry: Arc::new(Mutex::new(BTreeMap::new())),
            cancellations: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Reserve ownership before dispatch so disable cannot race the spawned task.
    pub fn start_remote(&self, launch: RuntimeLaunch) {
        let super::runtime::RuntimeConnection::Remote(remote) = launch.connection else {
            return;
        };
        let key = ServerRouteKey {
            installation_id: launch.installation_id,
            server_id: launch.server_id,
        };
        let desired = DesiredGeneration {
            content_id: launch.content_id,
            generation: launch.generation,
        };
        let (cancel, receiver) = tokio::sync::watch::channel(false);
        self.desired
            .lock()
            .unwrap()
            .insert(key.clone(), desired.clone());
        if let Some(old) = self
            .cancellations
            .lock()
            .unwrap()
            .insert(key.clone(), cancel)
        {
            old.send_replace(true);
        }
        let prior = self.routes.lock().unwrap().remove(&key);
        self.set_fact(ServerFact {
            key: key.clone(),
            content_id: Some(desired.content_id.clone()),
            generation: Some(desired.generation),
            state: ServerState::Starting,
            last_attempt_at: Some(now()),
            diagnostic: None,
            tool_count: 0,
        });
        let supervisor = self.clone();
        tokio::spawn(async move {
            if let Some(prior) = prior {
                let _ = prior.session.close(SHUTDOWN_TIMEOUT).await;
            }
            supervisor
                .recover_remote(key, desired, remote, receiver, None)
                .await;
        });
    }

    async fn recover_remote(
        &self,
        key: ServerRouteKey,
        desired: DesiredGeneration,
        remote: super::remote::RemoteLaunch,
        mut cancel: tokio::sync::watch::Receiver<bool>,
        initial_retry: Option<u64>,
    ) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
        if let Some(delay) = initial_retry {
            if delay > 10 {
                return;
            }
            tokio::select! {_=tokio::time::sleep(std::time::Duration::from_secs(delay))=>{},_=cancel.changed()=>return}
        }
        let mut retry_after = None;
        for attempt in 0..5u32 {
            if *cancel.borrow() || !self.is_still_desired(&key, &desired) {
                return;
            }
            if attempt > 0 {
                let mut random = [0u8; 1];
                let _ = getrandom::fill(&mut random);
                let delay = retry_delay(attempt, retry_after, random[0]);
                let Some(delay) = delay.filter(|d| tokio::time::Instant::now() + *d < deadline)
                else {
                    return;
                };
                self.set_fact(ServerFact {
                    key: key.clone(),
                    content_id: Some(desired.content_id.clone()),
                    generation: Some(desired.generation),
                    state: ServerState::Reconnecting,
                    last_attempt_at: Some(now()),
                    diagnostic: None,
                    tool_count: 0,
                });
                tokio::select! {_=tokio::time::sleep(delay)=>{},_=cancel.changed()=>return}
            }
            let reporter = phase_reporter(
                Arc::clone(&self.facts),
                Arc::clone(&self.desired),
                key.clone(),
                desired.clone(),
                now(),
            );
            let launch = RuntimeLaunch {
                installation_id: key.installation_id.clone(),
                server_id: key.server_id.clone(),
                content_id: desired.content_id.clone(),
                generation: desired.generation,
                connection: super::runtime::RuntimeConnection::Remote(remote.clone()),
            };
            let result = tokio::select! {
                result=tokio::time::timeout_at(deadline,self.connector.connect(launch,reporter))=>result.unwrap_or_else(|_|Err(RuntimeFailure::new(RuntimeStage::Transport,"Remote recovery exceeded its sixty-second budget"))),
                _=cancel.changed()=>return,
            };
            match result {
                Ok(session) => {
                    let published = {
                        let authority = self.desired.lock().unwrap();
                        if authority.get(&key) == Some(&desired) && !*cancel.borrow() {
                            self.routes.lock().unwrap().insert(
                                key.clone(),
                                PublishedSession {
                                    content_id: desired.content_id.clone(),
                                    generation: desired.generation,
                                    session: Arc::clone(&session),
                                },
                            );
                            self.set_fact(ServerFact {
                                key: key.clone(),
                                content_id: Some(desired.content_id.clone()),
                                generation: Some(desired.generation),
                                state: ServerState::Connected,
                                last_attempt_at: Some(now()),
                                diagnostic: None,
                                tool_count: session.tools().len(),
                            });
                            true
                        } else {
                            false
                        }
                    };
                    if !published {
                        let _ = session.close(SHUTDOWN_TIMEOUT).await;
                    }
                    return;
                }
                Err(error) => {
                    if !self.is_still_desired(&key, &desired) {
                        return;
                    }
                    self.set_failure(&key, &desired, &error);
                    if error.stage == RuntimeStage::Authorization {
                        let mut fact = self.fact(&key).unwrap();
                        fact.state = ServerState::AwaitingAuthorization;
                        self.set_fact(fact);
                        return;
                    }
                    if !matches!(
                        error.stage,
                        RuntimeStage::Transport | RuntimeStage::RateLimited
                    ) {
                        return;
                    }
                    retry_after = error.retry_after;
                }
            }
        }
    }

    pub async fn enable(&self, launch: RuntimeLaunch) -> Result<ServerFact, RuntimeFailure> {
        let key = ServerRouteKey {
            installation_id: launch.installation_id.clone(),
            server_id: launch.server_id.clone(),
        };
        let desired_generation = DesiredGeneration {
            content_id: launch.content_id.clone(),
            generation: launch.generation,
        };
        self.desired
            .lock()
            .expect("MCP desired-generation lock poisoned")
            .insert(key.clone(), desired_generation.clone());

        let prior = self
            .routes
            .lock()
            .expect("MCP route lock poisoned")
            .remove(&key);
        if let Some(prior) = prior {
            self.set_fact(ServerFact {
                key: key.clone(),
                content_id: Some(prior.content_id),
                generation: Some(prior.generation),
                state: ServerState::Replacing,
                last_attempt_at: Some(now()),
                diagnostic: None,
                tool_count: 0,
            });
            let _ = prior.session.close(SHUTDOWN_TIMEOUT).await;
        }

        let attempted = now();
        self.set_fact(ServerFact {
            key: key.clone(),
            content_id: Some(launch.content_id.clone()),
            generation: Some(launch.generation),
            state: ServerState::Starting,
            last_attempt_at: Some(attempted.clone()),
            diagnostic: None,
            tool_count: 0,
        });
        let reporter = phase_reporter(
            Arc::clone(&self.facts),
            Arc::clone(&self.desired),
            key.clone(),
            desired_generation.clone(),
            attempted,
        );
        let session = match self.connector.connect(launch, reporter).await {
            Ok(session) => session,
            Err(failure) => {
                if self.is_still_desired(&key, &desired_generation) {
                    self.set_failure(&key, &desired_generation, &failure);
                }
                return Err(failure);
            }
        };
        if session.tools().len() > MAX_MCP_TOOLS {
            let failure = RuntimeFailure::new(
                RuntimeStage::Discovery,
                format!(
                    "MCP server advertised {} tools; the maximum is {MAX_MCP_TOOLS}",
                    session.tools().len()
                ),
            );
            let _ = session.close(SHUTDOWN_TIMEOUT).await;
            if self.is_still_desired(&key, &desired_generation) {
                self.set_failure(&key, &desired_generation, &failure);
            }
            return Err(failure);
        }
        if !self.is_still_desired(&key, &desired_generation) {
            let _ = session.close(SHUTDOWN_TIMEOUT).await;
            return Err(RuntimeFailure::new(
                RuntimeStage::Shutdown,
                "MCP generation was withdrawn during startup",
            ));
        }
        let tool_count = session.tools().len();
        self.routes.lock().expect("MCP route lock poisoned").insert(
            key.clone(),
            PublishedSession {
                content_id: desired_generation.content_id.clone(),
                generation: desired_generation.generation,
                session,
            },
        );
        let fact = ServerFact {
            key,
            content_id: Some(desired_generation.content_id),
            generation: Some(desired_generation.generation),
            state: ServerState::Connected,
            last_attempt_at: Some(now()),
            diagnostic: None,
            tool_count,
        };
        self.set_fact(fact.clone());
        Ok(fact)
    }

    pub async fn disable(&self, key: &ServerRouteKey) -> ServerFact {
        if let Some(cancel) = self.cancellations.lock().unwrap().remove(key) {
            cancel.send_replace(true);
        }
        self.desired
            .lock()
            .expect("MCP desired-generation lock poisoned")
            .remove(key);
        let route = self
            .routes
            .lock()
            .expect("MCP route lock poisoned")
            .remove(key);
        let (content_id, generation) = route
            .as_ref()
            .map(|route| (Some(route.content_id.clone()), Some(route.generation)))
            .unwrap_or((None, None));
        let stopping = ServerFact {
            key: key.clone(),
            content_id: content_id.clone(),
            generation,
            state: ServerState::Stopping,
            last_attempt_at: Some(now()),
            diagnostic: None,
            tool_count: 0,
        };
        self.set_fact(stopping);
        let failure = if let Some(route) = route {
            route.session.close(SHUTDOWN_TIMEOUT).await.err()
        } else {
            None
        };
        let fact = if let Some(failure) = failure {
            ServerFact {
                key: key.clone(),
                content_id,
                generation,
                state: ServerState::Failed {
                    stage: failure.stage,
                },
                last_attempt_at: Some(now()),
                diagnostic: Some(RuntimeDiagnostic::from(&failure)),
                tool_count: 0,
            }
        } else {
            ServerFact {
                key: key.clone(),
                content_id,
                generation,
                state: ServerState::Stopped,
                last_attempt_at: Some(now()),
                diagnostic: None,
                tool_count: 0,
            }
        };
        self.set_fact(fact.clone());
        fact
    }

    pub async fn probe(&self, launch: RuntimeLaunch) -> ProbeResult {
        let key = ServerRouteKey {
            installation_id: launch.installation_id.clone(),
            server_id: launch.server_id.clone(),
        };
        let content_id = launch.content_id.clone();
        let generation = launch.generation;
        let state = Arc::new(Mutex::new(ServerState::Starting));
        let reporter_state = Arc::clone(&state);
        let reporter: StateReporter = Arc::new(move |phase| {
            *reporter_state.lock().expect("probe state lock poisoned") = phase.into();
        });
        let attempted = now();
        let session = match self.connector.connect(launch, reporter).await {
            Ok(session) => session,
            Err(failure) => {
                return ProbeResult {
                    fact: ServerFact {
                        key,
                        content_id: Some(content_id),
                        generation: Some(generation),
                        state: ServerState::Failed {
                            stage: failure.stage,
                        },
                        last_attempt_at: Some(attempted),
                        diagnostic: Some(RuntimeDiagnostic::from(&failure)),
                        tool_count: 0,
                    },
                    tool_count: 0,
                };
            }
        };
        let tool_count = session.tools().len();
        let limit_failure = (tool_count > MAX_MCP_TOOLS).then(|| {
            RuntimeFailure::new(
                RuntimeStage::Discovery,
                format!("MCP server advertised {tool_count} tools; the maximum is {MAX_MCP_TOOLS}"),
            )
        });
        let close_failure = session.close(SHUTDOWN_TIMEOUT).await.err();
        let failure = limit_failure.or(close_failure);
        let fact = if let Some(failure) = failure {
            ServerFact {
                key,
                content_id: Some(content_id),
                generation: Some(generation),
                state: ServerState::Failed {
                    stage: failure.stage,
                },
                last_attempt_at: Some(attempted),
                diagnostic: Some(RuntimeDiagnostic::from(&failure)),
                tool_count,
            }
        } else {
            ServerFact {
                key,
                content_id: Some(content_id),
                generation: Some(generation),
                state: ServerState::Connected,
                last_attempt_at: Some(attempted),
                diagnostic: None,
                tool_count,
            }
        };
        ProbeResult { fact, tool_count }
    }

    pub async fn call(
        &self,
        route: &McpToolRoute,
        arguments: &Value,
    ) -> Result<CallToolResult, RuntimeFailure> {
        let telemetry_key = (route.key.clone(), route.generation, route.tool_name.clone());
        {
            let mut telemetry = self.telemetry.lock().expect("MCP telemetry lock poisoned");
            let item = telemetry
                .entry(telemetry_key.clone())
                .or_insert_with(|| ToolTelemetry {
                    key: route.key.clone(),
                    generation: route.generation,
                    tool_name: route.tool_name.clone(),
                    calls: 0,
                    successes: 0,
                    failures: 0,
                    last_called_at: None,
                });
            item.calls += 1;
            item.last_called_at = Some(now());
        }
        let session = self
            .routes
            .lock()
            .expect("MCP route lock poisoned")
            .get(&route.key)
            .filter(|published| {
                published.generation == route.generation
                    && published.content_id == route.content_id
                    && published
                        .session
                        .tools()
                        .iter()
                        .any(|tool| tool.name == route.tool_name)
            })
            .map(|published| Arc::clone(&published.session));
        let Some(session) = session else {
            self.finish_call(&telemetry_key, false);
            return Err(RuntimeFailure::new(
                RuntimeStage::Call,
                "MCP route is stale, disabled, or unavailable",
            ));
        };
        match session.call_tool(&route.tool_name, arguments).await {
            Ok(result) => {
                self.finish_call(&telemetry_key, !result.is_error.unwrap_or(false));
                if session.needs_rediscovery() {
                    if let Some(remote) = session.recovery() {
                        let notice = RuntimeFailure::new(RuntimeStage::Discovery, "The service changed its tools; rediscovering without repeating this operation");
                        if self.withdraw_crashed_route(route, &notice, &session) {
                            let receiver = self
                                .cancellations
                                .lock()
                                .unwrap()
                                .get(&route.key)
                                .map(|c| c.subscribe());
                            if let Some(receiver) = receiver {
                                let supervisor = self.clone();
                                let key = route.key.clone();
                                let desired = DesiredGeneration {
                                    content_id: route.content_id.clone(),
                                    generation: route.generation,
                                };
                                let session = Arc::clone(&session);
                                tokio::spawn(async move {
                                    let _ = session.close(SHUTDOWN_TIMEOUT).await;
                                    supervisor
                                        .recover_remote(key, desired, remote, receiver, None)
                                        .await;
                                });
                            }
                        }
                    }
                }
                Ok(result)
            }
            Err(failure) => {
                self.finish_call(&telemetry_key, false);
                if let Some(remote) = session.recovery() {
                    if matches!(
                        failure.stage,
                        RuntimeStage::Indeterminate
                            | RuntimeStage::Transport
                            | RuntimeStage::Authorization
                            | RuntimeStage::RateLimited
                            | RuntimeStage::Protocol
                    ) {
                        if !self.withdraw_crashed_route(route, &failure, &session) {
                            return Err(failure);
                        }
                        let can_refresh = failure.stage == RuntimeStage::Authorization
                            && remote
                                .oauth
                                .as_ref()
                                .is_some_and(|oauth| oauth.can_refresh());
                        if failure.stage == RuntimeStage::Authorization && !can_refresh {
                            if let Some(mut fact) = self.fact(&route.key) {
                                fact.state = ServerState::AwaitingAuthorization;
                                self.set_fact(fact);
                            }
                        } else if matches!(
                            failure.stage,
                            RuntimeStage::Indeterminate
                                | RuntimeStage::Transport
                                | RuntimeStage::RateLimited
                        ) || can_refresh
                        {
                            let receiver = self
                                .cancellations
                                .lock()
                                .unwrap()
                                .get(&route.key)
                                .map(|c| c.subscribe());
                            if let Some(receiver) = receiver {
                                let supervisor = self.clone();
                                let key = route.key.clone();
                                let desired = DesiredGeneration {
                                    content_id: route.content_id.clone(),
                                    generation: route.generation,
                                };
                                let delay = if failure.stage == RuntimeStage::RateLimited {
                                    Some(failure.retry_after.unwrap_or(2))
                                } else {
                                    None
                                };
                                let session = Arc::clone(&session);
                                tokio::spawn(async move {
                                    let _ = session.close(SHUTDOWN_TIMEOUT).await;
                                    supervisor
                                        .recover_remote(key, desired, remote, receiver, delay)
                                        .await;
                                });
                            }
                        }
                    }
                }
                if failure.stage == RuntimeStage::Crash {
                    self.withdraw_crashed_route(route, &failure, &session);
                }
                Err(failure)
            }
        }
    }

    pub fn routes(&self) -> Vec<McpToolRoute> {
        self.routes
            .lock()
            .expect("MCP route lock poisoned")
            .iter()
            .flat_map(|(key, published)| {
                published.session.tools().iter().map(move |tool| {
                    route_from_tool(key, &published.content_id, published.generation, tool)
                })
            })
            .collect()
    }

    pub fn is_available(&self, route: &McpToolRoute) -> bool {
        self.routes
            .lock()
            .unwrap()
            .get(&route.key)
            .is_some_and(|s| {
                s.content_id == route.content_id
                    && s.generation == route.generation
                    && s.session.tools().iter().any(|t| t.name == route.tool_name)
            })
    }

    pub fn fact(&self, key: &ServerRouteKey) -> Option<ServerFact> {
        self.facts
            .lock()
            .expect("MCP facts lock poisoned")
            .get(key)
            .cloned()
    }

    pub fn telemetry(&self) -> Vec<ToolTelemetry> {
        self.telemetry
            .lock()
            .expect("MCP telemetry lock poisoned")
            .values()
            .cloned()
            .collect()
    }

    pub fn set_inactive_fact(&self, fact: ServerFact) -> Result<(), &'static str> {
        if matches!(
            fact.state,
            ServerState::Starting
                | ServerState::Handshaking
                | ServerState::Discovering
                | ServerState::Connected
                | ServerState::Stopping
        ) {
            return Err("active runtime states are owned by reconciliation");
        }
        if self
            .routes
            .lock()
            .expect("MCP route lock poisoned")
            .contains_key(&fact.key)
        {
            return Err("cannot overwrite the fact of a published route");
        }
        self.set_fact(fact);
        Ok(())
    }

    fn is_still_desired(&self, key: &ServerRouteKey, desired: &DesiredGeneration) -> bool {
        self.desired
            .lock()
            .expect("MCP desired-generation lock poisoned")
            .get(key)
            == Some(desired)
    }

    fn set_failure(
        &self,
        key: &ServerRouteKey,
        desired: &DesiredGeneration,
        failure: &RuntimeFailure,
    ) {
        self.set_fact(ServerFact {
            key: key.clone(),
            content_id: Some(desired.content_id.clone()),
            generation: Some(desired.generation),
            state: ServerState::Failed {
                stage: failure.stage,
            },
            last_attempt_at: Some(now()),
            diagnostic: Some(RuntimeDiagnostic::from(failure)),
            tool_count: 0,
        });
    }

    fn set_fact(&self, fact: ServerFact) {
        self.facts
            .lock()
            .expect("MCP facts lock poisoned")
            .insert(fact.key.clone(), fact);
    }

    fn finish_call(&self, key: &TelemetryKey, success: bool) {
        let mut telemetry = self.telemetry.lock().expect("MCP telemetry lock poisoned");
        let item = telemetry
            .get_mut(key)
            .expect("call telemetry was initialized");
        if success {
            item.successes += 1;
        } else {
            item.failures += 1;
        }
    }

    fn withdraw_crashed_route(
        &self,
        route: &McpToolRoute,
        failure: &RuntimeFailure,
        session: &Arc<dyn McpSession>,
    ) -> bool {
        let removed = {
            let mut routes = self.routes.lock().expect("MCP route lock poisoned");
            let current_matches = routes.get(&route.key).is_some_and(|current| {
                current.content_id == route.content_id
                    && current.generation == route.generation
                    && Arc::ptr_eq(&current.session, session)
            });
            current_matches.then(|| routes.remove(&route.key)).flatten()
        };
        if removed.is_some() {
            self.set_fact(ServerFact {
                key: route.key.clone(),
                content_id: Some(route.content_id.clone()),
                generation: Some(route.generation),
                state: if failure.stage == RuntimeStage::Crash {
                    ServerState::Crashed
                } else {
                    ServerState::Failed {
                        stage: failure.stage,
                    }
                },
                last_attempt_at: Some(now()),
                diagnostic: Some(RuntimeDiagnostic::from(failure)),
                tool_count: 0,
            });
        }
        removed.is_some()
    }
}

fn retry_delay(attempt: u32, retry_after: Option<u64>, jitter: u8) -> Option<std::time::Duration> {
    if attempt == 0 || attempt >= 5 || retry_after.is_some_and(|s| s > 10) {
        return None;
    }
    let exponential = (1u64 << attempt).min(10) * 1000;
    let millis = (exponential + u64::from(jitter) * 2)
        .min(10_000)
        .max(retry_after.unwrap_or(0) * 1000);
    Some(std::time::Duration::from_millis(millis))
}

impl From<ConnectionPhase> for ServerState {
    fn from(value: ConnectionPhase) -> Self {
        match value {
            ConnectionPhase::Starting => Self::Starting,
            ConnectionPhase::Handshaking => Self::Handshaking,
            ConnectionPhase::Discovering => Self::Discovering,
        }
    }
}

fn phase_reporter(
    facts: Arc<Mutex<BTreeMap<ServerRouteKey, ServerFact>>>,
    desired: Arc<Mutex<BTreeMap<ServerRouteKey, DesiredGeneration>>>,
    key: ServerRouteKey,
    generation: DesiredGeneration,
    attempted: String,
) -> StateReporter {
    Arc::new(move |phase| {
        if desired
            .lock()
            .expect("MCP desired-generation lock poisoned")
            .get(&key)
            != Some(&generation)
        {
            return;
        }
        facts.lock().expect("MCP facts lock poisoned").insert(
            key.clone(),
            ServerFact {
                key: key.clone(),
                content_id: Some(generation.content_id.clone()),
                generation: Some(generation.generation),
                state: phase.into(),
                last_attempt_at: Some(attempted.clone()),
                diagnostic: None,
                tool_count: 0,
            },
        );
    })
}

fn route_from_tool(
    key: &ServerRouteKey,
    content_id: &str,
    generation: u64,
    tool: &DiscoveredTool,
) -> McpToolRoute {
    McpToolRoute {
        key: key.clone(),
        content_id: content_id.to_string(),
        generation,
        tool_name: tool.name.clone(),
        external_name: external_name(key, &tool.name),
        title: tool.title.clone(),
        description: tool.description.clone(),
        input_schema: tool.input_schema.clone(),
        output_schema: tool.output_schema.clone(),
        annotations: tool.annotations.clone(),
        icons: tool.icons.clone(),
        meta: tool.meta.clone(),
    }
}

fn external_name(key: &ServerRouteKey, tool: &str) -> String {
    const MAX_EXTERNAL_NAME_BYTES: usize = 64;
    let mut digest = Sha256::new();
    digest.update(key.installation_id.as_bytes());
    digest.update([0]);
    digest.update(key.server_id.as_bytes());
    digest.update([0]);
    digest.update(tool.as_bytes());
    let digest = digest.finalize();
    let suffix = digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let installation = safe_name(&key.installation_id, 12);
    let server = safe_name(&key.server_id, 20);
    let mut tool = safe_name(tool, 28);
    let candidate = format!("mcp__{}__{}__{}__{}", installation, server, tool, suffix);
    if candidate.len() <= MAX_EXTERNAL_NAME_BYTES {
        return candidate;
    }

    let excess = candidate.len() - MAX_EXTERNAL_NAME_BYTES;
    tool.truncate(tool.len() - excess);
    let bounded = format!("mcp__{}__{}__{}__{}", installation, server, tool, suffix);
    debug_assert_eq!(bounded.len(), MAX_EXTERNAL_NAME_BYTES);
    bounded
}

fn safe_name(value: &str, maximum: usize) -> String {
    let mut output = String::new();
    for character in value.chars() {
        if output.len() >= maximum {
            break;
        }
        if character.is_ascii_alphanumeric() || character == '_' {
            output.push(character.to_ascii_lowercase());
        } else if !output.ends_with('_') {
            output.push('_');
        }
    }
    if output.is_empty() {
        output.push('x');
    }
    output
}

fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod remote_recovery_tests {
    use super::*;
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: a sixth attempt, oversized Retry-After, or jitter beyond
    // ten seconds continues recovery, or the initial delay is unbounded.
    #[test]
    fn ut_pap_612_recovery_delay_is_bounded_and_rate_limit_respected() {
        use std::time::Duration;
        assert_eq!(retry_delay(0, None, 0), None);
        assert_eq!(retry_delay(5, None, 0), None);
        assert_eq!(retry_delay(4, Some(11), 0), None);
        for attempt in 1..5 {
            for jitter in [0, 1, 255] {
                let delay = retry_delay(attempt, Some(7), jitter).unwrap();
                assert!(delay >= Duration::from_secs(7));
                assert!(delay <= Duration::from_secs(10));
            }
        }
        assert_eq!(retry_delay(1, None, 0), Some(Duration::from_secs(2)));
        assert_eq!(retry_delay(1, None, 255), Some(Duration::from_millis(2510)));
    }
    struct FailingConnector {
        calls: Arc<std::sync::atomic::AtomicU64>,
        stage: RuntimeStage,
        wait: std::time::Duration,
        retry_after: Option<u64>,
    }
    #[async_trait::async_trait]
    impl McpConnector for FailingConnector {
        async fn connect(
            &self,
            _launch: RuntimeLaunch,
            _reporter: StateReporter,
        ) -> Result<Arc<dyn McpSession>, RuntimeFailure> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(self.wait).await;
            let mut error = RuntimeFailure::new(self.stage, "controlled failure");
            error.retry_after = self.retry_after;
            Err(error)
        }
    }
    fn remote() -> super::super::remote::RemoteLaunch {
        super::super::remote::RemoteLaunch {
            metadata: super::super::RemoteMetadata {
                transport: super::super::RemoteTransport::StreamableHttp,
                url: "https://example.com/mcp".into(),
                headers: BTreeMap::new(),
                unsupported_reason: String::new(),
            },
            secrets: BTreeMap::new(),
            oauth: None,
        }
    }
    fn key() -> ServerRouteKey {
        ServerRouteKey {
            installation_id: "0123456789abcdef0123456789abcdef".into(),
            server_id: "remote".into(),
        }
    }
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: recovery attempts a sixth connection, exceeds sixty
    // seconds, loops on auth/protocol errors, or ignores an oversized Retry-After.
    #[tokio::test(start_paused = true)]
    async fn ut_pap_612_recovery_attempt_time_and_permanent_failure_budgets() {
        use std::{
            sync::atomic::{AtomicU64, Ordering},
            time::Duration,
        };
        for (stage, wait, retry_after, expected) in [
            (RuntimeStage::Transport, Duration::ZERO, None, 5),
            (RuntimeStage::Transport, Duration::from_secs(31), None, 2),
            (RuntimeStage::RateLimited, Duration::ZERO, Some(11), 1),
            (RuntimeStage::Authorization, Duration::ZERO, None, 1),
            (RuntimeStage::Protocol, Duration::ZERO, None, 1),
            (RuntimeStage::Handshake, Duration::ZERO, None, 1),
            (RuntimeStage::Discovery, Duration::ZERO, None, 1),
        ] {
            let calls = Arc::new(AtomicU64::new(0));
            let supervisor = McpSupervisor::new(Arc::new(FailingConnector {
                calls: calls.clone(),
                stage,
                wait,
                retry_after,
            }));
            let desired = DesiredGeneration {
                content_id: "content".into(),
                generation: 1,
            };
            supervisor
                .desired
                .lock()
                .unwrap()
                .insert(key(), desired.clone());
            let (_sender, receiver) = tokio::sync::watch::channel(false);
            let started = tokio::time::Instant::now();
            supervisor
                .recover_remote(key(), desired, remote(), receiver, None)
                .await;
            assert_eq!(calls.load(Ordering::SeqCst), expected, "{stage:?}");
            assert!(started.elapsed() <= Duration::from_secs(60), "{stage:?}");
            assert!(supervisor.routes().is_empty());
            if stage == RuntimeStage::Authorization {
                assert_eq!(
                    supervisor.fact(&key()).unwrap().state,
                    ServerState::AwaitingAuthorization
                );
            }
        }
    }
    // CONFORMANCE: REQ-PAP-339 / UT-PAP-612
    // COUNTEREXAMPLE: disable leaves a pending connect/retry capable of
    // republishing tools or adding attempts after the desired owner is removed.
    #[tokio::test(start_paused = true)]
    async fn ut_pap_612_disable_cancels_connect_and_backoff() {
        use std::{
            sync::atomic::{AtomicU64, Ordering},
            time::Duration,
        };
        for wait in [Duration::ZERO, Duration::from_secs(600)] {
            let calls = Arc::new(AtomicU64::new(0));
            let supervisor = McpSupervisor::new(Arc::new(FailingConnector {
                calls: calls.clone(),
                stage: RuntimeStage::Transport,
                wait,
                retry_after: None,
            }));
            supervisor.start_remote(RuntimeLaunch {
                installation_id: key().installation_id,
                server_id: key().server_id,
                content_id: "content".into(),
                generation: 1,
                connection: super::super::RuntimeConnection::Remote(remote()),
            });
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            supervisor.disable(&key()).await;
            tokio::time::advance(Duration::from_secs(600)).await;
            tokio::task::yield_now().await;
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(supervisor.routes().is_empty());
            assert_eq!(supervisor.fact(&key()).unwrap().state, ServerState::Stopped);
        }
    }
}
