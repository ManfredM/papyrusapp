//! REQ-PAP-346 / DET-PAP-341: folder-path search over the folder records of
//! the folder authority root (issue #1728: no separate search records).
use super::*;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

const VERSION_KEY: &str = "search/schema";
/// Issue #1728: version 2 keeps no search records. Version 1 kept the path
/// of every folder and about a hundred gram postings per path, scattered over
/// the whole index, so one new folder rewrote dozens of pages.
const VERSION: u32 = 2;
const OLD_RECORDS: [&str; 2] = ["search/gram/", "search/path/"];

/// The normalized full path of every folder under one selected root.
pub(super) type Paths = Mutex<Option<(Option<String>, Arc<Vec<(String, String)>>)>>;

fn normalize(value: &str) -> String {
    value.nfc().collect::<String>().to_lowercase()
}
fn unsupported() -> FolderError {
    FolderError::Corrupt("unsupported folder search version".into())
}

/// Bring an older store to the current search version once, before use. The
/// version is read again under the index's writer lock, so a second service
/// opening the same file cannot replace an edit made after the first upgrade.
/// Read-only recovery gets a private memory view; it cannot publish or accept edits.
pub(super) fn ensure(index: &mut RecordIndex, path: &Path) -> Result<(), FolderError> {
    match index.get::<u32>(VERSION_KEY)? {
        Some(VERSION) => return Ok(()),
        None | Some(1) => (),
        Some(_) => return Err(unsupported()),
    }
    index.rewrite(fs::ensure_write(path).is_err(), |records| {
        match records.get(VERSION_KEY).map(serde_json::Value::as_u64) {
            Some(Some(2)) => return Ok(false),
            None | Some(Some(1)) => (),
            Some(_) => return Err(io::Error::other("unsupported folder search version")),
        }
        records.retain(|key, _| !OLD_RECORDS.iter().any(|old| key.starts_with(old)));
        records.insert(VERSION_KEY.into(), serde_json::json!(VERSION));
        Ok(true)
    })?;
    Ok(())
}

fn paths(index: &RecordIndex, cache: &Paths) -> Result<Arc<Vec<(String, String)>>, FolderError> {
    // The root is read before the records, so what is kept under a root is
    // never older than that root; a newer root is read again by the next query.
    let root = index.root_digest()?;
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached, paths)) = cache.as_ref() {
        if *cached == root {
            return Ok(paths.clone());
        }
    }
    if index.get::<u32>(VERSION_KEY)? != Some(VERSION) {
        return Err(unsupported());
    }
    let folders: Vec<FolderRecord> = rows(index, "f/")?;
    let by_id: HashMap<&str, &FolderRecord> = folders.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut paths = Vec::with_capacity(folders.len());
    for folder in &folders {
        let mut names = vec![folder.name.as_str()];
        let mut parent = folder.parent_id.as_deref();
        let mut seen = HashSet::from([folder.id.as_str()]);
        while let Some(id) = parent {
            if !seen.insert(id) {
                return Err(FolderError::Cycle);
            }
            let record = by_id
                .get(id)
                .ok_or_else(|| FolderError::Corrupt("folder has no parent record".into()))?;
            names.push(&record.name);
            parent = record.parent_id.as_deref();
        }
        names.reverse();
        paths.push((folder.id.clone(), normalize(&names.join(" / "))));
    }
    let paths = Arc::new(paths);
    *cache = Some((root, paths.clone()));
    Ok(paths)
}

/// The folders whose full path contains `text`, in folder-id order. The paths
/// come from the folder records and are kept in memory per selected root, so
/// a query after the first reads only the head file.
pub(super) fn find(
    index: &RecordIndex,
    cache: &Paths,
    text: &str,
) -> Result<Vec<String>, FolderError> {
    let paths = paths(index, cache)?;
    let text = normalize(text);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(paths
        .iter()
        .filter(|(_, path)| path.contains(&text))
        .map(|(id, _)| id.clone())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_folder_path_postings_follow_atomic_subtree_changes() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: old parent names still match, a failed rename changes
        // search, trigram collisions match, or search alters document placement.
        let root = tempfile::tempdir().unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        let parent = folders.create(None, "Cafe\u{301}").unwrap();
        let child = folders.create(Some(&parent.id), "Notes").unwrap();
        let other = folders.create(None, "Other").unwrap();
        folders.assign("document", Some(&child.id)).unwrap();
        for text in ["é", "FÉ", "CAFÉ / N", "notes"] {
            let expected = if text == "é" || text == "FÉ" {
                vec![parent.id.clone(), child.id.clone()]
            } else {
                vec![child.id.clone()]
            };
            let mut result = folders.search_paths(text).unwrap();
            result.sort();
            let mut expected = expected;
            expected.sort();
            assert_eq!(result, expected);
        }
        assert!(folders.search_paths("").unwrap().is_empty());
        assert!(folders.search_paths("xyz").unwrap().is_empty());
        let collision = folders.create(None, "abc xx bcd").unwrap();
        assert!(
            folders.search_paths("abcd").unwrap().is_empty(),
            "all grams do not imply a literal substring"
        );
        folders.remove_empty(&collision.id, |_| Ok(false)).unwrap();
        let temporary = root.path().join(FILE_NAME).with_extension("record-tmp");
        std::fs::create_dir(&temporary).unwrap();
        assert!(folders.rename(&parent.id, "Renamed").is_err());
        assert_eq!(
            folders.search_paths("café / n").unwrap(),
            vec![child.id.clone()]
        );
        assert!(folders.search_paths("renamed").unwrap().is_empty());
        std::fs::remove_dir(&temporary).unwrap();
        folders.rename(&parent.id, "Renamed").unwrap();
        assert!(folders.search_paths("café").unwrap().is_empty());
        assert_eq!(
            folders.search_paths("renamed / n").unwrap(),
            vec![child.id.clone()]
        );
        folders.reparent(&child.id, Some(&other.id)).unwrap();
        assert!(folders.search_paths("renamed / n").unwrap().is_empty());
        assert_eq!(
            folders.search_paths("other / n").unwrap(),
            vec![child.id.clone()]
        );
        assert!(matches!(
            folders.reparent(&other.id, Some(&child.id)),
            Err(FolderError::Cycle)
        ));
        assert!(matches!(
            folders.rename(&other.id, "Other"),
            Err(FolderError::NoOp)
        ));
        assert_eq!(
            folders.folder_for("document").unwrap(),
            Some(child.id.clone())
        );
        assert!(matches!(
            folders.remove_empty(&child.id, |_| Ok(true)),
            Err(FolderError::NotEmpty)
        ));
        drop(folders);
        crate::record_index::take_work();
        let folders = FolderIndex::new(root.path()).unwrap();
        assert_eq!(
            folders.search_paths("other / n").unwrap(),
            vec![child.id.clone()]
        );
        assert_eq!(
            crate::record_index::take_work().1,
            0,
            "upgraded reopen does not rewrite"
        );
        folders.remove_document("document").unwrap();
        folders.remove_empty(&child.id, |_| Ok(false)).unwrap();
        assert!(folders.search_paths("notes").unwrap().is_empty());
        assert_eq!(folders.search_paths("other").unwrap(), vec![other.id]);
    }

    #[test]
    fn ut_pap_628_folder_path_upgrade_and_selected_corruption_are_explicit() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: an older ordered store never upgrades its postings,
        // an unknown schema is silently accepted, or corrupt paths become empty.
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE_NAME);
        let record = FolderRecord {
            id: "existing".into(),
            parent_id: None,
            name: "Existing".into(),
        };
        RecordIndex::empty(&path)
            .replace_all(
                folder_entries(&record).unwrap().into_iter().collect(),
                false,
            )
            .unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        assert_eq!(folders.folder("existing").unwrap(), Some(record));
        assert_eq!(folders.search_paths("exist").unwrap(), vec!["existing"]);
        let orphan = FolderRecord {
            id: "orphan".into(),
            parent_id: Some("gone".into()),
            name: "Orphan".into(),
        };
        folders
            .lock()
            .edit([(
                key("f", &orphan.id),
                Some(serde_json::to_value(&orphan).unwrap()),
            )])
            .unwrap();
        assert!(folders.search_paths("exist").is_err());
        folders.lock().edit([(key("f", &orphan.id), None)]).unwrap();
        assert_eq!(folders.search_paths("exist").unwrap(), vec!["existing"]);
        folders
            .lock()
            .edit([(VERSION_KEY.into(), Some(serde_json::json!(99)))])
            .unwrap();
        assert!(folders.search_paths("exist").is_err());
        assert!(FolderIndex::new(root.path()).is_err());
    }

    /// The records version 1 kept for one folder path, as 0.19 wrote them.
    fn version_1_records(id: &str, path: &str) -> Vec<(String, serde_json::Value)> {
        let path = normalize(path);
        let chars: Vec<char> = path.chars().collect();
        let mut records = vec![(key("search/path", id), serde_json::json!(path))];
        for size in 1..=chars.len().min(3) {
            for gram in chars.windows(size) {
                let gram: String = gram.iter().collect();
                records.push((
                    format!("search/gram/{}/{}", encoded(&gram), encoded(id)),
                    serde_json::json!(id),
                ));
            }
        }
        records
    }
    fn search_records(folders: &FolderIndex) -> u64 {
        let index = folders.lock();
        index.count("search/gram/", "search/gram0").unwrap()
            + index.count("search/path/", "search/path0").unwrap()
    }

    #[test]
    fn ut_pap_1078_folder_search_reads_folder_records_and_a_change_writes_few_pages() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1078
        // COUNTEREXAMPLE: a new folder writes search records scattered over
        // the index and so rewrites dozens of pages, a query reads pages when
        // nothing changed, or a second service keeps the paths of an old root.
        let root = tempfile::tempdir().unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        let mut expected: Vec<(String, String)> = Vec::new();
        let mut parents: Vec<(String, String)> = Vec::new();
        for n in 0..300 {
            let (parent, prefix) = match n % 4 {
                0 => (None, String::new()),
                _ => {
                    let (id, path) = &parents[n / 4 % parents.len()];
                    (Some(id.clone()), format!("{path} / "))
                }
            };
            let name = format!("Ärztliche Fortbildung {n}");
            let folder = folders.create(parent.as_deref(), &name).unwrap();
            let path = format!("{prefix}{name}");
            if n % 4 == 0 {
                parents.push((folder.id.clone(), path.clone()));
            }
            expected.push((folder.id, path.nfc().collect::<String>().to_lowercase()));
        }
        let oracle = |expected: &[(String, String)], text: &str| {
            let text = text.nfc().collect::<String>().to_lowercase();
            let mut ids: Vec<String> = expected
                .iter()
                .filter(|(_, path)| !text.is_empty() && path.contains(&text))
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        };
        let found = |folders: &FolderIndex, text: &str| {
            let mut ids = folders.search_paths(text).unwrap();
            ids.sort();
            ids
        };
        let texts = [
            "ä",
            "A\u{308}RZT",
            "fortbildung 1",
            "0 / ärztliche fortbildung 1",
            "ng 299",
            " / ",
            "",
            "xyz",
        ];
        for text in texts {
            assert_eq!(found(&folders, text), oracle(&expected, text), "{text:?}");
        }
        assert!(!found(&folders, "0 / ärztliche fortbildung 1").is_empty());
        assert_eq!(search_records(&folders), 0, "no search records are kept");
        assert_eq!(folders.lock().get::<u32>(VERSION_KEY).unwrap(), Some(2));

        // One more folder among 300 writes a handful of pages, not dozens.
        crate::record_index::take_work();
        let added = folders
            .create(Some(&parents[3].0), "Notfallmedizin")
            .unwrap();
        let written = crate::record_index::take_work().1;
        assert!(
            written <= 10,
            "a create writes its three records' pages, their branches and the head: {written}"
        );
        expected.push((
            added.id.clone(),
            format!("{} / notfallmedizin", parents[3].1.to_lowercase()),
        ));

        // A second service on the same file follows the first one's changes,
        // and a query on an unchanged index reads no page.
        let second = FolderIndex::new(root.path()).unwrap();
        assert_eq!(found(&second, "notfall"), vec![added.id.clone()]);
        crate::record_index::take_work();
        assert_eq!(found(&second, "notfall"), vec![added.id.clone()]);
        assert_eq!(found(&second, "ng 299"), oracle(&expected, "ng 299"));
        let work = crate::record_index::take_work();
        assert_eq!(
            (work.0, work.1),
            (0, 0),
            "an unchanged index is not read again"
        );
        let renamed = folders.rename(&parents[3].0, "Umbenannt").unwrap();
        assert_eq!(
            found(&second, "umbenannt / notfall"),
            vec![added.id.clone()]
        );
        assert!(found(&second, "notfall").contains(&added.id));
        folders.reparent(&added.id, None).unwrap();
        assert!(found(&second, "umbenannt / notfall").is_empty());
        folders.remove_empty(&added.id, |_| Ok(false)).unwrap();
        assert!(found(&second, "notfall").is_empty());
        assert!(found(&second, "umbenannt").contains(&renamed.id));
        assert_eq!(search_records(&folders), 0);
    }

    #[test]
    fn ut_pap_1078_a_version_1_store_loses_its_search_records_once() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-1078
        // COUNTEREXAMPLE: the search records of version 1 stay in the index
        // for ever, the upgrade loses a folder or a document's folder, it
        // runs again at every open, or an unknown version is accepted.
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(FILE_NAME);
        let parent = FolderRecord {
            id: "parent".into(),
            parent_id: None,
            name: "Café".into(),
        };
        let child = FolderRecord {
            id: "child".into(),
            parent_id: Some("parent".into()),
            name: "Notes".into(),
        };
        let mut records: BTreeMap<_, _> = folder_entries(&parent).unwrap().into_iter().collect();
        records.extend(folder_entries(&child).unwrap());
        records.insert(key("a", "doc"), serde_json::json!(child.id));
        records.insert(membership("doc", &child.id), serde_json::json!("doc"));
        let kept = records.clone();
        records.extend(version_1_records("parent", "Café"));
        records.extend(version_1_records("child", "Café / Notes"));
        records.insert(VERSION_KEY.into(), serde_json::json!(1));
        assert!(records.len() > kept.len() + 40);
        RecordIndex::empty(&path)
            .replace_all(records, false)
            .unwrap();

        let folders = FolderIndex::new(root.path()).unwrap();
        assert_eq!(search_records(&folders), 0);
        let mut after: BTreeMap<String, serde_json::Value> = folders
            .lock()
            .range(" ", "~", usize::MAX)
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(after.remove(VERSION_KEY), Some(serde_json::json!(2)));
        assert_eq!(after, kept, "every other record is kept exactly");
        assert_eq!(folders.search_paths("café / n").unwrap(), vec!["child"]);
        assert_eq!(folders.folder_for("doc").unwrap(), Some("child".into()));
        drop(folders);
        crate::record_index::take_work();
        let folders = FolderIndex::new(root.path()).unwrap();
        assert_eq!(crate::record_index::take_work().1, 0, "upgraded once");
        // The pages of the old search records are no longer reached.
        assert!(sweep_replaced_pages(root.path(), usize::MAX).unwrap() > 0);
        assert_eq!(folders.search_paths("notes").unwrap(), vec!["child"]);
        folders.create(Some("child"), "Deeper").unwrap();
        assert_eq!(folders.search_paths("notes / deep").unwrap().len(), 1);
    }

    // Needs the protected library's change tracking, which the first Windows
    // release defers (REQ-PAP-413, issue #1164).
    #[cfg(not(windows))]
    #[test]
    fn it_pap_258_folder_path_upgrade_preserves_read_only_authority() {
        // CONFORMANCE: REQ-PAP-346 / IT-PAP-258
        // COUNTEREXAMPLE: a derived path upgrade writes to a refused library,
        // loses its existing folder fields/membership, or permits later editing.
        struct ReadOnly;
        impl crate::library_fs::ReadAuthority for ReadOnly {
            fn ensure_write(&self) -> io::Result<()> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            fn exists(&self, _: &Path) -> io::Result<bool> {
                Ok(false)
            }
            fn read(&self, _: &Path, bytes: io::Result<Vec<u8>>) -> io::Result<Vec<u8>> {
                bytes
            }
        }
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("cache/profile");
        std::fs::create_dir_all(&profile).unwrap();
        let path = profile.join(FILE_NAME);
        let record = FolderRecord {
            id: "existing".into(),
            parent_id: None,
            name: "Existing".into(),
        };
        let mut records: BTreeMap<_, _> = folder_entries(&record).unwrap().into_iter().collect();
        records.insert(key("a", "doc"), serde_json::json!(record.id));
        records.insert(membership("doc", &record.id), serde_json::json!("doc"));
        RecordIndex::empty(&path)
            .replace_all(records, false)
            .unwrap();
        let original = std::fs::read(&path).unwrap();
        let journal = crate::library_fs::Journal::open(
            &root.path().join("cache"),
            &root.path().join("support"),
        )
        .unwrap();
        journal
            .set_authority(Some(std::sync::Arc::new(ReadOnly)))
            .unwrap();
        crate::record_index::take_work();
        let folders = FolderIndex::new(&profile).unwrap();
        assert_eq!(folders.folder("existing").unwrap(), Some(record));
        assert_eq!(folders.search_paths("existing").unwrap(), vec!["existing"]);
        assert_eq!(folders.folder_for("doc").unwrap(), Some("existing".into()));
        assert!(folders.rename("existing", "Changed").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(crate::record_index::take_work().1, 0);
    }
}
