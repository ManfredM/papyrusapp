use super::*;

fn fixture() -> (tempfile::TempDir, LocalSourceStore, String) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let id = "12345678-0123456789abcdef0123456789abcdef".to_string();
    let dir = root.join(&id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("meta.json"), "{}").unwrap();
    (temp, LocalSourceStore::new(root), id)
}

#[test]
fn ut_pap_061_parking_persists_and_closes_model_resolution() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: parking changes only browser presentation, leaves the
    // opaque id model-resolvable, or a no-op transition churns generation.
    let (temp, store, document_id) = fixture();
    let folder = temp.path().join("attached-folder");
    fs::create_dir(&folder).unwrap();
    let attached = store.add(&document_id, &folder).unwrap();
    let source_id = attached.sources[0].id.clone();
    let generation = attached.generation;

    let parked = store.set_context(&document_id, &source_id, false).unwrap();
    assert_eq!(parked.generation, generation + 1);
    assert!(!parked.sources[0].in_context);
    assert!(store
        .list_model_context(&document_id)
        .unwrap()
        .sources
        .is_empty());
    assert!(matches!(
        store.snapshot_source(&document_id, &source_id),
        Err(SourceError::SourceNotFound)
    ));
    assert_eq!(
        store
            .set_context(&document_id, &source_id, false)
            .unwrap()
            .generation,
        generation + 1
    );
    assert!(matches!(
        store.set_context(&document_id, "unknown-source", true),
        Err(SourceError::SourceNotFound)
    ));
    assert_eq!(
        store.list(&document_id).unwrap().generation,
        generation + 1,
        "an unknown source cannot mutate catalogue generation"
    );

    let reopened = LocalSourceStore::new(temp.path().to_path_buf());
    assert!(!reopened.list(&document_id).unwrap().sources[0].in_context);
    let restored = reopened
        .set_context(&document_id, &source_id, true)
        .unwrap();
    assert_eq!(restored.generation, generation + 2);
    assert_eq!(
        reopened
            .list_model_context(&document_id)
            .unwrap()
            .sources
            .len(),
        1
    );
}

#[test]
fn ut_pap_232_folder_availability_is_a_live_read_only_projection() {
    // CONFORMANCE: REQ-PAP-205 / UT-PAP-232
    // COUNTEREXAMPLE: a deleted folder remains reported as available, a regular
    // file at the same path passes, or probing rewrites the persisted grant.
    let (temp, store, document_id) = fixture();
    let folder = temp.path().join("attached-folder");
    fs::create_dir(&folder).unwrap();
    store.add(&document_id, &folder).unwrap();
    store
        .ingest_managed_bytes(
            &document_id,
            "notes.txt",
            Some("text/plain"),
            "file",
            b"managed",
        )
        .unwrap();
    let persisted_before = fs::read(temp.path().join(&document_id).join("sources.json")).unwrap();

    let projected = serde_json::to_value(store.list_labelled(&document_id).unwrap()).unwrap();
    assert_eq!(projected["sources"][0]["available"], true);
    assert!(projected["sources"][0].get("unavailable_reason").is_none());
    assert!(projected["sources"][1].get("available").is_none());
    assert!(projected["sources"][1].get("unavailable_reason").is_none());
    for kind in ["file", "image", "document"] {
        let mut non_folder = store.list(&document_id).unwrap().sources[1].clone();
        non_folder.kind = kind.into();
        non_folder.path = folder.to_string_lossy().into_owned();
        non_folder.refresh_availability();
        assert_eq!(non_folder.available, None, "{kind} must not be probed");
        assert_eq!(non_folder.unavailable_reason, None);
    }

    fs::remove_dir(&folder).unwrap();
    let projected = serde_json::to_value(store.list_labelled(&document_id).unwrap()).unwrap();
    assert_eq!(projected["sources"][0]["available"], false);
    assert_eq!(
        projected["sources"][0]["unavailable_reason"],
        "folder_missing"
    );

    fs::write(&folder, "not a directory").unwrap();
    let projected = serde_json::to_value(store.list_labelled(&document_id).unwrap()).unwrap();
    assert_eq!(projected["sources"][0]["available"], false);
    fs::remove_file(&folder).unwrap();
    fs::create_dir(&folder).unwrap();
    let projected = serde_json::to_value(store.list_labelled(&document_id).unwrap()).unwrap();
    assert_eq!(projected["sources"][0]["available"], true);
    assert_eq!(
        fs::read(temp.path().join(&document_id).join("sources.json")).unwrap(),
        persisted_before
    );
}

#[test]
fn ut_pap_231_reveal_resolves_only_the_stored_available_folder() {
    // CONFORMANCE: REQ-PAP-204 / UT-PAP-231
    // COUNTEREXAMPLE: reveal accepts a caller path, resolves a managed or
    // document source, or returns a deleted/replaced folder to the Finder adapter.
    let (temp, store, document_id) = fixture();
    let folder = temp.path().join("attached-folder");
    fs::create_dir(&folder).unwrap();
    let state = store.add(&document_id, &folder).unwrap();
    let folder_id = state.sources[0].id.clone();
    let expected = folder.canonicalize().unwrap();
    assert_eq!(
        store.reveal_folder_path(&document_id, &folder_id).unwrap(),
        expected
    );

    store
        .ingest_managed_bytes(
            &document_id,
            "notes.txt",
            Some("text/plain"),
            "file",
            b"managed",
        )
        .unwrap();
    let managed_id = store.list(&document_id).unwrap().sources[1].id.clone();
    assert!(matches!(
        store.reveal_folder_path(&document_id, &managed_id),
        Err(SourceError::InvalidPath(_))
    ));
    assert!(matches!(
        store.reveal_folder_path(&document_id, "missing-source"),
        Err(SourceError::SourceNotFound)
    ));
    assert!(store
        .reveal_folder_path("87654321-fedcba9876543210fedcba9876543210", &folder_id)
        .is_err());

    fs::remove_dir(&folder).unwrap();
    assert!(matches!(
        store.reveal_folder_path(&document_id, &folder_id),
        Err(SourceError::InvalidPath(_))
    ));
    fs::write(&folder, "not a directory").unwrap();
    assert!(matches!(
        store.reveal_folder_path(&document_id, &folder_id),
        Err(SourceError::InvalidPath(_))
    ));
}

/// A library of real document packages, plus the chat that references them
/// (REQ-PAP-153). Written through `DocumentStore` rather than by hand so the
/// tests read exactly the bytes the product writes.
struct Library {
    _temp: tempfile::TempDir,
    documents: crate::store::DocumentStore,
    sources: LocalSourceStore,
    chat: String,
}

fn library() -> Library {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let documents = crate::store::DocumentStore::new(root.clone(), "1234567890ab".into())
        .expect("documents root");
    let chat = documents
        .create("Working document", "plain", "")
        .unwrap()
        .id;
    Library {
        _temp: temp,
        documents,
        sources: LocalSourceStore::new(root),
        chat,
    }
}

impl Library {
    fn add(&self, title: &str, body: &str) -> String {
        let meta = self.documents.create(title, "plain", "").unwrap();
        self.documents
            .update(&meta.id, None, Some(body), "", None)
            .unwrap();
        meta.id
    }

    fn reference(&self, referenced: &str) -> ChatSource {
        let state = self
            .sources
            .reference_document(&self.chat, referenced)
            .expect("reference attaches");
        state.sources.last().expect("one source").clone()
    }

    fn read_lines(&self, source: &ChatSource, start: u64, count: usize) -> ToolAccessResult {
        self.sources.file_read(
            &self.chat,
            &source.id,
            "",
            FileReadRange::Lines { start, count },
        )
    }

    fn search(&self, source_id: Option<&str>, query: &str) -> ToolAccessResult {
        self.search_with(source_id, ask(query))
    }

    fn search_with(
        &self,
        source_id: Option<&str>,
        request: crate::local_search::SearchRequest,
    ) -> ToolAccessResult {
        let limits = crate::local_search::SearchLimits::shipped();
        match source_id {
            Some(source_id) => self
                .sources
                .search_files(&self.chat, source_id, request, &limits),
            None => self
                .sources
                .search_all_sources(&self.chat, request, &limits),
        }
    }

    /// Every match of a cross-source search, as `source:path`, which is the
    /// identity a cursor sequence has to reproduce exactly.
    fn located(access: &ToolAccessResult) -> Vec<String> {
        result_body(access)["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|found| {
                format!(
                    "{}:{}",
                    found["source_id"].as_str().unwrap_or_default(),
                    found["path"].as_str().unwrap_or_default()
                )
            })
            .collect()
    }

    fn discard(&self, id: &str) {
        // Archive-before-delete is the store's lifecycle, not this test's
        // subject; both states are exercised on their own below.
        self.documents.set_archived(id, true, None).unwrap();
        self.documents.delete(id).unwrap();
    }
}

fn ask(query: &str) -> crate::local_search::SearchRequest {
    crate::local_search::SearchRequest {
        relative: String::new(),
        query: Some(query.into()),
        name_pattern: None,
        mode: crate::local_search::MatchMode::Literal,
        context_lines: 0,
        max_results: 50,
        modified_after: None,
        modified_before: None,
        min_size: None,
        max_size: None,
        cursor: None,
        scope: String::new(),
    }
}

fn result_body(access: &ToolAccessResult) -> serde_json::Value {
    serde_json::from_str(&access.result_text)
        .unwrap_or_else(|_| panic!("tool result is JSON: {}", access.result_text))
}

fn model_envelope(access: &ToolAccessResult) -> serde_json::Value {
    serde_json::from_str(access.result_text.trim_start_matches("error: "))
        .unwrap_or_else(|_| panic!("tool result is envelope JSON: {}", access.result_text))
}

/// UT-PAP-164: a referenced document reads as the text its author sees,
/// resolves live at every access, is bounded exactly as a file is, and
/// refuses in a way that names what became of it.
#[test]
fn ut_pap_164_referenced_documents_read_live_bounded_and_refuse_honestly() {
    let library = library();
    let referenced = library.add(
        "Last quarter",
        "<h1>Last quarter</h1><p>The <em>quarterly</em> budget slipped.</p>\
         <script>const hidden = 'never read';</script><p>Signed off in March.</p>",
    );
    let source = library.reference(&referenced);

    // The id is stored; the title is display only.
    assert_eq!(source.kind, "document");
    assert_eq!(source.referenced_document(), Some(referenced.as_str()));
    assert_eq!(source.name, "Last quarter");

    // What is read is the author's text, not the storage envelope.
    let read = library.read_lines(&source, 1, 10);
    let body = result_body(&read);
    let content = body["content"].as_str().unwrap();
    assert_eq!(
        content,
        "Last quarter\nThe quarterly budget slipped.\nSigned off in March."
    );
    assert!(!content.contains("never read"), "script text leaked");
    assert!(!content.contains("<p>"), "markup leaked");
    // The disclosure names the document, and never carries what it read.
    assert_eq!(read.disclosure.path, "Last quarter");
    assert_eq!(read.disclosure.status, "success");
    assert!(!serde_json::to_string(&read.disclosure)
        .unwrap()
        .contains("budget slipped"));

    // DD-097: a reference is a live pointer, so an edit made in the
    // document's own window is what the next read sees.
    library
        .documents
        .update(
            &referenced,
            Some("Last quarter, revised"),
            Some("<p>The budget landed on time after all.</p>"),
            "",
            None,
        )
        .unwrap();
    let after = result_body(&library.read_lines(&source, 1, 10));
    assert_eq!(
        after["content"].as_str().unwrap(),
        "The budget landed on time after all."
    );
    // …and the live title is what the reader and the model are shown.
    assert_eq!(after["path"].as_str().unwrap(), "Last quarter, revised");
    assert_eq!(
        library
            .sources
            .list_labelled(&library.chat)
            .unwrap()
            .sources[0]
            .name,
        "Last quarter, revised"
    );
    // The stored reference itself is undisturbed by the rename.
    assert_eq!(
        library.sources.list(&library.chat).unwrap().sources[0]
            .referenced_document()
            .unwrap(),
        referenced
    );

    // Bounded reads behave exactly as they do for a file, including
    // continuation to exhaustion.
    let long = library.add(
        "Notes",
        &(1..=40)
            .map(|line| format!("<p>note line {line}</p>"))
            .collect::<String>(),
    );
    let long_source = library.reference(&long);
    let page = result_body(&library.read_lines(&long_source, 5, 3));
    assert_eq!(
        page["content"].as_str().unwrap(),
        "note line 5\nnote line 6\nnote line 7\n"
    );
    assert_eq!(page["next_start_line"].as_u64(), Some(8));
    assert_eq!(page["eof"].as_bool(), Some(false));
    let tail = result_body(&library.read_lines(&long_source, 39, 10));
    assert_eq!(tail["eof"].as_bool(), Some(true));
    assert_eq!(
        tail["content"].as_str().unwrap(),
        "note line 39\nnote line 40"
    );
    let head = result_body(&library.sources.file_read(
        &library.chat,
        &long_source.id,
        "",
        FileReadRange::Bytes {
            offset: 0,
            count: 11,
        },
    ));
    assert_eq!(head["content"].as_str().unwrap(), "note line 1");
    assert_eq!(head["next_byte_offset"].as_u64(), Some(11));
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: line_count measures stored HTML rather than the current
    // visible-text projection shared by file_read and search_files.
    let counted = result_body(
        &library
            .sources
            .line_count(&library.chat, &long_source.id, ""),
    );
    assert_eq!(counted["path"], "Notes");
    assert_eq!(counted["line_count"], 40);
    assert_eq!(counted["encoding"], "text");

    // A path that is neither empty nor the title is an argument error, and
    // a reference has no directory to list.
    let wrong = library
        .sources
        .file_read(&library.chat, &long_source.id, "somewhere", unit_read());
    assert!(wrong.result_text.starts_with("error:"));
    assert_eq!(
        wrong.disclosure.detail_code.as_deref(),
        Some("invalid_argument")
    );
    let listed = library
        .sources
        .list_directory(&library.chat, &long_source.id, "");
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-554
    // COUNTEREXAMPLE: argument next collapses to authorized-id advice and
    // the model is not told to use file_read on a referenced document.
    let listed_envelope = model_envelope(&listed);
    assert_eq!(listed_envelope["reason"], "invalid_argument");
    assert!(
        listed_envelope["next"]
            .as_str()
            .unwrap()
            .contains("file_read"),
        "{}",
        listed.result_text
    );

    // Attach-time refusals.
    assert!(matches!(
        library
            .sources
            .reference_document(&library.chat, &library.chat),
        Err(SourceError::ReferenceSelf)
    ));
    assert!(matches!(
        library
            .sources
            .reference_document(&library.chat, "12345678-ffffffffffffffffffffffffffffffff"),
        Err(SourceError::ReferenceMissing)
    ));
    let put_away = library.add("Old plan", "<p>superseded</p>");
    library
        .documents
        .set_archived(&put_away, true, None)
        .unwrap();
    assert!(matches!(
        library.sources.reference_document(&library.chat, &put_away),
        Err(SourceError::ReferenceArchived)
    ));
    // Referencing the same document twice leaves one source.
    let before = library.sources.list(&library.chat).unwrap().sources.len();
    library
        .sources
        .reference_document(&library.chat, &referenced)
        .unwrap();
    assert_eq!(
        library.sources.list(&library.chat).unwrap().sources.len(),
        before
    );

    // Read-only, always. Nothing a chat can call takes a source as an edit
    // target: the editing tools name an element id and an HTML fragment,
    // full stop. Asserted over the advertised specifications rather than
    // over one call, because it is the *absence* of a parameter that keeps
    // the promise, and an absence is only provable across the whole set.
    const EDITORS: [&str; 6] = [
        "replace_element",
        "insert_before",
        "insert_after",
        "append_child",
        "delete_element",
        "replace_document",
    ];
    for spec in crate::authoring::tool_specs() {
        if EDITORS.contains(&spec.name.as_str()) {
            let parameters = spec.parameters.to_string();
            assert!(
                !parameters.contains("source_id"),
                "{} must not accept a source as an edit target",
                spec.name
            );
        }
    }

    // An immutable received document is referenceable, and reading it
    // leaves it byte-identical — the strongest form of the same promise,
    // since those bytes are the ones a signature is checked against.
    // REQ-PAP-347: a received reference's full provenance comes from a real proof.
    let sender = tempfile::tempdir().unwrap();
    let (artifact, _) = crate::portable_references::tests::signed(
        sender.path(),
        "received-original",
        "<p>signed content</p>",
        None,
    );
    let received = library
        .documents
        .import_received(artifact.as_bytes(), "plain", "")
        .unwrap()
        .id;
    let package = library.sources.documents_root.join(&received);
    let before_bytes = fs::read(package.join("document.html")).unwrap();
    let received_source = library.reference(&received);
    assert!(
        result_body(&library.read_lines(&received_source, 1, 5))["content"]
            .as_str()
            .unwrap()
            .contains("signed content")
    );
    assert_eq!(
        fs::read(package.join("document.html")).unwrap(),
        before_bytes,
        "reading a received document must not touch its bytes"
    );

    // DD-100 / honest failure: archiving after the fact refuses by name,
    // and the chat's other sources keep working.
    library
        .documents
        .set_archived(&referenced, true, None)
        .unwrap();
    let refused = library.read_lines(&source, 1, 5);
    assert_eq!(
        refused.disclosure.detail_code.as_deref(),
        Some("reference_archived")
    );
    assert!(!refused.result_text.contains("budget landed"));
    assert!(
        result_body(&library.read_lines(&long_source, 1, 1))["content"]
            .as_str()
            .unwrap()
            .contains("note line 1")
    );

    // A deleted document is refused as missing, never answered from a copy.
    library.discard(&long);
    let gone = library.read_lines(&long_source, 1, 1);
    assert_eq!(
        gone.disclosure.detail_code.as_deref(),
        Some("reference_missing")
    );
    assert!(!gone.result_text.contains("note line"));
    // The refusal still names something the reader recognises.
    assert_eq!(gone.disclosure.path, "Notes");
}

fn unit_read() -> FileReadRange {
    FileReadRange::Lines { start: 1, count: 1 }
}

/// UT-PAP-164 (isolation leg): a reference resolves only within the store's
/// own documents root, which is the active identity's and the only one it
/// holds.
#[test]
fn ut_pap_164_a_reference_cannot_reach_another_identitys_library() {
    let mine = library();
    let theirs = library();
    let foreign = theirs.add("Their private notes", "<p>the sentinel phrase</p>");
    assert!(matches!(
        mine.sources.reference_document(&mine.chat, &foreign),
        Err(SourceError::ReferenceMissing)
    ));
    // Even a reference forged into the stored state resolves to nothing:
    // the join happens against this store's root and no other.
    let ours = mine.add("Mine", "<p>ordinary</p>");
    let source = mine.reference(&ours);
    let path = mine.sources.sources_path(&mine.chat).unwrap();
    let mut state: ChatSources = LocalSourceStore::read_json(&path).unwrap();
    state.sources[0].path = format!("{LIBRARY_PREFIX}{foreign}");
    LocalSourceStore::write_json(&path, &state).unwrap();
    let refused = mine.read_lines(&source, 1, 5);
    assert_eq!(
        refused.disclosure.detail_code.as_deref(),
        Some("reference_missing")
    );
    assert!(!refused.result_text.contains("sentinel phrase"));
}

/// UT-PAP-165: one search covers everything a chat can reach, under one
/// budget and one cursor, naming the source each match came from.
#[test]
fn ut_pap_165_one_search_covers_every_source_of_a_chat() {
    let library = library();
    let folder = tempfile::tempdir().unwrap();
    fs::write(
        folder.path().join("memo.txt"),
        "opening line\nthe sentinel phrase is here\n",
    )
    .unwrap();
    library
        .sources
        .add(&library.chat, folder.path())
        .expect("folder attaches");
    let first = library.reference(&library.add(
        "Report one",
        "<p>intro</p><p>the sentinel phrase appears</p>",
    ));
    let second = library.reference(&library.add(
        "Report two",
        "<p>the sentinel phrase again</p><p>closing</p>",
    ));
    library
        .sources
        .ingest_managed_bytes(
            &library.chat,
            "dropped.txt",
            Some("text/plain"),
            "file",
            b"a dropped file with the sentinel phrase\n",
        )
        .unwrap();
    library
        .sources
        .ingest_managed_bytes(
            &library.chat,
            "shot.png",
            Some("image/png"),
            "image",
            &[0x89, b'P', 0, b'N', b'G', 0, 1, 2],
        )
        .unwrap();

    let across = library.search(None, "sentinel phrase");
    let body = result_body(&across);
    assert!(body.get("source_id").is_none(), "no single id describes it");
    let matches = body["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 4, "folder, two documents, dropped file");
    let sources = matches
        .iter()
        .map(|found| found["source_id"].as_str().unwrap().to_string())
        .collect::<HashSet<_>>();
    assert_eq!(sources.len(), 4, "every match names its own source");
    // The image is passed over as binary rather than searched or silently
    // dropped.
    assert_eq!(body["skipped"]["binary"].as_u64(), Some(1));
    // The disclosure says what was looked in, and carries no matched text.
    let disclosure = across.disclosure.search.clone().unwrap();
    assert_eq!(disclosure.sources, Some(5));
    assert_eq!(disclosure.matches, 4);
    assert!(!serde_json::to_string(&across.disclosure)
        .unwrap()
        .contains("appears"));

    // A named source returns exactly its own subset, in the shape a
    // single-source search has always had.
    let one = result_body(&library.search(Some(&first.id), "sentinel phrase"));
    assert_eq!(one["source_id"].as_str(), Some(first.id.as_str()));
    let single = one["matches"].as_array().unwrap();
    assert_eq!(single.len(), 1);
    assert!(
        single[0].get("source_id").is_none(),
        "a single-source result keeps the shape it shipped with"
    );

    // A cross-source search takes no path: it cannot mean anything across
    // sources of different shapes.
    let with_path = library.search_with(
        None,
        crate::local_search::SearchRequest {
            relative: "somewhere".into(),
            ..ask("sentinel phrase")
        },
    );
    assert_eq!(
        with_path.disclosure.detail_code.as_deref(),
        Some("invalid_argument")
    );

    // One budget for the whole run, not one per source: paging to
    // exhaustion delivers every match exactly once, in order, across
    // source boundaries as well as within one.
    let single_shot = Library::located(&across);
    let mut paged = Vec::new();
    let mut cursor = None;
    loop {
        let page = library.search_with(
            None,
            crate::local_search::SearchRequest {
                max_results: 1,
                cursor: cursor.clone(),
                ..ask("sentinel phrase")
            },
        );
        paged.extend(Library::located(&page));
        match result_body(&page)
            .get("cursor")
            .and_then(|value| value.as_str())
        {
            Some(next) => cursor = Some(next.to_string()),
            None => break,
        }
    }
    assert_eq!(paged, single_shot, "every match once, in order, none lost");

    // A cursor is refused once the set it was produced over changes, rather
    // than silently answering a different question.
    let first_page = library.search_with(
        None,
        crate::local_search::SearchRequest {
            max_results: 1,
            ..ask("sentinel phrase")
        },
    );
    let stale_cursor = result_body(&first_page)["cursor"]
        .as_str()
        .unwrap()
        .to_string();
    library.sources.remove(&library.chat, &second.id).unwrap();
    let refused = library.search_with(
        None,
        crate::local_search::SearchRequest {
            max_results: 1,
            cursor: Some(stale_cursor),
            ..ask("sentinel phrase")
        },
    );
    assert!(refused.result_text.starts_with("error:"));

    // Partial failure: a reference whose document has gone is counted, and
    // every other source still answers.
    let doomed = library.add("Doomed", "<p>the sentinel phrase once more</p>");
    library.reference(&doomed);
    library.discard(&doomed);
    let survivors = result_body(&library.search(None, "sentinel phrase"));
    assert!(survivors["skipped"]["unreadable"].as_u64().unwrap() >= 1);
    assert!(
        survivors["matches"].as_array().unwrap().len() >= 3,
        "the surviving sources still answer"
    );
}

/// UT-PAP-064/071: managed dropped and pasted bytes use opaque storage,
/// survive restart, remain readable/uploadable, and delete independently.
#[test]
fn ut_pap_064_managed_files_are_atomic_portable_and_independent() {
    let (temp, store, document_id) = fixture();
    let first_bytes = b"portable managed context\nsecond line\n";
    let state = store
        .ingest_managed_bytes(
            &document_id,
            "../../report.txt",
            Some("text/plain"),
            "file",
            first_bytes,
        )
        .unwrap();
    let first = state.sources[0].clone();
    assert_eq!(first.kind, "file");
    assert_eq!(first.name, ".._.._report.txt");
    assert!(!first.path.contains("report.txt"));
    assert_eq!(first.size, Some(first_bytes.len() as u64));
    assert_eq!(
        store.managed_content(&document_id, &first.id).unwrap().1,
        first_bytes
    );
    assert!(store
        .file_read(
            &document_id,
            &first.id,
            "",
            FileReadRange::Lines { start: 1, count: 1 },
        )
        .result_text
        .contains("portable managed context"));
    let upload = store
        .prepare_upload(
            &document_id,
            &first.id,
            "",
            &["text/plain".into()],
            false,
            true,
        )
        .unwrap();
    assert_eq!(upload.name, first.name);
    assert_eq!(upload.bytes.as_slice(), first_bytes);

    let second = store
        .ingest_managed_bytes(
            &document_id,
            "report.txt",
            Some("text/plain"),
            "file",
            b"sibling",
        )
        .unwrap()
        .sources
        .into_iter()
        .find(|source| source.id != first.id)
        .unwrap();
    assert_ne!(first.id, second.id);

    let restarted = LocalSourceStore::new(temp.path().to_path_buf());
    assert_eq!(
        restarted
            .managed_content(&document_id, &first.id)
            .unwrap()
            .1,
        first_bytes
    );
    restarted.remove(&document_id, &first.id).unwrap();
    assert!(matches!(
        restarted.managed_content(&document_id, &first.id),
        Err(SourceError::SourceNotFound)
    ));
    assert_eq!(
        restarted
            .managed_content(&document_id, &second.id)
            .unwrap()
            .1,
        b"sibling"
    );
    assert!(!temp
        .path()
        .join(&document_id)
        .join("managed-sources")
        .join(&first.id)
        .exists());
}

/// UT-PAP-072: native download destinations are opaque, document-bound,
/// canonical and single-use.
#[test]
fn ut_pap_072_download_destination_is_scoped_and_single_use() {
    let (temp, store, document_id) = fixture();
    let destination = temp.path().join("downloads");
    fs::create_dir(&destination).unwrap();
    let prompt = store
        .begin_download_destination(&document_id, &destination)
        .unwrap();
    assert_eq!(
        prompt.path,
        destination.canonicalize().unwrap().display().to_string()
    );
    let selected = store
        .take_download_destination(&document_id, &prompt.request_id)
        .unwrap();
    assert_eq!(selected, destination.canonicalize().unwrap());
    assert!(matches!(
        store.take_download_destination(&document_id, &prompt.request_id),
        Err(SourceError::DownloadDestinationNotFound)
    ));

    let prompt = store
        .begin_download_destination(&document_id, &destination)
        .unwrap();
    let other_id = "87654321-fedcba9876543210fedcba9876543210";
    let other_dir = temp.path().join(other_id);
    fs::create_dir_all(&other_dir).unwrap();
    fs::write(other_dir.join("meta.json"), "{}").unwrap();
    assert!(matches!(
        store.take_download_destination(other_id, &prompt.request_id),
        Err(SourceError::DownloadDestinationNotFound)
    ));
    assert!(matches!(
        store.take_download_destination(&document_id, &prompt.request_id),
        Err(SourceError::DownloadDestinationNotFound)
    ));
}

/// UT-PAP-061: chat isolation, revocation, containment and partial reads.
#[test]
fn ut_pap_061_chat_sources_and_partial_reads() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: A line count leaks source text, treats the trailing LF
    // as another empty line, accepts binary NUL input, or escapes/reuses a
    // revoked chat capability.
    let (temp, store, document_id) = fixture();
    let root = temp.path().join("source");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("notes.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    fs::write(root.join("empty.txt"), "").unwrap();
    fs::write(root.join("single.txt"), "one").unwrap();
    fs::write(root.join("crlf.txt"), "one\r\ntwo\r\n").unwrap();
    fs::write(root.join("unterminated.txt"), "one\ntwo").unwrap();
    fs::write(root.join("latin1.txt"), b"caf\xe9\nnotes").unwrap();
    fs::write(root.join("binary.bin"), b"image\0bytes\nmore").unwrap();
    fs::write(root.join("%2e%2e%2fsecret"), "encoded-name").unwrap();
    // A backslash is a separator on Windows, so this name exists only on Unix.
    #[cfg(unix)]
    fs::write(root.join("..\\outside"), "backslash-name").unwrap();
    fs::write(root.join("．．"), "lookalike-name").unwrap();
    let mut large = vec![b'x'; MAX_READ_BYTES * 2];
    large.extend_from_slice(b"tail");
    fs::write(root.join("larger-than-a-read.bin"), large).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();

    let cancelled = store
        .begin_folder_selection(
            &document_id,
            &root,
            &crate::local_search::SearchLimits::shipped(),
        )
        .unwrap();
    assert!(store.list(&document_id).unwrap().sources.is_empty());
    assert!(store
        .decide_folder_selection(
            &document_id,
            &cancelled.request_id,
            FolderSelectionDecision::Cancel,
        )
        .unwrap()
        .sources
        .is_empty());
    assert!(matches!(
        store.decide_folder_selection(
            &document_id,
            &cancelled.request_id,
            FolderSelectionDecision::Allow,
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));

    let allowed = store
        .begin_folder_selection(
            &document_id,
            &root,
            &crate::local_search::SearchLimits::shipped(),
        )
        .unwrap();
    let state = store
        .decide_folder_selection(
            &document_id,
            &allowed.request_id,
            FolderSelectionDecision::Allow,
        )
        .unwrap();
    assert_eq!(state.sources.len(), 1);

    let other_document = "87654321-fedcba9876543210fedcba9876543210";
    let other_dir = temp.path().join(other_document);
    fs::create_dir_all(&other_dir).unwrap();
    fs::write(other_dir.join("meta.json"), "{}").unwrap();
    let mismatched = store
        .begin_folder_selection(
            &document_id,
            &outside,
            &crate::local_search::SearchLimits::shipped(),
        )
        .unwrap();
    assert!(matches!(
        store.decide_folder_selection(
            other_document,
            &mismatched.request_id,
            FolderSelectionDecision::Allow,
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));
    assert_eq!(store.list(&document_id).unwrap().sources.len(), 1);

    let expired = store
        .begin_folder_selection(
            &document_id,
            &outside,
            &crate::local_search::SearchLimits::shipped(),
        )
        .unwrap();
    store
        .pending_folder_selections
        .lock()
        .unwrap()
        .get_mut(&expired.request_id)
        .unwrap()
        .created_at = Instant::now() - FOLDER_SELECTION_TTL - Duration::from_secs(1);
    assert!(matches!(
        store.decide_folder_selection(
            &document_id,
            &expired.request_id,
            FolderSelectionDecision::Allow,
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));
    assert_eq!(store.list(&document_id).unwrap().sources.len(), 1);

    let state = store.add(&document_id, &root).unwrap();
    let source = state.sources[0].clone();
    assert_eq!(store.add(&document_id, &root).unwrap().sources.len(), 1);
    let reopened = LocalSourceStore::new(temp.path().to_path_buf());
    assert_eq!(reopened.list(&document_id).unwrap().sources, state.sources);

    let upload = store
        .prepare_upload(
            &document_id,
            &source.id,
            "notes.txt",
            &["text/plain".into()],
            true,
            true,
        )
        .expect("configured regular file can be snapshotted for upload");
    assert_eq!(upload.mime_type, "text/plain");
    assert_eq!(upload.bytes.as_slice(), b"one\ntwo\nthree\nfour\n");
    assert!(store
        .prepare_upload(
            &document_id,
            &source.id,
            "../outside/secret.txt",
            &["text/plain".into()],
            true,
            true,
        )
        .is_err());

    for (path, expected) in [
        ("empty.txt", 0),
        ("single.txt", 1),
        ("notes.txt", 4),
        ("crlf.txt", 2),
        ("unterminated.txt", 2),
        ("latin1.txt", 2),
    ] {
        let counted = store.line_count(&document_id, &source.id, path);
        let body: serde_json::Value = serde_json::from_str(&counted.result_text).unwrap();
        let mut keys = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["encoding", "line_count", "path"],
            "line_count must not return source content or extra metadata"
        );
        assert_eq!(body["line_count"], expected, "wrong count for {path}");
        assert_eq!(body["encoding"], "text");
        assert_eq!(counted.disclosure.operation, "line_count");
        let disclosure = serde_json::to_string(&counted.disclosure).unwrap();
        assert!(!disclosure.contains("one"));
        assert!(serde_json::to_value(&counted.disclosure)
            .unwrap()
            .get("content")
            .is_none());
    }
    let binary = store.line_count(&document_id, &source.id, "binary.bin");
    assert!(binary.result_text.starts_with("error:"));
    assert_eq!(binary.disclosure.status, "refused");
    let escaped = store.line_count(&document_id, &source.id, "../outside/secret.txt");
    assert!(escaped.result_text.starts_with("error:"));
    assert!(!escaped.result_text.contains("secret"));
    let managed = store
        .ingest_managed_bytes(
            &document_id,
            "managed.txt",
            Some("text/plain"),
            "file",
            b"one\ntwo",
        )
        .unwrap()
        .sources
        .into_iter()
        .find(|candidate| candidate.name == "managed.txt")
        .unwrap();
    let managed_count = result_body(&store.line_count(&document_id, &managed.id, ""));
    assert_eq!(managed_count["path"], "managed.txt");
    assert_eq!(managed_count["line_count"], 2);
    assert!(store
        .prepare_upload(
            &document_id,
            &source.id,
            "notes.txt",
            &["application/pdf".into()],
            true,
            true,
        )
        .is_err());

    let lines = store.file_read(
        &document_id,
        &source.id,
        "notes.txt",
        FileReadRange::Lines { start: 2, count: 2 },
    );
    assert!(lines.result_text.contains("two\\nthree\\n"));
    assert_eq!(lines.disclosure.actual.as_deref(), Some("lines 2–3"));
    assert!(!serde_json::to_string(&lines.disclosure)
        .unwrap()
        .contains("two"));

    let bytes = store.file_read(
        &document_id,
        &source.id,
        "notes.txt",
        FileReadRange::Bytes {
            offset: 4,
            count: 3,
        },
    );
    assert!(bytes.result_text.contains("two"));
    assert_eq!(bytes.disclosure.actual.as_deref(), Some("bytes 4–6"));
    let tail = store.file_read(
        &document_id,
        &source.id,
        "larger-than-a-read.bin",
        FileReadRange::Bytes {
            offset: (MAX_READ_BYTES * 2) as u64,
            count: 4,
        },
    );
    assert!(tail.result_text.contains("tail"));
    assert!(store
        .file_read(
            &document_id,
            &source.id,
            "notes.txt",
            FileReadRange::Bytes {
                offset: 0,
                count: MAX_READ_BYTES + 1,
            },
        )
        .result_text
        .starts_with("error:"));

    for attempted in [
        outside.join("secret.txt").to_string_lossy().to_string(),
        "../outside/secret.txt".into(),
        "nested/../../outside/secret.txt".into(),
        "notes.txt\0ignored".into(),
    ] {
        let refused = store.file_read(
            &document_id,
            &source.id,
            &attempted,
            FileReadRange::Bytes {
                offset: 0,
                count: 32,
            },
        );
        assert!(refused.result_text.starts_with("error:"));
        assert!(!refused.result_text.contains("secret"));
    }
    let injected_id = store.file_read(
        &document_id,
        "../outside",
        "secret.txt",
        FileReadRange::Bytes {
            offset: 0,
            count: 32,
        },
    );
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: an injected source id leaks the outside sentinel or
    // leaves the human record without "source is not attached to this chat".
    assert_eq!(
        injected_id.disclosure.detail.as_deref(),
        Some("source is not attached to this chat")
    );
    assert_eq!(
        injected_id.disclosure.detail_code.as_deref(),
        Some("source_not_attached")
    );
    assert_eq!(
        model_envelope(&injected_id)["reason"],
        "source_not_attached"
    );
    assert!(!injected_id.result_text.contains("secret"));

    let literal_names: &[(&str, &str)] = &[
        ("%2e%2e%2fsecret", "encoded-name"),
        #[cfg(unix)]
        ("..\\outside", "backslash-name"),
        ("．．", "lookalike-name"),
    ];
    // On Windows the backslash separates, so the same request leaves the folder.
    #[cfg(windows)]
    assert_eq!(
        store
            .file_read(
                &document_id,
                &source.id,
                "..\\outside",
                FileReadRange::Bytes {
                    offset: 0,
                    count: 32
                },
            )
            .disclosure
            .detail_code
            .as_deref(),
        Some("invalid_path")
    );
    for &(literal_name, expected) in literal_names {
        let literal = store.file_read(
            &document_id,
            &source.id,
            literal_name,
            FileReadRange::Bytes {
                offset: 0,
                count: 32,
            },
        );
        assert!(literal.result_text.contains(expected));
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("notes.txt"), root.join("inside-link")).unwrap();
        let inside_link = store.file_read(
            &document_id,
            &source.id,
            "inside-link",
            FileReadRange::Bytes {
                offset: 0,
                count: 8,
            },
        );
        assert!(inside_link.result_text.contains("requires user approval"));
        assert!(inside_link.result_text.contains("inside-link"));
        assert!(inside_link.result_text.contains("notes.txt"));
        assert!(store
            .line_count(&document_id, &source.id, "inside-link")
            .result_text
            .contains("requires user approval"));

        let encounter = store
            .symlink_consent_required(&document_id, &source.id, "inside-link")
            .unwrap()
            .expect("inside link needs consent");
        let (prompt, receiver) = store.begin_symlink_consent(&document_id, encounter);
        store
            .decide_symlink_consent(
                &document_id,
                &prompt.request_id,
                SymlinkConsentDecision::Once,
            )
            .unwrap();
        assert_eq!(
            receiver.blocking_recv().unwrap(),
            SymlinkConsentDecision::Once
        );
        assert!(store
            .file_read(
                &document_id,
                &source.id,
                "inside-link",
                FileReadRange::Bytes {
                    offset: 0,
                    count: 3
                },
            )
            .result_text
            .contains("one"));
        assert!(store
            .line_count(&document_id, &source.id, "inside-link")
            .result_text
            .contains("requires user approval"));
        assert!(store
            .file_read(
                &document_id,
                &source.id,
                "inside-link",
                FileReadRange::Bytes {
                    offset: 0,
                    count: 3
                },
            )
            .result_text
            .contains("requires user approval"));

        let encounter = store
            .symlink_consent_required(&document_id, &source.id, "inside-link")
            .unwrap()
            .expect("inside link needs persistent consent");
        let (prompt, receiver) = store.begin_symlink_consent(&document_id, encounter);
        store
            .decide_symlink_consent(
                &document_id,
                &prompt.request_id,
                SymlinkConsentDecision::Always,
            )
            .unwrap();
        assert_eq!(
            receiver.blocking_recv().unwrap(),
            SymlinkConsentDecision::Always
        );
        assert!(store
            .file_read(
                &document_id,
                &source.id,
                "inside-link",
                FileReadRange::Bytes {
                    offset: 0,
                    count: 3
                },
            )
            .result_text
            .contains("one"));
        assert_eq!(
            result_body(&store.line_count(&document_id, &source.id, "inside-link"))["line_count"],
            4
        );
        let restarted = LocalSourceStore::new(temp.path().to_path_buf());
        assert!(restarted
            .file_read(
                &document_id,
                &source.id,
                "inside-link",
                FileReadRange::Bytes {
                    offset: 0,
                    count: 3
                },
            )
            .result_text
            .contains("one"));

        fs::remove_file(root.join("inside-link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("inside-link")).unwrap();
        assert!(store
            .symlink_consent_required(&document_id, &source.id, "inside-link")
            .unwrap()
            .is_some());
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        let encounter = store
            .symlink_consent_required(&document_id, &source.id, "escape")
            .unwrap()
            .expect("outside directory link needs consent");
        let (prompt, receiver) = store.begin_symlink_consent(&document_id, encounter);
        store
            .decide_symlink_consent(
                &document_id,
                &prompt.request_id,
                SymlinkConsentDecision::Deny,
            )
            .unwrap();
        assert_eq!(
            receiver.blocking_recv().unwrap(),
            SymlinkConsentDecision::Deny
        );
        assert!(store
            .symlink_consent_required(&document_id, &source.id, "escape")
            .unwrap()
            .is_some());
    }
    store.remove(&document_id, &source.id).unwrap();
    let revoked_count = store.line_count(&document_id, &source.id, "notes.txt");
    assert_eq!(
        revoked_count.disclosure.detail.as_deref(),
        Some("source is not attached to this chat")
    );
    assert_eq!(
        model_envelope(&revoked_count)["reason"],
        "source_not_attached"
    );
    let revoked_read = store.file_read(
        &document_id,
        &source.id,
        "notes.txt",
        FileReadRange::Lines { start: 1, count: 1 },
    );
    assert_eq!(
        revoked_read.disclosure.detail.as_deref(),
        Some("source is not attached to this chat")
    );
    assert_eq!(
        model_envelope(&revoked_read)["reason"],
        "source_not_attached"
    );
    let disclosures = store.disclosures(&document_id).unwrap();
    assert!(disclosures.len() >= 13);

    let other_id = "87654321-fedcba9876543210fedcba9876543210";
    let other_dir = temp.path().join(other_id);
    fs::create_dir_all(&other_dir).unwrap();
    fs::write(other_dir.join("meta.json"), "{}").unwrap();
    assert!(store.list(other_id).unwrap().sources.is_empty());
}

/// UT-PAP-163: search only answers inside a live capability of this chat,
/// and its permanent record never carries what it found.
#[test]
fn ut_pap_163_search_is_confined_revocable_and_content_free() {
    let (temp, store, document_id) = fixture();
    let root = temp.path().join("attached");
    fs::create_dir_all(root.join("inner")).unwrap();
    fs::write(
        root.join("inner/notes.md"),
        "alpha\nthe SENTINEL-VALUE line\n",
    )
    .unwrap();
    let outside = temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "SENTINEL-VALUE outside\n").unwrap();
    let source = store.add(&document_id, &root).unwrap().sources[0].clone();

    let ask = |relative: &str, query: &str| crate::local_search::SearchRequest {
        relative: relative.into(),
        query: Some(query.into()),
        name_pattern: None,
        mode: crate::local_search::MatchMode::Literal,
        context_lines: 1,
        max_results: 10,
        modified_after: None,
        modified_before: None,
        min_size: None,
        max_size: None,
        cursor: None,
        scope: String::new(),
    };
    let limits = crate::local_search::SearchLimits::shipped();

    let found = store.search_files(&document_id, &source.id, ask("", "SENTINEL-VALUE"), &limits);
    assert_eq!(found.disclosure.status, "success");
    assert!(
        found.result_text.contains("inner/notes.md"),
        "the model receives the match: {}",
        found.result_text
    );
    // The record says what was looked for and how much was found, in
    // structured values the browser translates — and carries no content.
    let record = found.disclosure.search.clone().expect("a search summary");
    assert_eq!(record.scope, "text");
    assert_eq!(record.mode, "literal");
    assert_eq!(record.pattern, "SENTINEL-VALUE");
    assert_eq!(record.matches, 1);
    assert_eq!(record.files, 1);
    let serialized = serde_json::to_string(&found.disclosure).unwrap();
    assert!(
        !serialized.contains("the SENTINEL-VALUE line"),
        "no matched line may reach the disclosure: {serialized}"
    );
    assert!(
        !serialized.contains("alpha"),
        "no context line either: {serialized}"
    );

    // Traversal is refused exactly as for the other local tools.
    for escape in ["/etc", "../outside", "inner/../../outside"] {
        let refused = store.search_files(
            &document_id,
            &source.id,
            ask(escape, "SENTINEL-VALUE"),
            &limits,
        );
        assert_eq!(
            refused.disclosure.status, "refused",
            "{escape} must be refused"
        );
        assert!(
            !refused.result_text.contains("outside"),
            "{escape} leaked a result: {}",
            refused.result_text
        );
    }

    // A refusal still tells the reader what was attempted.
    let bad = store.search_files(
        &document_id,
        &source.id,
        crate::local_search::SearchRequest {
            query: None,
            ..ask("", "unused")
        },
        &limits,
    );
    assert_eq!(bad.disclosure.status, "refused");
    assert!(
        bad.disclosure.search.is_some(),
        "the attempt is still recorded"
    );

    // Revoking the folder ends access.
    store.remove(&document_id, &source.id).unwrap();
    let revoked = store.search_files(&document_id, &source.id, ask("", "SENTINEL-VALUE"), &limits);
    assert_eq!(revoked.disclosure.status, "refused");
    assert!(!revoked.result_text.contains("notes.md"));
}

/// UT-PAP-093 (issue #285): a refused access says *why* in a form the
/// reader's own language can be written from, and a record from before
/// this existed still loads and still reads.
#[test]
fn ut_pap_093_refusals_carry_a_localizable_code_beside_the_english() {
    let (temp, store, document_id) = fixture();
    let root = temp.path().join("attached");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("notes.md"), "text\n").unwrap();
    let source = store.add(&document_id, &root).unwrap().sources[0].clone();

    // Each of the three local tools, refused, records code and English.
    let listed = store.list_directory(&document_id, "not-a-source", "");
    assert_eq!(listed.disclosure.status, "refused");
    assert_eq!(
        listed.disclosure.detail_code.as_deref(),
        Some("source_not_attached")
    );
    assert_eq!(
        listed.disclosure.detail.as_deref(),
        Some("source is not attached to this chat"),
        "the English stays the durable record and the fallback"
    );
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-554
    // COUNTEREXAMPLE: the model sees only a folder sentence, or the envelope
    // omits reason/retryable/refresh_scope/next.
    let envelope: serde_json::Value =
        serde_json::from_str(listed.result_text.trim_start_matches("error: ")).unwrap();
    assert_eq!(envelope["v"], 1);
    assert_eq!(envelope["reason"], "source_not_attached");
    assert_eq!(envelope["retryable"], true);
    assert_eq!(envelope["refresh_scope"], true);
    assert!(envelope["authorized"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| { value.as_str() == Some(source.id.as_str()) }));
    assert!(
        envelope["next"].as_str().unwrap().contains("authorized"),
        "retryable next steps name the authorized list, not out-of-scope sources"
    );

    let read = store.file_read(
        &document_id,
        &source.id,
        "../escape",
        FileReadRange::Bytes {
            offset: 0,
            count: 8,
        },
    );
    assert_eq!(read.disclosure.status, "refused");
    assert_eq!(read.disclosure.detail_code.as_deref(), Some("invalid_path"));

    let searched = store.search_files(
        &document_id,
        &source.id,
        crate::local_search::SearchRequest {
            relative: String::new(),
            query: None,
            name_pattern: None,
            mode: crate::local_search::MatchMode::Literal,
            context_lines: 1,
            max_results: 5,
            modified_after: None,
            modified_before: None,
            min_size: None,
            max_size: None,
            cursor: None,
            scope: String::new(),
        },
        &crate::local_search::SearchLimits::shipped(),
    );
    assert_eq!(searched.disclosure.status, "refused");
    assert_eq!(
        searched.disclosure.detail_code.as_deref(),
        Some("search_argument")
    );

    // A success carries no refusal wording at all.
    let ok = store.list_directory(&document_id, &source.id, "");
    assert_eq!(ok.disclosure.status, "success");
    assert_eq!(ok.disclosure.detail_code, None);

    // Every variant reaches a distinct, well-formed code.
    let codes = [
        SourceError::InvalidDocument.code(),
        SourceError::DocumentNotFound.code(),
        SourceError::SourceNotFound.code(),
        SourceError::InvalidPath(String::new()).code(),
        SourceError::InvalidRange(String::new()).code(),
        SourceError::Search(String::new()).code(),
        SourceError::Argument(String::new()).code(),
        SourceError::SymlinkDeclined.code(),
        SourceError::SymlinkUnanswered.code(),
        SourceError::ConsentNotFound.code(),
        SourceError::FolderSelectionNotFound.code(),
        SourceError::DownloadDestinationNotFound.code(),
        SourceError::ExportOfferNotFound.code(),
        SourceError::Revoked.code(),
        SourceError::Corrupt(String::new()).code(),
        SourceError::Picker(String::new()).code(),
    ];
    let unique: HashSet<&str> = codes.iter().copied().collect();
    assert_eq!(unique.len(), codes.len(), "two conditions share one code");
    assert!(
        codes.iter().all(
            |code| !code.is_empty() && code.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        ),
        "codes are stable lowercase identifiers: {codes:?}"
    );

    // A record written before the field existed loads with None and does
    // not gain one on the way out.
    let earlier = r#"[{"id":"a","timestamp":"2026-01-01T00:00:00Z","operation":"file_read","path":"/x","status":"refused","detail":"source is not attached to this chat"}]"#;
    let loaded: Vec<SourceAccessDisclosure> = serde_json::from_str(earlier).unwrap();
    assert_eq!(loaded[0].detail_code, None);
    assert_eq!(
        loaded[0].detail.as_deref(),
        Some("source is not attached to this chat"),
        "and still reads exactly as it did"
    );
    assert!(
        !serde_json::to_string(&loaded)
            .unwrap()
            .contains("detail_code"),
        "no field is invented on a record that never had one"
    );
}

/// A `data:` URI guaranteed past the placeholder threshold — a valid
/// base64 alphabet, no decodable picture needed for these legs.
fn big_uri(seed: char) -> String {
    format!("data:image/png;base64,{}", seed.to_string().repeat(2000))
}

/// UT-PAP-197 (traces to DET-PAP-156), store leg: the reference outline
/// names the design, says when a document is self-styled, bridges to the
/// projection's lines, shows image handles — and only ever reads.
#[test]
fn ut_pap_197_reference_outline_names_design_bridges_lines_and_reads_only() {
    let library = library();
    let uri = big_uri('A');
    let body = format!(
        "<h1>Styled</h1><p>The budget is late.</p>\
         <figure class=\"pap-figure\"><img src=\"{uri}\" alt=\"a chart\"></figure>"
    );
    let referenced = library.add("Styled doc", &body);
    let source = library.reference(&referenced);
    let stored_before = library
        .documents
        .read(&referenced)
        .expect("referenced reads");

    let outline = library.sources.reference_outline(&library.chat, &source.id);
    let text = &outline.result_text;
    // The header names the document and its design ("plain" from `add`).
    assert!(
        text.contains("\"Styled doc\" uses design 'plain'"),
        "{text}"
    );
    assert!(!text.contains("self-styled"), "a designed document is not");
    // The line numbers are the projection's own.
    let projection = crate::document_text::body_text(&body);
    let lines: Vec<&str> = projection.split('\n').collect();
    assert_eq!(lines[1], "The budget is late.");
    assert!(text.contains("<p> [line 2] The budget is late."), "{text}");
    // The image rides as its handle, never its payload.
    assert!(text.contains(&format!(
        "papyrus-image:{}",
        crate::doc_images::handle_of(&uri)
    )));
    assert!(
        !text.contains(";base64,"),
        "payload leaked into the outline"
    );
    // Disclosed, content-free, and read-only.
    assert_eq!(outline.disclosure.operation, "reference_outline");
    assert_eq!(outline.disclosure.status, "success");
    assert!(!serde_json::to_string(&outline.disclosure)
        .unwrap()
        .contains("budget"));
    let stored_after = library.documents.read(&referenced).expect("still reads");
    assert_eq!(
        stored_before.body_html, stored_after.body_html,
        "the reference is untouched"
    );

    // A self-styled reference says so in the header.
    let imported = library.add(
        "Imported doc",
        "<style data-papyrus-imported>body { color: red }</style><p>Own look.</p>",
    );
    let source = library.reference(&imported);
    let outline = library.sources.reference_outline(&library.chat, &source.id);
    assert!(
        outline.result_text.contains("self-styled"),
        "{}",
        outline.result_text
    );

    // A non-reference source refuses naming the rule, disclosed as refusal.
    let folder = tempfile::tempdir().unwrap();
    crate::library_fs::write(folder.path().join("a.txt"), "x").unwrap();
    let folder_source = library
        .sources
        .add(&library.chat, folder.path())
        .unwrap()
        .sources
        .into_iter()
        .find(|s| s.kind == "folder")
        .unwrap();
    let refused = library
        .sources
        .reference_outline(&library.chat, &folder_source.id);
    assert!(refused.result_text.starts_with("error:"));
    assert_eq!(refused.disclosure.status, "refused");
}

/// UT-PAP-198 (traces to DET-PAP-156), read leg: the element read returns
/// exact markup with placeholders standing in for every payload — the
/// `<style>` case included — and the live bodies feed the widened map.
#[test]
fn ut_pap_198_reference_element_rides_placeholders_and_bodies_are_live() {
    let library = library();
    let img_uri = big_uri('B');
    let css_uri = big_uri('C');
    let body = format!(
        "<figure class=\"pap-figure\"><img src=\"{img_uri}\" alt=\"a chart\"></figure>\
         <style data-papyrus-imported>.hero {{ background: url({css_uri}) }}</style>"
    );
    let referenced = library.add("Imported styled", &body);
    let source = library.reference(&referenced);

    // Ids come from the reference outline; the figure is p1.
    let read = library
        .sources
        .reference_element(&library.chat, &source.id, "p1");
    assert!(read.result_text.contains("class=\"pap-figure\""));
    assert!(read.result_text.contains(&format!(
        "papyrus-image:{}",
        crate::doc_images::handle_of(&img_uri)
    )));
    assert!(!read.result_text.contains(";base64,"), "payload leaked");
    assert!(!read.result_text.contains("data-pid"), "annotations leaked");
    assert_eq!(read.disclosure.operation, "reference_element");

    // The <style> element reads the same way — the #303 CSS case.
    let style = library
        .sources
        .reference_element(&library.chat, &source.id, "p3");
    assert!(style.result_text.contains(&format!(
        "papyrus-image:{}",
        crate::doc_images::handle_of(&css_uri)
    )));
    assert!(!style.result_text.contains(";base64,"));

    // An unknown id refuses through the toolset's own error.
    let missing = library
        .sources
        .reference_element(&library.chat, &source.id, "p99");
    // CONFORMANCE: REQ-PAP-307 / UT-PAP-554
    // COUNTEREXAMPLE: argument next drops the attempted element id so the
    // model cannot correct the call.
    let missing_envelope = model_envelope(&missing);
    assert_eq!(missing_envelope["reason"], "invalid_argument");
    assert!(
        missing_envelope["next"].as_str().unwrap().contains("p99"),
        "{}",
        missing.result_text
    );

    // The widened-map feed is the live body; an archived reference
    // contributes nothing.
    let bodies = library.sources.referenced_bodies(&library.chat);
    assert!(bodies.iter().any(|b| b.contains(&img_uri)));
    library
        .documents
        .set_archived(&referenced, true, None)
        .unwrap();
    assert!(
        library.sources.referenced_bodies(&library.chat).is_empty(),
        "an archived reference feeds nothing"
    );
    // …and the formatting reads refuse it honestly.
    let refused = library.sources.reference_outline(&library.chat, &source.id);
    assert!(refused.result_text.starts_with("error:"));

    // The design map names each live reference's design.
    library
        .documents
        .set_archived(&referenced, false, None)
        .unwrap();
    let designs = library.sources.reference_designs(&library.chat);
    assert_eq!(designs.get(&source.id).map(String::as_str), Some("plain"));
}

#[test]
fn ut_pap_628_parking_labels_do_not_require_referenced_payload() {
    // CONFORMANCE: REQ-PAP-346 / UT-PAP-628
    // COUNTEREXAMPLE: refreshing a context chip downloads the referenced HTML
    // merely to show its title, or eviction forces a stale title while dragging.
    let library = library();
    let referenced = library.add("Original label", "<p>large referenced content</p>");
    let source = library.reference(&referenced);
    library
        .documents
        .update(&referenced, Some("Current label"), None, "", None)
        .unwrap();
    let html = library._temp.path().join(&referenced).join("document.html");
    fs::remove_file(&html).unwrap();
    let before = library.sources.list(&library.chat).unwrap();
    for (offset, active) in [(1, false), (2, true)] {
        let projected = library
            .sources
            .set_context(&library.chat, &source.id, active)
            .unwrap();
        assert_eq!(projected.generation, before.generation + offset);
        let mut expected = source.clone();
        expected.name = "Current label".into();
        expected.in_context = active;
        assert_eq!(projected.sources, vec![expected]);
        assert!(!html.exists(), "label projection hydrated content");
    }
    assert_eq!(
        library
            .sources
            .reference_designs(&library.chat)
            .get(&source.id)
            .map(String::as_str),
        Some("plain")
    );
    assert!(library.sources.referenced_package(&referenced).is_err());
    fs::remove_file(library._temp.path().join(&referenced).join("meta.json")).unwrap();
    let projected = library.sources.list_labelled(&library.chat).unwrap();
    assert_eq!(projected.sources[0].name, "Original label");
    assert!(!html.exists());
}

#[test]
fn ut_pap_870_disk_file_sources() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-870
    // COUNTEREXAMPLE: choosing a file makes its folder readable, a sibling file
    // is read through it, a link replacing the file is followed, half a
    // selection is attached, or the model listing carries the file's path.
    let (temp, store, document_id) = fixture();
    let limits = crate::local_search::SearchLimits::shipped();
    let parent = temp.path().join("chosen");
    let folder = temp.path().join("chosen-folder");
    fs::create_dir_all(&parent).unwrap();
    fs::create_dir_all(&folder).unwrap();
    let file = parent.join("notes.txt");
    let other = parent.join("other.txt");
    fs::write(&file, "one\ntwo needle\nthree\n").unwrap();
    fs::write(&other, "sibling secret\n").unwrap();
    fs::write(parent.join("third.txt"), "third\n").unwrap();
    let item = |path: &Path, kind| ChosenItem {
        path: path.to_path_buf(),
        kind,
    };

    // A selection is pending and grants nothing until it is allowed.
    let cancelled = store
        .begin_source_selection(
            &document_id,
            &[
                item(&folder, ChosenKind::Directory),
                item(&file, ChosenKind::File),
            ],
            &limits,
        )
        .unwrap();
    let kinds: Vec<_> = cancelled.items.iter().map(|item| item.kind).collect();
    assert_eq!(kinds, ["folder", "file"]);
    assert_eq!(cancelled.items[1].name, "notes.txt");
    assert!(cancelled.items[0].measured.is_some());
    assert!(cancelled.items[1].measured.is_none());
    assert!(store.list(&document_id).unwrap().sources.is_empty());
    store
        .decide_folder_selection(
            &document_id,
            &cancelled.request_id,
            FolderSelectionDecision::Cancel,
        )
        .unwrap();
    assert!(store.list(&document_id).unwrap().sources.is_empty());
    assert!(matches!(
        store.decide_folder_selection(
            &document_id,
            &cancelled.request_id,
            FolderSelectionDecision::Allow
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));
    let other_document = "87654321-fedcba9876543210fedcba9876543210";
    fs::create_dir_all(temp.path().join(other_document)).unwrap();
    fs::write(temp.path().join(other_document).join("meta.json"), "{}").unwrap();
    let foreign = store
        .begin_source_selection(&document_id, &[item(&file, ChosenKind::File)], &limits)
        .unwrap();
    assert!(matches!(
        store.decide_folder_selection(
            other_document,
            &foreign.request_id,
            FolderSelectionDecision::Allow
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));
    let expired = store
        .begin_source_selection(&document_id, &[item(&file, ChosenKind::File)], &limits)
        .unwrap();
    store
        .pending_folder_selections
        .lock()
        .unwrap()
        .get_mut(&expired.request_id)
        .unwrap()
        .created_at -= FOLDER_SELECTION_TTL;
    assert!(matches!(
        store.decide_folder_selection(
            &document_id,
            &expired.request_id,
            FolderSelectionDecision::Allow
        ),
        Err(SourceError::FolderSelectionNotFound)
    ));
    // A chooser kind that no longer matches the disk is refused before asking.
    assert!(store
        .begin_source_selection(&document_id, &[item(&folder, ChosenKind::File)], &limits)
        .is_err());

    // Allowing attaches the whole selection in one generation step.
    let before = store.list(&document_id).unwrap().generation;
    let allowed = store
        .begin_source_selection(
            &document_id,
            &[
                item(&folder, ChosenKind::Directory),
                item(&file, ChosenKind::File),
            ],
            &limits,
        )
        .unwrap();
    let state = store
        .decide_folder_selection(
            &document_id,
            &allowed.request_id,
            FolderSelectionDecision::Allow,
        )
        .unwrap();
    assert_eq!(state.generation, before + 1);
    assert_eq!(state.sources.len(), 2);
    let source = state.sources[1].clone();
    assert_eq!(source.kind, "disk_file");
    assert_eq!(source.origin.as_deref(), Some("disk"));
    assert_eq!(source.name, "notes.txt");
    assert_eq!(source.path, file.canonicalize().unwrap().to_string_lossy());
    assert_eq!(source.available, Some(true));
    // Choosing the same file again leaves the catalogue as it was.
    let again = store
        .begin_source_selection(&document_id, &[item(&file, ChosenKind::File)], &limits)
        .unwrap();
    let unchanged = store
        .decide_folder_selection(
            &document_id,
            &again.request_id,
            FolderSelectionDecision::Allow,
        )
        .unwrap();
    assert_eq!(unchanged.generation, state.generation);
    assert_eq!(unchanged.sources.len(), 2);

    // The file reads, counts and searches by an empty path or its name only.
    for path in ["", "notes.txt"] {
        let read = store.file_read(
            &document_id,
            &source.id,
            path,
            FileReadRange::Lines { start: 2, count: 1 },
        );
        assert!(
            read.result_text.contains("two needle"),
            "{}",
            read.result_text
        );
        assert!(!read.result_text.contains(&*parent.to_string_lossy()));
        assert_eq!(read.disclosure.status, "success");
        assert_eq!(read.disclosure.path, source.path);
        assert!(!serde_json::to_string(&read.disclosure)
            .unwrap()
            .contains("needle"));
    }
    let bytes = store.file_read(
        &document_id,
        &source.id,
        "",
        FileReadRange::Bytes {
            offset: 0,
            count: 3,
        },
    );
    assert!(bytes.result_text.contains("one"));
    assert_eq!(bytes.disclosure.requested.as_deref(), Some("bytes 0–2"));
    assert_eq!(bytes.disclosure.actual.as_deref(), Some("bytes 0–2"));
    let counted = result_body(&store.line_count(&document_id, &source.id, ""));
    assert_eq!(counted["path"], "notes.txt");
    assert_eq!(counted["line_count"], 3);
    let found = result_body(&store.search_files(&document_id, &source.id, ask("needle"), &limits));
    assert_eq!(found["matches"].as_array().unwrap().len(), 1, "{found}");
    let everywhere = store.search_all_sources(&document_id, ask("sibling"), &limits);
    assert!(!everywhere.result_text.contains("sibling secret"));
    for path in [
        "other.txt",
        "../other.txt",
        "/etc/hosts",
        &*other.to_string_lossy(),
    ] {
        let refused = store.file_read(
            &document_id,
            &source.id,
            path,
            FileReadRange::Lines { start: 1, count: 1 },
        );
        assert!(refused.result_text.starts_with("error:"), "{path}");
        assert!(!refused.result_text.contains("sibling secret"));
        assert_eq!(refused.disclosure.status, "refused");
    }
    let listing = store.list_directory(&document_id, &source.id, "");
    assert!(listing.result_text.starts_with("error:"));
    assert!(!listing.result_text.contains("other.txt"));

    // The model-bound listing names the file and never locates it.
    let prompt = crate::authoring::source_prompt_section(
        &store.list_model_context(&document_id).unwrap(),
        true,
        &Default::default(),
    );
    assert!(
        prompt.contains("notes.txt") && prompt.contains("disk_file"),
        "{prompt}"
    );
    assert!(!prompt.contains(&*parent.to_string_lossy()), "{prompt}");

    // Anything but that regular file in its place is no longer that file.
    #[cfg(unix)]
    {
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&other, &file).unwrap();
        let linked = store.file_read(
            &document_id,
            &source.id,
            "",
            FileReadRange::Lines { start: 1, count: 1 },
        );
        assert!(linked.result_text.starts_with("error:"));
        assert!(!linked.result_text.contains("sibling secret"));
        let listed = store.list_labelled(&document_id).unwrap();
        assert_eq!(listed.sources[1].available, Some(false));
        assert_eq!(
            listed.sources[1].unavailable_reason.as_deref(),
            Some("file_missing")
        );
    }
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(store
        .line_count(&document_id, &source.id, "")
        .result_text
        .starts_with("error:"));
    fs::remove_dir(&file).unwrap();
    assert!(store
        .line_count(&document_id, &source.id, "")
        .result_text
        .starts_with("error:"));
    assert_eq!(
        store.list_labelled(&document_id).unwrap().sources[1].available,
        Some(false)
    );

    // It persists across reopening and is removed like any source.
    let reopened = LocalSourceStore::new(temp.path().to_path_buf());
    assert_eq!(
        reopened.list(&document_id).unwrap().sources[1].kind,
        "disk_file"
    );
    let removed = reopened.remove(&document_id, &source.id).unwrap();
    assert_eq!(removed.sources.len(), 1);
}

#[test]
fn ut_pap_061_list_directory_metadata_and_pdf_binary_refusals() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-061
    // COUNTEREXAMPLE: list_directory omits size/mime_type on regular files or
    // follows symlinks; uncompressed %PDF- passes line_count or sends
    // file_read(lines) to byte range mode; disk_file PDF lacks size/mime_type.
    let (temp, store, document_id) = fixture();
    let root = temp.path().join("attached");
    let outside = temp.path().join("outside");
    fs::create_dir_all(root.join("subdir")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let pdf_bytes = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n%%EOF\n";
    let text_bytes = b"alpha\nbeta\n";
    fs::write(root.join("report.pdf"), pdf_bytes).unwrap();
    fs::write(root.join("notes.txt"), text_bytes).unwrap();
    fs::write(root.join("binary.bin"), b"raw\0bytes\n").unwrap();
    fs::write(root.join("latin1.txt"), b"caf\xe9\nnotes").unwrap();
    fs::write(outside.join("secret.txt"), "outside secret").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link-out.txt")).unwrap();

    let source = store.add(&document_id, &root).unwrap().sources[0].clone();
    let listed = result_body(&store.list_directory(&document_id, &source.id, ""));
    let entries = listed["entries"].as_array().unwrap();

    let pdf_entry = entries.iter().find(|e| e["name"] == "report.pdf").unwrap();
    assert_eq!(pdf_entry["type"], "file");
    assert_eq!(pdf_entry["size"], pdf_bytes.len() as u64);
    assert_eq!(pdf_entry["mime_type"], "application/pdf");

    let txt_entry = entries.iter().find(|e| e["name"] == "notes.txt").unwrap();
    assert_eq!(txt_entry["type"], "file");
    assert_eq!(txt_entry["size"], text_bytes.len() as u64);
    assert_eq!(txt_entry["mime_type"], "text/plain");

    let dir_entry = entries.iter().find(|e| e["name"] == "subdir").unwrap();
    assert_eq!(dir_entry["type"], "directory");
    assert!(dir_entry.get("size").is_none());
    assert!(dir_entry.get("mime_type").is_none());

    #[cfg(unix)]
    {
        let link_entry = entries
            .iter()
            .find(|e| e["name"] == "link-out.txt")
            .unwrap();
        assert_eq!(link_entry["type"], "other");
        assert!(link_entry.get("size").is_none());
    }

    for binary_path in ["report.pdf", "binary.bin"] {
        let counted = store.line_count(&document_id, &source.id, binary_path);
        assert_eq!(counted.disclosure.status, "refused", "{binary_path}");
        assert!(
            counted.result_text.contains("upload_file"),
            "line_count refusal must direct to upload_file: {}",
            counted.result_text
        );

        let lines = store.file_read(
            &document_id,
            &source.id,
            binary_path,
            FileReadRange::Lines { start: 1, count: 5 },
        );
        assert_eq!(lines.disclosure.status, "refused", "{binary_path}");
        assert!(
            lines.result_text.contains("upload_file"),
            "file_read(lines) binary refusal must direct to upload_file: {}",
            lines.result_text
        );
        assert!(
            !lines.result_text.contains("use byte range mode"),
            "binary refusal must not nudge byte range mode: {}",
            lines.result_text
        );
    }

    // Plain-text non-UTF-8 still suggests byte range mode.
    let latin1 = store.file_read(
        &document_id,
        &source.id,
        "latin1.txt",
        FileReadRange::Lines { start: 1, count: 2 },
    );
    assert_eq!(latin1.disclosure.status, "refused");
    assert!(latin1.result_text.contains("use byte range mode"));

    // A disk_file PDF populates size and mime_type in list_labelled and prompt.
    let disk_pdf = temp.path().join("attached_standalone.pdf");
    fs::write(&disk_pdf, pdf_bytes).unwrap();
    let pending = store
        .begin_source_selection(
            &document_id,
            &[ChosenItem {
                path: disk_pdf.clone(),
                kind: ChosenKind::File,
            }],
            &crate::local_search::SearchLimits::shipped(),
        )
        .unwrap();
    let attached = store
        .decide_folder_selection(
            &document_id,
            &pending.request_id,
            FolderSelectionDecision::Allow,
        )
        .unwrap();
    let disk_source = attached.sources.iter().find(|s| s.is_disk_file()).unwrap();
    let labelled = store.list_labelled(&document_id).unwrap();
    let disk_labelled = labelled
        .sources
        .iter()
        .find(|s| s.id == disk_source.id)
        .unwrap();
    assert_eq!(disk_labelled.size, Some(pdf_bytes.len() as u64));
    assert_eq!(disk_labelled.mime_type.as_deref(), Some("application/pdf"));
    let prompt = crate::authoring::source_prompt_section(
        &store.list_model_context(&document_id).unwrap(),
        true,
        &Default::default(),
    );
    assert!(
        prompt.contains("\"mime_type\":\"application/pdf\""),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("\"size\":{}", pdf_bytes.len())),
        "{prompt}"
    );
}

#[test]
fn ut_pap_872_clone_carries_sources() {
    // CONFORMANCE: REQ-PAP-077 / UT-PAP-872
    // COUNTEREXAMPLE: `omit` carries the folder; a carried source keeps the
    // original's id; a parked source arrives in context; a stale generation
    // still copies; a failed stage leaves sources on the copy.
    let (temp, store, original) = fixture();
    let new_document = |id: &str| {
        let dir = temp.path().join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("meta.json"), "{}").unwrap();
        id.to_string()
    };
    let folder = temp.path().join("disk-folder");
    fs::create_dir_all(&folder).unwrap();
    let file = temp.path().join("disk-notes.txt");
    fs::write(&file, "notes").unwrap();
    store
        .add_items(
            &original,
            &[
                ChosenItem {
                    path: folder.clone(),
                    kind: ChosenKind::Directory,
                },
                ChosenItem {
                    path: file.clone(),
                    kind: ChosenKind::File,
                },
            ],
        )
        .unwrap();
    let managed = store
        .ingest_managed_bytes(
            &original,
            "dropped.txt",
            Some("text/plain"),
            "file",
            b"dropped bytes",
        )
        .unwrap()
        .sources
        .into_iter()
        .find(|source| source.name == "dropped.txt")
        .unwrap();
    store.set_context(&original, &managed.id, false).unwrap();
    {
        let path = store.sources_path(&original).unwrap();
        let mut state: ChatSources = LocalSourceStore::read_json(&path).unwrap();
        state.sources.push(ChatSource::document(
            "reference-1".into(),
            "Quarterly report".into(),
            format!("{LIBRARY_PREFIX}doc-quarterly"),
        ));
        state.generation += 1;
        LocalSourceStore::write_json(&path, &state).unwrap();
    }
    let before = store.list(&original).unwrap();
    let before_bytes = fs::read(store.sources_path(&original).unwrap()).unwrap();
    store
        .append_disclosure(
            &original,
            SourceAccessDisclosure {
                id: "d".into(),
                timestamp: now_rfc3339(),
                operation: "file_read".into(),
                path: "x".into(),
                status: "success".into(),
                requested: None,
                actual: None,
                detail: None,
                detail_code: None,
                search: None,
            },
        )
        .unwrap();

    // Without disk access: the reference and the stored file, nothing else.
    let omitted = new_document("11111111-0123456789abcdef0123456789abcdef");
    let copy = store
        .copy_chat_sources(&original, &omitted, false, Some(before.generation))
        .unwrap();
    let kinds: Vec<_> = copy
        .sources
        .iter()
        .map(|source| source.kind.as_str())
        .collect();
    assert_eq!(kinds, ["file", "document"]);
    assert_eq!(copy.generation, 1);
    for carried in &copy.sources {
        assert!(
            before.sources.iter().all(|source| source.id != carried.id),
            "fresh id"
        );
    }
    let file_copy = &copy.sources[0];
    assert_eq!(file_copy.name, "dropped.txt");
    assert_eq!(file_copy.mime_type.as_deref(), Some("text/plain"));
    assert_eq!(file_copy.size, managed.size);
    assert_eq!(file_copy.digest, managed.digest);
    assert_eq!(file_copy.origin, managed.origin);
    assert!(!file_copy.in_context, "a parked source stays parked");
    assert_eq!(
        file_copy.path,
        format!("document://managed/{}", file_copy.id)
    );
    assert_eq!(
        store
            .managed_content(&omitted, &file_copy.id)
            .err()
            .map(|e| e.code()),
        Some("source_not_attached"),
        "a parked copy is not model-readable"
    );
    let (_, bytes) = store
        .managed_content_for_user(&omitted, &file_copy.id)
        .unwrap();
    assert_eq!(bytes, b"dropped bytes");
    let reference = &copy.sources[1];
    assert_eq!(reference.referenced_document(), Some("doc-quarterly"));
    assert_eq!(reference.name, "Quarterly report");
    assert!(reference.in_context);
    assert_eq!(
        store.list(&omitted).unwrap(),
        copy,
        "what is returned is what is stored"
    );
    assert!(
        store.disclosures(&omitted).unwrap().is_empty(),
        "no disclosures travel"
    );

    // Allowed: the folder and the file on disk too, each where it was.
    let allowed = new_document("22222222-0123456789abcdef0123456789abcdef");
    let all = store
        .copy_chat_sources(&original, &allowed, true, Some(before.generation))
        .unwrap();
    let kinds: Vec<_> = all
        .sources
        .iter()
        .map(|source| source.kind.as_str())
        .collect();
    assert_eq!(kinds, ["folder", "disk_file", "file", "document"]);
    assert_eq!(all.sources[0].path, before.sources[0].path);
    assert_eq!(all.sources[1].path, before.sources[1].path);
    assert_eq!(all.sources[1].origin.as_deref(), Some("disk"));
    let read = store.file_read(
        &allowed,
        &all.sources[1].id,
        "",
        FileReadRange::Bytes {
            offset: 0,
            count: 5,
        },
    );
    assert!(read.result_text.contains("notes"), "{}", read.result_text);

    // A stale answer copies nothing.
    let stale = new_document("33333333-0123456789abcdef0123456789abcdef");
    assert!(matches!(
        store.copy_chat_sources(&original, &stale, true, Some(before.generation - 1)),
        Err(SourceError::SourcesChanged)
    ));
    assert_eq!(SourceError::SourcesChanged.code(), "sources_changed");
    assert!(store.list(&stale).unwrap().sources.is_empty());

    // A failed stage leaves no sources on the copy.
    let failing = new_document("44444444-0123456789abcdef0123456789abcdef");
    fs::write(
        temp.path().join(&failing).join("managed-sources"),
        "not a directory",
    )
    .unwrap();
    assert!(store
        .copy_chat_sources(&original, &failing, false, None)
        .is_err());
    assert!(!store.sources_path(&failing).unwrap().exists());

    // A chat with no sources writes nothing; the original never changes.
    let empty_original = new_document("55555555-0123456789abcdef0123456789abcdef");
    let empty_copy = new_document("66666666-0123456789abcdef0123456789abcdef");
    assert!(store
        .copy_chat_sources(&empty_original, &empty_copy, true, None)
        .unwrap()
        .sources
        .is_empty());
    assert!(!store.sources_path(&empty_copy).unwrap().exists());
    assert_eq!(
        fs::read(store.sources_path(&original).unwrap()).unwrap(),
        before_bytes
    );
}

#[test]
fn ut_pap_874_library_folder_source() {
    // CONFORMANCE: REQ-PAP-153 / UT-PAP-874
    // CONFORMANCE: REQ-PAP-077 / UT-PAP-874
    // COUNTEREXAMPLE: the chat's own or an archived document is listed or read
    // through the folder; a document added later is missing; a derived id of
    // another folder's document reads; a deleted folder answers with an empty
    // listing; the folder path reaches the filesystem; a clone drops the folder.
    use crate::sources::catalogue::LIBRARY_FOLDER_PREFIX;
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("documents");
    let documents = crate::store::DocumentStore::new(root.clone(), "a".repeat(64)).unwrap();
    let folders = Arc::new(crate::library_folders::FolderIndex::new(temp.path()).unwrap());
    let sources = LocalSourceStore::new(root.clone()).with_folders(folders.clone());
    let add = |title: &str, body: &str| {
        let meta = documents.create(title, "plain", "").unwrap();
        documents
            .update(&meta.id, None, Some(body), "", None)
            .unwrap();
        meta.id
    };
    let research = folders.create(None, "Research").unwrap();
    let interviews = folders.create(Some(&research.id), "Interviews").unwrap();
    let elsewhere = folders.create(None, "Elsewhere").unwrap();
    let chat = add("Working document", "<p>own words</p>");
    let a = add("Alpha", "<p>alpha marker text</p>");
    let b = add("Beta", "<p>beta marker text</p>");
    let c = add("Gamma", "<p>gamma marker text</p>");
    let archived = add("Delta", "<p>delta marker text</p>");
    for (document, folder) in [
        (&chat, &research.id),
        (&a, &research.id),
        (&b, &interviews.id),
        (&c, &elsewhere.id),
        (&archived, &research.id),
    ] {
        folders.assign(document, Some(folder)).unwrap();
    }
    documents.set_archived(&archived, true, None).unwrap();

    // Attach: one source, recorded by folder id, named by the folder.
    let state = sources
        .reference_library_folder(&chat, &research.id)
        .unwrap();
    assert_eq!(state.sources.len(), 1);
    let folder = state.sources[0].clone();
    assert_eq!(folder.kind, "library_folder");
    assert_eq!(
        folder.path,
        format!("{LIBRARY_FOLDER_PREFIX}{}", research.id)
    );
    assert_eq!(folder.origin.as_deref(), Some("library"));
    assert_eq!(folder.name, "Research");
    assert!(!folder.is_on_disk() && !folder.is_document());
    let again = sources
        .reference_library_folder(&chat, &research.id)
        .unwrap();
    assert_eq!(again, state, "attaching it again changes nothing");
    assert!(matches!(
        sources.reference_library_folder(&chat, "no-such-folder"),
        Err(SourceError::LibraryFolderMissing)
    ));
    assert!(matches!(
        LocalSourceStore::new(root.clone()).reference_library_folder(&chat, &research.id),
        Err(SourceError::LibraryFolderMissing)
    ));

    // Listing: subfolders and reachable documents, each with a derived id.
    let derived = |document: &str| format!("{}/{document}", folder.id);
    let listing = result_body(&sources.list_directory(&chat, &folder.id, ""));
    assert_eq!(listing["path"], "Research");
    assert_eq!(
        listing["entries"],
        serde_json::json!([
            {"name": "Alpha", "type": "document", "source_id": derived(&a)},
            {"name": "Interviews", "type": "directory"},
        ])
    );
    let nested = result_body(&sources.list_directory(&chat, &folder.id, "Interviews"));
    assert_eq!(nested["path"], "Research/Interviews");
    assert_eq!(
        nested["entries"],
        serde_json::json!([{"name": "Beta", "type": "document", "source_id": derived(&b)}])
    );
    let nowhere = sources.list_directory(&chat, &folder.id, "Nowhere");
    assert_eq!(nowhere.disclosure.status, "refused");
    assert_eq!(
        nowhere.disclosure.detail_code.as_deref(),
        Some("invalid_path")
    );

    // Reading through a derived id is a live document read.
    let read = |document: &str| {
        sources.file_read(
            &chat,
            &derived(document),
            "",
            FileReadRange::Lines {
                start: 1,
                count: 20,
            },
        )
    };
    let first = read(&a);
    assert!(
        first.result_text.contains("alpha marker text"),
        "{}",
        first.result_text
    );
    assert_eq!(first.disclosure.path, "Research/Alpha");
    assert_eq!(first.disclosure.status, "success");
    assert!(!first.disclosure.path.contains("marker"));
    let outline = sources.reference_outline(&chat, &derived(&b));
    assert!(
        outline.result_text.contains("\"Beta\""),
        "{}",
        outline.result_text
    );
    assert_eq!(outline.disclosure.path, "Research/Interviews/Beta");
    documents
        .update(&a, None, Some("<p>alpha edited</p>"), "", None)
        .unwrap();
    assert!(read(&a).result_text.contains("alpha edited"));
    let counted = sources.line_count(&chat, &derived(&a), "");
    assert_eq!(
        counted.disclosure.status, "success",
        "{}",
        counted.result_text
    );
    let element_id = outline
        .result_text
        .lines()
        .find(|line| line.contains("<p>"))
        .and_then(|line| line.split_whitespace().next())
        .expect("Beta's outline lists its paragraph")
        .to_string();
    let element = sources.reference_element(&chat, &derived(&b), &element_id);
    assert!(
        element.result_text.contains("beta marker text"),
        "{}",
        element.result_text
    );
    assert_eq!(element.disclosure.path, "Research/Interviews/Beta");
    let limits = crate::local_search::SearchLimits::shipped();
    let one = result_body(&sources.search_files(&chat, &derived(&b), ask("beta marker"), &limits));
    assert_eq!(one["matches"].as_array().unwrap().len(), 1, "{one}");
    for access in [
        sources.reference_outline(&chat, &folder.id),
        sources.reference_element(&chat, &folder.id, &element_id),
        sources.read_for_insertion(&chat, &derived(&b), "").1,
    ] {
        assert_eq!(
            access.disclosure.status, "refused",
            "{}",
            access.result_text
        );
        assert_eq!(
            access.disclosure.detail_code.as_deref(),
            Some("invalid_argument")
        );
    }
    assert!(matches!(
        sources.prepare_upload(
            &chat,
            &folder.id,
            "",
            &["text/plain".to_string()],
            false,
            false
        ),
        Err(SourceError::Argument(_))
    ));

    // Live membership: a later document is reached, a moved-out one is not.
    let later = add("Epsilon", "<p>epsilon marker text</p>");
    folders.assign(&later, Some(&interviews.id)).unwrap();
    assert!(read(&later).result_text.contains("epsilon marker text"));
    folders.assign(&later, Some(&elsewhere.id)).unwrap();
    for refused in [later.clone(), c.clone(), chat.clone(), archived.clone()] {
        let access = read(&refused);
        assert_eq!(
            access.disclosure.status, "refused",
            "{refused} must not read"
        );
        assert_eq!(
            access.disclosure.detail_code.as_deref(),
            Some("source_not_attached")
        );
    }
    for malformed in [
        format!("{}/", folder.id),
        format!("missing/{a}"),
        "x/y/z".into(),
    ] {
        let access = sources.file_read(
            &chat,
            &malformed,
            "",
            FileReadRange::Lines { start: 1, count: 1 },
        );
        assert_eq!(access.disclosure.status, "refused", "{malformed}");
    }

    // Search over the folder names each match by its derived id.
    let found = result_body(&sources.search_files(&chat, &folder.id, ask("marker"), &limits));
    let mut located = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["source_id"].as_str().unwrap().to_string(),
                m["path"].as_str().unwrap().to_string(),
            )
        })
        .collect::<Vec<_>>();
    located.sort();
    let mut expected = vec![(derived(&b), "Interviews/Beta".to_string())];
    expected.sort();
    assert_eq!(located, expected, "alpha was edited away from 'marker'");
    let both = result_body(&sources.search_files(&chat, &folder.id, ask("text"), &limits));
    assert_eq!(both["matches"].as_array().unwrap().len(), 1);
    documents
        .update(&a, None, Some("<p>alpha marker text</p>"), "", None)
        .unwrap();
    sources.reference_document(&chat, &a).unwrap();
    let across = result_body(&sources.search_all_sources(&chat, ask("alpha marker"), &limits));
    assert_eq!(
        across["matches"].as_array().unwrap().len(),
        1,
        "a document referenced directly and inside the folder is searched once: {across}"
    );

    // The folder itself never reaches the filesystem.
    for access in [
        sources.file_read(
            &chat,
            &folder.id,
            "",
            FileReadRange::Lines { start: 1, count: 1 },
        ),
        sources.line_count(&chat, &folder.id, ""),
        sources.read_for_insertion(&chat, &folder.id, "").1,
    ] {
        assert_eq!(access.disclosure.status, "refused");
        assert_eq!(
            access.disclosure.detail_code.as_deref(),
            Some("invalid_argument")
        );
        assert!(!access.disclosure.path.contains("folder://"));
    }
    assert!(matches!(
        sources.resolve(&chat, &folder, "", false),
        Err(SourceError::Argument(_))
    ));
    for disclosure in sources.disclosures(&chat).unwrap() {
        assert!(
            !disclosure.path.contains("folder://"),
            "{}",
            disclosure.path
        );
    }

    // Parking the folder parks its documents.
    sources.set_context(&chat, &folder.id, false).unwrap();
    assert_eq!(read(&a).disclosure.status, "refused");
    sources.set_context(&chat, &folder.id, true).unwrap();
    assert_eq!(read(&a).disclosure.status, "success");

    // Live name, prompt listing, and a deleted folder shown as unavailable.
    folders.rename(&research.id, "Field research").unwrap();
    let labelled = sources.list_labelled(&chat).unwrap();
    let shown = labelled.sources.iter().find(|s| s.id == folder.id).unwrap();
    assert_eq!(shown.name, "Field research");
    assert_eq!(shown.available, Some(true));
    let prompt = crate::authoring::prompt::source_prompt_section(
        &sources.list_model_context(&chat).unwrap(),
        true,
        &Default::default(),
    );
    assert!(prompt.contains("\"kind\":\"library_folder\""), "{prompt}");
    assert!(prompt.contains("Field research"));
    assert_eq!(read(&a).disclosure.path, "Field research/Alpha");

    // A clone carries the folder like a reference; nothing portable or graph-like.
    let copy = add("Copy", "<p>copy</p>");
    let carried = sources
        .copy_chat_sources(&chat, &copy, false, None)
        .unwrap();
    let carried_folder = carried
        .sources
        .iter()
        .find(|s| s.is_library_folder())
        .expect("the clone keeps the library folder");
    assert_ne!(carried_folder.id, folder.id);
    assert_eq!(carried_folder.path, folder.path);
    assert!(carried_folder.in_context);
    assert!(sources
        .portable_manifest(&chat)
        .unwrap()
        .references
        .iter()
        .all(|reference| reference.id != folder.id));
    assert!(sources.incoming_owners(&research.id).unwrap().is_empty());

    // Deleting the folder (after emptying it) leaves it unavailable, not empty.
    for document in [&chat, &a, &b, &archived] {
        folders.assign(document, None).unwrap();
    }
    folders.reparent(&interviews.id, None).unwrap();
    folders.remove_empty(&research.id, |_| Ok(true)).unwrap();
    let gone = sources.list_labelled(&chat).unwrap();
    let gone = gone.sources.iter().find(|s| s.id == folder.id).unwrap();
    assert_eq!(gone.available, Some(false));
    assert_eq!(
        gone.unavailable_reason.as_deref(),
        Some("library_folder_missing")
    );
    let listing = sources.list_directory(&chat, &folder.id, "");
    assert_eq!(listing.disclosure.status, "refused");
    assert_eq!(
        listing.disclosure.detail_code.as_deref(),
        Some("library_folder_missing")
    );
}

#[test]
fn ut_pap_916_a_referenced_library_folder_reads_five_levels_deep() {
    // CONFORMANCE: REQ-PAP-186 / UT-PAP-916
    // COUNTEREXAMPLE: a referenced library folder stops listing or reading
    // below its second level, so a document at level five is unreachable.
    use std::sync::Arc;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("documents");
    let documents = crate::store::DocumentStore::new(root.clone(), "a".repeat(64)).unwrap();
    let folders = Arc::new(crate::library_folders::FolderIndex::new(temp.path()).unwrap());
    let sources = LocalSourceStore::new(root.clone()).with_folders(folders.clone());
    let mut chain = Vec::new();
    for name in ["Course", "Cluster", "Region", "Topic", "Lesson"] {
        let parent = chain
            .last()
            .map(|folder: &crate::library_folders::FolderRecord| folder.id.clone());
        chain.push(folders.create(parent.as_deref(), name).unwrap());
    }
    let chat = documents
        .create("Working document", "plain", "")
        .unwrap()
        .id;
    let deep = documents.create("Case study", "plain", "").unwrap().id;
    documents
        .update(&deep, None, Some("<p>level five marker</p>"), "", None)
        .unwrap();
    folders.assign(&deep, Some(&chain[4].id)).unwrap();
    let state = sources
        .reference_library_folder(&chat, &chain[0].id)
        .unwrap();
    let folder = state.sources[0].clone();
    let listing =
        result_body(&sources.list_directory(&chat, &folder.id, "Cluster/Region/Topic/Lesson"));
    assert_eq!(listing["path"], "Course/Cluster/Region/Topic/Lesson");
    let derived = format!("{}/{deep}", folder.id);
    assert_eq!(
        listing["entries"],
        serde_json::json!([{"name": "Case study", "type": "document", "source_id": derived}])
    );
    let read = sources.file_read(
        &chat,
        &derived,
        "",
        FileReadRange::Lines {
            start: 1,
            count: 20,
        },
    );
    assert_eq!(read.disclosure.status, "success");
    assert_eq!(
        read.disclosure.path,
        "Course/Cluster/Region/Topic/Lesson/Case study"
    );
    assert!(
        read.result_text.contains("level five marker"),
        "{}",
        read.result_text
    );
}

#[test]
fn ut_pap_870_source_reads_reject_oversized_and_non_regular_files() {
    // CONFORMANCE: REQ-PAP-083 / UT-PAP-870
    // COUNTEREXAMPLE: read_for_insertion or prepare_upload loads a >64 MiB sparse file or follows an unapproved symlink.
    let (temp, store, document_id) = fixture();
    let folder = temp.path().join("attached");
    fs::create_dir_all(&folder).unwrap();
    let oversized = folder.join("sparse.bin");
    fs::File::create(&oversized)
        .unwrap()
        .set_len(64 * 1024 * 1024 + 1)
        .unwrap();
    let limits = crate::local_search::SearchLimits::shipped();
    let pending = store
        .begin_folder_selection(&document_id, &folder, &limits)
        .unwrap();
    let state = store
        .decide_folder_selection(
            &document_id,
            &pending.request_id,
            FolderSelectionDecision::Allow,
        )
        .unwrap();
    let source_id = &state.sources[0].id;

    let (bytes, access) = store.read_for_insertion(&document_id, source_id, "sparse.bin");
    assert!(
        bytes.is_none(),
        "oversized file must refuse read_for_insertion"
    );
    assert_eq!(access.disclosure.status, "refused");
    assert!(
        store
            .prepare_upload(
                &document_id,
                source_id,
                "sparse.bin",
                &["application/octet-stream".into()],
                false,
                false,
            )
            .is_err(),
        "oversized file must refuse prepare_upload"
    );

    // Valid regular file succeeds through descriptor-safe bounded reads.
    fs::write(folder.join("ok.txt"), "hello").unwrap();
    let (ok_bytes, ok_access) = store.read_for_insertion(&document_id, source_id, "ok.txt");
    assert_eq!(ok_bytes.as_deref(), Some(b"hello".as_slice()));
    assert_eq!(ok_access.disclosure.status, "success");

    // Non-regular target (directory) refuses read_for_insertion and prepare_upload.
    fs::create_dir_all(folder.join("subdir")).unwrap();
    let (dir_bytes, dir_access) = store.read_for_insertion(&document_id, source_id, "subdir");
    assert!(dir_bytes.is_none());
    assert_eq!(dir_access.disclosure.status, "refused");
    assert!(store
        .prepare_upload(
            &document_id,
            source_id,
            "subdir",
            &["text/plain".into()],
            false,
            false,
        )
        .is_err());

    // Unix O_NOFOLLOW blocks disk_file replaced by a symlink without consent.
    #[cfg(unix)]
    {
        let target_file = temp.path().join("outside.txt");
        fs::write(&target_file, "secret").unwrap();
        let linked = temp.path().join("disk-item.txt");
        fs::write(&linked, "initial").unwrap();
        let file_sel = store
            .begin_source_selection(
                &document_id,
                &[ChosenItem {
                    path: linked.clone(),
                    kind: ChosenKind::File,
                }],
                &limits,
            )
            .unwrap();
        let updated = store
            .decide_folder_selection(
                &document_id,
                &file_sel.request_id,
                FolderSelectionDecision::Allow,
            )
            .unwrap();
        let disk_source_id = updated
            .sources
            .iter()
            .find(|s| s.kind == "disk_file")
            .unwrap()
            .id
            .clone();
        fs::remove_file(&linked).unwrap();
        std::os::unix::fs::symlink(&target_file, &linked).unwrap();
        let (sym_bytes, sym_access) = store.read_for_insertion(&document_id, &disk_source_id, "");
        assert!(sym_bytes.is_none());
        assert_eq!(sym_access.disclosure.status, "refused");
        assert!(store
            .prepare_upload(
                &document_id,
                &disk_source_id,
                "",
                &["text/plain".into()],
                false,
                false,
            )
            .is_err());
    }
}
