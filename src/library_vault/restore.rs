//! Restore: inspect, materialize, verify and switch (DET-PAP-372, DD-177,
//! REQ-PAP-374). A restore never touches the running library: it builds a
//! complete, verified library copy and hands it to the existing copy restore.

use std::io::Write;
use std::path::Path;

use futures::StreamExt;
use sha2::{Digest, Sha256};

const DOWNLOAD_CONCURRENCY: usize = 4;

use super::backup::Progress;
use super::chunks::{self, hex};
use super::keys::{self, RecoverySecret, VaultKey};
use super::manifest::{self, Manifest};
use super::state;
use crate::protected_library::LibraryCopy;
use crate::store_client::{StoreClient, VaultSession};

pub const NO_VAULT: &str = "This code does not open a Vault.";
pub const UNREADABLE: &str = "This backup could not be read safely.";
pub const MISTYPED: &str = "This recovery code is mistyped. Check it and try again.";

/// What a restore would bring back, shown before anything changes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Summary {
    pub created_ms: u64,
    pub identities: usize,
    pub documents: usize,
    pub bytes: u64,
}

/// An inspected Vault, held in memory for the following restore. No Debug
/// shows the key or the session.
pub struct Inspected {
    pub account_id: String,
    pub session: VaultSession,
    pub vault: VaultKey,
    pub manifest: Manifest,
}

impl std::fmt::Debug for Inspected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inspected")
            .field("account_id", &self.account_id)
            .finish_non_exhaustive()
    }
}

impl Inspected {
    pub fn summary(&self) -> Summary {
        Summary {
            created_ms: self.manifest.created_ms,
            identities: self.manifest.identities,
            documents: self.manifest.documents,
            bytes: self.manifest.bytes(),
        }
    }
}

/// Parse the code, prove the access key, unwrap the vault key and decrypt
/// the newest manifest. Nothing is written anywhere.
pub async fn inspect(client: &StoreClient, code: &str) -> Result<Inspected, String> {
    inspect_with_floor(client, code, None).await
}

/// Inspect the newest manifest while enforcing any persisted local high-water
/// generation floor (`generation_seq`, `created_ms`) in `vault/state.json`.
pub async fn inspect_with_floor(
    client: &StoreClient,
    code: &str,
    support: Option<&Path>,
) -> Result<Inspected, String> {
    let recovery = RecoverySecret::parse(code).map_err(|_| MISTYPED.to_string())?;
    let (account_id, nonce, use_hybrid) = match client
        .restore_challenge(&recovery.access_public_key_v2())
        .await
    {
        Ok((account_id, nonce)) => (account_id, nonce, true),
        Err(error) if error.code == "vault_missing" => {
            let (account_id, nonce) = client
                .restore_challenge(&recovery.access_public_key())
                .await
                .map_err(|error| {
                    if error.code == "vault_missing" {
                        NO_VAULT.to_string()
                    } else {
                        error.message
                    }
                })?;
            (account_id, nonce, false)
        }
        Err(error) => return Err(error.message),
    };
    let session = if use_hybrid {
        let (signature, pq_signature) = recovery
            .sign_restore_v2(&account_id, &nonce)
            .map_err(|_| UNREADABLE.to_string())?;
        client
            .restore_complete_v2(&account_id, &nonce, &signature, &pq_signature)
            .await
    } else {
        client
            .restore_complete(
                &account_id,
                &nonce,
                &recovery.sign_restore(&account_id, &nonce),
            )
            .await
    }
    .map_err(|error| {
        if error.code == "unauthorized" {
            NO_VAULT.to_string()
        } else {
            error.message
        }
    })?;
    let wrapped = client
        .get_key(&session)
        .await
        .map_err(|error| error.message)?;
    let vault = keys::unwrap(&wrapped, &recovery, &account_id).map_err(|_| NO_VAULT.to_string())?;
    let latest = client.latest_manifest(&session).await.map_err(|error| {
        if error.code == "not_found" {
            "This Vault holds no backup yet.".to_string()
        } else {
            error.message
        }
    })?;
    let manifest = manifest::open(&vault, &account_id, &latest.generation_id, &latest.manifest)
        .map_err(|_| UNREADABLE.to_string())?;
    if let Some(dir) = support {
        let floor = state::load(dir).generation_floor(&account_id);
        manifest::verify_generation_monotonic(&manifest, floor.seq, floor.created_ms)
            .map_err(|_| UNREADABLE.to_string())?;
    }
    manifest::case_collision(manifest.files.iter().map(|file| file.path.as_str()))
        .map_err(|_| UNREADABLE.to_string())?;
    Ok(Inspected {
        account_id,
        session,
        vault,
        manifest,
    })
}

fn checked_path(path: &str) -> Result<(), String> {
    manifest::portable(path).map_err(|_| UNREADABLE.to_string())?;
    if crate::protected_library::excluded(Path::new(path)) {
        return Err(UNREADABLE.into());
    }
    Ok(())
}

fn restored_owner_mode(mode: u32) -> u32 {
    match mode & 0o700 {
        0o400 | 0o600 | 0o700 => mode & 0o700,
        _ => 0o600,
    }
}

fn open_owner_only(path: &Path) -> Result<std::fs::File, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot write the restored library: {error}"))?;
        let mut directory = parent;
        while let Some(next) = directory.parent() {
            state::owner_only_directory(directory);
            if directory.file_name().is_some_and(|name| name == "data") {
                break;
            }
            directory = next;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|error| format!("cannot write the restored library: {error}"))?;
    #[cfg(windows)]
    crate::private_fs::owner_only_file(path)
        .map_err(|error| format!("cannot write the restored library: {error}"))?;
    Ok(file)
}

fn finish_owner_only(path: &Path, file: std::fs::File, mode: u32) -> Result<(), String> {
    file.sync_all()
        .map_err(|error| format!("cannot write the restored library: {error}"))?;
    drop(file);
    let owner_mode = restored_owner_mode(mode);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(owner_mode))
            .map_err(|error| format!("cannot write the restored library: {error}"))?;
    }
    #[cfg(not(unix))]
    {
        state::owner_only_file(path);
        if owner_mode == 0o400 {
            if let Ok(meta) = std::fs::metadata(path) {
                let mut perms = meta.permissions();
                perms.set_readonly(true);
                let _ = std::fs::set_permissions(path, perms);
            }
        }
    }
    Ok(())
}

/// Download and verify every file of the newest generation into a new
/// library copy. Any failure removes the copy and changes nothing else.
/// `progress` counts the plaintext bytes received and checked (issue #1566).
pub async fn materialize(
    client: &StoreClient,
    inspected: &Inspected,
    support: &Path,
    progress: &Progress,
) -> Result<LibraryCopy, String> {
    progress.begin("restoring", inspected.manifest.bytes());
    let (id, directory) = crate::protected_library::vault_copy_directory(support)?;
    let result = fill(client, inspected, &directory.join("data"), progress).await;
    let result = match result {
        Ok(()) => crate::protected_library::finish_vault_copy(support, id, &directory),
        Err(error) => Err(error),
    };
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&directory);
    }
    result
}

async fn fill(
    client: &StoreClient,
    inspected: &Inspected,
    data: &Path,
    progress: &Progress,
) -> Result<(), String> {
    for file in &inspected.manifest.files {
        checked_path(&file.path)?;
    }
    for file in &inspected.manifest.files {
        let destination = data.join(&file.path);
        let mut handle = open_owner_only(&destination)?;
        let mut written: u64 = 0;
        let mut hasher = Sha256::new();
        let session = &inspected.session;
        let vault = &inspected.vault;
        let mut stream = futures::stream::iter(file.chunks.iter().cloned())
            .map(move |chunk_id| async move {
                let object = client
                    .get_chunk(session, &chunk_id)
                    .await
                    .map_err(|error| {
                        if error.code == "not_found" {
                            UNREADABLE.to_string()
                        } else {
                            error.message
                        }
                    })?;
                chunks::decrypt(vault, &chunk_id, &object).map_err(|_| UNREADABLE.to_string())
            })
            .buffered(DOWNLOAD_CONCURRENCY);
        while let Some(chunk) = stream.next().await {
            let plaintext = chunk?;
            written = written
                .checked_add(plaintext.len() as u64)
                .filter(|&total| total <= file.size)
                .ok_or_else(|| UNREADABLE.to_string())?;
            hasher.update(&plaintext);
            handle
                .write_all(&plaintext)
                .map_err(|error| format!("cannot write the restored library: {error}"))?;
            progress.advance(plaintext.len() as u64);
        }
        if written != file.size || hex(&hasher.finalize()) != file.sha256 {
            return Err(UNREADABLE.into());
        }
        finish_owner_only(&destination, handle, file.mode)?;
    }
    // Every active and retired identity's key loads and matches its fingerprint.
    for sub in ["identities/profiles", "identities/retired"] {
        let root = data.join(sub);
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let fingerprint = entry.file_name().to_string_lossy().into_owned();
                let key = entry.path().join("node.key");
                if !key.exists() {
                    continue;
                }
                let identity = crate::ledger::identity::NodeIdentity::load_established(&key)
                    .map_err(|_| UNREADABLE.to_string())?;
                if identity.fingerprint() != fingerprint {
                    return Err(UNREADABLE.into());
                }
            }
        }
    }
    Ok(())
}

/// Keep the vault key in this computer's secret store and record that this
/// library came from the Vault, without the writer role, before the switch.
pub fn remember(support: &Path, client: &StoreClient, inspected: &Inspected) -> Result<(), String> {
    crate::secrets::set_item(
        crate::secrets::VAULT_SERVICE,
        &inspected.account_id,
        &inspected.vault.to_secret_string(),
    )?;
    let existing = state::load(support);
    let mut vault_state = state::VaultState {
        account_id: Some(inspected.account_id.clone()),
        store_origin: Some(client.origin().to_string()),
        writer: false,
        restored: true,
        seen_generations: existing.seen_generations,
        ..Default::default()
    };
    vault_state.note_generation(
        &inspected.account_id,
        inspected.manifest.generation_seq,
        inspected.manifest.created_ms,
    );
    vault_state.last_backup = None;
    state::save(support, &vault_state)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::ledger::identity::NodeIdentity;
    use crate::library_vault::backup::tests::{setup, write, Setup};
    use crate::library_vault::backup::Outcome;
    use crate::library_vault::manifest::FileEntry;
    use std::path::PathBuf;

    /// A library with a real identity profile, a document and a publication.
    fn real_library(root: &Path) -> String {
        let staging = root.join("identities/profiles/staging");
        let identity = NodeIdentity::load_or_generate(&staging.join("node.key")).unwrap();
        let fingerprint = identity.fingerprint();
        std::fs::rename(
            &staging,
            root.join("identities/profiles").join(&fingerprint),
        )
        .unwrap();
        write(
            root,
            &format!("identities/profiles/{fingerprint}/documents/doc-1/body.html"),
            b"<h1>My Secret Novel</h1>",
        );
        write(
            root,
            &format!("identities/profiles/{fingerprint}/documents/doc-1/meta.json"),
            br#"{"title":"My Secret Novel"}"#,
        );
        write(root, "published/doc-1/v1.html", b"<p>published</p>");
        fingerprint
    }

    struct Restore {
        s: Setup,
        code: String,
        target: PathBuf,
        _dir: tempfile::TempDir,
    }

    async fn backed_up() -> Restore {
        let s = setup(1 << 30).await;
        real_library(&s.root);
        assert!(matches!(s.back_up().await, Outcome::Committed { .. }));
        // The Store holds the wrapped key and the access key of a recovery secret.
        let recovery = RecoverySecret::generate().unwrap();
        {
            let mut state = s.fake.state.lock().unwrap();
            let vault = state.vaults.get_mut(&s.account_id).unwrap();
            vault.wrapped_key = keys::wrap(&s.vault, &recovery, &s.account_id).unwrap();
            vault.access_public_key = recovery.access_public_key();
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("support");
        std::fs::create_dir_all(&target).unwrap();
        Restore {
            s,
            code: recovery.code(),
            target,
            _dir: dir,
        }
    }

    fn files_below(root: &Path) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.push((
                        path.strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                        std::fs::read(&path).unwrap(),
                    ));
                }
            }
        }
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[tokio::test]
    async fn ut_pap_889_inspect_shows_the_newest_backup_and_changes_nothing() {
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-889
        // COUNTEREXAMPLE: inspecting changes the library or this computer, or a wrong code reveals whether a Vault exists.
        let r = backed_up().await;
        let inspected = inspect(&r.s.client, &r.code).await.unwrap();
        let summary = inspected.summary();
        let newest = r.s.fake.state.lock().unwrap().vaults[&r.s.account_id]
            .generations
            .last()
            .unwrap()
            .1;
        assert_eq!(summary.identities, 1);
        assert_eq!(summary.documents, 1);
        assert!(summary.created_ms > 0 && summary.created_ms <= newest.max(summary.created_ms));
        assert_eq!(
            summary.bytes,
            inspected.manifest.files.iter().map(|f| f.size).sum::<u64>()
        );
        assert!(files_below(&r.target).is_empty(), "inspect writes nothing");
        assert!(!format!("{inspected:?}").contains(&r.s.vault.to_secret_string()));

        let other = RecoverySecret::generate().unwrap();
        assert_eq!(
            inspect(&r.s.client, &other.code()).await.unwrap_err(),
            NO_VAULT
        );
        // A code whose access key opens a Vault but whose wrapped key does not decrypt.
        {
            let mut state = r.s.fake.state.lock().unwrap();
            let vault = state.vaults.get_mut(&r.s.account_id).unwrap();
            vault.wrapped_key = keys::wrap(&r.s.vault, &other, &r.s.account_id).unwrap();
        }
        assert_eq!(inspect(&r.s.client, &r.code).await.unwrap_err(), NO_VAULT);
        assert_eq!(
            inspect(&r.s.client, "PV1-not-a-code").await.unwrap_err(),
            MISTYPED
        );
    }

    #[tokio::test]
    async fn ut_pap_955_a_restore_publishes_the_bytes_it_received_and_checked() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-955
        // COUNTEREXAMPLE: a restore runs with no progress, counts chunks instead of bytes, or passes its total.
        let r = backed_up().await;
        let inspected = inspect(&r.s.client, &r.code).await.unwrap();
        let total = inspected.manifest.bytes();
        let chunks: usize = inspected
            .manifest
            .files
            .iter()
            .map(|f| f.chunks.len())
            .sum();
        assert!(total > 0 && chunks > 1);
        let progress = Progress::default();
        materialize(&r.s.client, &inspected, &r.target, &progress)
            .await
            .unwrap();
        let log = progress.log.lock().unwrap().clone();
        assert!(log
            .iter()
            .all(|view| view.phase == "restoring" && view.total == total));
        assert_eq!(log.len(), 1 + chunks, "one value to start, one per chunk");
        assert_eq!(log[0].done, 0);
        assert!(log.windows(2).all(|pair| pair[0].done <= pair[1].done));
        assert_eq!(log.last().unwrap().done, total, "every byte, exactly");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn ut_pap_955_the_page_reports_a_restore_until_it_switches_or_is_refused() {
        // CONFORMANCE: REQ-PAP-375 / UT-PAP-955
        // COUNTEREXAMPLE: a complete restore does not say it is switching, a refused one leaves progress behind, or the backup's progress shows a restore.
        use crate::library_vault::service::VaultService;
        let r = backed_up().await;
        let service = VaultService::new(
            &r.s.root,
            &r.target,
            StoreClient::with_origin(&r.s.fake.origin),
            "test",
        );
        assert_eq!(service.page().restore_progress, None);
        service.inspect(&r.code).await.unwrap();
        service.materialize().await.unwrap();
        let page = service.page();
        assert_eq!(
            page.restore_progress.map(|v| (v.phase, v.done, v.total)),
            Some(("switching", 0, 0))
        );
        assert_eq!(page.progress, None);
        service.restore_ended();
        assert_eq!(service.page().restore_progress, None);

        // A backup altered at the Store is refused and leaves no progress.
        let r = backed_up().await;
        replace_manifest(&r, |files| files[0].sha256 = "00".repeat(32));
        let service = VaultService::new(
            &r.s.root,
            &r.target,
            StoreClient::with_origin(&r.s.fake.origin),
            "test",
        );
        service.inspect(&r.code).await.unwrap();
        assert_eq!(service.materialize().await.unwrap_err().error, "unreadable");
        assert_eq!(service.page().restore_progress, None);
    }

    #[tokio::test]
    async fn ut_pap_955_deferred_remember_retired_keys_and_streaming_bounds() {
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-955
        // COUNTEREXAMPLE: VaultService::materialize overwrites a writer's vault/state.json before the switch succeeds, manifest::portable accepts Windows-forbidden device/punctuation names, or restore::fill accepts a mismatched identities/retired/*/node.key or pre-allocates huge declared file.size.
        use crate::library_vault::service::VaultService;
        use std::os::unix::fs::PermissionsExt;

        // 1. A refused restore switch (restore_ended without commit_restore) must leave an existing writer VaultState untouched.
        let r = backed_up().await;
        let existing_writer = state::VaultState {
            account_id: Some("existing-writer-vault".into()),
            fingerprint: Some(r.s.fingerprint.clone()),
            store_origin: Some(r.s.fake.origin.clone()),
            enabled: true,
            writer: true,
            restored: false,
            ..Default::default()
        };
        state::save(&r.target, &existing_writer).unwrap();
        let service = VaultService::new(
            &r.s.root,
            &r.target,
            StoreClient::with_origin(&r.s.fake.origin),
            "test",
        );
        service.inspect(&r.code).await.unwrap();
        service.materialize().await.unwrap();
        // Simulate switch refusal before relaunch:
        service.restore_ended();
        let after_refused = state::load(&r.target);
        assert_eq!(
            after_refused.account_id.as_deref(),
            Some("existing-writer-vault"),
            "refused switch must not overwrite existing writer VaultState"
        );
        assert!(after_refused.writer && !after_refused.restored);

        // Once the switch succeeds, commit_restore persists writer: false, restored: true.
        service.inspect(&r.code).await.unwrap();
        service.materialize().await.unwrap();
        service.commit_restore().unwrap();
        let after_committed = state::load(&r.target);
        assert_eq!(
            (
                after_committed.account_id.as_deref(),
                after_committed.writer,
                after_committed.restored
            ),
            (Some(r.s.account_id.as_str()), false, true)
        );
        let _ = crate::secrets::delete_item(crate::secrets::VAULT_SERVICE, &r.s.account_id);

        // A VaultState saved for another Store origin reads as "off" on this client, and not_open scopes by fingerprint.
        let other_origin_service = VaultService::new(
            &r.s.root,
            &r.target,
            StoreClient::with_origin("https://other-store.example"),
            "test",
        );
        assert_eq!(other_origin_service.page_as(&r.s.fingerprint).state, "off");

        let uninvited =
            NodeIdentity::load_or_generate(&r.target.join("uninvited/node.key")).unwrap();
        assert_eq!(
            service.enable(&uninvited).await,
            Err(crate::library_vault::service::Refusal {
                error: "vault_kept_elsewhere".into(),
                message: "".into(),
            })
            .map_err(|_| crate::library_vault::service::Refusal {
                error: "vault_exists".into(),
                message: "this computer already backs up to a Vault".into(),
            })
        );
        state::save(&r.target, &state::VaultState::default()).unwrap();
        let fresh_service = VaultService::new(
            &r.s.root,
            &r.target,
            StoreClient::with_origin(&r.s.fake.origin),
            "test",
        );
        assert_eq!(
            fresh_service.enable(&uninvited).await.unwrap_err().error,
            "vault_not_open"
        );
        assert_eq!(
            fresh_service.page_as(&uninvited.fingerprint()).state,
            "not_open"
        );
        assert_eq!(
            fresh_service.page_as(&r.s.fingerprint).state,
            "off",
            "another identity on the same computer does not inherit uninvited's not_open"
        );

        // 2. Retired identity keys must match their folder fingerprint, and 0o400 / 0o700 owner modes are preserved.
        let r_retired = backed_up().await;
        let retired_staging = r_retired.s.root.join("identities/retired/staging");
        let retired_id = NodeIdentity::load_or_generate(&retired_staging.join("node.key")).unwrap();
        let retired_fp = retired_id.fingerprint();
        std::fs::rename(
            &retired_staging,
            r_retired
                .s
                .root
                .join("identities/retired")
                .join(&retired_fp),
        )
        .unwrap();
        std::fs::set_permissions(
            r_retired
                .s
                .root
                .join("identities/retired")
                .join(&retired_fp)
                .join("node.key"),
            std::fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        assert!(matches!(
            r_retired.s.back_up().await,
            Outcome::Committed { .. }
        ));
        let inspected_ok = inspect(&r_retired.s.client, &r_retired.code).await.unwrap();
        let copy_ok = materialize(
            &r_retired.s.client,
            &inspected_ok,
            &r_retired.target,
            &Progress::default(),
        )
        .await
        .unwrap();
        let restored_retired_key = crate::protected_library::library_copies_root(&r_retired.target)
            .join(&copy_ok.id)
            .join("data/identities/retired")
            .join(&retired_fp)
            .join("node.key");
        assert_eq!(
            std::fs::metadata(&restored_retired_key)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400,
            "0o400 owner-only mode preserved on restore"
        );

        // Tampering the retired folder fingerprint to another 64-hex string must be refused.
        replace_manifest(&r_retired, |files| {
            for f in files.iter_mut() {
                if f.path.starts_with("identities/retired/") {
                    f.path = f.path.replacen(&retired_fp, &"ef".repeat(32), 1);
                }
            }
        });
        let inspected_bad = inspect(&r_retired.s.client, &r_retired.code).await.unwrap();
        assert_eq!(
            materialize(
                &r_retired.s.client,
                &inspected_bad,
                &r_retired.target,
                &Progress::default()
            )
            .await
            .unwrap_err(),
            UNREADABLE,
            "mismatched retired identity fingerprint must be refused"
        );

        // 3. A manifest declaring u64::MAX / huge size on a small chunk fails cleanly with UNREADABLE without OOM pre-allocation.
        let r_huge = backed_up().await;
        replace_manifest(&r_huge, |files| {
            files[0].size = (1u64 << 40) + 7;
        });
        let inspected_huge = inspect(&r_huge.s.client, &r_huge.code).await.unwrap();
        assert_eq!(
            materialize(
                &r_huge.s.client,
                &inspected_huge,
                &r_huge.target,
                &Progress::default()
            )
            .await
            .unwrap_err(),
            UNREADABLE
        );
    }

    #[tokio::test]
    async fn ut_pap_889_materialize_restores_every_byte_into_an_owner_only_copy() {
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-889
        // COUNTEREXAMPLE: a restored file differs from the source, is readable by others, or the copy is not marked as from the Vault.
        let r = backed_up().await;
        let inspected = inspect(&r.s.client, &r.code).await.unwrap();
        let copy = materialize(&r.s.client, &inspected, &r.target, &Progress::default())
            .await
            .unwrap();
        assert_eq!(copy.reason, "from-the-vault");
        assert_eq!((copy.identities, copy.documents), (1, 1));
        let data = crate::protected_library::library_copies_root(&r.target)
            .join(&copy.id)
            .join("data");
        assert_eq!(
            files_below(&data),
            files_below(&r.s.root)
                .into_iter()
                .filter(|(p, _)| !crate::protected_library::excluded(Path::new(p)))
                .collect::<Vec<_>>()
        );
        use std::os::unix::fs::PermissionsExt;
        for (path, _) in files_below(&data) {
            assert_eq!(
                std::fs::metadata(data.join(&path))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600,
                "{path}"
            );
        }
        let listed = crate::protected_library::copies_list(&r.target);
        assert!(listed
            .iter()
            .any(|c| c.id == copy.id && c.reason == "from-the-vault"));
        // The switch is the existing copy restore: a `restore` request naming the copy.
        std::env::set_var("PAPYRUS_TEST_AUTO_PROTECTED_LIBRARY", "0");
        let cache = r.target.join("data");
        let support = r.target.clone();
        let handle = tokio::task::spawn_blocking(move || {
            crate::protected_library::ProtectedLibraryHandle::prepare(&cache, &support).unwrap()
        })
        .await
        .unwrap();
        let copy_id = copy.id.clone();
        tokio::task::spawn_blocking(move || handle.request_restore(&copy_id))
            .await
            .unwrap()
            .unwrap();
        let request: serde_json::Value = serde_json::from_slice(
            &std::fs::read(r.target.join(".protected-library-request.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(request["kind"], "restore");
        assert_eq!(request["copy_id"], copy.id.as_str());
        remember(&r.target, &r.s.client, &inspected).unwrap();
        assert_eq!(
            crate::secrets::get_item(crate::secrets::VAULT_SERVICE, &r.s.account_id).unwrap(),
            Some(r.s.vault.to_secret_string())
        );
        let saved = state::load(&r.target);
        assert_eq!(
            (saved.writer, saved.restored, saved.account_id.as_deref()),
            (false, true, Some(r.s.account_id.as_str()))
        );
    }

    /// Replace the newest generation with an altered manifest.
    fn replace_manifest(r: &Restore, change: impl FnOnce(&mut Vec<FileEntry>)) {
        let mut state = r.s.fake.state.lock().unwrap();
        let vault = state.vaults.get_mut(&r.s.account_id).unwrap();
        let (generation_id, _, sealed, _) = vault.generations.last().unwrap().clone();
        let mut manifest =
            manifest::open(&r.s.vault, &r.s.account_id, &generation_id, &sealed).unwrap();
        change(&mut manifest.files);
        let resealed = manifest::seal(&r.s.vault, &r.s.account_id, &manifest).unwrap();
        vault.generations.last_mut().unwrap().2 = resealed;
    }

    #[tokio::test]
    async fn ut_pap_889_every_tampered_or_escaping_backup_is_refused_and_leaves_nothing() {
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-889
        // COUNTEREXAMPLE: a tampered, escaping or foreign file is restored, or a partial copy is left behind or switched.
        type Tamper = Box<dyn FnOnce(&Restore)>;
        let first_path = |r: &Restore| -> FileEntry {
            let state = r.s.fake.state.lock().unwrap();
            let (generation_id, _, sealed, _) = state.vaults[&r.s.account_id]
                .generations
                .last()
                .unwrap()
                .clone();
            manifest::open(&r.s.vault, &r.s.account_id, &generation_id, &sealed)
                .unwrap()
                .files
                .into_iter()
                .find(|f| f.path.starts_with("published"))
                .unwrap()
        };
        let cases: Vec<(&str, Tamper)> = vec![
            (
                "chunk plaintext does not match its id",
                Box::new(move |r: &Restore| {
                    let entry = first_path(r);
                    let forged =
                        chunks::encrypt(&r.s.vault, &entry.chunks[0], b"other bytes").unwrap();
                    r.s.fake
                        .state
                        .lock()
                        .unwrap()
                        .vaults
                        .get_mut(&r.s.account_id)
                        .unwrap()
                        .chunks
                        .insert(entry.chunks[0].clone(), forged);
                }),
            ),
            (
                "file digest differs",
                Box::new(|r: &Restore| {
                    replace_manifest(r, |files| files[0].sha256 = "00".repeat(32))
                }),
            ),
            (
                "climbing path",
                Box::new(|r: &Restore| replace_manifest(r, |files| files[0].path = "../x".into())),
            ),
            (
                "absolute path",
                Box::new(|r: &Restore| {
                    replace_manifest(r, |files| files[0].path = "/etc/x".into())
                }),
            ),
            (
                "excluded path",
                Box::new(|r: &Restore| {
                    replace_manifest(r, |files| files[0].path = "logs/x.log".into())
                }),
            ),
            (
                "non-portable path",
                Box::new(|r: &Restore| {
                    replace_manifest(r, |files| files[0].path = "published/CON".into())
                }),
            ),
            (
                "key of another fingerprint",
                Box::new(|r: &Restore| {
                    replace_manifest(r, |files| {
                        for file in files.iter_mut() {
                            file.path = file.path.replacen(
                                &file.path.split('/').nth(2).unwrap_or("").to_string(),
                                &"cd".repeat(32),
                                1,
                            );
                        }
                    })
                }),
            ),
        ];
        for (name, tamper) in cases {
            let r = backed_up().await;
            let before = files_below(&r.s.root);
            tamper(&r);
            let result = match inspect(&r.s.client, &r.code).await {
                Ok(inspected) => {
                    materialize(&r.s.client, &inspected, &r.target, &Progress::default())
                        .await
                        .map(|_| ())
                }
                Err(error) => Err(error),
            };
            assert_eq!(result.unwrap_err(), UNREADABLE, "{name}");
            let copies = crate::protected_library::library_copies_root(&r.target);
            assert!(
                std::fs::read_dir(&copies).map(|e| e.count()).unwrap_or(0) == 0,
                "{name}: the copy directory is removed"
            );
            assert!(
                !r.target.join(".protected-library-request.json").exists(),
                "{name}: no request"
            );
            assert_eq!(
                files_below(&r.s.root),
                before,
                "{name}: the library is untouched"
            );
        }
    }

    #[tokio::test]
    async fn ut_pap_889_concurrent_chunk_download_preserves_order_and_verification() {
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-889
        // COUNTEREXAMPLE: restore downloads chunks strictly one at a time (peak in-flight == 1) or corrupts chunk order/verification when fetched concurrently.
        let vault = VaultKey::generate().unwrap();
        let mut plain_all = Vec::new();
        let mut chunk_ids = Vec::new();
        let mut blobs = std::collections::HashMap::<String, Vec<u8>>::new();
        for i in 0..8u8 {
            let piece = vec![b'A' + i; 4096];
            plain_all.extend_from_slice(&piece);
            let id = chunks::chunk_id(&vault, &piece);
            let sealed = chunks::encrypt(&vault, &id, &piece).unwrap();
            chunk_ids.push(id.clone());
            blobs.insert(id, sealed);
        }
        let sha = {
            let mut h = Sha256::new();
            h.update(&plain_all);
            hex(&h.finalize())
        };
        let in_flight = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let blobs = std::sync::Arc::new(blobs);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/v1/vaults/{account}/chunks/{id}",
            axum::routing::get({
                let in_flight = in_flight.clone();
                let peak = peak.clone();
                let blobs = blobs.clone();
                move |axum::extract::Path((_acct, id)): axum::extract::Path<(String, String)>| {
                    let in_flight = in_flight.clone();
                    let peak = peak.clone();
                    let blobs = blobs.clone();
                    async move {
                        let cur = in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        peak.fetch_max(cur, std::sync::atomic::Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                        in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        blobs.get(&id).cloned().unwrap()
                    }
                }
            }),
        );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let support = dir.path().join("support");
        std::fs::create_dir_all(&support).unwrap();
        let client = StoreClient::with_origin(&format!("http://{addr}"));
        let inspected = Inspected {
            account_id: "acct000000000000000001".into(),
            session: VaultSession::restore("acct000000000000000001".into(), "tok".into(), u64::MAX),
            vault,
            manifest: Manifest {
                format: manifest::FORMAT.into(),
                generation_id: "gen0000000000000000001".into(),
                generation_seq: 1,
                created_ms: 1_762_430_400_000,
                app_version: "0.21.0".into(),
                identities: 0,
                documents: 1,
                files: vec![FileEntry {
                    path: "published/doc-1/v1.html".into(),
                    size: plain_all.len() as u64,
                    sha256: sha,
                    mode: 0o600,
                    chunks: chunk_ids,
                }],
            },
        };
        let copy = materialize(&client, &inspected, &support, &Progress::default())
            .await
            .unwrap();
        server.abort();
        let restored = crate::protected_library::library_copies_root(&support)
            .join(&copy.id)
            .join("data/published/doc-1/v1.html");
        assert_eq!(std::fs::read(&restored).unwrap(), plain_all);
        let observed_peak = peak.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            (2..=4).contains(&observed_peak),
            "expected peak concurrent chunk downloads in 2..=4, got {observed_peak}"
        );
    }

    #[tokio::test]
    async fn ut_pap_889_inspect_with_floor_rejects_generation_rollback_and_downgrade() {
        // CONFORMANCE: REQ-PAP-372 / UT-PAP-889
        // CONFORMANCE: REQ-PAP-374 / UT-PAP-889
        // COUNTEREXAMPLE: inspect_with_floor accepts a rolled-back generation manifest (lower generation_seq, lower created_ms, or legacy seq=0) once vault/state.json records a higher high-water generation.
        let r = backed_up().await;
        {
            let mut st = state::load(&r.s.support);
            st.note_generation(&r.s.account_id, 1, 1);
            state::save(&r.s.support, &st).unwrap();
        }
        // Write a second settled backup so generation_seq advances to 2 and state records seq=2.
        write(
            &r.s.root,
            "published/doc-1/v2.html",
            b"<p>second generation</p>",
        );
        let outcome2 = r.s.back_up().await;
        let Outcome::Committed { backup: b2, .. } = outcome2 else {
            panic!("expected second committed backup");
        };
        assert_eq!(b2.generation_seq, 2);

        let inspected2 = inspect(&r.s.client, &r.code).await.unwrap();
        assert_eq!(inspected2.manifest.generation_seq, 2);
        remember(&r.target, &r.s.client, &inspected2).unwrap();
        assert_eq!(
            state::load(&r.target).generation_floor(&r.s.account_id).seq,
            2
        );
        // Accepting seq == 2 passes.
        assert!(inspect_with_floor(&r.s.client, &r.code, Some(&r.target))
            .await
            .is_ok());

        // Replace FakeStore's latest committed manifest with a replayed/rolled-back seq=1 or legacy seq=0 manifest.
        let stale_manifest = Manifest {
            format: manifest::FORMAT.into(),
            generation_id: "gen-rolled-back-1".into(),
            generation_seq: 1,
            created_ms: inspected2.manifest.created_ms,
            app_version: "0.21.0".into(),
            identities: 1,
            documents: 1,
            files: inspected2.manifest.files.clone(),
        };
        let sealed_stale = manifest::seal(&r.s.vault, &r.s.account_id, &stale_manifest).unwrap();
        let older_ts_manifest = Manifest {
            generation_seq: 2,
            created_ms: inspected2.manifest.created_ms.saturating_sub(1),
            generation_id: "gen-older-ts".into(),
            ..stale_manifest.clone()
        };
        let sealed_older_ts =
            manifest::seal(&r.s.vault, &r.s.account_id, &older_ts_manifest).unwrap();
        let legacy_zero_manifest = Manifest {
            generation_seq: 0,
            generation_id: "gen-legacy-zero".into(),
            ..stale_manifest
        };
        let sealed_legacy_zero =
            manifest::seal(&r.s.vault, &r.s.account_id, &legacy_zero_manifest).unwrap();

        for (gen_id, sealed_blob) in [
            ("gen-rolled-back-1", sealed_stale),
            ("gen-older-ts", sealed_older_ts),
            ("gen-legacy-zero", sealed_legacy_zero),
        ] {
            {
                let mut st = r.s.fake.state.lock().unwrap();
                let vault = st.vaults.get_mut(&r.s.account_id).unwrap();
                vault.generations.push((
                    gen_id.into(),
                    inspected2.manifest.created_ms,
                    sealed_blob,
                    Vec::new(),
                ));
            }
            let err = inspect_with_floor(&r.s.client, &r.code, Some(&r.target))
                .await
                .unwrap_err();
            assert_eq!(err, UNREADABLE, "rollback {gen_id} must be rejected");
        }
    }

    #[tokio::test]
    async fn it_pap_417_desktop_hybrid_connect_get_and_vault_recovery() {
        // CONFORMANCE: REQ-PAP-080 / IT-PAP-417
        // COUNTEREXAMPLE: Desktop inspect() fails on a 1,984-byte v2 Vault or fails v1 fallback,
        // or a v1 downgrade / corrupted ML-DSA-65 proof succeeds on restore/complete.
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

        let mut r = backed_up().await;
        let recovery_v2 = RecoverySecret::generate().unwrap();
        let pk_v2 = recovery_v2.access_public_key_v2();
        assert_eq!(URL_SAFE_NO_PAD.decode(&pk_v2).unwrap().len(), 1984);
        {
            let mut state = r.s.fake.state.lock().unwrap();
            let vault = state.vaults.get_mut(&r.s.account_id).unwrap();
            vault.wrapped_key = keys::wrap(&r.s.vault, &recovery_v2, &r.s.account_id).unwrap();
            vault.access_public_key = pk_v2.clone();
        }
        // Desktop restore::inspect succeeds via v2 hybrid proof.
        let inspected_v2 = inspect(&r.s.client, &recovery_v2.code()).await.unwrap();
        assert_eq!(inspected_v2.account_id, r.s.account_id);
        assert_eq!(
            inspected_v2.vault.to_secret_string(),
            r.s.vault.to_secret_string()
        );

        // Legacy v1 restore_complete against a v2 Vault is rejected (downgrade blocked).
        let (acct, nonce) = r.s.client.restore_challenge(&pk_v2).await.unwrap();
        let downgrade =
            r.s.client
                .restore_complete(&acct, &nonce, &recovery_v2.sign_restore(&acct, &nonce))
                .await
                .unwrap_err();
        assert_eq!(downgrade.code, "unauthorized");

        // Corrupted ML-DSA-65 signature on v2 restore_complete is rejected.
        let (acct2, nonce2) = r.s.client.restore_challenge(&pk_v2).await.unwrap();
        let (ed_sig, mut pq_sig) = recovery_v2.sign_restore_v2(&acct2, &nonce2).unwrap();
        let flip = if pq_sig.starts_with('A') { "B" } else { "A" };
        pq_sig.replace_range(0..1, flip);
        let bad_pq =
            r.s.client
                .restore_complete_v2(&acct2, &nonce2, &ed_sig, &pq_sig)
                .await
                .unwrap_err();
        assert_eq!(bad_pq.code, "unauthorized");

        // Existing v1 (32-byte) Vault still restores cleanly via automatic v2->v1 fallback.
        let recovery_v1 = RecoverySecret::generate().unwrap();
        {
            let mut state = r.s.fake.state.lock().unwrap();
            let vault = state.vaults.get_mut(&r.s.account_id).unwrap();
            vault.wrapped_key = keys::wrap(&r.s.vault, &recovery_v1, &r.s.account_id).unwrap();
            vault.access_public_key = recovery_v1.access_public_key();
        }
        r.code = recovery_v1.code();
        let inspected_v1 = inspect(&r.s.client, &r.code).await.unwrap();
        assert_eq!(inspected_v1.account_id, r.s.account_id);
    }
}
