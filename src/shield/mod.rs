//! Privacy shield for hosted models (SYS-PAP-220, issues #1465/#1467/#1468).
//!
//! In a conversation whose choice is not *Send as written*, personal details
//! in what it sends to a hosted provider are replaced by placeholders before the bytes leave this
//! computer, and restored in the answer. Detection is the shield model's only
//! (REQ-PAP-378); everything here locates, numbers and restores.

pub mod client;
pub mod helper;
pub mod locate;
pub mod pin;
pub mod redact;
pub mod rehydrate;
pub mod store;
pub mod table;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use futures::StreamExt;
use sha2::{Digest, Sha256};

pub use client::ShieldClient;
use redact::{Finding, UnitFindings};
use store::Choice;
use table::Table;

/// REQ-PAP-378: the turn's failure when the shield cannot scan.
pub const NOT_READY: &str =
    "The privacy shield is not ready yet, so nothing was sent. Prepare it, then try again.";

/// Tests that touch process-wide shield state (preparation, the helper slot)
/// run one at a time.
#[cfg(test)]
pub(crate) static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What finds personal details in one unit: the `Papyrus-shield` child in the
/// product, a scripted detector in unit tests.
#[async_trait::async_trait]
pub trait Detector: Send + Sync {
    async fn detect(&self, text: &str) -> Result<Vec<Finding>, String>;
}

/// The product detector: the pinned model through `Papyrus-shield`.
pub struct HelperDetector {
    pub model: PathBuf,
}

#[async_trait::async_trait]
impl Detector for HelperDetector {
    async fn detect(&self, text: &str) -> Result<Vec<Finding>, String> {
        helper::detect(self.model.clone(), text)
            .await
            .map_err(|error| error.to_string())
    }
}

/// The same unit is scanned once per process run (REQ-PAP-378).
const CACHE_UNITS: usize = 4096;

#[derive(Default)]
struct Cache {
    found: HashMap<[u8; 32], Vec<Finding>>,
    order: VecDeque<[u8; 32]>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn unit_key(unit: &str) -> [u8; 32] {
    Sha256::digest(unit.as_bytes()).into()
}

async fn scan_unit(detector: &dyn Detector, unit: &str) -> Result<Vec<Finding>, String> {
    let key = unit_key(unit);
    if let Some(found) = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .found
        .get(&key)
    {
        return Ok(found.clone());
    }
    let found = detector.detect(unit).await?;
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.found.insert(key, found.clone()).is_none() {
        cache.order.push_back(key);
        while cache.order.len() > CACHE_UNITS {
            if let Some(oldest) = cache.order.pop_front() {
                cache.found.remove(&oldest);
            }
        }
    }
    Ok(found)
}

/// Scan every unit of `texts`, at most [`helper::SLOTS`] at once.
pub async fn scan(
    detector: &dyn Detector,
    texts: &[String],
) -> Result<Vec<Vec<UnitFindings>>, String> {
    let mut jobs = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        for (offset, unit) in locate::units(text) {
            if unit.trim().is_empty() {
                continue;
            }
            jobs.push((index, offset, unit.to_string()));
        }
    }
    let results: Vec<Result<(usize, UnitFindings), String>> = futures::stream::iter(jobs)
        .map(|(index, offset, unit)| async move {
            let findings = scan_unit(detector, &unit).await?;
            Ok((
                index,
                UnitFindings {
                    offset,
                    len: unit.len(),
                    findings,
                },
            ))
        })
        .buffered(helper::SLOTS)
        .collect()
        .await;
    let mut out: Vec<Vec<UnitFindings>> = vec![Vec::new(); texts.len()];
    for result in results {
        let (index, unit) = result?;
        out[index].push(unit);
    }
    Ok(out)
}

/// One conversation's shield state for a turn.
pub struct Session {
    pub conversation: String,
    pub table_path: Option<PathBuf>,
    pub table: Mutex<Table>,
    pub(crate) dirty: AtomicBool,
    pub choice: Choice,
    pub detector: Arc<dyn Detector>,
    pub provider: String,
}

impl Session {
    pub fn open(
        profile_dir: &Path,
        conversation: &str,
        choice: Choice,
        detector: Arc<dyn Detector>,
        provider: &str,
    ) -> Result<Self, String> {
        let table_path = store::table_path(profile_dir, conversation);
        let table = Table::load(&table_path)?;
        Ok(Session {
            conversation: conversation.to_string(),
            table_path: Some(table_path),
            table: Mutex::new(table),
            dirty: AtomicBool::new(false),
            choice,
            detector,
            provider: provider.to_string(),
        })
    }

    pub fn keep_names(&self) -> bool {
        self.choice == Choice::KeepNames
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = &self.table_path else {
            return Ok(());
        };
        let table = self.table.lock().unwrap_or_else(|e| e.into_inner()).clone();
        table.save(path)
    }
}

/// What the turn needs to decide whether, and how, to shield (DET-PAP-377).
pub enum TurnShield {
    /// The provider is local, or the conversation sends as written.
    Off,
    On(Arc<Session>),
}

/// Decide the turn's shield before any provider call.
pub async fn for_turn(
    profile_dir: &Path,
    conversation: &str,
    provider: &str,
) -> Result<TurnShield, String> {
    if !store::hosted(provider) {
        return Ok(TurnShield::Off);
    }
    let choice = store::effective(profile_dir, conversation)?;
    if choice == Choice::AsWritten {
        return Ok(TurnShield::Off);
    }
    let pin = pin::ShieldPin::from_env_or_shipped()?;
    let hub = pin::hub_cache_dir();
    let model = pin.path(&hub);
    let ready = tokio::task::spawn_blocking(move || pin.ready(&hub))
        .await
        .unwrap_or(false);
    if !ready {
        return Err(NOT_READY.into());
    }
    let session = Session::open(
        profile_dir,
        conversation,
        choice,
        Arc::new(HelperDetector { model }),
        provider,
    )?;
    Ok(TurnShield::On(Arc::new(session)))
}
