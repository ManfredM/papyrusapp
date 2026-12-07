//! One backup generation: walk, settle, chunk, upload, commit; and the
//! schedule that starts one (DET-PAP-371, REQ-PAP-372).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

use super::chunks;
use super::keys::VaultKey;
use super::manifest::{self, Manifest};
use super::snapshot::{self, LocalIndex};
use super::state::{self, LastBackup};
use crate::store_client::{StoreClient, StoreError, VaultSession};

pub const QUIET_WALK_INTERVAL: Duration = Duration::from_secs(120);
pub const MINIMUM_SPACING_MS: u64 = 30 * 60 * 1000;
/// Quiet debounce interval for continuous save-on-change working sync (REQ-PAP-445).
pub const WORKING_SYNC_DEBOUNCE_MS: u64 = 10_000;
const UPLOAD_CONCURRENCY: usize = 4;
const RENEW_BEFORE_MS: u64 = 5 * 60 * 1000;

#[cfg(not(test))]
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(8),
    Duration::from_secs(30),
];
#[cfg(test)]
const BACKOFF: [Duration; 3] = [
    Duration::from_millis(5),
    Duration::from_millis(10),
    Duration::from_millis(20),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Committed {
        backup: LastBackup,
        uploaded: usize,
        read: usize,
        signature: String,
    },
    /// The library changed during the backup; nothing was committed.
    Unsettled,
    Full,
    KeptElsewhere,
    Failed(String),
}

/// What a running generation is doing and how far it got (DET-PAP-371,
/// issue #1563). `GET /api/vault` reads it while the backup runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ProgressView {
    /// A backup: `checking`, `sending` or `finishing`; a restore: `restoring` or `switching`.
    pub phase: &'static str,
    /// Files read while checking, plaintext bytes accepted while sending.
    pub done: u64,
    /// Files to read, or bytes to send; 0 while unknown and when finishing.
    pub total: u64,
}

impl ProgressView {
    pub const STARTING: Self = Self {
        phase: "checking",
        done: 0,
        total: 0,
    };
}

#[derive(Debug, Default)]
pub struct Progress {
    current: std::sync::Mutex<Option<ProgressView>>,
    #[cfg(test)]
    pub(crate) log: std::sync::Mutex<Vec<ProgressView>>,
}

impl Progress {
    fn publish(&self, view: ProgressView) {
        #[cfg(test)]
        self.log.lock().unwrap().push(view);
        *self.current.lock().unwrap() = Some(view);
    }

    pub fn begin(&self, phase: &'static str, total: u64) {
        self.publish(ProgressView {
            phase,
            done: 0,
            total,
        });
    }

    /// Count `amount` more done in the current phase, never past its total.
    pub fn advance(&self, amount: u64) {
        let next = {
            let current = self.current.lock().unwrap();
            let Some(view) = *current else { return };
            ProgressView {
                done: view.done.saturating_add(amount).min(view.total),
                ..view
            }
        };
        self.publish(next);
    }

    pub fn view(&self) -> Option<ProgressView> {
        *self.current.lock().unwrap()
    }

    pub fn clear(&self) {
        *self.current.lock().unwrap() = None;
    }
}

pub struct Backup<'a> {
    pub root: &'a Path,
    pub support: &'a Path,
    pub client: &'a StoreClient,
    pub fingerprint: &'a str,
    pub account_id: &'a str,
    pub vault: &'a VaultKey,
    pub app_version: &'a str,
    pub progress: &'a Progress,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

enum Stop {
    Outcome(Outcome),
}

fn store_stop(error: StoreError) -> Stop {
    Stop::Outcome(match error.code.as_str() {
        "vault_full" => Outcome::Full,
        "vault_kept_elsewhere" => Outcome::KeptElsewhere,
        _ => Outcome::Failed(error.message),
    })
}

/// Network failures and a busy Store are retried three times with backoff.
async fn retry<T, F, Fut>(mut call: F) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, StoreError>>,
{
    let mut attempt = 0;
    loop {
        match call().await {
            Err(error) if error.retryable() && attempt < BACKOFF.len() => {
                let wait = crate::store_client::retry_delay(
                    BACKOFF[attempt],
                    if cfg!(test) { None } else { error.retry_after },
                );
                tokio::time::sleep(wait).await;
                attempt += 1;
            }
            other => return other,
        }
    }
}

fn random_generation_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("the system random source failed: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

impl Backup<'_> {
    pub async fn run(&self) -> Outcome {
        match self.generation().await {
            Ok(outcome) | Err(Stop::Outcome(outcome)) => outcome,
        }
    }

    async fn session(&self, current: &mut Option<VaultSession>) -> Result<VaultSession, Stop> {
        if let Some(session) = current
            .as_ref()
            .filter(|s| s.expires_ms > now_ms() + RENEW_BEFORE_MS)
        {
            return Ok(session.clone());
        }
        let session = retry(|| self.client.open_session(self.fingerprint))
            .await
            .map_err(store_stop)?;
        if session.account_id != self.account_id {
            return Err(Stop::Outcome(Outcome::Failed(
                "this identity's Vault is not the one this computer backs up to".into(),
            )));
        }
        if !session.writer {
            return Err(Stop::Outcome(Outcome::KeptElsewhere));
        }
        *current = Some(session.clone());
        Ok(session)
    }

    async fn generation(&self) -> Result<Outcome, Stop> {
        let failed = |reason: String| Stop::Outcome(Outcome::Failed(reason));
        self.progress.begin("checking", 0);
        let walked = snapshot::walk(self.root).map_err(failed)?;
        let index_path = state::directory(self.support).join("index.json");
        let mut index = LocalIndex::load(&index_path, self.account_id);
        self.progress
            .begin("checking", snapshot::to_read(&walked, &index) as u64);
        let plan = snapshot::plan(self.root, &walked, self.vault, &mut index, &mut || {
            self.progress.advance(1)
        })
        .map_err(failed)?;
        #[cfg(test)]
        tests::AFTER_PLAN.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        // Settle: the same files with the same size, time and identity.
        let settled = snapshot::walk(self.root).map_err(failed)?;
        if settled != walked {
            return Ok(Outcome::Unsettled);
        }
        let prev_floor = state::load(self.support).generation_floor(self.account_id);
        let (identities, documents) = crate::protected_library::count_library(self.root);
        let generation_seq = prev_floor.seq.saturating_add(1);
        let created_ms = now_ms().max(prev_floor.created_ms);
        let manifest = Manifest {
            format: manifest::FORMAT.into(),
            generation_id: random_generation_id().map_err(failed)?,
            generation_seq,
            created_ms,
            app_version: self.app_version.into(),
            identities,
            documents,
            files: plan.files,
        };
        let ids = manifest.chunk_ids();

        let mut current = None;
        let session = self.session(&mut current).await?;
        let missing = retry(|| self.client.missing(&session, &ids))
            .await
            .map_err(store_stop)?;
        let to_send: u64 = missing
            .iter()
            .filter_map(|id| plan.sources.get(id))
            .map(|source| source.length as u64)
            .sum();
        self.progress.begin("sending", to_send);

        let uploaded = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let unsettled = Arc::new(AtomicBool::new(false));
        for group in missing.chunks(UPLOAD_CONCURRENCY * 8) {
            let session = self.session(&mut current).await?;
            let mut tasks = Vec::new();
            for batch in group.chunks(group.len().div_ceil(UPLOAD_CONCURRENCY).max(1)) {
                let batch: Vec<String> = batch.to_vec();
                let sources = &plan.sources;
                let session = session.clone();
                let uploaded = uploaded.clone();
                let unsettled = unsettled.clone();
                tasks.push(async move {
                    for id in batch {
                        let Some(source) = sources.get(&id) else {
                            return Err(failed(format!("no source for chunk {id}")));
                        };
                        let Some(plaintext) =
                            snapshot::read_chunk(self.vault, &id, source).map_err(failed)?
                        else {
                            unsettled.store(true, Ordering::SeqCst);
                            return Ok(());
                        };
                        let object =
                            chunks::encrypt(self.vault, &id, &plaintext).map_err(failed)?;
                        retry(|| self.client.put_chunk(&session, &id, object.clone()))
                            .await
                            .map_err(store_stop)?;
                        uploaded.fetch_add(1, Ordering::SeqCst);
                        self.progress.advance(source.length as u64);
                    }
                    Ok(())
                });
            }
            for result in futures::future::join_all(tasks).await {
                result?;
            }
            if unsettled.load(Ordering::SeqCst) {
                return Ok(Outcome::Unsettled);
            }
        }

        self.progress.begin("finishing", 0);
        let sealed = manifest::seal(self.vault, self.account_id, &manifest).map_err(failed)?;
        let session = self.session(&mut current).await?;
        retry(|| {
            self.client
                .commit(&session, &manifest.generation_id, &sealed, &ids)
        })
        .await
        .map_err(store_stop)?;
        index.save(&index_path).map_err(failed)?;
        Ok(Outcome::Committed {
            backup: LastBackup {
                generation_id: manifest.generation_id.clone(),
                generation_seq: manifest.generation_seq,
                created_ms: manifest.created_ms,
                finished_ms: now_ms(),
                files: manifest.files.len(),
                bytes: manifest.bytes(),
                identities: manifest.identities,
                documents: manifest.documents,
            },
            uploaded: uploaded.load(Ordering::SeqCst),
            read: plan.read,
            signature: snapshot::signature(&walked),
        })
    }
}

/// Explicit writer-handover resolution when opening a Vault currently held
/// by another device (`vault_kept_elsewhere`, REQ-PAP-445, DET-PAP-465).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriterHandoverAction {
    TakeOver,
    StayReadOnly,
}

/// The schedule (DET-PAP-371): a backup starts when the library differs from
/// the last committed generation, the last two metadata walks are equal (two
/// quiet minutes), and the last attempt began at least 30 minutes ago.
#[derive(Debug, Default)]
pub struct Schedule {
    previous_walk: Option<String>,
}

impl Schedule {
    pub fn due(
        &mut self,
        now_ms: u64,
        walk: &str,
        committed: Option<&str>,
        last_attempt_ms: Option<u64>,
    ) -> bool {
        let quiet = self.previous_walk.as_deref() == Some(walk);
        self.previous_walk = Some(walk.to_string());
        let changed = committed != Some(walk);
        let spaced =
            last_attempt_ms.is_none_or(|last| now_ms >= last.saturating_add(MINIMUM_SPACING_MS));
        quiet && changed && spaced
    }

    /// Continuous save-on-change working sync (REQ-PAP-445, DET-PAP-465):
    /// fires once `WORKING_SYNC_DEBOUNCE_MS` has elapsed since `last_change_ms`
    /// with a changed walk, without waiting for the 30-minute snapshot spacing.
    pub fn due_working(
        &mut self,
        now_ms: u64,
        walk: &str,
        committed: Option<&str>,
        last_change_ms: Option<u64>,
    ) -> bool {
        let settled = last_change_ms.is_some_and(|changed_at| {
            now_ms >= changed_at.saturating_add(WORKING_SYNC_DEBOUNCE_MS)
        });
        let changed = committed != Some(walk);
        if settled && changed {
            self.previous_walk = Some(walk.to_string());
            true
        } else {
            false
        }
    }
}

/// Only one backup runs at a time.
#[derive(Debug, Default)]
pub struct Running(AtomicBool);

pub struct RunningGuard<'a>(&'a Running);

impl Running {
    pub fn try_start(&self) -> Option<RunningGuard<'_>> {
        self.0
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| RunningGuard(self))
    }
    pub fn is_running(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        (self.0).0.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ledger::identity::NodeIdentity;
    use crate::library_vault::fake_store::FakeStore;
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        pub(crate) static AFTER_PLAN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    const FP: &str = "abababababababababababababababababababababababababababababababab";

    pub(crate) fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// A library with durable files and every kind the policy excludes.
    pub(crate) fn library(root: &Path) -> Vec<&'static str> {
        let durable = vec![
            "identities/profiles/abababababababababababababababababababababababababababababababab/documents/doc-1/body.html",
            "identities/profiles/abababababababababababababababababababababababababababababababab/documents/doc-1/meta.json",
            "identities/profiles/abababababababababababababababababababababababababababababababab/ledger/objects/00/entry.json",
            "identities/profiles/abababababababababababababababababababababababababababababababab/node.key",
            "published/doc-1/v1.html",
        ];
        for (i, path) in durable.iter().enumerate() {
            write(
                root,
                path,
                format!("durable file {i} <title>Secret Title {i}</title>").as_bytes(),
            );
        }
        for excluded in [
            &format!("identities/profiles/{FP}/derived/search/segment.bin") as &str,
            "models/weights.bin",
            "logs/papyrus.log",
            "cache/thumb.png",
            "identities/profiles/x.tmp",
            ".runtime-session.json",
            ".papyrus-library-changes.jsonl",
        ] {
            write(root, excluded, b"not durable");
        }
        durable
    }

    pub(crate) struct Setup {
        pub fake: FakeStore,
        pub client: StoreClient,
        pub fingerprint: String,
        pub account_id: String,
        pub vault: VaultKey,
        pub root: PathBuf,
        pub support: PathBuf,
        pub progress: Progress,
        _dir: tempfile::TempDir,
    }

    pub(crate) async fn setup(quota: u64) -> Setup {
        let fake = FakeStore::start().await;
        let dir = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        let client = StoreClient::with_origin(&fake.origin);
        fake.allow(&identity.fingerprint(), quota);
        client.connect(&identity, "test").await.unwrap();
        // A random account id per test Vault, as the app chooses one: the
        // vault key is kept in the secret store under it, so a fixed id let
        // parallel tests overwrite each other's key (issue #1566).
        let requested = random_generation_id().unwrap();
        let (account_id, _) = client
            .create_vault(&identity.fingerprint(), &requested, "access", "{}")
            .await
            .unwrap();
        let root = dir.path().join("data");
        let support = dir.path().join("support");
        std::fs::create_dir_all(&root).unwrap();
        Setup {
            fake,
            client,
            fingerprint: identity.fingerprint(),
            account_id,
            vault: VaultKey::generate().unwrap(),
            root,
            support,
            progress: Progress::default(),
            _dir: dir,
        }
    }

    impl Setup {
        pub(crate) async fn back_up(&self) -> Outcome {
            Backup {
                root: &self.root,
                support: &self.support,
                client: &self.client,
                fingerprint: &self.fingerprint,
                account_id: &self.account_id,
                vault: &self.vault,
                app_version: "test",
                progress: &self.progress,
            }
            .run()
            .await
        }
        fn newest(&self) -> Option<String> {
            self.fake.state.lock().unwrap().vaults[&self.account_id]
                .generations
                .last()
                .map(|g| g.0.clone())
        }
        fn puts(&self) -> usize {
            self.fake.state.lock().unwrap().chunk_puts.len()
        }
        fn commits(&self) -> usize {
            self.fake.state.lock().unwrap().commits
        }
    }

    /// Every value one generation published, split by phase.
    fn phases(log: &[ProgressView]) -> Vec<(&'static str, Vec<(u64, u64)>)> {
        let mut out: Vec<(&'static str, Vec<(u64, u64)>)> = Vec::new();
        for view in log {
            assert!(
                view.done <= view.total || view.total == 0 && view.done == 0,
                "{view:?}"
            );
            match out.last_mut() {
                Some((phase, values)) if *phase == view.phase => {
                    values.push((view.done, view.total))
                }
                _ => out.push((view.phase, vec![(view.done, view.total)])),
            }
        }
        out
    }

    #[tokio::test]
    async fn ut_pap_950_a_backup_publishes_its_phase_and_amount() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-950
        // COUNTEREXAMPLE: a backup runs with no progress, done passes total, sending counts chunks instead of bytes, or the unchanged library is counted again.
        let s = setup(1 << 30).await;
        let durable = library(&s.root);
        // A file of three chunks, so sending advances by unequal lengths.
        let big: Vec<u8> = (0..(2 * chunks::CHUNK_SIZE + 12_345))
            .map(|i| (i % 251) as u8)
            .collect();
        write(&s.root, "published/doc-2/big.bin", &big);
        let files = durable.len() as u64 + 1;
        let bytes: u64 = snapshot::walk(&s.root)
            .unwrap()
            .iter()
            .map(|w| w.size)
            .sum();
        assert!(matches!(s.back_up().await, Outcome::Committed { .. }));

        let log = std::mem::take(&mut *s.progress.log.lock().unwrap());
        let seen = phases(&log);
        let names: Vec<&str> = seen.iter().map(|(phase, _)| *phase).collect();
        assert_eq!(names, ["checking", "sending", "finishing"]);
        // Checking: unknown first, then one step per file read.
        let checking: Vec<(u64, u64)> = std::iter::once((0, 0))
            .chain((0..=files).map(|done| (done, files)))
            .collect();
        assert_eq!(seen[0].1, checking);
        // Sending: bytes, rising to exactly what had to be sent.
        let sending = &seen[1].1;
        assert_eq!(sending.first(), Some(&(0, bytes)));
        assert_eq!(sending.last(), Some(&(bytes, bytes)));
        assert!(sending.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(sending.iter().all(|(_, total)| *total == bytes));
        // 5 small files and 3 chunks of the big one.
        assert_eq!(sending.len(), 1 + durable.len() + 3);
        assert_eq!(seen[2].1, [(0, 0)]);

        // Unchanged: nothing to check and nothing to send.
        assert!(matches!(s.back_up().await, Outcome::Committed { .. }));
        let log = std::mem::take(&mut *s.progress.log.lock().unwrap());
        assert_eq!(
            phases(&log),
            [
                ("checking", vec![(0, 0), (0, 0)]),
                ("sending", vec![(0, 0)]),
                ("finishing", vec![(0, 0)]),
            ]
        );
    }

    #[test]
    fn ut_pap_888_the_walk_keeps_exactly_the_durable_files() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: a cache, log, model, search generation, temporary or runtime file is backed up, or a durable file is missing.
        let dir = tempfile::tempdir().unwrap();
        let durable = library(dir.path());
        let walked: Vec<String> = snapshot::walk(dir.path())
            .unwrap()
            .into_iter()
            .map(|w| w.path)
            .collect();
        let mut expected: Vec<String> = durable.iter().map(|p| p.to_string()).collect();
        expected.sort();
        assert_eq!(walked, expected);
    }

    #[test]
    fn ut_pap_888_a_link_or_a_non_portable_name_fails_naming_the_path() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: a link is followed out of the library, or a file another system cannot create is backed up.
        let dir = tempfile::tempdir().unwrap();
        library(dir.path());
        write(dir.path(), "published/aux.json", b"x");
        let error = snapshot::walk(dir.path()).unwrap_err();
        assert!(error.contains("published/aux.json"), "{error}");
        std::fs::remove_file(dir.path().join("published/aux.json")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", dir.path().join("published/link.html"))
                .unwrap();
            let error = snapshot::walk(dir.path()).unwrap_err();
            assert!(
                error.contains("published/link.html") && error.contains("link"),
                "{error}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_888_a_changed_library_during_the_backup_commits_nothing() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: a half-written library commits, or the previous generation stops being the newest.
        let s = setup(1 << 30).await;
        library(&s.root);
        assert!(matches!(s.back_up().await, Outcome::Committed { .. }));
        let first = s.newest();
        let body = s.root.join(format!(
            "identities/profiles/{FP}/documents/doc-1/body.html"
        ));
        let added = s.root.join("published/doc-1/v2.html");
        let removed = s.root.join("published/doc-1/v1.html");
        let changes: Vec<Box<dyn FnOnce()>> = vec![
            {
                let body = body.clone();
                Box::new(move || {
                    std::fs::write(body, b"rewritten during the walk, longer").unwrap()
                })
            },
            {
                let added = added.clone();
                Box::new(move || std::fs::write(added, b"new").unwrap())
            },
            {
                let removed = removed.clone();
                Box::new(move || std::fs::remove_file(removed).unwrap())
            },
        ];
        for change in changes {
            std::fs::write(&body, format!("edit {}", s.commits())).unwrap();
            AFTER_PLAN.with(|hook| *hook.borrow_mut() = Some(change));
            let commits = s.commits();
            assert_eq!(s.back_up().await, Outcome::Unsettled);
            assert_eq!(s.commits(), commits);
            assert_eq!(s.newest(), first);
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_888_unchanged_files_are_neither_read_nor_uploaded_again() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: unchanged files upload again, a 9 MiB file is not three chunks, or losing the local index uploads anything.
        let s = setup(1 << 30).await;
        library(&s.root);
        let big: Vec<u8> = (0..9 * 1024 * 1024).map(|i| (i * 31 % 251) as u8).collect();
        write(&s.root, "published/big.bin", &big);
        let Outcome::Committed { uploaded, read, .. } = s.back_up().await else {
            panic!("first backup")
        };
        assert_eq!(read, 6);
        assert_eq!(
            uploaded,
            5 + 3,
            "five small files and three pieces of the 9 MiB file"
        );
        let latest = s.fake.state.lock().unwrap().vaults[&s.account_id]
            .generations
            .last()
            .unwrap()
            .3
            .len();
        assert_eq!(latest, 8);
        let body = s.root.join(format!(
            "identities/profiles/{FP}/documents/doc-1/body.html"
        ));
        std::fs::write(&body, b"one changed document").unwrap();
        let puts = s.puts();
        let Outcome::Committed { uploaded, read, .. } = s.back_up().await else {
            panic!("second backup")
        };
        assert_eq!(read, 1, "only the changed file is read");
        assert_eq!(uploaded, 1);
        assert_eq!(s.puts(), puts + 1);
        std::fs::remove_file(state::directory(&s.support).join("index.json")).unwrap();
        let puts = s.puts();
        let Outcome::Committed { uploaded, read, .. } = s.back_up().await else {
            panic!("third backup")
        };
        assert_eq!(read, 6, "a lost index costs reading");
        assert_eq!(uploaded, 0, "and no uploading");
        assert_eq!(s.puts(), puts);
        // Every stored object is encrypted: no title reaches the Store.
        let state = s.fake.state.lock().unwrap();
        for object in state.vaults[&s.account_id].chunks.values() {
            assert_eq!(&object[..4], b"PVC1");
            assert!(!String::from_utf8_lossy(object).contains("Secret Title"));
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_888_a_full_vault_and_lasting_network_failures_are_reported() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: a failure is silent, a full Vault commits, or one dropped connection fails the backup.
        let s = setup(64).await;
        library(&s.root);
        assert_eq!(s.back_up().await, Outcome::Full);
        assert_eq!(s.commits(), 0);

        let s = setup(1 << 30).await;
        library(&s.root);
        s.fake.state.lock().unwrap().fail_next = 3;
        assert!(
            matches!(s.back_up().await, Outcome::Committed { .. }),
            "three failures are retried"
        );
        std::fs::write(s.root.join("published/doc-1/v1.html"), b"changed").unwrap();
        s.fake.state.lock().unwrap().fail_next = 4;
        let commits = s.commits();
        match s.back_up().await {
            Outcome::Failed(reason) => assert!(!reason.is_empty()),
            other => panic!("expected failed, got {other:?}"),
        }
        assert_eq!(s.commits(), commits);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_895_the_stores_rate_limit_is_waited_out() {
        // CONFORMANCE: REQ-PAP-376 / UT-PAP-895
        // COUNTEREXAMPLE: a backup fails at the Store's first too_many_requests instead of waiting and trying again.
        let s = setup(1 << 30).await;
        library(&s.root);
        s.fake.state.lock().unwrap().limit_next = 3;
        assert!(
            matches!(s.back_up().await, Outcome::Committed { .. }),
            "three limited answers are waited out"
        );
        assert_eq!(s.fake.state.lock().unwrap().limit_next, 0);
        // Jittered retry_delay spreads retry attempts within [base, base + base/2] (#1883).
        let samples: std::collections::HashSet<u128> = (0..24)
            .map(|_| {
                let d = crate::store_client::retry_delay(Duration::from_secs(2), None);
                assert!(d >= Duration::from_secs(2) && d <= Duration::from_secs(3));
                d.as_millis()
            })
            .collect();
        assert!(samples.len() > 1, "backup retry delays carry jitter");
    }

    #[test]
    fn ut_pap_888_the_schedule_waits_for_quiet_change_and_spacing() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-888
        // COUNTEREXAMPLE: a backup starts while the library keeps changing, repeats when nothing changed, or runs twice at once.
        let mut schedule = Schedule::default();
        let start = 10_000_000;
        assert!(
            !schedule.due(start, "a", None, None),
            "one walk is not yet quiet"
        );
        assert!(
            !schedule.due(start + 120_000, "b", None, None),
            "the library keeps changing"
        );
        assert!(!schedule.due(start + 240_000, "c", None, None));
        assert!(
            schedule.due(start + 360_000, "c", None, None),
            "two equal walks"
        );
        assert!(
            !schedule.due(start + 480_000, "c", Some("c"), Some(start)),
            "nothing changed since the last generation"
        );
        assert!(!schedule.due(start + 600_000, "d", Some("c"), Some(start)));
        assert!(
            !schedule.due(start + 720_000, "d", Some("c"), Some(start + 360_000)),
            "less than 30 minutes since the last attempt"
        );
        assert!(schedule.due(
            start + 360_000 + MINIMUM_SPACING_MS,
            "d",
            Some("c"),
            Some(start + 360_000)
        ));

        let running = Running::default();
        let guard = running.try_start().expect("the first run starts");
        assert!(
            running.try_start().is_none(),
            "Back up now refuses a second concurrent run"
        );
        assert!(running.is_running());
        drop(guard);
        assert!(running.try_start().is_some());
    }

    #[test]
    fn ut_pap_1147_working_sync_debounce_and_handover() {
        // CONFORMANCE: REQ-PAP-445 / UT-PAP-1147
        // COUNTEREXAMPLE: working sync commits mid-burst before the debounce
        // window elapses, blocks behind the 30-minute snapshot spacing, or
        // commits unchanged state.
        let mut schedule = Schedule::default();
        let t0 = 5_000_000;
        assert!(
            !schedule.due_working(
                t0 + WORKING_SYNC_DEBOUNCE_MS - 1,
                "walk-1",
                Some("walk-0"),
                Some(t0)
            ),
            "must coalesce rapid edits inside debounce window"
        );
        assert!(
            schedule.due_working(
                t0 + WORKING_SYNC_DEBOUNCE_MS,
                "walk-1",
                Some("walk-0"),
                Some(t0)
            ),
            "must trigger working sync once debounce elapses without waiting 30 minutes"
        );
        assert!(
            !schedule.due_working(
                t0 + WORKING_SYNC_DEBOUNCE_MS + 1_000,
                "walk-1",
                Some("walk-1"),
                Some(t0)
            ),
            "must skip duplicate commit when walk matches committed generation"
        );
        assert_ne!(
            WriterHandoverAction::TakeOver,
            WriterHandoverAction::StayReadOnly
        );
    }
}
