//! Issue #1309 / #1308 verification: startup discovery, occupied destinations,
//! guarded takeover, the first-publish race and preparation progress.
use super::tests::ENVIRONMENT;
use super::*;
use std::collections::BTreeMap;

pub(super) type Snapshot = BTreeMap<PathBuf, (String, u64)>;

/// Every regular file below `root`, including hidden and excluded ones, by
/// SHA-256 and length. A missing root is an empty snapshot.
pub(super) fn snapshot(root: &Path) -> Snapshot {
    fn walk(root: &Path, directory: &Path, output: &mut Snapshot) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                walk(root, &path, output);
            } else if metadata.is_file() {
                let bytes = fs::read(&path).unwrap();
                output.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    (path_index::bytes_digest(&bytes), bytes.len() as u64),
                );
            }
        }
    }
    let mut output = BTreeMap::new();
    walk(root, root, &mut output);
    output
}

/// Library content only: the working tree without Papyrus's own metadata
/// (`.papyrus*` journal files and the authenticated index cache).
pub(super) fn content(root: &Path) -> Snapshot {
    snapshot(root)
        .into_iter()
        .filter(|(path, _)| !excluded(path) && !path.starts_with(".papyrus-index"))
        .collect()
}

/// The names directly inside `directory`, sorted.
pub(super) fn listing(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

pub(super) fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap().flatten() {
        let destination = target.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), &destination).unwrap();
        }
    }
}

pub(super) fn write_document(cache: &Path, identity: &str, id: &str, body: &[u8]) {
    write_document_in(cache, "profiles", identity, id, body);
}

pub(super) fn write_document_in(cache: &Path, kind: &str, identity: &str, id: &str, body: &[u8]) {
    let package = cache
        .join("identities")
        .join(kind)
        .join(identity)
        .join("documents")
        .join(id);
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("document.html"), body).unwrap();
    fs::write(
        package.join("meta.json"),
        format!("{{\"id\":\"{id}\",\"title\":\"{id}\"}}"),
    )
    .unwrap();
}

pub(super) fn write_identity(cache: &Path, identity: &str) {
    let profile = cache.join("identities/profiles").join(identity);
    fs::create_dir_all(&profile).unwrap();
    fs::write(profile.join("identity.json"), b"{\"name\":\"me\"}").unwrap();
    fs::write(profile.join("node.key"), [7u8; 32]).unwrap();
}

/// Publish a library from a separate device (its own support directory,
/// device id and signing key) into `package`.
pub(super) fn foreign_library(
    root: &Path,
    name: &str,
    package: &Path,
    documents: &[(&str, &str, &[u8])],
) -> (PathBuf, PathBuf) {
    let support = root.join(name);
    let cache = support.join("data");
    fs::create_dir_all(&cache).unwrap();
    for (identity, id, body) in documents {
        write_identity(&cache, identity);
        write_document(&cache, identity, id, body);
    }
    std::env::set_var("PAPYRUS_DEVICE_NAME", name);
    drop(
        ProtectedLibrary::prepare_declared(&cache, &support, Some(package.into()), "icloud")
            .unwrap(),
    );
    std::env::remove_var("PAPYRUS_DEVICE_NAME");
    (support, cache)
}

/// Writer leases last `duration_ms` while the guard lives (5 minutes after).
pub(super) struct LeaseDuration;
impl LeaseDuration {
    pub(super) fn set(duration_ms: u64) -> Self {
        TEST_LEASE_DURATION_MS.store(duration_ms, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}
impl Drop for LeaseDuration {
    fn drop(&mut self) {
        TEST_LEASE_DURATION_MS.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Wait until every lease written so far has expired.
pub(super) fn after_expiry() {
    let until = now_ms() + 5;
    while now_ms() <= until {
        std::thread::yield_now();
    }
}

#[cfg(unix)]
/// A native-coordinator fixture: `read`/`write`/`verify`/`batch` copy and
/// check like the bundled helper; `status` answers from `status.json`;
/// `download`, `create` (exit 3 when the destination exists) and `remove`
/// behave like DET-PAP-285. Every call is logged as `op path…`; `remove`
/// also logs the listing of `$FIXTURE_WATCH`.
pub(super) struct Coordinator {
    pub log: PathBuf,
    pub status: PathBuf,
}

#[cfg(unix)]
impl Coordinator {
    pub(super) fn install(root: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let helper = root.join("coordinator");
        let log = root.join("coordinator.log");
        let status = root.join("status.json");
        fs::write(
            &helper,
            format!(
                r#"#!/usr/bin/env python3
import sys,json,shutil,hashlib,os
op=sys.argv[1]; args=sys.argv[2:]
with open({log:?},'a') as log: log.write(' '.join([op]+args)+'\n')
if op=='status':
    try: answer=json.load(open({status:?}))
    except FileNotFoundError: answer=dict(schema=1,exists=True,ubiquitous=False,downloading_status=None,downloading=False,conflicts=False)
    answer['exists']=os.path.exists(args[0])
    print(json.dumps(answer)); sys.exit(0)
if op=='download': sys.exit(0)
versions_path=os.path.join(os.path.dirname({status:?}),'versions.json')
if op=='conflicts':
    try: versions=json.load(open(versions_path))
    except FileNotFoundError: versions=[]
    print(json.dumps(dict(schema=1,versions=[dict(head=v) for v in versions]))); sys.exit(0)
if op=='resolve':
    plan=json.load(open(args[1]))
    if plan.get('schema')!=1: sys.exit(1)
    with open({log:?},'a') as log: log.write('plan '+json.dumps(sorted(plan['generations']))+'\n')
    try: versions=json.load(open(versions_path))
    except FileNotFoundError: versions=[]
    keep=[]
    for text in versions:
        try: head=json.loads(text)
        except Exception: head=None
        if isinstance(head,dict) and head.get('library_id')==plan['library_id'] and head.get('generation') in plan['generations']: continue
        keep.append(text)
    json.dump(keep,open(versions_path,'w'))
    try:
        answer=json.load(open({status:?})); answer['conflicts']=bool(keep); json.dump(answer,open({status:?},'w'))
    except FileNotFoundError: pass
    print(json.dumps(dict(schema=1,removed=len(versions)-len(keep),remaining=len(keep)))); sys.exit(0)
if op=='remove':
    watch=os.environ.get('FIXTURE_WATCH')
    if watch:
        found=sorted(os.path.join(d,f) for d,_,fs in os.walk(watch) for f in fs)
        with open({log:?},'a') as log: log.write('watch '+' '.join(found)+'\n')
    shutil.rmtree(args[0]); sys.exit(0)
source,destination=args
if op=='create':
    if os.path.exists(destination): sys.exit(3)
    shutil.copyfile(source,destination); sys.exit(0)
if op in ('verify','batch'):
    transfers=json.load(open(source))
    for transfer in transfers:
        if op=='batch':
            os.makedirs(os.path.dirname(transfer['destination']),exist_ok=True)
            shutil.copyfile(transfer['source'],transfer['destination'])
            data=open(transfer['destination'],'rb').read()
        else:
            data=open(transfer['source'],'rb').read()
        assert len(data)==transfer['length'] and hashlib.sha256(data).hexdigest()==transfer['sha256']
    json.dump(dict(completed=len(transfers),total=len(transfers)),open(destination,'w'))
    sys.exit(0)
os.makedirs(os.path.dirname(destination),exist_ok=True)
shutil.copyfile(source,destination)
"#,
                log = log.to_str().unwrap(),
                status = status.to_str().unwrap(),
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        std::env::set_var("PAPYRUS_STORAGE_COORDINATOR", &helper);
        Self { log, status }
    }

    pub(super) fn answer(&self, downloading_status: &str, downloading: bool, conflicts: bool) {
        fs::write(
            &self.status,
            serde_json::to_vec(&serde_json::json!({
                "schema": 1, "exists": true, "ubiquitous": true,
                "downloading_status": downloading_status,
                "downloading": downloading, "conflicts": conflicts,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    /// Issue #1592: the content of HEAD's unresolved conflict versions
    /// (`None` is an unreadable version).
    pub(super) fn conflict_versions(&self, versions: &[Option<String>]) {
        fs::write(
            self.status.with_file_name("versions.json"),
            serde_json::to_vec(versions).unwrap(),
        )
        .unwrap();
    }

    pub(super) fn remaining_versions(&self) -> Vec<Option<String>> {
        serde_json::from_slice(&fs::read(self.status.with_file_name("versions.json")).unwrap())
            .unwrap()
    }

    pub(super) fn not_ubiquitous(&self) {
        let _ = fs::remove_file(&self.status);
    }

    pub(super) fn operations(&self) -> Vec<String> {
        fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    pub(super) fn clear(&self) {
        let _ = fs::remove_file(&self.log);
    }
}

#[cfg(unix)]
impl Drop for Coordinator {
    fn drop(&mut self) {
        std::env::remove_var("PAPYRUS_STORAGE_COORDINATOR");
    }
}

/// A cache with nothing but first-launch state: identity keys, identity.json
/// and both bundled guides, each with its seed record and hashes.
fn first_launch_cache(cache: &Path) {
    write_identity(cache, "fresh");
    for (seed, id, marker) in [
        (
            ".llm-provider-guide-v9-seeded",
            "guide-providers",
            "llm-provider-setup-v11",
        ),
        (
            ".peer-invitation-v5-seeded",
            "guide-peers",
            "peer-invitation-v6",
        ),
    ] {
        write_document(
            cache,
            "fresh",
            id,
            format!("<article data-papyrus-bundled-guide=\"{marker}\">guide</article>").as_bytes(),
        );
        fs::write(cache.join(seed), id).unwrap();
        let package = cache.join("identities/profiles/fresh/documents").join(id);
        fs::write(
            cache.join(format!("{seed}.sha256")),
            seed_record(id, &package).unwrap(),
        )
        .unwrap();
    }
}

#[cfg(unix)]
#[test]
fn ut_pap_792_discovery_and_destination_classification() {
    // CONFORMANCE: REQ-PAP-290 / UT-PAP-792; REQ-PAP-291 / UT-PAP-792
    // COUNTEREXAMPLE: The pre-#1309 adopt branch: a HEAD with a foreign library
    // id and signer is adopted, so authority is written and working-cache files
    // move into `Library Recovery`; or a cache with one authored document is
    // classified empty and joined automatically.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("iCloud/Documents").join(PACKAGE_NAME);
    let support = root.path().join("this-mac");
    let cache = support.join("data");
    write_identity(&cache, "mine");
    write_document(&cache, "mine", "local-1", b"<p>mine</p>");
    let unchanged = |support: &Path, cache: &Path, package: &Path| {
        (listing(support), snapshot(cache), snapshot(package))
    };

    // (a) No package, and a package without HEAD.
    let before = unchanged(&support, &cache, &package);
    assert!(matches!(
        discovery::discover(&package, &cache, &support),
        discovery::Discovery::NoLibrary
    ));
    fs::create_dir_all(&package).unwrap();
    let before_empty = unchanged(&support, &cache, &package);
    assert!(matches!(
        discovery::discover(&package, &cache, &support),
        discovery::Discovery::NoLibrary
    ));
    assert_eq!(unchanged(&support, &cache, &package), before_empty);
    assert_eq!(before.0, listing(&support));
    for name in [
        AUTHORITY_FILE,
        discovery::REQUEST_FILE,
        discovery::DECLINED_FILE,
    ] {
        assert!(!support.join(name).exists(), "{name}");
    }
    assert!(!copies::root(&support).exists());
    fs::remove_dir(&package).unwrap();

    // A foreign library: 2 identities, 3 documents, published before this
    // Mac's latest change.
    let (foreign_support, _foreign_cache) = foreign_library(
        root.path(),
        "Desk Mac",
        &package,
        &[
            ("one", "a", b"<p>a</p>"),
            ("one", "b", b"<p>b</p>"),
            ("two", "c", b"<p>c</p>"),
        ],
    );
    let head: Head = read_json(&package.join("HEAD")).unwrap();
    let foreign_manifest = discovery::shallow_head(&package).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    write_document(&cache, "mine", "local-2", b"<p>newer</p>");

    // (b) Not yet delivered: exactly one download request, nothing changes.
    let coordinator = Coordinator::install(root.path());
    for (status, downloading, conflicts) in [
        ("not-downloaded", false, false),
        ("downloaded", false, false),
        ("current", true, false),
        ("current", false, true),
    ] {
        coordinator.answer(status, downloading, conflicts);
        coordinator.clear();
        let before = unchanged(&support, &cache, &package);
        assert!(
            matches!(
                discovery::discover(&package, &cache, &support),
                discovery::Discovery::Arriving(_)
            ),
            "{status} {downloading} {conflicts}"
        );
        let downloads: Vec<_> = coordinator
            .operations()
            .into_iter()
            .filter(|op| op.starts_with("download "))
            .collect();
        assert_eq!(
            downloads,
            vec![format!("download {}", package.join("HEAD").display())]
        );
        assert_eq!(unchanged(&support, &cache, &package), before);
    }
    coordinator.answer("current", false, false);
    let generation = package
        .join("generations")
        .join(format!("{}.json", head.generation));
    let aside = root.path().join("generation-aside.json");
    fs::rename(&generation, &aside).unwrap();
    coordinator.clear();
    assert!(matches!(
        discovery::discover(&package, &cache, &support),
        discovery::Discovery::Arriving(_)
    ));
    assert_eq!(
        coordinator
            .operations()
            .iter()
            .filter(|op| op.starts_with("download "))
            .count(),
        1
    );
    fs::rename(&aside, &generation).unwrap();

    // Available, with the exact summary.
    let before = unchanged(&support, &cache, &package);
    let discovery::Discovery::Available(manifest, summary) =
        discovery::discover(&package, &cache, &support)
    else {
        panic!("a current verified HEAD is available");
    };
    assert_eq!(manifest.generation, head.generation);
    assert_eq!(
        summary,
        LibrarySummary {
            library_id: head.library_id.clone(),
            generation: head.generation.clone(),
            computer: "Desk Mac".into(),
            last_change_unix_ms: foreign_manifest.created_unix_ms,
            identities: 2,
            documents: 3,
            lease: "live".into(),
            unrelated: true,
            older: true,
        }
    );
    assert_eq!(unchanged(&support, &cache, &package), before);
    drop(coordinator);

    // (c) The empty-library rule.
    let base = root.path().join("first-launch");
    first_launch_cache(&base);
    assert!(discovery::local_library_empty(&base));
    assert!(discovery::local_library_empty(&root.path().join("missing")));
    type Addition = (&'static str, Box<dyn Fn(&Path)>);
    let additions: Vec<Addition> = vec![
        (
            "authored document",
            Box::new(|cache: &Path| write_document(cache, "fresh", "mine", b"<p>x</p>")),
        ),
        (
            "received inbox document",
            Box::new(|cache: &Path| {
                let inbox = cache.join("identities/profiles/fresh/inbox");
                fs::create_dir_all(&inbox).unwrap();
                fs::write(inbox.join("received-1.papyrus"), b"envelope").unwrap();
            }),
        ),
        (
            "review",
            Box::new(|cache: &Path| {
                let reviews = cache.join("identities/profiles/fresh/reviews");
                fs::create_dir_all(&reviews).unwrap();
                fs::write(reviews.join("local.json"), b"[{\"id\":\"r1\"}]").unwrap();
            }),
        ),
        (
            "changed seeded guide",
            Box::new(|cache: &Path| {
                let html =
                    cache.join("identities/profiles/fresh/documents/guide-peers/document.html");
                let mut bytes = fs::read(&html).unwrap();
                let last = bytes.len() - 2;
                bytes[last] ^= 1;
                fs::write(&html, bytes).unwrap();
            }),
        ),
        (
            "document under a retired identity",
            Box::new(|cache: &Path| {
                write_document_in(cache, "retired", "old", "kept", b"<p>old</p>")
            }),
        ),
    ];
    for (name, add) in additions {
        let variant = root
            .path()
            .join(format!("variant-{}", name.replace(' ', "-")));
        copy_tree(&base, &variant);
        assert!(discovery::local_library_empty(&variant), "{name} before");
        add(&variant);
        assert!(!discovery::local_library_empty(&variant), "{name}");
    }
    // A seed record without hashes (an older release) counts as content.
    let legacy = root.path().join("legacy-seed");
    copy_tree(&base, &legacy);
    fs::remove_file(legacy.join(".peer-invitation-v5-seeded.sha256")).unwrap();
    assert!(!discovery::local_library_empty(&legacy));

    // (d) The declined record.
    discovery::write_declined(&support, &summary.library_id, &summary.generation).unwrap();
    assert!(discovery::is_declined(&support, &summary));
    let mut newer = summary.clone();
    newer.generation = "f".repeat(32);
    assert!(!discovery::is_declined(&support, &newer));
    let mut other = summary.clone();
    other.library_id = "e".repeat(32);
    assert!(!discovery::is_declined(&support, &other));
    fs::remove_file(support.join(discovery::DECLINED_FILE)).unwrap();

    // (e) Destination classification.
    let fresh = root.path().join("fresh-destination").join(PACKAGE_NAME);
    assert!(matches!(
        discovery::classify_destination(&fresh, &cache, &support).unwrap(),
        discovery::Destination::Empty
    ));
    let before = unchanged(&support, &cache, &package);
    let discovery::Destination::Occupied(occupied) =
        discovery::classify_destination(&package, &cache, &support).unwrap()
    else {
        panic!("a foreign library is occupied");
    };
    assert_eq!(occupied, summary);
    assert_eq!(unchanged(&support, &cache, &package), before);

    // The same foreign library with an expired lease.
    let expired_package = root.path().join("expired").join(PACKAGE_NAME);
    {
        let _lease = LeaseDuration::set(1);
        foreign_library(
            root.path(),
            "Old Mac",
            &expired_package,
            &[("one", "a", b"<p>a</p>")],
        );
    }
    after_expiry();
    let discovery::Destination::Occupied(expired) =
        discovery::classify_destination(&expired_package, &cache, &support).unwrap()
    else {
        panic!("occupied");
    };
    assert_eq!(expired.lease, "expired");
    assert_eq!((expired.identities, expired.documents), (1, 1));

    // This Mac's own interrupted initialization resumes.
    let own_support = root.path().join("own");
    let own_cache = own_support.join("data");
    write_document(&own_cache, "me", "d", b"<p>own</p>");
    let own_package = root.path().join("own-destination").join(PACKAGE_NAME);
    fs::create_dir_all(&own_support).unwrap();
    let own_key = library_signing_key(&own_support).unwrap();
    let (own_device, _) = device_identity(&own_support).unwrap();
    initialize_package(&own_package, "own-library").unwrap();
    let lease = Lease {
        device_id: own_device,
        device_name: "Own Mac".into(),
        epoch: 1,
        expires_unix_ms: lease_expiry(),
    };
    let published = publish(
        &own_cache,
        &own_package,
        "own-library",
        None,
        &lease,
        &own_key,
    )
    .unwrap();
    retain_local_recovery(&own_support, &own_package, &published).unwrap();
    assert!(matches!(
        discovery::classify_destination(&own_package, &own_cache, &own_support).unwrap(),
        discovery::Destination::OwnResume
    ));
    // The same library id signed by another key is occupied.
    let other_key = library_signing_key(&foreign_support).unwrap();
    publish(
        &own_cache,
        &own_package,
        "own-library",
        Some(&published.generation),
        &lease,
        &other_key,
    )
    .unwrap();
    let discovery::Destination::Occupied(resigned) =
        discovery::classify_destination(&own_package, &own_cache, &own_support).unwrap()
    else {
        panic!("another signer is occupied");
    };
    assert_eq!(resigned.library_id, "own-library");
    assert_eq!(resigned.lease, "own");
    assert!(!resigned.unrelated);
}

#[test]
fn it_pap_307_incident_use_icloud_never_adopts_an_older_unrelated_package() {
    // CONFORMANCE: REQ-PAP-291 / IT-PAP-307
    // COUNTEREXAMPLE: the 27 October 2026 incident. Use iCloud adopts the
    // September benchmark package, moves this Mac's documents into
    // `Library Recovery` and writes an authority for the foreign library.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let icloud = root.path().join("iCloud/Documents");
    let package = icloud.join(PACKAGE_NAME);
    {
        let _lease = LeaseDuration::set(1);
        foreign_library(
            root.path(),
            "Benchmark Mac",
            &package,
            &[
                ("bench-one", "bench-doc-1", b"<p>benchmark</p>"),
                ("bench-two", "bench-doc-2", b"<p>second identity</p>"),
            ],
        );
    }
    after_expiry();
    std::thread::sleep(Duration::from_millis(20));
    let support = root.path().join("this-mac");
    let cache = support.join("data");
    write_identity(&cache, "mine-a");
    write_identity(&cache, "mine-b");
    write_document(&cache, "mine-a", "local-1", b"<p>my work</p>");
    write_document(&cache, "mine-b", "local-2", b"<p>more work</p>");
    let cache_before = snapshot(&cache);
    let support_before = listing(&support);
    let package_before = snapshot(&package);

    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("iCloud"));
    std::env::set_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE", &package);
    let handle = ProtectedLibraryHandle::new(&cache, &support, None);
    let error = handle.migrate_to_icloud().unwrap_err();
    let status = handle.status_json();
    std::env::remove_var("PAPYRUS_PROTECTED_LIBRARY_PACKAGE");
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");

    assert_eq!(snapshot(&cache), cache_before, "{error}");
    assert_eq!(listing(&support), support_before);
    assert!(!support.join("Library Recovery").exists());
    assert!(!support.join(AUTHORITY_FILE).exists());
    assert_eq!(snapshot(&package), package_before);
    assert!(handle.active().unwrap().is_none());
    let summary = occupied_summary(&error).expect("destination_occupied");
    assert_eq!(summary.computer, "Benchmark Mac");
    assert_eq!((summary.identities, summary.documents), (2, 2));
    assert_eq!(summary.lease, "expired");
    assert!(summary.unrelated);
    assert!(summary.older);
    assert_eq!(status["discovered_library"]["state"], "occupied");
    assert_eq!(
        status["discovered_library"]["library_id"],
        summary.library_id
    );
    assert_eq!(
        status["this_mac"],
        serde_json::json!({"identities": 2, "documents": 2})
    );
}

#[cfg(unix)]
#[test]
fn ut_pap_794_lease_takeover_guard_and_lost_lease_copy() {
    // CONFORMANCE: REQ-PAP-294 / UT-PAP-794
    // COUNTEREXAMPLE: Takeover on expiry alone while HEAD reports `downloaded`,
    // which selects the older generation; or a stale commit discards the
    // unpublished change.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = 1_000_000u128;
    let lease = |device: &str, expires| Lease {
        device_id: device.into(),
        device_name: device.into(),
        epoch: 1,
        expires_unix_ms: expires,
    };
    assert_eq!(discovery::lease_state_at(&lease("me", 0), "me", now), "own");
    assert_eq!(
        discovery::lease_state_at(&lease("other", now + 1), "me", now),
        "live"
    );
    assert_eq!(
        discovery::lease_state_at(&lease("other", now), "me", now),
        "expired"
    );
    assert_eq!(
        discovery::lease_state_at(&lease("other", now - 1), "me", now),
        "expired"
    );

    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("folder").join(PACKAGE_NAME);
    let desk_support = root.path().join("desk");
    let desk_cache = desk_support.join("data");
    let laptop_support = root.path().join("laptop");
    let laptop_cache = laptop_support.join("data");
    write_identity(&desk_cache, "me");
    write_document(&desk_cache, "me", "d1", b"<p>desk</p>");
    let _lease = LeaseDuration::set(1);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let desk = ProtectedLibrary::prepare_declared(
        &desk_cache,
        &desk_support,
        Some(package.clone()),
        "custom",
    )
    .unwrap()
    .unwrap();
    let desk_generation = desk.status().generation;
    drop(desk);
    after_expiry();

    // A chosen folder without a coordinator: a readable verified HEAD is
    // current, so the expired lease is taken over automatically.
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    let laptop = super::tests::join_at_startup(&laptop_cache, &laptop_support, &package);
    let head: Head = read_json(&package.join("HEAD")).unwrap();
    let laptop_device = fs::read_to_string(laptop_support.join(".papyrus-device-id")).unwrap();
    assert_eq!(head.lease.epoch, 2);
    assert_eq!(head.lease.device_id, laptop_device.trim());
    let taken = discovery::shallow_head(&package).unwrap();
    assert_eq!(taken.parent.as_deref(), Some(desk_generation.as_str()));
    assert_eq!(content(&laptop_cache), content(&desk_cache));
    assert!(!laptop.status().read_only);
    drop(laptop);
    after_expiry();

    // Desk reopens while the laptop lease has expired, but HEAD is not yet
    // delivered: no publication, read-only, arriving.
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let coordinator = Coordinator::install(root.path());
    for (status, downloading, conflicts) in [
        ("downloaded", false, false),
        ("not-downloaded", false, false),
        ("current", true, false),
        ("current", false, true),
    ] {
        coordinator.answer(status, downloading, conflicts);
        let head_before = fs::read(package.join("HEAD")).unwrap();
        let desk = ProtectedLibrary::prepare_from_environment(&desk_cache, &desk_support)
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read(package.join("HEAD")).unwrap(),
            head_before,
            "{status}"
        );
        let status_now = desk.status();
        assert!(status_now.read_only, "{status}");
        assert_eq!(status_now.state, "arriving", "{status}");
        assert!(status_now.error.is_some());
        // An edit re-checks the guard at admission and is refused; status
        // never leaves `arriving` while it checks (the ST-PAP-326 page read a
        // transient "another Mac is writing" mid-check).
        STATUS_WRITES.with(|written| written.borrow_mut().clear());
        let refused = desk.admit_mutation().unwrap_err();
        assert!(
            refused.contains("delivering") || refused.contains("conflicting"),
            "{refused}"
        );
        let published = STATUS_WRITES.with(|written| written.borrow().clone());
        assert!(!published.is_empty());
        assert!(
            published.iter().all(|state| state == "arriving"),
            "{status}: {published:?}"
        );
        assert_eq!(
            fs::read(package.join("HEAD")).unwrap(),
            head_before,
            "{status}"
        );
        drop(desk);
    }
    drop(coordinator);

    // Live foreign lease: read-only with the writer's name and last change.
    drop(_lease);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    let laptop = ProtectedLibrary::prepare_from_environment(&laptop_cache, &laptop_support)
        .unwrap()
        .unwrap();
    // The laptop's own expired lease is renewed by its next save.
    crate::library_fs::write(
        laptop_cache.join("identities/profiles/me/documents/d1/document.html"),
        b"<p>laptop</p>",
    )
    .unwrap();
    laptop.commit().unwrap();
    let laptop_manifest = discovery::shallow_head(&package).unwrap();
    drop(laptop);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let handle = ProtectedLibraryHandle::prepare(&desk_cache, &desk_support).unwrap();
    let status = handle.status_json();
    assert_eq!(status["read_only"], true);
    assert_eq!(status["writer_device"], "Laptop");
    assert_eq!(
        status["writer_last_change_unix_ms"],
        serde_json::json!(laptop_manifest.created_unix_ms)
    );
    let head_before = fs::read(package.join("HEAD")).unwrap();
    assert!(handle.active().unwrap().unwrap().admit_mutation().is_ok());
    assert_eq!(fs::read(package.join("HEAD")).unwrap(), head_before);
    drop(handle);

    // A stale commit after another device took over keeps the change.
    let laptop = ProtectedLibrary::prepare_from_environment(&laptop_cache, &laptop_support)
        .unwrap()
        .unwrap();
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let _short = LeaseDuration::set(1);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    crate::library_fs::write(
        laptop_cache.join("identities/profiles/me/documents/d1/document.html"),
        b"<p>laptop renewed briefly</p>",
    )
    .unwrap();
    laptop.commit().unwrap();
    after_expiry();
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let desk = ProtectedLibrary::prepare_from_environment(&desk_cache, &desk_support)
        .unwrap()
        .unwrap();
    assert!(
        !desk.status().read_only,
        "the expired laptop lease is taken over"
    );
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    let unpublished = laptop_cache.join("identities/profiles/me/documents/d1/document.html");
    crate::library_fs::write(&unpublished, b"<p>unpublished laptop change</p>").unwrap();
    let head_before = fs::read(package.join("HEAD")).unwrap();
    let selected = laptop.status().generation;
    let error = laptop.commit().unwrap_err();
    assert!(error.starts_with(LIBRARY_MOVED_ON_PREFIX), "{error}");
    assert!(error.contains("Desk"), "{error}");
    assert_eq!(fs::read(package.join("HEAD")).unwrap(), head_before);
    let copies = copies::list(&laptop_support);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].reason, "lost-lease");
    assert_eq!(
        fs::read(
            copies::root(&laptop_support)
                .join(&copies[0].id)
                .join("data/identities/profiles/me/documents/d1/document.html")
        )
        .unwrap(),
        b"<p>unpublished laptop change</p>"
    );
    assert_eq!(
        fs::read(&unpublished).unwrap(),
        b"<p>laptop renewed briefly</p>"
    );
    assert_eq!(laptop.status().generation, selected);
    assert!(laptop_support.join(discovery::REQUEST_FILE).exists());
    drop(laptop);
    drop(desk);
    std::env::remove_var("PAPYRUS_DEVICE_NAME");

    // Replaced library: the recorded package now holds another library.
    let replaced_support = root.path().join("replaced");
    let replaced_package = root.path().join("replaced-folder").join(PACKAGE_NAME);
    let replaced_cache = replaced_support.join("data");
    write_document(&replaced_cache, "me", "x", b"<p>x</p>");
    drop(
        ProtectedLibrary::prepare_declared(
            &replaced_cache,
            &replaced_support,
            Some(replaced_package.clone()),
            "custom",
        )
        .unwrap(),
    );
    fs::remove_dir_all(&replaced_package).unwrap();
    foreign_library(
        root.path(),
        "Replacer",
        &replaced_package,
        &[("z", "z", b"<p>z</p>")],
    );
    let package_before = snapshot(&replaced_package);
    let handle = ProtectedLibraryHandle::prepare(&replaced_cache, &replaced_support).unwrap();
    let status = handle.status_json();
    assert_eq!(status["read_only"], true);
    assert_eq!(status["discovered_library"]["state"], "occupied");
    assert_eq!(status["discovered_library"]["computer"], "Replacer");
    assert_eq!(snapshot(&replaced_package), package_before);
}

#[test]
fn ut_pap_794_idle_desktop_loads_the_newest_library_without_loss() {
    // CONFORMANCE: REQ-PAP-294 / UT-PAP-794
    // COUNTEREXAMPLE: the idle desktop edits the generation it opened, over
    // the laptop's newer HEAD, or keeps a library copy without an unpublished
    // change.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("folder").join(PACKAGE_NAME);
    let desk_support = root.path().join("desk");
    let desk_cache = desk_support.join("data");
    let laptop_support = root.path().join("laptop");
    let laptop_cache = laptop_support.join("data");
    let document = |cache: &Path, id: &str| {
        cache
            .join("identities/profiles/me/documents")
            .join(id)
            .join("document.html")
    };
    write_identity(&desk_cache, "me");
    write_document(&desk_cache, "me", "desk-1", b"<p>desk one</p>");
    let _lease = LeaseDuration::set(1);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let desk = ProtectedLibrary::prepare_declared(
        &desk_cache,
        &desk_support,
        Some(package.clone()),
        "custom",
    )
    .unwrap()
    .unwrap();
    after_expiry();

    // The desk stays open and idle; the laptop takes over and publishes.
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    let laptop = super::tests::join_at_startup(&laptop_cache, &laptop_support, &package);
    write_document(&laptop_cache, "me", "laptop-1", b"<p>laptop one</p>");
    crate::library_fs::write(document(&laptop_cache, "laptop-1"), b"<p>laptop one</p>").unwrap();
    crate::library_fs::write(
        laptop_cache.join("identities/profiles/me/documents/laptop-1/meta.json"),
        b"{\"id\":\"laptop-1\"}",
    )
    .unwrap();
    laptop.commit().unwrap();
    drop(laptop);
    after_expiry();

    // The desk's next edit is refused and a reload is recorded; no copy.
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let error = desk.admit_mutation().unwrap_err();
    assert!(error.starts_with(LIBRARY_MOVED_ON_PREFIX), "{error}");
    let request: SwitchRequest = read_json(&desk_support.join(discovery::REQUEST_FILE)).unwrap();
    assert_eq!(request.kind, "reload");
    assert!(copies::list(&desk_support).is_empty());
    drop(desk);

    // Relaunch: the reload loads the laptop's generation, the expired laptop
    // lease is taken over, and the desk's next edit publishes both changes.
    let (desk, _) = ProtectedLibrary::prepare_environment(&desk_cache, &desk_support).unwrap();
    let desk = desk.unwrap();
    assert!(!desk_support.join(discovery::REQUEST_FILE).exists());
    assert_eq!(
        discovery::read_result(&desk_support).unwrap().outcome,
        "succeeded"
    );
    assert_eq!(
        fs::read(document(&desk_cache, "laptop-1")).unwrap(),
        b"<p>laptop one</p>"
    );
    let head: Head = read_json(&package.join("HEAD")).unwrap();
    assert_eq!(head.lease.epoch, 3);
    assert_eq!(head.lease.device_name, "Desk");
    assert!(desk.admit_mutation().is_ok());
    crate::library_fs::write(document(&desk_cache, "desk-1"), b"<p>desk two</p>").unwrap();
    desk.commit().unwrap();
    let manifest = discovery::shallow_head(&package).unwrap();
    let entries = manifest_entries(&package, &manifest, None).unwrap();
    for path in [
        "identities/profiles/me/documents/laptop-1/document.html",
        "identities/profiles/me/documents/desk-1/document.html",
    ] {
        assert!(entries.iter().any(|entry| entry.path == path), "{path}");
    }
    assert!(copies::list(&desk_support).is_empty());

    // With an unpublished journal path when HEAD moved on, exactly one
    // lost-lease copy holds it.
    crate::library_fs::write(document(&desk_cache, "desk-1"), b"<p>desk unpublished</p>").unwrap();
    drop(desk);
    after_expiry();
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Laptop");
    let laptop = ProtectedLibrary::prepare_from_environment(&laptop_cache, &laptop_support)
        .unwrap()
        .unwrap();
    assert!(!laptop.status().read_only, "{:?}", laptop.status());
    fs::create_dir_all(document(&laptop_cache, "laptop-2").parent().unwrap()).unwrap();
    crate::library_fs::write(document(&laptop_cache, "laptop-2"), b"<p>laptop two</p>").unwrap();
    laptop.commit().unwrap();
    drop(laptop);
    std::env::set_var("PAPYRUS_DEVICE_NAME", "Desk");
    let desk = ProtectedLibrary::prepare_from_environment(&desk_cache, &desk_support)
        .unwrap()
        .unwrap();
    let copies = copies::list(&desk_support);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].reason, "lost-lease");
    assert_eq!(
        fs::read(document(
            &copies::root(&desk_support).join(&copies[0].id).join("data"),
            "desk-1"
        ))
        .unwrap(),
        b"<p>desk unpublished</p>"
    );
    assert_eq!(
        fs::read(document(&desk_cache, "laptop-2")).unwrap(),
        b"<p>laptop two</p>"
    );
    drop(desk);
    std::env::remove_var("PAPYRUS_DEVICE_NAME");
}

#[cfg(unix)]
#[test]
fn ut_pap_795_first_publish_race_and_replace_order() {
    // CONFORMANCE: REQ-PAP-291 / UT-PAP-795; REQ-PAP-294 / UT-PAP-795
    // COUNTEREXAMPLE: Initialization overwrites a HEAD that another Mac
    // published after the occupancy check, or Replace removes the
    // destination before its copy has been verified.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source").join(PACKAGE_NAME);
    foreign_library(
        root.path(),
        "Racing Mac",
        &source,
        &[("r", "r", b"<p>r</p>")],
    );
    let package = root.path().join("folder").join(PACKAGE_NAME);
    let support = root.path().join("this-mac");
    let cache = support.join("data");
    write_document(&cache, "me", "mine", b"<p>mine</p>");
    let cache_before = snapshot(&cache);
    {
        let source = source.clone();
        let package = package.clone();
        BEFORE_FIRST_HEAD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                for directory in ["generations", "objects", "index"] {
                    if source.join(directory).is_dir() {
                        copy_tree(&source.join(directory), &package.join(directory));
                    }
                }
                fs::copy(source.join("HEAD"), package.join("HEAD")).unwrap();
            }));
        });
    }
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", root.path().join("folder"));
    fs::create_dir_all(root.path().join("folder")).unwrap();
    let handle = ProtectedLibraryHandle::new(&cache, &support, None);
    let error = handle
        .migrate_to_folder(&root.path().join("folder"))
        .unwrap_err();
    let summary = occupied_summary(&error).expect("occupied after create refused");
    assert_eq!(summary.computer, "Racing Mac");
    assert!(!support.join(AUTHORITY_FILE).exists());
    assert_eq!(snapshot(&cache), cache_before);
    assert_eq!(
        fs::read(package.join("HEAD")).unwrap(),
        fs::read(source.join("HEAD")).unwrap()
    );
    drop(handle);

    // With an authority: a conflicted HEAD, or a sibling duplicate with a
    // different library id, is occupied; a same-library sibling is not.
    let mine_support = root.path().join("authority");
    let mine_cache = mine_support.join("data");
    let mine_package = root.path().join("cloud").join(PACKAGE_NAME);
    write_document(&mine_cache, "me", "a", b"<p>a</p>");
    drop(
        ProtectedLibrary::prepare_declared(
            &mine_cache,
            &mine_support,
            Some(mine_package.clone()),
            "custom",
        )
        .unwrap(),
    );
    let same = root.path().join("cloud/.Papyrus Library 2.papyruslibrary");
    copy_tree(&mine_package, &same);
    let handle = ProtectedLibraryHandle::prepare(&mine_cache, &mine_support).unwrap();
    assert!(handle.status_json().get("discovered_library").is_none());
    drop(handle);
    fs::remove_dir_all(&same).unwrap();
    let other = root.path().join("cloud/.Papyrus Library 3.papyruslibrary");
    copy_tree(&source, &other);
    let handle = ProtectedLibraryHandle::prepare(&mine_cache, &mine_support).unwrap();
    let status = handle.status_json();
    assert_eq!(status["discovered_library"]["state"], "occupied");
    assert_eq!(status["discovered_library"]["computer"], "Racing Mac");
    assert!(other.join("HEAD").exists() && mine_package.join("HEAD").exists());
    drop(handle);
    fs::remove_dir_all(&other).unwrap();
    let coordinator = Coordinator::install(root.path());
    coordinator.answer("current", false, true);
    let handle = ProtectedLibraryHandle::prepare(&mine_cache, &mine_support).unwrap();
    assert_eq!(
        handle.status_json()["discovered_library"]["state"],
        "occupied"
    );
    assert!(mine_package.join("HEAD").exists());
    drop(handle);
    coordinator.not_ubiquitous();

    // Replace is refused while the destination lease is live.
    let live = root.path().join("live");
    fs::create_dir_all(&live).unwrap();
    foreign_library(
        root.path(),
        "Live Mac",
        &live.join(PACKAGE_NAME),
        &[("l", "l", b"<p>l</p>")],
    );
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &live);
    let handle = ProtectedLibraryHandle::new(&cache, &support, None);
    assert!(occupied_summary(&handle.migrate_to_folder(&live).unwrap_err()).is_some());
    let live_before = snapshot(&live.join(PACKAGE_NAME));
    let refused = handle.replace_destination(None).unwrap_err();
    assert!(refused.contains("Live Mac"), "{refused}");
    assert_eq!(snapshot(&live.join(PACKAGE_NAME)), live_before);
    assert!(copies::list(&support).is_empty());
    drop(handle);

    // With an expired lease, the destination is kept and reopened before
    // the coordinated remove; a failure after remove leaves this Mac local.
    let expired = root.path().join("expired");
    fs::create_dir_all(&expired).unwrap();
    {
        let _lease = LeaseDuration::set(1);
        foreign_library(
            root.path(),
            "Gone Mac",
            &expired.join(PACKAGE_NAME),
            &[("g", "g", b"<p>g</p>")],
        );
    }
    after_expiry();
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &expired);
    std::env::set_var("FIXTURE_WATCH", copies::root(&support));
    let handle = ProtectedLibraryHandle::new(&cache, &support, None);
    assert!(occupied_summary(&handle.migrate_to_folder(&expired).unwrap_err()).is_some());
    coordinator.clear();
    REPLACE_FAULT.with(|fault| fault.set(true));
    let failed = handle.replace_destination(None).unwrap_err();
    REPLACE_FAULT.with(|fault| fault.set(false));
    assert!(failed.contains("injected"), "{failed}");
    let operations = coordinator.operations();
    let remove = operations
        .iter()
        .position(|op| op.starts_with("remove "))
        .expect("coordinated remove");
    assert!(
        operations[remove + 1].contains("copy.json")
            && operations[remove + 1].contains("package/HEAD"),
        "the verified copy existed before remove: {operations:?}"
    );
    assert!(handle.active().unwrap().is_none());
    assert!(!support.join(AUTHORITY_FILE).exists());
    assert_eq!(snapshot(&cache), cache_before);
    let kept = copies::list(&support);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].reason, "before-replacing-a-library");
    let kept_package = copies::root(&support).join(&kept[0].id).join("package");
    assert_eq!(
        verified_head(&kept_package, None, None).unwrap().generation,
        kept[0].generation.clone().unwrap()
    );
    drop(coordinator);
    std::env::remove_var("FIXTURE_WATCH");
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
}

#[test]
fn ut_pap_796_preparation_steps_report_counts() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-796
    // COUNTEREXAMPLE: The pre-#1308 `materialize` compares the whole cache
    // while the snapshot stays at `planning`, zero and no total until it has
    // finished.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    for first in 0..6 {
        for second in 0..10 {
            for third in 0..10 {
                let directory = cache.join(format!("a{first}/b{second}"));
                fs::create_dir_all(&directory).unwrap();
                fs::write(
                    directory.join(format!("c{third}.txt")),
                    format!("{first}{second}{third}"),
                )
                .unwrap();
            }
        }
    }
    let package = root.path().join("folder").join(PACKAGE_NAME);
    initialize_package(&package, "progress-library").unwrap();
    let written = std::sync::Arc::new(Mutex::new(Vec::<(MoveProgress, u64)>::new()));
    {
        let written = written.clone();
        progress::observe(move |snapshot| {
            let hashed = WORK.with(|work| work.get().hash_bytes);
            written.lock().unwrap().push((snapshot.clone(), hashed));
        });
    }
    WORK.with(|work| work.set(WorkCount::default()));
    let operation = progress::Operation::start(Default::default()).unwrap();
    inventory(&cache, &package).unwrap();
    let snapshots = written.lock().unwrap().clone();
    let walk: Vec<_> = snapshots
        .iter()
        .take_while(|(snapshot, _)| snapshot.total_objects.is_none())
        .collect();
    assert!(!walk.is_empty());
    assert!(walk.len() <= 5, "throttled walk writes: {}", walk.len());
    for pair in walk.windows(2) {
        assert!(pair[0].0.completed_objects <= pair[1].0.completed_objects);
    }
    for (snapshot, hashed) in &walk {
        assert_eq!(snapshot.phase, "planning");
        assert_eq!(*hashed, 0, "no digest during the walk");
    }
    assert_eq!(walk.last().unwrap().0.completed_objects, 600);
    let begin = &snapshots[walk.len()];
    assert_eq!(
        (
            begin.0.phase.as_str(),
            begin.0.total_objects,
            begin.0.completed_objects,
            begin.1
        ),
        ("planning", Some(600), 0, 0)
    );
    drop(operation);

    // Comparing an existing 600-file cache with a manifest: `checking`.
    let lease = Lease {
        device_id: "d".repeat(32),
        device_name: "Mac".into(),
        epoch: 1,
        expires_unix_ms: lease_expiry(),
    };
    let key = SigningKey::from_bytes(&[3u8; 32]);
    let manifest = publish(&cache, &package, "progress-library", None, &lease, &key).unwrap();
    written.lock().unwrap().clear();
    let operation = progress::Operation::start(Default::default()).unwrap();
    let support = root.path().join("support");
    materialize(&cache, &support, &package, &manifest).unwrap();
    let snapshots = written.lock().unwrap().clone();
    let checking: Vec<_> = snapshots
        .iter()
        .filter(|(snapshot, _)| snapshot.phase == "checking")
        .collect();
    assert_eq!(checking[0].0.total_objects, Some(600));
    assert_eq!(checking[0].0.completed_objects, 0);
    assert_eq!(checking.last().unwrap().0.completed_objects, 600);
    assert!(checking.len() > 2, "advancing counts during the comparison");
    drop(operation);

    // Package verification and copy retention: `verifying` with their totals.
    written.lock().unwrap().clear();
    let operation = progress::Operation::start(Default::default()).unwrap();
    verified_head(&package, None, None).unwrap();
    retain_local_recovery(&support, &package, &manifest).unwrap();
    let snapshots = written.lock().unwrap().clone();
    let begins: Vec<_> = snapshots
        .iter()
        .filter(|(snapshot, _)| snapshot.phase == "verifying" && snapshot.completed_objects == 0)
        .map(|(snapshot, _)| snapshot.total_objects)
        .collect();
    assert!(begins.contains(&Some(600)), "{begins:?}");
    assert!(snapshots
        .iter()
        .any(|(s, _)| s.phase == "verifying" && s.completed_objects == 600));
    drop(operation);
    progress::stop_observing();
}

#[test]
fn it_pap_307_choose_folder_holding_a_legacy_named_library_is_occupied() {
    // CONFORMANCE: REQ-PAP-291 / IT-PAP-307
    // COUNTEREXAMPLE: Choose folder onto a folder whose library still uses the
    // legacy name `Papyrus Library.papyruslibrary` is classified empty, so a
    // second library is initialized beside it and the folder holds two.
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source").join(PACKAGE_NAME);
    foreign_library(
        root.path(),
        "Old MacBook",
        &source,
        &[("o", "o", b"<p>o</p>")],
    );
    let folder = root.path().join("folder");
    let legacy = folder.join(LEGACY_PACKAGE_NAME);
    copy_tree(&source, &legacy);
    let support = root.path().join("this-mac");
    let cache = support.join("data");
    write_document(&cache, "me", "mine", b"<p>mine</p>");
    let before = (snapshot(&cache), listing(&support), snapshot(&folder));
    std::env::set_var("PAPYRUS_TEST_STORAGE_ROOT", &folder);
    let handle = ProtectedLibraryHandle::new(&cache, &support, None);
    let result = handle.migrate_to_folder(&folder);
    std::env::remove_var("PAPYRUS_TEST_STORAGE_ROOT");
    let error = result.expect_err("a folder holding a legacy-named library is occupied");
    let summary = occupied_summary(&error).expect("destination_occupied");
    assert_eq!(summary.computer, "Old MacBook");
    assert_eq!(
        (snapshot(&cache), listing(&support), snapshot(&folder)),
        before
    );
    assert!(!folder.join(PACKAGE_NAME).exists());
    let status = handle.status_json();
    assert_eq!(status["discovered_library"]["state"], "occupied");
    assert_eq!(handle.discovered().unwrap().package, legacy);
}

#[cfg(unix)]
// CONFORMANCE: REQ-PAP-294 / UT-PAP-965
// COUNTEREXAMPLE: a stale conflict version that names an ancestor keeps
// Papyrus reporting conflicting versions forever (issue #1592), a version of
// another library or a divergent generation is removed, or the notice stays
// after the conflicts are gone.
#[test]
fn ut_pap_965_stale_head_conflicts_resolve_and_forks_stay() {
    let _environment = ENVIRONMENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("folder").join(PACKAGE_NAME);
    let support = root.path().join("support");
    let cache = support.join("data");
    write_identity(&cache, "me");
    write_document(&cache, "me", "d1", b"<p>one</p>");
    let library =
        ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
            .unwrap()
            .unwrap();
    let first = library.status().generation;
    let document = cache.join("identities/profiles/me/documents/d1/document.html");
    crate::library_fs::write(&document, b"<p>two</p>").unwrap();
    library.commit().unwrap();
    let second = library.status().generation;
    crate::library_fs::write(&document, b"<p>three</p>").unwrap();
    library.commit().unwrap();
    let current = library.status().generation;
    assert!(first != second && second != current);
    drop(library);
    let library_id = read_json::<Head>(&package.join("HEAD")).unwrap().library_id;
    let selected = indexed::read_generation_header(&package, &library_id, &current).unwrap();
    let head_text = |library_id: &str, generation: &str| {
        serde_json::json!({
            "schema": selected.schema,
            "library_id": library_id,
            "generation": generation,
            "lease": selected.lease,
        })
        .to_string()
    };

    let coordinator = Coordinator::install(root.path());
    coordinator.answer("current", false, true);
    let divergent = head_text(&library_id, "0123456789abcdef0123456789abcdef");
    let foreign = head_text("ffffffffffffffffffffffffffffffff", &second);
    coordinator.conflict_versions(&[
        Some(head_text(&library_id, &current)),
        Some(head_text(&library_id, &first)),
        Some(divergent.clone()),
        Some(foreign.clone()),
        None,
        Some("not a head".into()),
    ]);
    // Only the current and the ancestor copies are planned and removed; a
    // real fork keeps the conflict reason.
    assert_eq!(
        discovery::head_delivered(&package).unwrap_err(),
        discovery::HEAD_CONFLICT_REASON
    );
    let mut planned = [first.clone(), current.clone()];
    planned.sort();
    assert!(coordinator
        .operations()
        .contains(&format!("plan [\"{}\", \"{}\"]", planned[0], planned[1])));
    assert_eq!(
        coordinator.remaining_versions(),
        vec![
            Some(divergent.clone()),
            Some(foreign),
            None,
            Some("not a head".into())
        ]
    );

    // Opening the library with the fork still there shows the choice, and
    // the notice stays while the conflict remains.
    let library =
        ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
            .unwrap()
            .unwrap();
    assert!(library.competing.lock().unwrap().is_some());
    let handle = ProtectedLibraryHandle::new(&cache, &support, Some(library));
    assert_eq!(
        handle.status_json()["discovered_library"]["reason"],
        discovery::HEAD_CONFLICT_REASON
    );
    // Once only stale copies remain, the next status read resolves them and
    // the notice disappears without a restart.
    coordinator.answer("current", false, true);
    coordinator.conflict_versions(&[Some(head_text(&library_id, &second))]);
    let status = handle.status_json();
    assert!(status.get("discovered_library").is_none(), "{status}");
    assert!(coordinator.remaining_versions().is_empty());
    assert!(discovery::head_delivered(&package).is_ok());
    drop(handle);

    // Opening the library with only stale copies sets no competing entry.
    coordinator.answer("current", false, true);
    coordinator.conflict_versions(&[Some(head_text(&library_id, &first))]);
    let library =
        ProtectedLibrary::prepare_declared(&cache, &support, Some(package.clone()), "custom")
            .unwrap()
            .unwrap();
    assert!(library.competing.lock().unwrap().is_none());
    assert!(coordinator.remaining_versions().is_empty());
}
