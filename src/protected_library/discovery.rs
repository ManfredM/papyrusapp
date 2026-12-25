//! Issue #1309 / DET-PAP-364, DET-PAP-287: startup discovery of an existing
//! library, the empty-library rule, occupied destinations, the declined record
//! and recorded switch requests. Nothing here moves a working library.
use super::*;

pub(super) const DECLINED_FILE: &str = ".protected-library-declined.json";
pub(super) const REQUEST_FILE: &str = ".protected-library-request.json";
pub(super) const REQUEST_RESULT_FILE: &str = ".protected-library-request-result.json";
/// macOS `SF_DATALESS`: the file's contents have not been downloaded.
#[cfg(target_os = "macos")]
const SF_DATALESS: u32 = 0x4000_0000;

/// DET-PAP-287: the summary of a library that is not this Mac's working one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibrarySummary {
    pub library_id: String,
    pub generation: String,
    pub computer: String,
    pub last_change_unix_ms: u128,
    pub identities: usize,
    pub documents: usize,
    pub lease: String,
    pub unrelated: bool,
    pub older: bool,
}

#[derive(Debug)]
pub(super) enum Discovery {
    NoLibrary,
    Arriving(String),
    Available(Box<Manifest>, LibrarySummary),
    Failed(String),
}

#[derive(Debug)]
pub(super) enum Destination {
    Empty,
    OwnResume,
    Occupied(LibrarySummary),
}

/// The native coordinator's `status` answer (DET-PAP-285).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(super) struct ItemStatus {
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub ubiquitous: bool,
    #[serde(default)]
    pub downloading_status: Option<String>,
    #[serde(default)]
    pub downloading: bool,
    #[serde(default)]
    pub conflicts: bool,
}

fn coordinator() -> Option<PathBuf> {
    super::verified_storage_coordinator()
}

/// Run one coordinator operation and return its exit code and stdout.
/// `None` means no coordinator is installed (tests, a bare server).
pub(super) fn coordinator_run(
    operation: &str,
    paths: &[&Path],
) -> Option<io::Result<(i32, Vec<u8>)>> {
    let helper = coordinator()?;
    let delays = if operation == "status" {
        super::coordinator_retry_delays()
    } else {
        &[]
    };
    for attempt in 0..=delays.len() {
        let outcome = coordinator_run_once(&helper, operation, paths);
        match outcome {
            Ok((code, _bytes))
                if attempt < delays.len()
                    && super::is_retryable_coordinator_failure(operation, Some(code), "")
                    && code != 0 =>
            {
                std::thread::sleep(delays[attempt]);
                continue;
            }
            other => return Some(other),
        }
    }
    unreachable!("retry loop always returns")
}

fn coordinator_run_once(
    helper: &Path,
    operation: &str,
    paths: &[&Path],
) -> io::Result<(i32, Vec<u8>)> {
    let output_path = transfer_temporary()?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let output = options.open(&output_path)?;
    let result = (|| {
        let mut command = Command::new(helper);
        command
            .arg(operation)
            .args(paths)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let started = Instant::now();
        let status = loop {
            match child.try_wait()? {
                Some(status) => break status,
                None if started.elapsed() < Duration::from_secs(30) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                None => {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("Storage coordination timed out during {operation}."),
                    ));
                }
            }
        };
        let bytes = fs::read(&output_path)?;
        Ok((status.code().unwrap_or(-1), bytes))
    })();
    drop(output);
    let _ = fs::remove_file(&output_path);
    result
}

pub(super) fn item_status(path: &Path) -> Option<Result<ItemStatus, String>> {
    let outcome = coordinator_run("status", &[path])?;
    Some(
        outcome
            .map_err(|e| e.to_string())
            .and_then(|(code, bytes)| {
                if code != 0 {
                    return Err(format!(
                        "Storage coordination failed during status ({code})."
                    ));
                }
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid coordinator status: {e}"))
            }),
    )
}

pub(super) fn request_download(path: &Path) {
    let _ = coordinator_run("download", &[path]);
}

#[cfg(target_os = "macos")]
fn dataless(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut metadata: libc::stat = unsafe { std::mem::zeroed() };
    unsafe {
        libc::lstat(path.as_ptr(), &mut metadata) == 0 && metadata.st_flags & SF_DATALESS != 0
    }
}

#[cfg(not(target_os = "macos"))]
fn dataless(_path: &Path) -> bool {
    false
}

/// DET-PAP-291: why a library with unresolved conflict versions of HEAD is
/// shown as occupied or still arriving.
pub(super) const HEAD_CONFLICT_REASON: &str = "iCloud holds conflicting versions of this library.";

#[derive(Debug, Deserialize)]
struct ConflictVersions {
    schema: u32,
    versions: Vec<ConflictVersion>,
}

#[derive(Debug, Deserialize)]
struct ConflictVersion {
    head: Option<String>,
}

/// Issue #1592 / DET-PAP-285: resolve every conflict version of HEAD that
/// names this library and the current HEAD's generation or one of its
/// authenticated ancestors. Such a copy holds nothing the library lacks.
/// Every other version is left for the occupied-destination choice. Returns
/// how many versions the coordinator removed.
pub(super) fn resolve_stale_head_conflicts(package: &Path) -> Result<usize, String> {
    let head_path = package.join("HEAD");
    let Some(outcome) = coordinator_run("conflicts", &[head_path.as_path()]) else {
        return Ok(0);
    };
    let (code, bytes) = outcome.map_err(|e| e.to_string())?;
    if code != 0 {
        return Err(format!(
            "Storage coordination failed during conflicts ({code})."
        ));
    }
    let listed: ConflictVersions = serde_json::from_slice(&bytes)
        .map_err(|e| format!("invalid coordinator conflicts: {e}"))?;
    if listed.schema != 1 {
        return Err("unsupported coordinator conflicts answer".into());
    }
    let current: Head = read_json(&head_path).map_err(|e| e.to_string())?;
    let current_manifest =
        super::indexed::read_generation_header(package, &current.library_id, &current.generation)?;
    let mut stale = BTreeSet::new();
    for version in listed.versions {
        let Some(head) = version
            .head
            .and_then(|text| serde_json::from_str::<Head>(&text).ok())
        else {
            continue;
        };
        if head.library_id != current.library_id || head.schema != current.schema {
            continue;
        }
        let ancestor = head.generation == current.generation
            || super::indexed::read_generation_header(package, &head.library_id, &head.generation)
                .and_then(|older| {
                    super::indexed::validate_selection(package, &older, &current_manifest)
                })
                .is_ok();
        if ancestor {
            stale.insert(head.generation);
        }
    }
    if stale.is_empty() {
        return Ok(0);
    }
    let plan = transfer_temporary().map_err(|e| e.to_string())?;
    let result = (|| {
        write_json_atomic(
            &plan,
            &serde_json::json!({"schema": 1, "library_id": current.library_id, "generations": stale}),
        )
        .map_err(|e| e.to_string())?;
        let (code, bytes) = coordinator_run("resolve", &[head_path.as_path(), plan.as_path()])
            .ok_or("Storage coordination is not available.")?
            .map_err(|e| e.to_string())?;
        if code != 0 {
            return Err(format!(
                "Storage coordination failed during resolve ({code})."
            ));
        }
        let answer: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid coordinator resolve: {e}"))?;
        Ok(answer["removed"].as_u64().unwrap_or(0) as usize)
    })();
    let _ = fs::remove_file(&plan);
    result
}

/// Issue #1592: HEAD's coordinator status after its stale conflict versions
/// were resolved. A failed resolution leaves the status as reported.
pub(super) fn settled_status(package: &Path) -> Option<Result<ItemStatus, String>> {
    let head = package.join("HEAD");
    let status = item_status(&head)?;
    if matches!(&status, Ok(status) if status.conflicts)
        && resolve_stale_head_conflicts(package).is_ok_and(|removed| removed > 0)
    {
        return item_status(&head);
    }
    Some(status)
}

/// DET-PAP-364 / DET-PAP-291: HEAD is delivered when it is not dataless and
/// the coordinator reports it current (or not ubiquitous), not downloading
/// and without conflict versions. A location without a coordinator is
/// current when HEAD is readable. `Err` carries the localized reason.
pub(super) fn head_delivered(package: &Path) -> Result<(), String> {
    let head = package.join("HEAD");
    if dataless(&head) {
        return Err("iCloud is still downloading the newest library to this Mac.".into());
    }
    match settled_status(package) {
        None => Ok(()),
        Some(Err(error)) => Err(format!(
            "Papyrus could not check whether iCloud has delivered the newest library: {error}"
        )),
        Some(Ok(status)) => {
            if status.conflicts {
                Err(HEAD_CONFLICT_REASON.into())
            } else if !status.ubiquitous {
                Ok(())
            } else if status.downloading || status.downloading_status.as_deref() != Some("current")
            {
                Err("iCloud is still delivering the newest library to this Mac.".into())
            } else {
                Ok(())
            }
        }
    }
}

fn head_exists(package: &Path) -> bool {
    fs::symlink_metadata(package.join("HEAD")).is_ok_and(|m| m.is_file())
}

/// Authenticate HEAD and its signed generation without verifying payload
/// objects, so discovery never downloads document bytes.
pub(super) fn shallow_head(package: &Path) -> Result<Manifest, String> {
    let head: Head = read_json(&package.join("HEAD"))
        .map_err(|error| format!("cannot read protected library head: {error}"))?;
    super::validate_head_ids(&head)?;
    if !matches!(head.schema, PACKAGE_SCHEMA | INDEX_SCHEMA) {
        return Err("protected library head has an unsupported or incomplete shape".into());
    }
    let manifest: Manifest = read_json(
        &package
            .join("generations")
            .join(format!("{}.json", head.generation)),
    )
    .map_err(|error| format!("cannot read generation {}: {error}", head.generation))?;
    super::validate_manifest_ids(&manifest)?;
    if manifest.library_id != head.library_id
        || manifest.generation != head.generation
        || manifest.schema != head.schema
    {
        return Err("protected library head names an invalid generation".into());
    }
    verify_manifest_signature(&manifest, None)?;
    if manifest.lease != head.lease {
        return Err("protected library head lease is not authenticated by its manifest".into());
    }
    Ok(manifest)
}

/// DET-PAP-364 `discover(package)`.
pub(super) fn discover(package: &Path, cache: &Path, support: &Path) -> Discovery {
    if !package.is_dir() || !head_exists(package) {
        return Discovery::NoLibrary;
    }
    if let Err(reason) = head_delivered(package) {
        request_download(&package.join("HEAD"));
        return Discovery::Arriving(reason);
    }
    let head: Head = match read_json(&package.join("HEAD")) {
        Ok(head) => head,
        Err(error) => return Discovery::Failed(format!("cannot read the iCloud library: {error}")),
    };
    if let Err(error) = super::validate_head_ids(&head) {
        return Discovery::Failed(error);
    }
    let named = package
        .join("generations")
        .join(format!("{}.json", head.generation));
    if fs::symlink_metadata(&named).is_err() || dataless(&named) {
        request_download(&package.join("HEAD"));
        return Discovery::Arriving(
            "iCloud is still delivering the newest library to this Mac.".into(),
        );
    }
    let manifest = match shallow_head(package) {
        Ok(manifest) => manifest,
        Err(error) => return Discovery::Failed(error),
    };
    match summarize(package, &manifest, cache, support) {
        Ok(summary) => Discovery::Available(Box::new(manifest), summary),
        Err(error) => Discovery::Failed(error),
    }
}

/// DET-PAP-291 `lease_state(head)`.
pub(super) fn lease_state(lease: &Lease, device_id: &str) -> &'static str {
    lease_state_at(lease, device_id, now_ms())
}

pub(super) fn lease_state_at(lease: &Lease, device_id: &str, now: u128) -> &'static str {
    if lease.device_id == device_id {
        "own"
    } else if lease.expires_unix_ms > now {
        "live"
    } else {
        "expired"
    }
}

/// Identity profiles and document packages named by a path list.
fn count_paths<'a>(paths: impl Iterator<Item = &'a str>) -> (usize, usize) {
    let mut identities = BTreeSet::new();
    let mut documents = BTreeSet::new();
    for path in paths {
        let parts: Vec<_> = path.split('/').collect();
        if parts.len() >= 3 && parts[0] == "identities" && parts[1] == "profiles" {
            identities.insert(parts[2].to_string());
        }
        if parts.len() >= 5
            && parts[0] == "identities"
            && matches!(parts[1], "profiles" | "retired")
            && parts[3] == "documents"
        {
            documents.insert((
                parts[1].to_string(),
                parts[2].to_string(),
                parts[4].to_string(),
            ));
        }
    }
    (identities.len(), documents.len())
}

pub(super) fn summarize(
    package: &Path,
    manifest: &Manifest,
    cache: &Path,
    support: &Path,
) -> Result<LibrarySummary, String> {
    let entries = manifest_entries_with_directories(package, manifest, None)?;
    let (identities, documents) = count_paths(entries.iter().map(|entry| entry.path.as_str()));
    let device_id = fs::read_to_string(support.join(".papyrus-device-id"))
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    Ok(LibrarySummary {
        library_id: manifest.library_id.clone(),
        generation: manifest.generation.clone(),
        computer: manifest.lease.device_name.clone(),
        last_change_unix_ms: manifest.created_unix_ms,
        identities,
        documents,
        lease: lease_state(&manifest.lease, &device_id).into(),
        unrelated: !known_library_ids(support).contains(&manifest.library_id),
        older: this_mac_latest_change(cache, support)
            .is_some_and(|latest| manifest.created_unix_ms < latest),
    })
}

/// Every library id this Mac has recorded or kept: its authority, its
/// library copies and its verified recoveries.
pub(super) fn known_library_ids(support: &Path) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    if let Ok(authority) = read_json::<Authority>(&support.join(AUTHORITY_FILE)) {
        ids.insert(authority.library_id);
    }
    for copy in copies::list(support) {
        if let Some(id) = copy.library_id {
            ids.insert(id);
        }
    }
    for name in recovery_names(support) {
        if let Some(id) = recovery_library_id(&name) {
            ids.insert(id.to_string());
        }
    }
    ids
}

fn recovery_names(support: &Path) -> Vec<String> {
    fs::read_dir(support.join("Library Recovery"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn recovery_library_id(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix("Verified-")?
        .strip_suffix(".papyruslibrary")?;
    // `Verified-<library>` or `Verified-<library>-<32-hex generation>`.
    let id = match rest.rsplit_once('-') {
        Some((id, generation))
            if generation.len() == 32 && generation.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            id
        }
        _ => rest,
    };
    (!id.is_empty()).then_some(id)
}

/// The selected generation's creation time, or for a local library the newest
/// working-cache modification time.
fn this_mac_latest_change(cache: &Path, support: &Path) -> Option<u128> {
    if let Ok(authority) = read_json::<Authority>(&support.join(AUTHORITY_FILE)) {
        if let Some(manifest) = authority.cached_manifest {
            return Some(manifest.created_unix_ms);
        }
    }
    fn newest(directory: &Path, best: &mut Option<u128>) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_dir() {
                newest(&entry.path(), best);
            } else if metadata.is_file() {
                if let Ok(modified) = metadata.modified() {
                    let ms = modified
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    *best = Some(best.map_or(ms, |b: u128| b.max(ms)));
                }
            }
        }
    }
    let mut best = None;
    newest(cache, &mut best);
    best
}

/// REQ-PAP-291 (issue #1309): a new destination `<folder>/.Papyrus
/// Library.papyruslibrary` whose folder already holds a library under the
/// legacy name `Papyrus Library.papyruslibrary` is occupied by that library.
pub(super) fn occupied_legacy_sibling(
    package: &Path,
    cache: &Path,
    support: &Path,
) -> Result<Option<(PathBuf, LibrarySummary)>, String> {
    if package.file_name() != Some(std::ffi::OsStr::new(PACKAGE_NAME)) {
        return Ok(None);
    }
    let legacy = package.with_file_name(LEGACY_PACKAGE_NAME);
    if !legacy.is_dir() || !head_exists(&legacy) {
        return Ok(None);
    }
    let manifest = shallow_head(&legacy)?;
    let summary = summarize(&legacy, &manifest, cache, support)?;
    Ok(Some((legacy, summary)))
}

/// DET-PAP-287 `classify_destination(package)`.
pub(super) fn classify_destination(
    package: &Path,
    cache: &Path,
    support: &Path,
) -> Result<Destination, String> {
    if !package.is_dir() || !head_exists(package) {
        return Ok(Destination::Empty);
    }
    let manifest = shallow_head(package)?;
    let local_signer = if support.join(SIGNING_KEY_FILE).exists() {
        Some(signer_id(&library_signing_key(support)?.verifying_key()))
    } else {
        None
    };
    let other_authority = read_json::<Authority>(&support.join(AUTHORITY_FILE))
        .ok()
        .is_some_and(|authority| authority.library_id != manifest.library_id);
    let own = local_signer.as_deref().is_some_and(|signer| {
        manifest.signer_public_key == signer
            && !other_authority
            && recovery_names(support).iter().any(|name| {
                recovery_library_id(name) == Some(manifest.library_id.as_str())
                    && verified_head(
                        &support.join("Library Recovery").join(name),
                        Some(&manifest.library_id),
                        Some(signer),
                    )
                    .is_ok()
            })
    });
    if own {
        return Ok(Destination::OwnResume);
    }
    Ok(Destination::Occupied(summarize(
        package, &manifest, cache, support,
    )?))
}

fn documents_of(cache: &Path) -> Vec<(PathBuf, String)> {
    let mut output = Vec::new();
    for kind in ["profiles", "retired"] {
        let Ok(identities) = fs::read_dir(cache.join("identities").join(kind)) else {
            continue;
        };
        for identity in identities.flatten() {
            let Ok(documents) = fs::read_dir(identity.path().join("documents")) else {
                continue;
            };
            for document in documents.flatten() {
                if document.path().is_dir() {
                    output.push((
                        document.path(),
                        document.file_name().to_string_lossy().into_owned(),
                    ));
                }
            }
        }
    }
    output
}

/// DET-PAP-364: identity and document counts of a working tree, from
/// directory listings only.
pub(super) fn count_library(cache: &Path) -> (usize, usize) {
    let identities = fs::read_dir(cache.join("identities/profiles"))
        .map(|entries| entries.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0);
    (identities, documents_of(cache).len())
}

/// Seed records written by first-launch seeding at the data root:
/// `.<guide>-seeded` names the document (REQ-PAP-062) and, from issue #1309
/// on, `.<guide>-seeded.sha256` repeats the id on its first line followed by
/// `<sha256> <path>` for every file Papyrus seeded into that package. A
/// record without hashes maps to `None`: that document counts as content.
fn seed_records(cache: &Path) -> BTreeMap<String, Option<BTreeMap<String, String>>> {
    let mut records = BTreeMap::new();
    let Ok(entries) = fs::read_dir(cache) else {
        return records;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let mut lines = text.lines();
        let Some(id) = lines.next().map(str::trim).filter(|id| !id.is_empty()) else {
            continue;
        };
        if name.ends_with("-seeded") {
            records.entry(id.to_string()).or_insert(None);
        } else if name.ends_with("-seeded.sha256") {
            let files: BTreeMap<String, String> = lines
                .filter_map(|line| {
                    let (digest, path) = line.split_once(' ')?;
                    Some((path.to_string(), digest.to_string()))
                })
                .collect();
            if !files.is_empty() {
                records.insert(id.to_string(), Some(files));
            }
        }
    }
    records
}

/// The `.sha256` seed record bytes for a freshly seeded document package.
pub fn seed_record(id: &str, package: &Path) -> io::Result<Vec<u8>> {
    let mut files = Vec::new();
    collect_all_files(package, package, &mut files)?;
    files.sort();
    let mut record = format!("{id}\n");
    for relative in files {
        let bytes = fs::read(package.join(&relative))?;
        record.push_str(&format!(
            "{} {}\n",
            path_index::bytes_digest(&bytes),
            relative.to_string_lossy()
        ));
    }
    Ok(record.into_bytes())
}

fn collect_all_files(root: &Path, directory: &Path, output: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.is_dir() {
            collect_all_files(root, &entry.path(), output)?;
        } else {
            output.push(
                entry
                    .path()
                    .strip_prefix(root)
                    .map_err(io::Error::other)?
                    .to_path_buf(),
            );
        }
    }
    Ok(())
}

fn unchanged_seed(
    package: &Path,
    id: &str,
    records: &BTreeMap<String, Option<BTreeMap<String, String>>>,
) -> bool {
    let Some(Some(expected)) = records.get(id) else {
        return false;
    };
    let mut files = Vec::new();
    if collect_all_files(package, package, &mut files).is_err() || files.len() != expected.len() {
        return false;
    }
    files.iter().all(|relative| {
        let key = relative.to_string_lossy();
        expected.get(key.as_ref()).is_some_and(|digest| {
            fs::read(package.join(relative))
                .is_ok_and(|bytes| &path_index::bytes_digest(&bytes) == digest)
        })
    })
}

fn json_has_entries(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Array(items)) => !items.is_empty(),
        Ok(serde_json::Value::Object(fields)) => fields.values().any(|value| match value {
            serde_json::Value::Array(items) => !items.is_empty(),
            serde_json::Value::Object(map) => !map.is_empty(),
            _ => false,
        }),
        Ok(_) => false,
        // An unreadable store is never proof of emptiness.
        Err(_) => true,
    }
}

/// DET-PAP-364 `local_library_empty(cache)`.
pub(super) fn local_library_empty(cache: &Path) -> bool {
    if !cache.exists() {
        return true;
    }
    let records = seed_records(cache);
    if documents_of(cache)
        .iter()
        .any(|(package, id)| !unchanged_seed(package, id, &records))
    {
        return false;
    }
    for kind in ["profiles", "retired"] {
        let Ok(identities) = fs::read_dir(cache.join("identities").join(kind)) else {
            continue;
        };
        for identity in identities.flatten() {
            let inbox = identity.path().join("inbox");
            if let Ok(entries) = fs::read_dir(&inbox) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let received = match name.as_str() {
                        "history.bin" => false,
                        "index.json" => json_has_entries(&entry.path()),
                        _ => !name.starts_with('.'),
                    };
                    if received {
                        return false;
                    }
                }
            }
            let reviews = identity.path().join("reviews");
            for name in ["local.json", "received.json"] {
                if json_has_entries(&reviews.join(name)) {
                    return false;
                }
            }
        }
    }
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Declined {
    pub schema: u32,
    pub library_id: String,
    pub generation: String,
    pub decided_unix_ms: u128,
}

pub(super) fn read_declined(support: &Path) -> Result<Option<Declined>, String> {
    let path = support.join(DECLINED_FILE);
    if !path.exists() {
        return Ok(None);
    }
    read_json(&path)
        .map(Some)
        .map_err(|error| format!("cannot read the declined library record: {error}"))
}

pub(super) fn is_declined(support: &Path, summary: &LibrarySummary) -> bool {
    read_declined(support)
        .ok()
        .flatten()
        .is_some_and(|declined| {
            declined.library_id == summary.library_id && declined.generation == summary.generation
        })
}

pub(super) fn write_declined(
    support: &Path,
    library_id: &str,
    generation: &str,
) -> Result<(), String> {
    write_json_atomic(
        &support.join(DECLINED_FILE),
        &Declined {
            schema: 1,
            library_id: library_id.into(),
            generation: generation.into(),
            decided_unix_ms: now_ms(),
        },
    )
    .map_err(|error| format!("cannot record the library choice: {error}"))
}

/// DET-PAP-364 switch request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SwitchRequest {
    pub schema: u32,
    pub request_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_id: Option<String>,
    pub reason: String,
    pub created_unix_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequestResult {
    pub request_id: String,
    pub kind: String,
    pub outcome: String,
    pub error: Option<String>,
}

pub(super) const REQUEST_PENDING: &str =
    "A library change is already waiting for Papyrus to restart.";

/// Write the request atomically; a second request while one is pending is
/// refused with [`REQUEST_PENDING`].
pub(super) fn write_request(support: &Path, request: &SwitchRequest) -> Result<(), String> {
    let path = support.join(REQUEST_FILE);
    if path.exists() {
        return Err(REQUEST_PENDING.into());
    }
    write_json_atomic(&path, request)
        .map_err(|error| format!("cannot record the library change: {error}"))
}

pub(super) fn new_request(kind: &str, reason: &str) -> Result<SwitchRequest, String> {
    Ok(SwitchRequest {
        schema: 1,
        request_id: random_id()?,
        kind: kind.into(),
        package: None,
        library_id: None,
        generation: None,
        copy_id: None,
        reason: reason.into(),
        created_unix_ms: now_ms(),
    })
}

pub(super) fn read_result(support: &Path) -> Option<RequestResult> {
    read_json(&support.join(REQUEST_RESULT_FILE)).ok()
}

pub(super) fn write_result(support: &Path, result: &RequestResult) -> Result<(), String> {
    write_json_atomic(&support.join(REQUEST_RESULT_FILE), result).map_err(|e| e.to_string())
}

pub(super) fn dismiss_result(support: &Path) -> Result<(), String> {
    match fs::remove_file(support.join(REQUEST_RESULT_FILE)) {
        Ok(()) => sync_directory(support).map_err(|e| e.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// A sibling package that iCloud created as a duplicate of the managed
/// package (` 2`, ` 3`, …) and that holds a different library id.
pub(super) fn competing_sibling(package: &Path, library_id: &str) -> Option<PathBuf> {
    let parent = package.parent()?;
    let name = package.file_name()?.to_str()?;
    let stem = name.strip_suffix(".papyruslibrary")?;
    let mut candidates: Vec<_> = fs::read_dir(parent)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let candidate = entry.file_name().to_string_lossy().into_owned();
            let suffix = candidate
                .strip_prefix(stem)?
                .strip_suffix(".papyruslibrary")?;
            let number = suffix.strip_prefix(' ')?;
            (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then(|| entry.path())
        })
        .collect();
    candidates.sort();
    candidates.into_iter().find(|candidate| {
        read_json::<Head>(&candidate.join("HEAD")).is_ok_and(|head| head.library_id != library_id)
    })
}
