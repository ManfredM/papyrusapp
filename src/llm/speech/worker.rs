//! REQ-PAP-164/165/170 / DET-PAP-152: supervised, generation-isolated speech.
//! Native code never runs in this actor. A wedged child cannot block its clock.
use super::speech::{
    ListeningStyle, SpeechFuture, SpeechLoader, SpeechModel, SpeechProfile, SpeechStream,
};
use crate::speech::acquire::ServingModel;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

const MAX_FRAME: usize = 1024 * 1024;
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct Deadlines {
    operation: Duration,
    /// Issue #1356: Feed and Finish of a listening session. The page holds
    /// 30 s of audio, so a slow step waits that long before it counts as a
    /// stopped worker; dictation keeps `operation`.
    listening: Duration,
    load: Duration,
    kill: Duration,
    retry: Duration,
    handshake: Duration,
}
impl Default for Deadlines {
    fn default() -> Self {
        Self {
            operation: Duration::from_secs(4),
            listening: Duration::from_secs(30),
            load: Duration::from_secs(120),
            kill: Duration::from_secs(2),
            retry: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SpeechBackend {
    #[default]
    Voxtral,
    Nemotron,
}

impl SpeechBackend {
    pub(crate) fn is_voxtral(&self) -> bool {
        matches!(self, Self::Voxtral)
    }

    pub(crate) fn from_repo(repo: &str) -> Self {
        if crate::speech::pin::SpeechPin::shipped_nemotron().is_ok_and(|pin| pin.repo == repo) {
            Self::Nemotron
        } else {
            Self::Voxtral
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Init {
    pub port: u16,
    pub token: String,
    pub snapshot: PathBuf,
    pub revision: String,
    pub efficient: bool,
    #[serde(default, skip_serializing_if = "SpeechBackend::is_voxtral")]
    pub backend: SpeechBackend,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Open {
        session: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listening_model: Option<PathBuf>,
        /// Issue #1098: omitted for the default, so the existing wire is unchanged.
        #[serde(default, skip_serializing_if = "ListeningStyle::is_attributed")]
        listening_style: ListeningStyle,
    },
    Feed {
        session: u64,
        pcm: Vec<f32>,
    },
    Finish {
        session: u64,
    },
}
impl Request {
    fn session(&self) -> u64 {
        match self {
            Self::Open { session, .. } | Self::Feed { session, .. } | Self::Finish { session } => {
                *session
            }
        }
    }
    /// Issue #1356: an ambient listening session, with or without speaker labels.
    fn listening(&self) -> bool {
        matches!(self, Self::Open { listening_model, listening_style, .. }
            if listening_model.is_some() || !listening_style.is_attributed())
    }
    pub(crate) fn valid(&self, active: Option<u64>) -> bool {
        match self {
            Self::Open { session, .. } => *session != 0 && active.is_none(),
            Self::Feed { session, pcm } => {
                active == Some(*session)
                    && !pcm.is_empty()
                    && pcm.len() <= 16_000
                    && pcm.iter().all(|sample| sample.is_finite())
            }
            Self::Finish { session } => active == Some(*session),
        }
    }
}
#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Ready {},
    Opened {
        session: u64,
    },
    Text {
        session: u64,
        texts: Vec<String>,
        /// Issue #1098: text recognised but not yet attributed.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        waiting: String,
        /// Issue #1371: the stream's recognition counts after this feed.
        #[serde(default, skip_serializing_if = "super::speech::StreamSteps::is_empty")]
        steps: super::speech::StreamSteps,
    },
    Finished {
        session: u64,
        text: String,
    },
    Error {
        message: String,
    },
}
impl Reply {
    fn answers(&self, request: &Request) -> bool {
        match (request, self) {
            (Request::Open { session: a, .. }, Self::Opened { session: b })
            | (Request::Feed { session: a, .. }, Self::Text { session: b, .. })
            | (Request::Finish { session: a }, Self::Finished { session: b, .. }) => a == b,
            _ => false,
        }
    }
}

pub(crate) async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    out: &mut W,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|_| "invalid speech message")?;
    if bytes.is_empty() || bytes.len() > MAX_FRAME {
        return Err("speech message exceeds its bound".into());
    }
    out.write_u32(bytes.len() as u32)
        .await
        .map_err(|_| "speech worker disconnected")?;
    out.write_all(&bytes)
        .await
        .map_err(|_| "speech worker disconnected")?;
    out.flush()
        .await
        .map_err(|_| "speech worker disconnected".into())
}
pub(crate) async fn read_frame<R: AsyncRead + Unpin, T: serde::de::DeserializeOwned>(
    input: &mut R,
) -> Result<T, String> {
    let size = input
        .read_u32()
        .await
        .map_err(|_| "speech worker disconnected")? as usize;
    if size == 0 || size > MAX_FRAME {
        return Err("speech message exceeds its bound".into());
    }
    let mut bytes = vec![0; size];
    input
        .read_exact(&mut bytes)
        .await
        .map_err(|_| "speech worker disconnected")?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid speech worker response".into())
}

#[derive(Clone)]
struct Program {
    executable: PathBuf,
    args: Vec<String>,
}
#[derive(Clone)]
struct Spec {
    program: Program,
    serving: ServingModel,
    profile: SpeechProfile,
    deadlines: Deadlines,
    quarantine: Arc<std::sync::Mutex<Vec<Child>>>,
}
struct Worker {
    child: Child,
    socket: Option<TcpStream>,
    active: Option<u64>,
    /// Issue #1356: the active session listens, so its steps get `listening`.
    listening: bool,
}
impl Worker {
    async fn retire(&mut self, limit: Duration) -> Result<(), String> {
        if self
            .child
            .try_wait()
            .map_err(|_| "cannot inspect speech worker")?
            .is_some()
        {
            self.socket = None;
            return Ok(());
        }
        self.socket = None;
        self.child
            .start_kill()
            .map_err(|_| "cannot stop the speech worker")?;
        tokio::time::timeout(limit, self.child.wait())
            .await
            .map_err(|_| "the operating system has not stopped the speech worker; retrying safely")?
            .map_err(|_| "cannot reap the speech worker")?;
        Ok(())
    }
    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
    async fn exchange(&mut self, request: &Request, limit: Duration) -> Result<Reply, String> {
        let limit = if matches!(
            request,
            Request::Open {
                listening_model: Some(_),
                ..
            }
        ) {
            limit.max(Duration::from_secs(30))
        } else {
            limit
        };
        let socket = self.socket.as_mut().ok_or("speech worker is recovering")?;
        tokio::time::timeout(limit, async {
            write_frame(socket, request).await?;
            let reply: Reply = read_frame(socket).await?;
            if reply.answers(request) {
                Ok(reply)
            } else {
                Err("the speech worker failed; its state will be discarded".into())
            }
        })
        .await
        .map_err(|_| "the speech worker stopped responding; recovering locally")?
    }
}

// Keep the handle even after timeout: no second process until death is confirmed.
async fn retire(worker: &mut Option<Worker>, limits: Deadlines) -> Result<(), String> {
    if let Some(current) = worker {
        current.retire(limits.kill).await?;
    }
    *worker = None;
    Ok(())
}
async fn launch(worker: &mut Option<Worker>, spec: &Spec) -> Result<(), String> {
    retire(worker, spec.deadlines).await?;
    {
        let mut quarantine = spec
            .quarantine
            .lock()
            .map_err(|_| "speech retirement state unavailable")?;
        quarantine.retain_mut(|child| match child.try_wait() {
            Ok(Some(_)) => false,
            _ => {
                let _ = child.start_kill();
                true
            }
        });
        if !quarantine.is_empty() {
            return Err("the previous speech worker has not exited; retrying safely".into());
        }
    }
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| "cannot create the private speech connection")?;
    let token = crate::security::SessionToken::generate();
    let init = Init {
        port: listener
            .local_addr()
            .map_err(|_| "cannot address speech connection")?
            .port(),
        token: token.as_str().into(),
        snapshot: spec.serving.snapshot.clone(),
        revision: spec.serving.revision.clone(),
        efficient: spec.profile == SpeechProfile::Efficient,
        backend: SpeechBackend::from_repo(&spec.serving.repo),
    };
    let mut command = Command::new(&spec.program.executable);
    command
        .args(&spec.program.args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for name in [
        "PATH",
        "HOME",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "SYSTEMROOT",
        "WINDIR",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    // Issue #1100: development builds pass the timing-shift calibration on.
    if cfg!(feature = "development-build") {
        if let Some(value) = std::env::var_os("PAPYRUS_LISTENING_SPAN_SHIFT_MS") {
            command.env("PAPYRUS_LISTENING_SPAN_SHIFT_MS", value);
        }
    }
    command
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1");
    let child = command
        .spawn()
        .map_err(|_| "cannot start the local speech worker")?;
    *worker = Some(Worker {
        child,
        socket: None,
        active: None,
        listening: false,
    });
    let current = worker.as_mut().expect("child retained before any await");
    let connected = tokio::time::timeout(spec.deadlines.handshake, async {
        let mut input = current
            .child
            .stdin
            .take()
            .ok_or("missing private speech input")?;
        write_frame(&mut input, &init).await?;
        drop(input);
        loop {
            let (mut socket, _) = listener
                .accept()
                .await
                .map_err(|_| "speech connection failed")?;
            let mut offered = [0; 64];
            if matches!(
                tokio::time::timeout(Duration::from_millis(100), socket.read_exact(&mut offered))
                    .await,
                Ok(Ok(_))
            ) && std::str::from_utf8(&offered).is_ok_and(|value| token.verify(value))
            {
                socket
                    .set_nodelay(true)
                    .map_err(|_| "speech connection failed")?;
                return Ok::<_, String>(socket);
            }
        }
    })
    .await
    .map_err(|_| "speech worker did not authenticate in time")??;
    drop(listener);
    current.socket = Some(connected);
    let reply: Reply = tokio::time::timeout(
        spec.deadlines.load,
        read_frame(current.socket.as_mut().unwrap()),
    )
    .await
    .map_err(|_| "local speech model loading timed out")??;
    if reply != (Reply::Ready {}) {
        return Err("the local speech model could not be loaded".into());
    }
    Ok(())
}

struct Call {
    request: Option<Request>,
    abandon: u64,
    answer: oneshot::Sender<Result<Reply, String>>,
}
struct WorkerModel {
    revision: String,
    sender: mpsc::Sender<Call>,
    ready: Arc<AtomicBool>,
    failure: Arc<std::sync::RwLock<Option<String>>>,
}
impl WorkerModel {
    async fn create(spec: Spec) -> Result<Arc<dyn SpeechModel>, String> {
        let (sender, receiver) = mpsc::channel(1);
        let (boot, loaded) = oneshot::channel();
        let ready = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(std::sync::RwLock::new(None));
        let revision = spec.serving.revision.clone();
        tokio::spawn(supervise(
            spec,
            receiver,
            ready.clone(),
            failure.clone(),
            boot,
        ));
        let model = Arc::new(Self {
            revision,
            sender,
            ready,
            failure,
        });
        loaded.await.map_err(|_| "speech supervisor stopped")??;
        Ok(model)
    }
}
async fn ask(sender: &mpsc::Sender<Call>, request: Request) -> Result<Reply, String> {
    let (answer, result) = oneshot::channel();
    sender
        .send(Call {
            request: Some(request),
            abandon: 0,
            answer,
        })
        .await
        .map_err(|_| "speech supervisor stopped")?;
    result.await.map_err(|_| "speech supervisor stopped")?
}
impl SpeechModel for WorkerModel {
    fn revision(&self) -> &str {
        &self.revision
    }
    fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }
    fn failure(&self) -> Option<String> {
        self.failure.read().ok().and_then(|fact| fact.clone())
    }
    fn open_stream(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        self.open_mode(None, ListeningStyle::Attributed)
    }
    fn open_listening(&self, path: PathBuf) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        self.open_mode(Some(path), ListeningStyle::Attributed)
    }
    fn open_unlabelled(&self) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        self.open_mode(None, ListeningStyle::Unlabelled)
    }
}
impl WorkerModel {
    fn open_mode(
        &self,
        listening_model: Option<PathBuf>,
        listening_style: ListeningStyle,
    ) -> SpeechFuture<'_, Box<dyn SpeechStream>> {
        Box::pin(async move {
            let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
            ask(
                &self.sender,
                Request::Open {
                    session,
                    listening_model,
                    listening_style,
                },
            )
            .await?;
            Ok(Box::new(WorkerStream {
                sender: self.sender.clone(),
                session,
                finished: false,
                waiting: String::new(),
                steps: Default::default(),
            }) as Box<dyn SpeechStream>)
        })
    }
}
struct WorkerStream {
    sender: mpsc::Sender<Call>,
    session: u64,
    finished: bool,
    waiting: String,
    steps: super::speech::StreamSteps,
}
impl SpeechStream for WorkerStream {
    fn feed(&mut self, pcm: Vec<f32>) -> SpeechFuture<'_, Vec<String>> {
        Box::pin(async move {
            if self.finished {
                return Err("the dictation session is already finished".into());
            }
            let request = Request::Feed {
                session: self.session,
                pcm,
            };
            if !request.valid(Some(self.session)) {
                return Err("invalid speech samples".into());
            }
            match ask(&self.sender, request).await? {
                Reply::Text {
                    texts,
                    waiting,
                    steps,
                    ..
                } => {
                    self.waiting = waiting;
                    self.steps = steps;
                    Ok(texts)
                }
                _ => Err("invalid speech feed response".into()),
            }
        })
    }
    fn finish(&mut self) -> SpeechFuture<'_, String> {
        Box::pin(async move {
            if self.finished {
                return Err("the dictation session is already finished".into());
            }
            match ask(
                &self.sender,
                Request::Finish {
                    session: self.session,
                },
            )
            .await?
            {
                Reply::Finished { text, .. } => {
                    self.finished = true;
                    Ok(text)
                }
                _ => Err("invalid speech finish response".into()),
            }
        })
    }
    fn waiting(&self) -> String {
        self.waiting.clone()
    }
    fn steps(&self) -> super::speech::StreamSteps {
        self.steps
    }
}
impl Drop for WorkerStream {
    fn drop(&mut self) {
        if !self.finished {
            let (answer, _) = oneshot::channel();
            // A full queue is also safe: the next Open retires an active old
            // session, and a canceled queued request is refused by the actor.
            let _ = self.sender.try_send(Call {
                request: None,
                abandon: self.session,
                answer,
            });
        }
    }
}

async fn supervise(
    spec: Spec,
    mut receiver: mpsc::Receiver<Call>,
    ready: Arc<AtomicBool>,
    failure: Arc<std::sync::RwLock<Option<String>>>,
    boot: oneshot::Sender<Result<(), String>>,
) {
    let mut worker = None;
    let first = launch(&mut worker, &spec).await;
    record_load(&ready, &failure, &first);
    let boot_ok = first.is_ok();
    if !boot_ok {
        retire_or_quarantine(&mut worker, &spec).await;
        let _ = boot.send(first);
        return;
    }
    if boot.send(first).is_err() {
        retire_or_quarantine(&mut worker, &spec).await;
        return;
    }
    let mut retained_call = None;
    'actor: loop {
        let mut call = match retained_call.take() {
            Some(call) => Some(call),
            None => tokio::select! {
                call = receiver.recv() => match call { Some(call) => Some(call), None => break },
                _ = tokio::time::sleep(if ready.load(Ordering::Acquire) { Duration::from_secs(1) } else { spec.deadlines.retry }) => None,
            },
        };
        if let Some(Call {
            request: None,
            abandon,
            ..
        }) = &call
        {
            if worker.as_ref().and_then(|w| w.active) == Some(*abandon) {
                ready.store(false, Ordering::Release);
                let _ = retire(&mut worker, spec.deadlines).await;
            }
        }
        while worker
            .as_mut()
            .is_none_or(|w| w.socket.is_none() || w.exited())
        {
            ready.store(false, Ordering::Release);
            let loaded = launch(&mut worker, &spec).await;
            record_load(&ready, &failure, &loaded);
            if let Err(error) = loaded {
                let _ = retire(&mut worker, spec.deadlines).await;
                let pending_open = call.as_ref().is_some_and(|call| {
                    matches!(call.request.as_ref(), Some(Request::Open { .. }))
                        && !call.answer.is_closed()
                });
                if pending_open {
                    // REQ-PAP-164 / DET-PAP-152: a retained browser Start is
                    // one still-live Open, not one replacement attempt. Keep
                    // it across transient launch/load failures; never replay
                    // Feed or Finish, and observe cancellation before applying
                    // it to a later healthy generation.
                    tokio::time::sleep(spec.deadlines.retry).await;
                    if call.as_ref().is_some_and(|call| call.answer.is_closed()) {
                        continue 'actor;
                    }
                    continue;
                }
                if let Some(call) = call.take() {
                    let _ = call.answer.send(Err(error));
                }
                continue 'actor;
            }
        }
        let Some(Call {
            request: Some(request),
            abandon,
            answer,
        }) = call
        else {
            continue;
        };
        if answer.is_closed() {
            let abandoned = worker
                .as_ref()
                .and_then(|worker| worker.active)
                .is_some_and(|active| {
                    active == request.session()
                        || (matches!(request, Request::Open { .. }) && active < request.session())
                });
            if abandoned {
                ready.store(false, Ordering::Release);
                let _ = retire(&mut worker, spec.deadlines).await;
            }
            continue;
        }
        let session = request.session();
        if matches!(request, Request::Open { .. }) && worker.as_ref().unwrap().active.is_some() {
            ready.store(false, Ordering::Release);
            let loaded = launch(&mut worker, &spec).await;
            record_load(&ready, &failure, &loaded);
            if let Err(error) = loaded {
                let _ = retire(&mut worker, spec.deadlines).await;
                // REQ-PAP-164 / DET-PAP-152: this is the second launch seam:
                // an Open reached an older generation before exit observation.
                // Its replacement failure is no more terminal than failure in
                // the absent/exited-worker loop above. Retain that same call.
                retained_call = Some(Call {
                    request: Some(request),
                    abandon,
                    answer,
                });
                tokio::time::sleep(spec.deadlines.retry).await;
                if retained_call
                    .as_ref()
                    .is_some_and(|call| call.answer.is_closed())
                {
                    retained_call = None;
                }
                let _ = error; // readiness already carries the bounded fact
                continue 'actor;
            }
            ready.store(true, Ordering::Release);
        } else if !matches!(request, Request::Open { .. })
            && worker.as_ref().unwrap().active != Some(session)
        {
            let _ = answer.send(Err("the old dictation session is no longer active".into()));
            continue;
        }
        let current = worker.as_mut().unwrap();
        let pending_open = matches!(request, Request::Open { .. });
        let limit = if current.listening && !pending_open {
            spec.deadlines.listening
        } else {
            spec.deadlines.operation
        };
        let result = current.exchange(&request, limit).await;
        if result.is_ok() {
            match &request {
                Request::Open { .. } => {
                    current.active = Some(session);
                    current.listening = request.listening();
                }
                Request::Finish { .. } => {
                    current.active = None;
                    current.listening = false;
                }
                _ => {}
            }
        } else {
            ready.store(false, Ordering::Release);
            if let Err(error) = retire(&mut worker, spec.deadlines).await {
                record_load(&ready, &failure, &Err(error.clone()));
                if !pending_open {
                    let _ = answer.send(Err(error));
                    continue;
                }
            }
            if pending_open {
                // REQ-PAP-164 / DET-PAP-152: Ready is not Opened. A worker
                // that fails its Open exchange still has uncertain state and
                // must be retired, but the waiting browser Start remains the
                // same live request. Feed and Finish continue to fail normally.
                retained_call = Some(Call {
                    request: Some(request),
                    abandon,
                    answer,
                });
                tokio::time::sleep(spec.deadlines.retry).await;
                if retained_call
                    .as_ref()
                    .is_some_and(|call| call.answer.is_closed())
                {
                    retained_call = None;
                }
                continue 'actor;
            }
        }
        if answer.send(result).is_err() && worker.as_ref().and_then(|w| w.active) == Some(session) {
            ready.store(false, Ordering::Release);
            let _ = retire(&mut worker, spec.deadlines).await;
        }
        // Reload eagerly after failure, never re-enable capture automatically.
        if !ready.load(Ordering::Acquire) && !receiver.is_closed() {
            let loaded = launch(&mut worker, &spec).await;
            record_load(&ready, &failure, &loaded);
            if loaded.is_err() {
                let _ = retire(&mut worker, spec.deadlines).await;
            }
        }
    }
    ready.store(false, Ordering::Release);
    retire_or_quarantine(&mut worker, &spec).await;
}

fn record_load(
    ready: &AtomicBool,
    failure: &std::sync::RwLock<Option<String>>,
    result: &Result<(), String>,
) {
    if let Ok(mut fact) = failure.write() {
        *fact = result.as_ref().err().cloned();
    }
    ready.store(result.is_ok(), Ordering::Release);
}

async fn retire_or_quarantine(worker: &mut Option<Worker>, spec: &Spec) {
    if retire(worker, spec.deadlines).await.is_err() {
        if let Some(worker) = worker.take() {
            if let Ok(mut quarantine) = spec.quarantine.lock() {
                quarantine.push(worker.child);
            }
        }
    }
}

/// Explicit executable injection is for native evidence; production passes
/// current_exe, never an environment-controlled worker program.
pub fn loader_at(executable: PathBuf, profile: SpeechProfile) -> SpeechLoader {
    let quarantine = Arc::new(std::sync::Mutex::new(Vec::new()));
    Arc::new(move |serving| {
        Box::pin(WorkerModel::create(Spec {
            quarantine: quarantine.clone(),
            program: Program {
                executable: executable.clone(),
                args: vec!["--speech-worker".into()],
            },
            serving,
            profile,
            deadlines: Deadlines::default(),
        }))
    })
}

/// Issue #1356 / DET-PAP-152: raise the calling thread to the user-interactive
/// QoS class, so a busy Mac schedules listening before background work.
/// Returns whether the class was set.
pub fn raise_priority() -> bool {
    #[cfg(target_os = "macos")]
    {
        // Only changes the calling thread's scheduling class.
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
                == 0
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Issue #1356: the worker's runtime. A macOS thread starts at the default
/// class rather than its creator's, so every runtime thread raises its own.
pub fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    raise_priority();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .on_thread_start(|| {
            raise_priority();
        })
        .build()
}

/// Internal mode, entered before the executable can touch app/user bootstrap.
pub async fn run_child() -> Result<(), String> {
    let init: Init = read_frame(&mut tokio::io::stdin()).await?;
    if init.token.len() != 64
        || !init.token.bytes().all(|b| b.is_ascii_hexdigit())
        || !init.snapshot.is_absolute()
    {
        return Err("invalid speech initialization".into());
    }
    let mut socket = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, init.port))
        .await
        .map_err(|_| "speech parent disappeared")?;
    socket
        .set_nodelay(true)
        .map_err(|_| "speech connection failed")?;
    socket
        .write_all(init.token.as_bytes())
        .await
        .map_err(|_| "speech parent disappeared")?;
    #[cfg(feature = "native-inference")]
    {
        super::speech_native::serve_worker(socket, init).await
    }
    #[cfg(not(feature = "native-inference"))]
    {
        Err("this executable has no native speech engine".into())
    }
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
