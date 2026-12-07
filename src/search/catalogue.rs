//! REQ-PAP-346: bounded metadata lookup independent of the body index.
use super::{normalized_lower, query_terms, CommittedIndex};
use crate::{library_folders::FolderIndex, store::DocumentMeta};
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};
use tantivy::{
    collector::{Count, TopDocs},
    doc,
    query::{BooleanQuery, Occur, Query, RegexQuery, TermQuery},
    schema::{IndexRecordOption, Schema, Value, FAST, STORED, STRING},
    Index, Order, TantivyDocument, Term,
};

pub(super) const NAME: &str = "search-catalogue-v2";
const VERSION: &str = "papyrus-metadata-catalogue-v2";

pub(super) fn schema() -> Schema {
    let mut b = Schema::builder();
    b.add_text_field("key", STRING | STORED);
    b.add_text_field("title", STRING);
    b.add_text_field("grams", STRING);
    b.add_text_field("folder", STRING | STORED);
    b.add_text_field("archived", STRING);
    b.add_text_field("sort", STRING | FAST);
    b.add_text_field("meta", STORED);
    b.build()
}

pub(super) fn open(path: &Path) -> Result<MetadataIndex, String> {
    let index = Index::open_in_dir(path).map_err(|e| e.to_string())?;
    if index.schema() != schema()
        || index
            .load_metas()
            .map_err(|e| e.to_string())?
            .payload
            .as_deref()
            != Some(VERSION)
    {
        return Err("metadata catalogue version is incompatible".into());
    }
    let browse = crate::record_index::RecordIndex::open(&path.join("browse.json"))
        .map_err(|e| e.to_string())?;
    Ok(MetadataIndex {
        text: CommittedIndex::new(index)?,
        browse: std::sync::Arc::new(std::sync::Mutex::new(browse)),
    })
}

pub(super) fn commit(writer: &mut tantivy::IndexWriter) -> Result<(), String> {
    let mut commit = writer.prepare_commit().map_err(|e| e.to_string())?;
    commit.set_payload(VERSION);
    commit.commit().map_err(|e| e.to_string())?;
    Ok(())
}

// Lexical reverse of modified text followed by ascending id, including prefix
// timestamps. This exactly preserves DocumentStore's existing ordering.
pub(super) fn sort_key(meta: &DocumentMeta) -> String {
    let mut result = meta
        .modified
        .bytes()
        .map(|b| format!("{:02x}", 255 - b))
        .collect::<String>();
    result.push_str("gg");
    result.push_str(&meta.id);
    result
}

pub(super) fn add(
    writer: &mut tantivy::IndexWriter,
    meta: &DocumentMeta,
    folders: &FolderIndex,
) -> Result<(), String> {
    let s = schema();
    let f = |name| s.get_field(name).expect("catalogue schema");
    let title = normalized_lower(&meta.title);
    let mut record = doc!(f("key") => meta.id.clone(), f("title") => title.clone(),
        f("folder") => folders.folder_for(&meta.id).map_err(|e| e.to_string())?.unwrap_or_default(),
        f("archived") => if meta.archived { "true" } else { "false" },
        f("sort") => sort_key(meta), f("meta") => serde_json::to_string(meta).map_err(|e| e.to_string())?);
    let chars = title.chars().collect::<Vec<_>>();
    let mut grams = BTreeSet::new();
    for size in 1..=3 {
        for window in chars.windows(size) {
            grams.insert(window.iter().collect::<String>());
        }
    }
    for gram in grams {
        record.add_text(f("grams"), gram);
    }
    writer.add_document(record).map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn replace(
    index: &MetadataIndex,
    id: &str,
    meta: Option<&DocumentMeta>,
    folders: &FolderIndex,
    work: &std::sync::Arc<super::WorkOwner>,
) -> Result<(), String> {
    let mut browse = index.browse.lock().expect("browse lock");
    let old: Option<BrowseRecord> = browse.get(&format!("id/{id}")).map_err(|e| e.to_string())?;
    let mut edits: Vec<_> = old
        .map(|r| {
            browse_keys(&r.meta, r.folder.as_deref())
                .into_iter()
                .map(|k| (k, None))
                .collect()
        })
        .unwrap_or_default();
    if let Some(meta) = meta {
        edits.extend(
            browse_records(meta, folders)?
                .into_iter()
                .map(|(k, v)| (k, Some(v))),
        );
    }
    let mut writer =
        super::JoinedWriter::new(index.writer(20_000_000).map_err(|e| e.to_string())?, work);
    writer.delete_term(Term::from_field_text(
        index.schema().get_field("key").unwrap(),
        id,
    ));
    if let Some(meta) = meta {
        add(&mut writer, meta, folders)?;
    }
    commit(&mut writer)?;
    writer.finish()?;
    browse.edit(edits).map_err(|e| e.to_string())?;
    index.reader.reload().map_err(|e| e.to_string())
}

fn term(field: tantivy::schema::Field, value: &str) -> Box<dyn Query> {
    Box::new(TermQuery::new(
        Term::from_field_text(field, value),
        IndexRecordOption::Basic,
    ))
}

pub(super) fn search(
    index: &CommittedIndex,
    folders: &FolderIndex,
    raw: &str,
    archived: bool,
    limit: usize,
    pending: &std::collections::HashSet<String>,
) -> Result<Vec<DocumentMeta>, String> {
    let s = index.schema();
    let f = |name| s.get_field(name).expect("catalogue schema");
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
    let terms = query_terms(raw);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    for text in &terms {
        let mut title: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        let chars = text.chars().collect::<Vec<_>>();
        for gram in chars.windows(chars.len().min(3)) {
            title.push((
                Occur::Must,
                term(f("grams"), &gram.iter().collect::<String>()),
            ));
        }
        // Trigrams narrow the postings; the literal automaton rejects collisions
        // without loading false-positive package metadata into application memory.
        title.push((
            Occur::Must,
            Box::new(
                RegexQuery::from_pattern(&format!(".*{}.*", regex::escape(text)), f("title"))
                    .map_err(|e| e.to_string())?,
            ),
        ));
        let mut alternatives: Vec<(Occur, Box<dyn Query>)> =
            vec![(Occur::Should, Box::new(BooleanQuery::new(title)))];
        for id in folders.search_paths(text).map_err(|e| e.to_string())? {
            alternatives.push((Occur::Should, term(f("folder"), &id)));
        }
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(alternatives))));
    }
    if !archived {
        clauses.push((Occur::Must, term(f("archived"), "false")));
    }
    if !pending.is_empty() {
        clauses.push((
            Occur::MustNot,
            Box::new(tantivy::query::TermSetQuery::new(
                pending.iter().map(|id| Term::from_field_text(f("key"), id)),
            )),
        ));
    }
    let query = BooleanQuery::new(clauses);
    let mut matches = collect(index, &query, limit, 0)?;
    // Exact-title matches outrank all substring/folder matches, irrespective of date.
    let exact = normalized_lower(raw.trim_matches('"'));
    let mut exact_clauses = vec![(Occur::Must, term(f("title"), &exact))];
    if !archived {
        exact_clauses.push((Occur::Must, term(f("archived"), "false")));
    }
    if !pending.is_empty() {
        exact_clauses.push((
            Occur::MustNot,
            Box::new(tantivy::query::TermSetQuery::new(
                pending.iter().map(|id| Term::from_field_text(f("key"), id)),
            )),
        ));
    }
    let exacts = collect(index, &BooleanQuery::new(exact_clauses), limit, 0)?;
    let ids = exacts
        .iter()
        .map(|m| m.id.as_str())
        .collect::<BTreeSet<_>>();
    matches.retain(|m| !ids.contains(m.id.as_str()));
    Ok(exacts.into_iter().chain(matches).take(limit).collect())
}

/// REQ-PAP-153 / REQ-PAP-346: one ordered page of prefix titles, or of titles
/// that contain the query without starting with it. An empty query is the most
/// recent active rows. Neither path visits document packages.
pub(super) fn title_page(
    index: &CommittedIndex,
    query: &str,
    prefix: bool,
    limit: usize,
    offset: usize,
    pending: &std::collections::HashSet<String>,
) -> Result<Vec<DocumentMeta>, String> {
    collect(
        index,
        &title_query(index, query, prefix, pending)?,
        limit,
        offset,
    )
}

pub(super) fn title_count(
    index: &CommittedIndex,
    query: &str,
    prefix: bool,
    pending: &std::collections::HashSet<String>,
) -> Result<usize, String> {
    let reader = index.reader().map_err(|e| e.to_string())?;
    let searcher = reader.searcher();
    searcher
        .search(&title_query(index, query, prefix, pending)?, &Count)
        .map_err(|e| e.to_string())
}

fn title_query(
    index: &CommittedIndex,
    query: &str,
    prefix: bool,
    pending: &std::collections::HashSet<String>,
) -> Result<BooleanQuery, String> {
    let s = index.schema();
    let f = |name| s.get_field(name).expect("catalogue schema");
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
    if !query.is_empty() {
        let mut title: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        let chars = query.chars().collect::<Vec<_>>();
        for gram in chars.windows(chars.len().min(3)) {
            title.push((
                Occur::Must,
                term(f("grams"), &gram.iter().collect::<String>()),
            ));
        }
        // Tantivy matches the whole title and rejects ^/$. A prefix is the
        // query followed by anything; a contains match may have text on either side.
        let pattern = if prefix {
            format!("{}.*", regex::escape(query))
        } else {
            format!(".*{}.*", regex::escape(query))
        };
        title.push((
            Occur::Must,
            Box::new(RegexQuery::from_pattern(&pattern, f("title")).map_err(|e| e.to_string())?),
        ));
        // A contains page must not repeat titles that start with the query.
        // Those already occupy the prefix phase, including its earlier pages.
        if !prefix {
            title.push((
                Occur::MustNot,
                Box::new(
                    RegexQuery::from_pattern(&format!("{}.*", regex::escape(query)), f("title"))
                        .map_err(|e| e.to_string())?,
                ),
            ));
        }
        clauses.push((Occur::Must, Box::new(BooleanQuery::new(title))));
    }
    clauses.push((Occur::Must, term(f("archived"), "false")));
    if !pending.is_empty() {
        clauses.push((
            Occur::MustNot,
            Box::new(tantivy::query::TermSetQuery::new(
                pending.iter().map(|id| Term::from_field_text(f("key"), id)),
            )),
        ));
    }
    Ok(BooleanQuery::new(clauses))
}

/// One active document whose indexed title is exactly `normalized_title`.
/// Most recently modified wins. Does not read a package.
pub(super) fn exact_title(
    index: &CommittedIndex,
    normalized_title: &str,
    pending: &std::collections::HashSet<String>,
) -> Result<Option<DocumentMeta>, String> {
    if normalized_title.is_empty() {
        return Ok(None);
    }
    let s = index.schema();
    let f = |name| s.get_field(name).expect("catalogue schema");
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![
        (Occur::Must, term(f("title"), normalized_title)),
        (Occur::Must, term(f("archived"), "false")),
    ];
    if !pending.is_empty() {
        clauses.push((
            Occur::MustNot,
            Box::new(tantivy::query::TermSetQuery::new(
                pending.iter().map(|id| Term::from_field_text(f("key"), id)),
            )),
        ));
    }
    Ok(collect(index, &BooleanQuery::new(clauses), 1, 0)?.pop())
}

fn collect(
    index: &CommittedIndex,
    query: &dyn Query,
    limit: usize,
    offset: usize,
) -> Result<Vec<DocumentMeta>, String> {
    let reader = index.reader().map_err(|e| e.to_string())?;
    let searcher = reader.searcher();
    let field = index.schema().get_field("meta").unwrap();
    searcher
        .search(
            query,
            &TopDocs::with_limit(limit)
                .and_offset(offset)
                .order_by_string_fast_field("sort", Order::Asc),
        )
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(_, address)| {
            let record: TantivyDocument = searcher.doc(address).map_err(|e| e.to_string())?;
            serde_json::from_str(
                record
                    .get_first(field)
                    .and_then(|v| v.as_str())
                    .ok_or("catalogue record has no metadata")?,
            )
            .map_err(|e| e.to_string())
        })
        .collect()
}

// The ordered browse projection shares the metadata catalogue's publication
// directory, but not Tantivy's match-all collectors. REQ-PAP-346 / DET-PAP-341.
#[derive(Clone)]
pub(super) struct MetadataIndex {
    text: CommittedIndex,
    browse: std::sync::Arc<std::sync::Mutex<crate::record_index::RecordIndex>>,
}
impl std::ops::Deref for MetadataIndex {
    type Target = CommittedIndex;
    fn deref(&self) -> &CommittedIndex {
        &self.text
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct BrowseRecord {
    meta: DocumentMeta,
    folder: Option<String>,
}
fn browse_prefix(folder: Option<&str>, all: bool) -> String {
    format!(
        "{}/{}/",
        if all { "all" } else { "active" },
        folder.unwrap_or_default()
    )
}
fn browse_keys(meta: &DocumentMeta, folder: Option<&str>) -> Vec<String> {
    let mut keys = vec![
        format!("id/{}", meta.id),
        format!("{}{}", browse_prefix(folder, true), sort_key(meta)),
    ];
    if !meta.archived {
        keys.push(format!(
            "{}{}",
            browse_prefix(folder, false),
            sort_key(meta)
        ));
    }
    keys
}
pub(super) fn browse_records(
    meta: &DocumentMeta,
    folders: &FolderIndex,
) -> Result<Vec<(String, serde_json::Value)>, String> {
    let folder = folders.folder_for(&meta.id).map_err(|e| e.to_string())?;
    let value = serde_json::to_value(BrowseRecord {
        meta: meta.clone(),
        folder: folder.clone(),
    })
    .map_err(|e| e.to_string())?;
    Ok(browse_keys(meta, folder.as_deref())
        .into_iter()
        .map(|k| (k, value.clone()))
        .collect())
}
pub(super) fn prepare_browse(
    path: &Path,
    records: std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), String> {
    crate::record_index::RecordIndex::empty(&path.join("browse.json"))
        .replace_all(records, false)
        .map_err(|e| e.to_string())
}
pub(super) fn window(
    index: &MetadataIndex,
    folder: Option<&str>,
    archived: bool,
    after: Option<&str>,
    limit: usize,
) -> Result<Vec<DocumentMeta>, String> {
    window_bound(index, folder, archived, after, false, limit)
}

/// The page that starts at `start` (the document's own sort key), not after it.
pub(super) fn window_starting_at(
    index: &MetadataIndex,
    folder: Option<&str>,
    archived: bool,
    start: &str,
    limit: usize,
) -> Result<Vec<DocumentMeta>, String> {
    window_bound(index, folder, archived, Some(start), true, limit)
}

fn window_bound(
    index: &MetadataIndex,
    folder: Option<&str>,
    archived: bool,
    after: Option<&str>,
    inclusive: bool,
    limit: usize,
) -> Result<Vec<DocumentMeta>, String> {
    let prefix = browse_prefix(folder, archived);
    // All keys have a complete unique sort/id suffix. A trailing space sorts
    // after that exact cursor, before any possible successor in this namespace.
    let lower = match after {
        Some(after) if inclusive => format!("{prefix}{after}"),
        Some(after) => format!("{prefix}{after} "),
        None => prefix.clone(),
    };
    index
        .browse
        .lock()
        .expect("browse lock")
        .range::<BrowseRecord>(&lower, &crate::record_index::prefix_end(&prefix), limit)
        .map(|rows| rows.into_iter().map(|(_, r)| r.meta).collect())
        .map_err(|e| e.to_string())
}
pub(super) fn folder_count(index: &MetadataIndex, folder: &str) -> Result<usize, String> {
    let prefix = browse_prefix(Some(folder), true);
    index
        .browse
        .lock()
        .expect("browse lock")
        .count(&prefix, &crate::record_index::prefix_end(&prefix))
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| "folder count overflow".into())
}
pub(super) fn record_metas(
    index: &MetadataIndex,
    ids: impl IntoIterator<Item = String>,
) -> Result<HashMap<String, DocumentMeta>, String> {
    index
        .browse
        .lock()
        .expect("browse lock")
        .get_many::<BrowseRecord>(ids.into_iter().map(|id| format!("id/{id}")))
        .map(|records| {
            records
                .into_values()
                .map(|record| (record.meta.id.clone(), record.meta))
                .collect()
        })
        .map_err(|error| error.to_string())
}

pub(super) fn record_folder(index: &MetadataIndex, id: &str) -> Result<Option<String>, String> {
    index
        .browse
        .lock()
        .expect("browse lock")
        .get::<BrowseRecord>(&format!("id/{id}"))
        .map(|r| r.map(|r| r.folder.unwrap_or_default()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_628_reveal_window_starts_at_a_late_document() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: revealing a document 10,000 rows in reads every earlier catalogue row.
        let root = tempfile::tempdir().unwrap();
        let mut records = std::collections::BTreeMap::new();
        for n in 0..10_000 {
            let meta = crate::store::DocumentMeta {
                handovers: Vec::new(),
                inherited_locks: Vec::new(),
                id: format!("doc-{n:04}"),
                node: "ab".repeat(32),
                title: format!("Note {n}"),
                design: "plain".into(),
                created: "2020-01-01T00:00:00Z".into(),
                modified: "2020-01-01T00:00:00Z".into(),
                archived: false,
                immutable: false,
                pedigree: None,
                waiting_drop: None,
                returned_drop: None,
            };
            let value = serde_json::to_value(BrowseRecord {
                meta: meta.clone(),
                folder: Some("shelf".into()),
            })
            .unwrap();
            records.insert(format!("id/{}", meta.id), value.clone());
            records.insert(
                format!("{}{}", browse_prefix(Some("shelf"), false), sort_key(&meta)),
                value,
            );
        }
        prepare_browse(root.path(), records).unwrap();
        let index = MetadataIndex {
            text: CommittedIndex::new(tantivy::Index::create_in_ram(schema())).unwrap(),
            browse: std::sync::Arc::new(std::sync::Mutex::new(
                crate::record_index::RecordIndex::open(&root.path().join("browse.json")).unwrap(),
            )),
        };
        crate::record_index::take_work();
        let page = window_starting_at(
            &index,
            Some("shelf"),
            false,
            &sort_key(&crate::store::DocumentMeta {
                handovers: Vec::new(),
                inherited_locks: Vec::new(),
                id: "doc-9999".into(),
                node: "ab".repeat(32),
                title: "Note 9999".into(),
                design: "plain".into(),
                created: "2020-01-01T00:00:00Z".into(),
                modified: "2020-01-01T00:00:00Z".into(),
                archived: false,
                immutable: false,
                pedigree: None,
                waiting_drop: None,
                returned_drop: None,
            }),
            50,
        )
        .unwrap();
        assert_eq!(page[0].id, "doc-9999");
        assert!(page.iter().all(|meta| meta.id != "doc-0000"));
        let work = crate::record_index::take_work();
        assert!(work.0 < 40, "10,000 rows read {} index nodes", work.0);
    }

    #[test]
    fn ut_pap_628_folder_query_preserves_archive_fields_without_bodies() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: a folder query reads a missing body, loses metadata,
        // leaks archived rows, or changes document placement.
        let root = tempfile::tempdir().unwrap();
        let folders = FolderIndex::new(root.path()).unwrap();
        let folder = folders.create(None, "Needle").unwrap();
        let store =
            crate::store::DocumentStore::new(root.path().join("documents"), "identity".into())
                .unwrap();
        let active = store.create("Active", "plain", "").unwrap();
        let mut archived = store.create("Archived", "plain", "").unwrap();
        archived.archived = true;
        let index = CommittedIndex::new(Index::create_in_ram(schema())).unwrap();
        let mut writer = index.writer(20_000_000).unwrap();
        for meta in [&active, &archived] {
            folders.assign(&meta.id, Some(&folder.id)).unwrap();
            std::fs::remove_file(
                root.path()
                    .join("documents")
                    .join(&meta.id)
                    .join("document.html"),
            )
            .unwrap();
            add(&mut writer, meta, &folders).unwrap();
        }
        commit(&mut writer).unwrap();
        index.reader.reload().unwrap();
        assert_eq!(
            serde_json::to_value(
                search(&index, &folders, "needle", false, 50, &Default::default()).unwrap()
            )
            .unwrap(),
            serde_json::json!([active])
        );
        let mut all = search(&index, &folders, "needle", true, 50, &Default::default()).unwrap();
        all.sort_by(|a, b| a.id.cmp(&b.id));
        let mut expected = vec![active, archived];
        expected.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(
            serde_json::to_value(all).unwrap(),
            serde_json::to_value(&expected).unwrap()
        );
        for meta in expected {
            assert_eq!(
                folders.folder_for(&meta.id).unwrap(),
                Some(folder.id.clone())
            );
            assert!(!root
                .path()
                .join("documents")
                .join(meta.id)
                .join("document.html")
                .exists());
        }
    }

    #[test]
    fn ut_pap_628_folder_text_queries_do_not_enumerate_unrelated_folders() {
        // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
        // COUNTEREXAMPLE: every query reconstructs every unrelated path, a rename
        // rewrites pages in proportion to the library, or a folder match loses
        // metadata, Unicode or archive semantics.
        let mut costs = Vec::new();
        let mut edits = Vec::new();
        for count in [100, 10_000] {
            let root = tempfile::tempdir().unwrap();
            let mut records = (0..count).map(|n| serde_json::json!({"id":format!("folder-{n}"),"name":format!("Unrelated {n:05}")})).collect::<Vec<_>>();
            records.push(serde_json::json!({"id":"needle","name":"Needle Ωmega"}));
            std::fs::write(
                root.path().join(crate::library_folders::FILE_NAME),
                serde_json::to_vec(
                    &serde_json::json!({"schema":1,"folders":records,"assignments":{}}),
                )
                .unwrap(),
            )
            .unwrap();
            let folders = FolderIndex::new(root.path()).unwrap();
            let store =
                crate::store::DocumentStore::new(root.path().join("documents"), "identity".into())
                    .unwrap();
            let meta = store.create("Requested", "plain", "").unwrap();
            folders.assign(&meta.id, Some("needle")).unwrap();
            let index = CommittedIndex::new(Index::create_in_ram(schema())).unwrap();
            let mut writer = index.writer(20_000_000).unwrap();
            add(&mut writer, &meta, &folders).unwrap();
            commit(&mut writer).unwrap();
            index.reader.reload().unwrap();
            crate::record_index::take_work();
            let result = search(
                &index,
                &folders,
                "Requested ΩMEGA",
                false,
                3,
                &Default::default(),
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::json!([meta])
            );
            // Issue #1728: the first query after a folder change reads the
            // folder records once; every further query reads none of them.
            assert_eq!(crate::record_index::take_work().1, 0);
            let again = search(
                &index,
                &folders,
                "Requested ΩMEGA",
                false,
                3,
                &Default::default(),
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(again).unwrap(),
                serde_json::json!([meta])
            );
            let work = crate::record_index::take_work();
            assert_eq!(work.1, 0);
            costs.push(work.0);
            folders.rename("needle", "Changed Ωmega").unwrap();
            edits.push(crate::record_index::take_work());
            assert!(search(
                &index,
                &folders,
                "Requested Needle",
                false,
                3,
                &Default::default()
            )
            .unwrap()
            .is_empty());
            assert_eq!(
                serde_json::to_value(
                    search(
                        &index,
                        &folders,
                        "Requested Changed",
                        false,
                        3,
                        &Default::default()
                    )
                    .unwrap()
                )
                .unwrap(),
                serde_json::json!([meta])
            );
        }
        eprintln!("folder search reads={costs:?}, writes=0; rename (reads,writes)={edits:?}");
        assert!(
            edits[1].1 <= edits[0].1 + 4 && edits[1].1 <= 12,
            "a rename writes the folder's own pages: {edits:?}"
        );
        assert!(
            costs[1] <= costs[0] && costs[1] <= 8,
            "a query on an unchanged folder index reads no folder pages: {costs:?}"
        );
    }

    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: ordinary page/count visits every matching row, archive
    // filtering or a cursor drops/duplicates records, or a move double-counts.
    #[test]
    fn ut_pap_628_browse_projection_matches_sorted_oracle_with_bounded_work() {
        for count in [100, 10_000] {
            let root = tempfile::tempdir().unwrap();
            let store =
                crate::store::DocumentStore::new(root.path().join("documents"), "identity".into())
                    .unwrap();
            let template = store.create("Template", "plain", "").unwrap();
            let folders = FolderIndex::new(root.path()).unwrap();
            let target = folders.create(None, "Target").unwrap();
            let mut records = std::collections::BTreeMap::new();
            let mut oracle = Vec::new();
            for n in 0..count {
                let mut meta = template.clone();
                meta.id = format!("01234567-{n:032x}");
                meta.title = format!("Document {n}");
                meta.archived = n % 2 == 0;
                records.extend(browse_records(&meta, &folders).unwrap());
                oracle.push(meta);
            }
            oracle.sort_by_key(sort_key);
            prepare_browse(root.path(), records).unwrap();
            let index = MetadataIndex {
                text: CommittedIndex::new(Index::create_in_ram(schema())).unwrap(),
                browse: std::sync::Arc::new(std::sync::Mutex::new(
                    crate::record_index::RecordIndex::open(&root.path().join("browse.json"))
                        .unwrap(),
                )),
            };
            crate::record_index::take_work();
            let cursor = sort_key(&oracle[count - 21]);
            let page = window(&index, None, true, Some(&cursor), 20).unwrap();
            assert_eq!(
                serde_json::to_value(&page).unwrap(),
                serde_json::to_value(&oracle[count - 20..]).unwrap()
            );
            let active = window(&index, None, false, None, 20).unwrap();
            assert_eq!(
                serde_json::to_value(&active).unwrap(),
                serde_json::to_value(
                    oracle
                        .iter()
                        .filter(|m| !m.archived)
                        .take(20)
                        .collect::<Vec<_>>()
                )
                .unwrap()
            );
            assert_eq!(folder_count(&index, "").unwrap(), count);
            assert_eq!(folder_count(&index, &target.id).unwrap(), 0);
            assert!(window(&index, Some(&target.id), true, None, 20)
                .unwrap()
                .is_empty());
            let reads = crate::record_index::take_work();
            assert!(reads.0 < 100 && reads.1 == 0, "{count}: {reads:?}");
            let mut moved = oracle[0].clone();
            moved.archived = false;
            folders.assign(&moved.id, Some(&target.id)).unwrap();
            crate::record_index::take_work();
            replace(
                &index,
                &moved.id,
                Some(&moved),
                &folders,
                &super::super::WorkOwner::new(root.path()),
            )
            .unwrap();
            assert_eq!(folder_count(&index, "").unwrap(), count - 1);
            assert_eq!(folder_count(&index, &target.id).unwrap(), 1);
            assert_eq!(
                serde_json::to_value(window(&index, Some(&target.id), false, None, 20).unwrap())
                    .unwrap(),
                serde_json::json!([moved])
            );
            let work = crate::record_index::take_work();
            assert!(
                work.0 < 150 && work.1 < 40 && work.2 < 200_000,
                "{count}: {work:?}"
            );
            replace(
                &index,
                &moved.id,
                None,
                &folders,
                &super::super::WorkOwner::new(root.path()),
            )
            .unwrap();
            assert_eq!(record_folder(&index, &moved.id).unwrap(), None);
            assert_eq!(folder_count(&index, &target.id).unwrap(), 0);
        }
    }
}
