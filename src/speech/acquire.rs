//! The background acquirer (DET-PAP-150, REQ-PAP-166, REQ-PAP-167).
//!
//! One pass per startup — no timers, no loops, no prompts. The pass decides
//! in order: the configuration switch, residency, the space gate, the
//! fetch, verification, the ledger, and the superseded sweep. Every outcome
//! lands in the shared status the readiness resource serializes
//! (DET-PAP-151) and the models surface renders; nothing here ever touches
//! the chat engine, its permit, or the request path.
//!
//! The status carries two independent facts, because REQ-PAP-167 requires
//! them to differ during an update: `phase` is what the acquirer is doing
//! (preparing, refused, failed, done), and `serving` is what dictation may
//! use *right now* — the current pin when resident, otherwise the newest
//! ledgered checkpoint still verifiable on disk. The microphone follows
//! `serving`; the models surface narrates `phase`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use super::ledger;
use super::pin::{PinnedFile, SpeechPin};
use crate::space;

/// DD-118: the pin's recorded size plus this fixed margin must fit on the
/// model-cache volume before a byte moves. Fixed rather than proportional,
/// because "ten percent" protects the wrong quantity on both very large and
/// very small volumes.
pub const SPACE_MARGIN_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// What the acquirer is doing (DET-PAP-151). Renders as one sentence in the
/// models surface, never in the composer.
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechPhase {
    /// Disabled by configuration (DD-120): nothing happened, on purpose.
    Off,
    /// The background fetch is under way (or has not decided yet).
    Preparing { done_bytes: u64, total_bytes: u64 },
    /// The pinned checkpoint is resident and verified.
    Ready,
    /// The space gate refused (REQ-PAP-169); re-evaluated next startup.
    NoRoom { needed: u64, available: u64 },
    /// One attempt failed, with its fact; re-evaluated next startup.
    Failed { fact: String },
}

/// What a dictation session may load right now.
#[derive(Clone, Debug, PartialEq)]
pub struct ServingModel {
    pub repo: String,
    pub revision: String,
    pub snapshot: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeechStatus {
    pub phase: SpeechPhase,
    pub serving: Option<ServingModel>,
}

pub type SharedSpeechState = Arc<RwLock<SpeechStatus>>;

pub fn shared_state() -> SharedSpeechState {
    // Until the pass has decided anything, the truthful answer is "not
    // ready, not refused, nothing serving yet".
    Arc::new(RwLock::new(SpeechStatus {
        phase: SpeechPhase::Preparing {
            done_bytes: 0,
            total_bytes: 0,
        },
        serving: None,
    }))
}

fn set(state: &SharedSpeechState, status: SpeechStatus) {
    if let Ok(mut guard) = state.write() {
        *guard = status;
    }
}

pub fn snapshot_of(state: &SharedSpeechState) -> SpeechStatus {
    state
        .read()
        .map(|guard| guard.clone())
        .unwrap_or(SpeechStatus {
            phase: SpeechPhase::Failed {
                fact: "speech state lock poisoned".into(),
            },
            serving: None,
        })
}

/// One file the pass wants fetched into the snapshot directory.
pub struct FileJob<'a> {
    pub pin: &'a SpeechPin,
    pub file: &'a PinnedFile,
    pub snapshot: &'a Path,
}

/// Why a fetch attempt ended (DET-PAP-150 4a). "Try again" and "stop" are
/// different facts, and an error message cannot be asked which one it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchFault {
    /// The transfer broke in flight. Worth another attempt, because the next
    /// one resumes from the partial rather than starting over.
    Transient(String),
    /// Repetition will not change the answer.
    Terminal(String),
}

impl FetchFault {
    /// The fact to report once no attempt remains.
    pub fn fact(self) -> String {
        match self {
            FetchFault::Transient(fact) | FetchFault::Terminal(fact) => fact,
        }
    }
}

/// How hard a broken transfer is retried before the run gives up
/// (DET-PAP-150 4a). A parameter rather than a constant so the unit level can
/// zero the delay and assert attempt counts without waiting for them.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Total attempts including the first.
    pub attempts: u32,
    /// First wait; each further wait doubles it.
    pub base_delay: std::time::Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            attempts: 3,
            base_delay: std::time::Duration::from_secs(2),
        }
    }
}

type FetchFuture<'a> = Pin<Box<dyn Future<Output = Result<(), FetchFault>> + Send + 'a>>;

/// Pins a closure to the higher-ranked fetch-seam signature the compiler
/// cannot infer for closure literals on its own.
fn fetch_seam<F>(fetch: F) -> F
where
    F: for<'a> Fn(FileJob<'a>) -> FetchFuture<'a> + Sync,
{
    fetch
}

/// REQ-PAP-167's continuity: while the pin is not resident, dictation may
/// still use the newest ledgered checkpoint whose archived declaration
/// verifies on disk. An unreadable ledger yields nothing — it must not
/// invent a servable model.
fn serving_fallback(pin: &SpeechPin, hub_cache: &Path, data_dir: &Path) -> Option<ServingModel> {
    let rows = ledger::read(data_dir).ok()?;
    rows.iter()
        .filter(|row| row.repo == pin.repo && row.revision != pin.revision)
        .max_by_key(|row| row.completed_at)
        .and_then(|row| {
            row.resident_snapshot(hub_cache)
                .map(|snapshot| ServingModel {
                    repo: row.repo.clone(),
                    revision: row.revision.clone(),
                    snapshot,
                })
        })
}

/// The complete pass, with its two outward-reaching steps — the space probe
/// and the per-file fetch — as seams, so the decision order and its
/// side-effect counts are provable without a network or a full volume
/// (UT-PAP-192). `acquire_once` binds the real seams.
#[allow(clippy::too_many_arguments)]
pub async fn acquire_pass(
    enabled: bool,
    pin: Result<SpeechPin, String>,
    hub_cache: &Path,
    data_dir: &Path,
    state: &SharedSpeechState,
    space_probe: &(dyn Fn(&Path, u64) -> Result<u64, space::RequireError> + Sync),
    fetch: &(dyn for<'a> Fn(FileJob<'a>) -> FetchFuture<'a> + Sync),
    retry: RetryPolicy,
) {
    // 1. The configuration switch means nothing happens — not even a probe,
    //    and nothing serves (DD-120: off means off).
    if !enabled {
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Off,
                serving: None,
            },
        );
        return;
    }

    // 2. A broken declaration is a fact, never a default download — and
    //    never a reason to stop serving what already verifies.
    let pin = match pin {
        Ok(pin) => pin,
        Err(fact) => {
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::Failed { fact },
                    serving: None,
                },
            );
            return;
        }
    };

    // 3. Resident and verified: ready, and sweep anything a previous run's
    //    swap left superseded (a crash between swap and sweep must not
    //    strand a ledgered snapshot forever).
    if let Some(snapshot) = pin.resident_snapshot(hub_cache) {
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Ready,
                serving: Some(ServingModel {
                    repo: pin.repo.clone(),
                    revision: pin.revision.clone(),
                    snapshot,
                }),
            },
        );
        sweep_superseded(&pin, hub_cache, data_dir);
        return;
    }

    // Not resident: whatever ledgered predecessor still verifies keeps
    // serving through every phase below (REQ-PAP-167).
    let serving = serving_fallback(&pin, hub_cache, data_dir);

    // 4. The space gate, before the first byte moves (REQ-PAP-169). The
    //    refusal ends the run: no retry, no nag, re-evaluated next startup.
    let needed = pin.total_bytes.saturating_add(SPACE_MARGIN_BYTES);
    match space_probe(hub_cache, needed) {
        Ok(_available) => {}
        Err(space::RequireError::Insufficient(refusal)) => {
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::NoRoom {
                        needed,
                        available: refusal.available,
                    },
                    serving,
                },
            );
            return;
        }
        Err(space::RequireError::Io(error)) => {
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::Failed {
                        fact: format!("cannot measure free space: {error}"),
                    },
                    serving,
                },
            );
            return;
        }
    }

    // 5. Fetch what is missing, one attempt per run. Files already present
    //    at their pinned size are skipped — the resume rule.
    let snapshot = pin.snapshot_dir(hub_cache);
    if let Err(error) = crate::library_fs::create_dir_all(&snapshot) {
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Failed {
                    fact: format!("cannot create {}: {error}", snapshot.display()),
                },
                serving,
            },
        );
        return;
    }
    let mut done: u64 = pin
        .files
        .iter()
        .filter(|file| file_is_final(&snapshot, file))
        .map(|file| file.bytes)
        .sum();
    set(
        state,
        SpeechStatus {
            phase: SpeechPhase::Preparing {
                done_bytes: done,
                total_bytes: pin.total_bytes,
            },
            serving: serving.clone(),
        },
    );
    for file in &pin.files {
        if file_is_final(&snapshot, file) {
            continue;
        }
        // DET-PAP-150 4a: a broken transfer is retried — each attempt resumes
        // from the partial rather than restarting — while a refusal repetition
        // cannot change ends the run at once. Silent either way: a background
        // acquisition that recovers has nothing to tell the author.
        let mut attempt = 1;
        let outcome = loop {
            let job = FileJob {
                pin: &pin,
                file,
                snapshot: &snapshot,
            };
            match fetch(job).await {
                Ok(()) => break Ok(()),
                Err(FetchFault::Terminal(fact)) => break Err(fact),
                Err(FetchFault::Transient(fact)) if attempt >= retry.attempts => break Err(fact),
                Err(FetchFault::Transient(fact)) => {
                    if crate::debug_enabled() {
                        eprintln!(
                            "[papyrus-debug] speech fetch attempt {attempt} of {} failed, resuming: {fact}",
                            retry.attempts
                        );
                    }
                    let wait = retry.base_delay.saturating_mul(1u32 << (attempt - 1));
                    if !wait.is_zero() {
                        tokio::time::sleep(wait).await;
                    }
                    attempt += 1;
                }
            }
        };
        if let Err(fact) = outcome {
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::Failed { fact },
                    serving,
                },
            );
            return;
        }
        if !file_is_final(&snapshot, file) {
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::Failed {
                        fact: format!(
                            "downloaded {} does not match its pinned size of {} bytes",
                            file.name, file.bytes
                        ),
                    },
                    serving,
                },
            );
            return;
        }
        if let Err(fact) = super::pin::verify_file_integrity(&snapshot.join(&file.name), file) {
            let _ = std::fs::remove_file(snapshot.join(&file.name));
            set(
                state,
                SpeechStatus {
                    phase: SpeechPhase::Failed { fact },
                    serving,
                },
            );
            return;
        }
        done = done.saturating_add(file.bytes);
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Preparing {
                    done_bytes: done,
                    total_bytes: pin.total_bytes,
                },
                serving: serving.clone(),
            },
        );
    }

    // 6. Verify the whole set against the declaration; the swap is the
    //    state transition to Ready-and-serving-the-pin, after the ledger
    //    row is recorded.
    let Some(snapshot) = pin.resident_snapshot(hub_cache) else {
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Failed {
                    fact: "downloaded checkpoint does not match its pin".into(),
                },
                serving,
            },
        );
        return;
    };
    if let Err(fact) = pin.verify_snapshot(&snapshot) {
        for file in &pin.files {
            let path = snapshot.join(&file.name);
            if super::pin::verify_file_integrity(&path, file).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Failed { fact },
                serving,
            },
        );
        return;
    }
    if let Err(fact) = ledger::record(data_dir, &pin) {
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Failed { fact },
                serving,
            },
        );
        return;
    }
    set(
        state,
        SpeechStatus {
            phase: SpeechPhase::Ready,
            serving: Some(ServingModel {
                repo: pin.repo.clone(),
                revision: pin.revision.clone(),
                snapshot,
            }),
        },
    );

    // 7. Remove what this download superseded — ledgered snapshots only.
    sweep_superseded(&pin, hub_cache, data_dir);
}

fn file_is_final(snapshot: &Path, file: &PinnedFile) -> bool {
    crate::library_fs::metadata(snapshot.join(&file.name))
        .map(|meta| meta.is_file() && meta.len() == file.bytes)
        .unwrap_or(false)
}

/// REQ-PAP-167's removal: exactly the ledgered non-pin snapshots,
/// best-effort, never able to affect readiness. A removed row is forgotten
/// so it is not re-offered against a directory that no longer exists.
fn sweep_superseded(pin: &SpeechPin, hub_cache: &Path, data_dir: &Path) {
    let rows = match ledger::read(data_dir) {
        Ok(rows) => rows,
        Err(fact) => {
            // An unreadable ledger neither widens nor mutes removal: it
            // removes nothing, and the fact is logged rather than swallowed
            // into either behaviour.
            eprintln!("[papyrus] speech download ledger unusable, removing nothing: {fact}");
            return;
        }
    };
    for row in ledger::removal_candidates(&rows, pin) {
        let snapshot = hub_cache
            .join(format!("models--{}", row.repo.replace('/', "--")))
            .join("snapshots")
            .join(&row.revision);
        if snapshot.exists() {
            if let Err(error) = crate::library_fs::remove_dir_all(&snapshot) {
                eprintln!(
                    "[papyrus] cannot remove superseded speech checkpoint {}: {error}",
                    snapshot.display()
                );
                continue;
            }
        }
        if let Err(fact) = ledger::forget(data_dir, &row.repo, &row.revision) {
            eprintln!("[papyrus] cannot update speech download ledger: {fact}");
        }
    }
}

/// The default publisher endpoint, overridable for the loopback-fixture
/// evidence (IT-PAP-099, ST-PAP-133/134) exactly as the ecosystem's own
/// tooling honours it.
pub fn endpoint_from_env() -> String {
    std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".to_string())
}

/// The real fetch: stream one pinned file to `.<name>.partial`, resuming
/// with an HTTP Range from whatever a previous run left, then rename into
/// place once — and only once — the byte count matches the pin. This is
/// finer than the per-file floor REQ-PAP-166 requires: a quit mid-file
/// costs only the tail of that file.
pub async fn fetch_file(
    client: &reqwest::Client,
    endpoint: &str,
    job: FileJob<'_>,
    state: &SharedSpeechState,
    done_before: u64,
) -> Result<(), FetchFault> {
    use tokio::io::AsyncWriteExt;

    let final_path = job.snapshot.join(&job.file.name);
    let partial_path = job.snapshot.join(format!(".{}.partial", job.file.name));
    let already = crate::library_fs::metadata(&partial_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let url = format!(
        "{}/{}/resolve/{}/{}",
        endpoint.trim_end_matches('/'),
        job.pin.repo,
        job.pin.revision,
        job.file.name
    );

    let mut request = client.get(&url);
    if already > 0 && already < job.file.bytes {
        request = request.header(reqwest::header::RANGE, format!("bytes={already}-"));
    }
    let response = request
        .send()
        .await
        .map_err(|error| FetchFault::Transient(format!("cannot fetch {url}: {error}")))?;
    let status = response.status();
    let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT;
    if !status.is_success() {
        // A busy or briefly broken publisher answers again; anything else is
        // an answer about this URL that will not change (DET-PAP-150 4a).
        let fact = format!("cannot fetch {url}: server answered {status}");
        return Err(
            if status.is_server_error()
                || status == reqwest::StatusCode::REQUEST_TIMEOUT
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            {
                FetchFault::Transient(fact)
            } else {
                FetchFault::Terminal(fact)
            },
        );
    }

    let mut open = tokio::fs::OpenOptions::new();
    if resumed {
        open.append(true).create(true);
    } else {
        open.write(true).create(true).truncate(true);
    }
    let mut sink = open.open(&partial_path).await.map_err(|error| {
        FetchFault::Terminal(format!("cannot write {}: {error}", partial_path.display()))
    })?;

    let serving = snapshot_of(state).serving;
    let mut written = if resumed { already } else { 0 };
    let mut stream = response.bytes_stream();
    use futures::StreamExt;
    while let Some(chunk) = stream.next().await {
        // The reported fault (issue #374): the body broke mid-transfer. The
        // partial stays on disk, so the next attempt resumes from here.
        let chunk = chunk.map_err(|error| {
            FetchFault::Transient(format!("interrupted fetching {url}: {error}"))
        })?;
        sink.write_all(&chunk).await.map_err(|error| {
            FetchFault::Terminal(format!("cannot write {}: {error}", partial_path.display()))
        })?;
        written = written.saturating_add(chunk.len() as u64);
        if written > job.file.bytes {
            return Err(FetchFault::Terminal(format!(
                "{url} served more than the pinned {} bytes",
                job.file.bytes
            )));
        }
        set(
            state,
            SpeechStatus {
                phase: SpeechPhase::Preparing {
                    done_bytes: done_before.saturating_add(written),
                    total_bytes: job.pin.total_bytes,
                },
                serving: serving.clone(),
            },
        );
    }
    sink.flush().await.map_err(|error| {
        FetchFault::Terminal(format!("cannot write {}: {error}", partial_path.display()))
    })?;
    drop(sink);

    if written != job.file.bytes {
        // The body ended *cleanly* and short: a broken transfer would have
        // surfaced above as a stream error. So the publisher served everything
        // it has and it disagrees with the pin — the same fact as serving too
        // much, and as terminal. Retrying would ask the same question twice.
        return Err(FetchFault::Terminal(format!(
            "{url} ended after {written} bytes; the pin declares {}",
            job.file.bytes
        )));
    }
    crate::library_fs::rename(&partial_path, &final_path).map_err(|error| {
        FetchFault::Terminal(format!("cannot place {}: {error}", final_path.display()))
    })
}

/// Bind the real seams and run the one pass over the shipped pin. Spawned
/// detached from `run()`; the state handle is what the readiness resource
/// reads.
pub async fn acquire_once(
    enabled: bool,
    data_dir: PathBuf,
    hub_cache: PathBuf,
    endpoint: String,
    state: SharedSpeechState,
) {
    acquire_with_pin(
        enabled,
        pin_from_env_or_shipped(),
        data_dir,
        hub_cache,
        endpoint,
        state,
    )
    .await;
}

/// Resolve the pinned checkpoint for `model` (REQ-PAP-164 / issue #2159).
pub fn pin_for_model(model: super::SpeechModelKind) -> Result<SpeechPin, String> {
    match model {
        super::SpeechModelKind::Voxtral => pin_from_env_or_shipped(),
        super::SpeechModelKind::Nemotron => SpeechPin::shipped_nemotron(),
    }
}

/// Acquire and verify the pinned checkpoint for `model` into `state`.
pub async fn acquire_once_for(
    enabled: bool,
    model: super::SpeechModelKind,
    data_dir: PathBuf,
    hub_cache: PathBuf,
    endpoint: String,
    state: SharedSpeechState,
) {
    acquire_with_pin(
        enabled,
        pin_for_model(model),
        data_dir,
        hub_cache,
        endpoint,
        state,
    )
    .await;
}

/// What a session could load this instant, before any pass has run: the
/// pin when resident, else the newest ledgered checkpoint whose archived
/// declaration verifies — the same rule the pass applies, exposed so
/// startup can warm the predecessor WHILE an update downloads
/// (REQ-PAP-167: the microphone must not vanish for the length of a
/// fetch a restart walked into).
pub fn currently_servable(
    pin: &Result<SpeechPin, String>,
    hub_cache: &Path,
    data_dir: &Path,
) -> Option<ServingModel> {
    let pin = pin.as_ref().ok()?;
    if let Some(snapshot) = pin.resident_snapshot(hub_cache) {
        return Some(ServingModel {
            repo: pin.repo.clone(),
            revision: pin.revision.clone(),
            snapshot,
        });
    }
    serving_fallback(pin, hub_cache, data_dir)
}

/// The shipped pin — or, for the loopback-fixture evidence (ST-PAP-133/134),
/// the pin at the path `PAPYRUS_SPEECH_TEST_PIN` names. The same move the
/// native checkpoint gate already offers (`PAPYRUS_NATIVE_TEST_MODEL`,
/// scripts/resolve-native-checkpoint.py): everything downstream of the pin's
/// origin — the space gate, the fetch, verification, the ledger, removal —
/// is the production code path either way, and an unreadable override is a
/// fact, never a fallback to the real 8.9 GB download inside a test.
fn pin_from_env_or_shipped_with(
    allow_test_overrides: bool,
    override_path: Option<&std::ffi::OsStr>,
) -> Result<SpeechPin, String> {
    if !allow_test_overrides {
        return SpeechPin::shipped();
    }
    match override_path {
        Some(path) => crate::library_fs::read_to_string(path)
            .map_err(|error| {
                format!(
                    "cannot read PAPYRUS_SPEECH_TEST_PIN at {}: {error}",
                    std::path::Path::new(path).display()
                )
            })
            .and_then(|raw| SpeechPin::parse(&raw)),
        None => SpeechPin::shipped(),
    }
}

pub fn pin_from_env_or_shipped() -> Result<SpeechPin, String> {
    pin_from_env_or_shipped_with(
        crate::secrets::test_overrides_permitted(),
        std::env::var_os("PAPYRUS_SPEECH_TEST_PIN").as_deref(),
    )
}

/// The real-seams pass over an explicit pin — the shipped one in
/// production, a fabricated one in the loopback-fixture evidence
/// (IT-PAP-099, ST-PAP-133/134), where everything but the pin's origin is
/// the production code path: real HTTP, real cache layout, real space gate.
pub async fn acquire_with_pin(
    enabled: bool,
    pin: Result<SpeechPin, String>,
    data_dir: PathBuf,
    hub_cache: PathBuf,
    endpoint: String,
    state: SharedSpeechState,
) {
    let client = crate::http_client::client();
    let state_for_fetch = state.clone();
    let hub_for_done = hub_cache.clone();
    let fetch = fetch_seam(move |job: FileJob<'_>| -> FetchFuture<'_> {
        let client = client.clone();
        let endpoint = endpoint.clone();
        let state = state_for_fetch.clone();
        let hub_cache = hub_for_done.clone();
        Box::pin(async move {
            let snapshot = job.pin.snapshot_dir(&hub_cache);
            let done_before: u64 = job
                .pin
                .files
                .iter()
                .filter(|file| file.name != job.file.name && file_is_final(&snapshot, file))
                .map(|file| file.bytes)
                .sum();
            fetch_file(&client, &endpoint, job, &state, done_before).await
        })
    });
    acquire_pass(
        enabled,
        pin,
        &hub_cache,
        &data_dir,
        &state,
        &|path, needed| {
            space::require(
                path,
                space::SpaceNeed {
                    needed,
                    purpose: "the dictation model",
                },
            )
        },
        &fetch,
        RetryPolicy::default(),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn pin(revision: char, file_bytes: [u64; 2]) -> SpeechPin {
        SpeechPin::parse(&format!(
            r#"{{ "schema": 1, "repo": "acme/tiny-asr",
                 "revision": "{}",
                 "files": [ {{ "name": "params.json", "bytes": {} }},
                            {{ "name": "weights.safetensors", "bytes": {} }} ],
                 "total_bytes": {} }}"#,
            revision.to_string().repeat(40),
            file_bytes[0],
            file_bytes[1],
            file_bytes[0] + file_bytes[1],
        ))
        .unwrap()
    }

    fn stage_file(snapshot: &Path, name: &str, bytes: u64) {
        crate::library_fs::create_dir_all(snapshot).unwrap();
        crate::library_fs::File::create(snapshot.join(name))
            .unwrap()
            .set_len(bytes)
            .unwrap();
    }

    struct Counters {
        space: AtomicUsize,
        fetch: AtomicUsize,
    }

    async fn pass(
        enabled: bool,
        pin: Result<SpeechPin, String>,
        cache: &Path,
        data: &Path,
        space_available: Result<u64, u64>, // Ok(avail) grants; Err(avail) refuses
        fetch_result: Result<(), FetchFault>,
        counters: &Counters,
    ) -> SpeechStatus {
        let state = shared_state();
        let space_probe = |probe_path: &Path, needed: u64| {
            counters.space.fetch_add(1, Ordering::SeqCst);
            match space_available {
                Ok(available) => Ok(available),
                Err(available) => Err(space::RequireError::Insufficient(space::SpaceError {
                    path: probe_path.to_path_buf(),
                    needed,
                    available,
                    purpose: "the dictation model",
                })),
            }
        };
        let fetch = fetch_seam(|job: FileJob<'_>| -> FetchFuture<'_> {
            counters.fetch.fetch_add(1, Ordering::SeqCst);
            let outcome = fetch_result.clone();
            Box::pin(async move {
                if outcome.is_ok() {
                    stage_file(job.snapshot, &job.file.name, job.file.bytes);
                }
                outcome
            })
        });
        // Terminal by default here: these legs assert the decision order, not
        // the retry policy, which step 5a owns.
        acquire_pass(
            enabled,
            pin,
            cache,
            data,
            &state,
            &space_probe,
            &fetch,
            no_wait(3),
        )
        .await;
        snapshot_of(&state)
    }

    /// The real policy's attempt count with the waiting removed, so a retry
    /// assertion is about counts rather than about elapsed time.
    fn no_wait(attempts: u32) -> RetryPolicy {
        RetryPolicy {
            attempts,
            base_delay: std::time::Duration::ZERO,
        }
    }

    fn counters() -> Counters {
        Counters {
            space: AtomicUsize::new(0),
            fetch: AtomicUsize::new(0),
        }
    }

    /// UT-PAP-192: the acquirer decides once per run, and every decision is
    /// the specified one.
    #[tokio::test]
    async fn ut_pap_192_one_pass_every_decision_as_specified() {
        let cache = tempfile::TempDir::new().unwrap();
        let data = tempfile::TempDir::new().unwrap();
        let the_pin = pin('a', [64, 4096]);

        // 1. Configuration off -> Off with nothing serving; neither the
        //    space probe nor the fetch is ever consulted.
        let c = counters();
        let status = pass(
            false,
            Ok(the_pin.clone()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Ok(()),
            &c,
        )
        .await;
        assert_eq!(status.phase, SpeechPhase::Off);
        assert_eq!(status.serving, None);
        assert_eq!(c.space.load(Ordering::SeqCst), 0);
        assert_eq!(c.fetch.load(Ordering::SeqCst), 0);

        // A broken pin is a fact, not a download.
        let c = counters();
        let status = pass(
            true,
            Err("speech checkpoint pin is not valid JSON: boom".into()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Ok(()),
            &c,
        )
        .await;
        assert!(matches!(status.phase, SpeechPhase::Failed { .. }));
        assert_eq!(c.space.load(Ordering::SeqCst), 0);
        assert_eq!(c.fetch.load(Ordering::SeqCst), 0);

        // 2. Resident and verified -> Ready serving the pin, with zero
        //    fetches and zero space queries.
        let snapshot = the_pin.snapshot_dir(cache.path());
        stage_file(&snapshot, "params.json", 64);
        stage_file(&snapshot, "weights.safetensors", 4096);
        let c = counters();
        let status = pass(
            true,
            Ok(the_pin.clone()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Ok(()),
            &c,
        )
        .await;
        assert_eq!(status.phase, SpeechPhase::Ready);
        assert_eq!(
            status.serving,
            Some(ServingModel {
                repo: the_pin.repo.clone(),
                revision: the_pin.revision.clone(),
                snapshot: snapshot.clone(),
            })
        );
        assert_eq!(c.space.load(Ordering::SeqCst), 0);
        assert_eq!(c.fetch.load(Ordering::SeqCst), 0);

        // 3. Absent with space refused -> NoRoom carrying needed (pin plus
        //    margin) and available; zero fetches; exactly one space query
        //    for the whole run.
        crate::library_fs::remove_dir_all(&snapshot).unwrap();
        let c = counters();
        let status = pass(
            true,
            Ok(the_pin.clone()),
            cache.path(),
            data.path(),
            Err(123),
            Ok(()),
            &c,
        )
        .await;
        assert_eq!(
            status.phase,
            SpeechPhase::NoRoom {
                needed: the_pin.total_bytes + SPACE_MARGIN_BYTES,
                available: 123,
            }
        );
        assert_eq!(c.space.load(Ordering::SeqCst), 1);
        assert_eq!(c.fetch.load(Ordering::SeqCst), 0);

        // 4. Absent with space granted -> one fetch per pinned file, files
        //    already final skipped (the resume rule), and the run ends Ready
        //    with exactly one archiving ledger row.
        stage_file(&snapshot, "params.json", 64); // already complete
        let c = counters();
        let status = pass(
            true,
            Ok(the_pin.clone()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Ok(()),
            &c,
        )
        .await;
        assert_eq!(status.phase, SpeechPhase::Ready);
        assert_eq!(
            c.fetch.load(Ordering::SeqCst),
            1,
            "the completed file is skipped; only the missing one fetches"
        );
        let rows = ledger::read(data.path()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].revision, the_pin.revision);
        assert_eq!(rows[0].files, the_pin.files);

        // 5. A pin-bump fetch error -> Failed with the fact after exactly
        //    one attempt — while the ledgered, still-resident predecessor
        //    KEEPS SERVING (REQ-PAP-167: the microphone never disappears
        //    during an update).
        let pin_b = pin('b', [64, 4096]);
        let c = counters();
        let status = pass(
            true,
            Ok(pin_b.clone()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Err(FetchFault::Terminal("the wire broke".into())),
            &c,
        )
        .await;
        assert_eq!(
            status.phase,
            SpeechPhase::Failed {
                fact: "the wire broke".into()
            }
        );
        assert_eq!(
            c.fetch.load(Ordering::SeqCst),
            1,
            "a terminal refusal is not retried, however many attempts are allowed"
        );
        assert_eq!(
            status.serving,
            Some(ServingModel {
                repo: the_pin.repo.clone(),
                revision: the_pin.revision.clone(),
                snapshot: snapshot.clone(),
            }),
            "the resident predecessor serves through a failed update"
        );
        assert_eq!(ledger::read(data.path()).unwrap().len(), 1);
        assert!(the_pin.resident_snapshot(cache.path()).is_some());

        // 5a. A broken transfer is retried and recovers silently; an
        //     always-broken one stops after exactly the allowed attempts and
        //     reports the last fact (DET-PAP-150 4a, issue #374). The delay is
        //     zeroed so these assert counts, not elapsed time.
        let pin_r = pin('c', [64, 128]);
        let recovering = counters();
        let state = shared_state();
        let published = Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let watch = Arc::clone(&published);
            let fetch = fetch_seam(|job: FileJob<'_>| -> FetchFuture<'_> {
                let attempt = recovering.fetch.fetch_add(1, Ordering::SeqCst) + 1;
                Box::pin(async move {
                    if attempt <= 2 {
                        return Err(FetchFault::Transient(format!(
                            "interrupted fetching part {attempt}: error decoding response body"
                        )));
                    }
                    stage_file(job.snapshot, &job.file.name, job.file.bytes);
                    Ok(())
                })
            });
            acquire_pass(
                true,
                Ok(pin_r.clone()),
                cache.path(),
                data.path(),
                &state,
                &|_, _| Ok(u64::MAX),
                &fetch,
                no_wait(3),
            )
            .await;
            watch.lock().unwrap().push(snapshot_of(&state).phase);
        }
        assert_eq!(
            recovering.fetch.load(Ordering::SeqCst),
            4,
            "two broken transfers are retried, the third completes, and the pin's second file follows"
        );
        assert_eq!(
            published.lock().unwrap()[0],
            SpeechPhase::Ready,
            "a recovered acquisition ends ready"
        );
        assert!(
            !matches!(snapshot_of(&state).phase, SpeechPhase::Failed { .. }),
            "the author is never told about a fault the run recovered from"
        );

        // Always transient: bounded by the policy, reporting the last fact.
        let exhausting = counters();
        let state = shared_state();
        let fetch = fetch_seam(|_: FileJob<'_>| -> FetchFuture<'_> {
            let attempt = exhausting.fetch.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                Err(FetchFault::Transient(format!(
                    "the wire broke on {attempt}"
                )))
            })
        });
        acquire_pass(
            true,
            Ok(pin('d', [64, 128])),
            cache.path(),
            data.path(),
            &state,
            &|_, _| Ok(u64::MAX),
            &fetch,
            no_wait(3),
        )
        .await;
        assert_eq!(
            exhausting.fetch.load(Ordering::SeqCst),
            3,
            "retrying is bounded by the policy, not endless"
        );
        assert_eq!(
            snapshot_of(&state).phase,
            SpeechPhase::Failed {
                fact: "the wire broke on 3".into()
            },
            "the fact reported is the one that spent the last attempt"
        );

        // 6. The successful update: pin b fetches, verifies, records, swaps,
        //    and the sweep removes exactly the ledgered superseded snapshot —
        //    a decoy without a ledger row survives byte-identical.
        let decoy = cache
            .path()
            .join("models--acme--tiny-asr/snapshots/user-kept");
        stage_file(&decoy, "keep.safetensors", 128);
        let c = counters();
        let status = pass(
            true,
            Ok(pin_b.clone()),
            cache.path(),
            data.path(),
            Ok(u64::MAX),
            Ok(()),
            &c,
        )
        .await;
        assert_eq!(status.phase, SpeechPhase::Ready);
        assert_eq!(
            status.serving.as_ref().map(|s| s.revision.as_str()),
            Some(pin_b.revision.as_str())
        );
        assert!(
            the_pin.resident_snapshot(cache.path()).is_none(),
            "the superseded ledgered snapshot is removed"
        );
        assert!(
            decoy.join("keep.safetensors").exists(),
            "an unledgered snapshot is never touched"
        );
        let rows = ledger::read(data.path()).unwrap();
        assert_eq!(rows.len(), 1, "the removed revision's row is forgotten");
        assert_eq!(rows[0].revision, pin_b.revision);
    }

    #[test]
    fn ut_pap_886_speech_test_pin_ignored_without_test_overrides_permission() {
        // CONFORMANCE: REQ-PAP-064 / UT-PAP-192
        // COUNTEREXAMPLE: an unguarded release binary reads PAPYRUS_SPEECH_TEST_PIN
        // from ambient environment instead of using the shipped pin.
        let tmp = tempfile::tempdir().unwrap();
        let bad_pin = tmp.path().join("bad-pin.json");
        std::fs::write(&bad_pin, "not-valid-pin-json").unwrap();
        let got = pin_from_env_or_shipped_with(false, Some(bad_pin.as_os_str())).unwrap();
        let shipped = SpeechPin::shipped().unwrap();
        assert_eq!(got.repo, shipped.repo);
        assert_eq!(got.revision, shipped.revision);
        assert_eq!(got.total_bytes, shipped.total_bytes);
        assert!(pin_from_env_or_shipped_with(true, Some(bad_pin.as_os_str())).is_err());
    }

    #[tokio::test]
    async fn ut_pap_192_sha256_mismatch_removes_corrupt_file_and_fails() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-192
        // COUNTEREXAMPLE: a downloaded speech checkpoint with the right byte length
        // but a wrong SHA-256 digest is marked Ready instead of failing and clearing the corrupt file.
        use sha2::{Digest, Sha256};

        let expected = b"valid-nemotron-weights";
        let sha: String = Sha256::digest(expected)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let pin = SpeechPin::parse(
            &serde_json::json!({
                "schema": 1,
                "repo": "nvidia/nemotron-3.5-asr-streaming-0.6b",
                "revision": "c".repeat(40),
                "files": [{ "name": "model.gguf", "bytes": expected.len(), "sha256": sha }],
                "total_bytes": expected.len()
            })
            .to_string(),
        )
        .unwrap();

        let cache = tempfile::TempDir::new().unwrap();
        let data = tempfile::TempDir::new().unwrap();
        let state = shared_state();
        let fetch = fetch_seam(|job: FileJob<'_>| -> FetchFuture<'_> {
            Box::pin(async move {
                let mut corrupted = b"valid-nemotron-weights".to_vec();
                corrupted[0] ^= 0xff;
                let dest = job.snapshot.join(&job.file.name);
                crate::library_fs::create_dir_all(dest.parent().unwrap()).unwrap();
                crate::library_fs::write(dest, &corrupted).unwrap();
                Ok(())
            })
        });
        acquire_pass(
            true,
            Ok(pin.clone()),
            cache.path(),
            data.path(),
            &state,
            &|_, _| Ok(u64::MAX),
            &fetch,
            no_wait(1),
        )
        .await;

        assert!(matches!(
            snapshot_of(&state).phase,
            SpeechPhase::Failed { .. }
        ));
        assert!(snapshot_of(&state).serving.is_none());
        assert!(!pin.snapshot_dir(cache.path()).join("model.gguf").exists());
    }
}
