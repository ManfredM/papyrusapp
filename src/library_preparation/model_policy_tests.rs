//! Model selection is future execution policy, not completed-content authority.
use super::*;
use crate::llm::{LlmClient, ScriptedClient, ToolChatResponse, ToolMessage};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

type Scopes = BTreeMap<(Option<String>, bool), Value>;

pub(super) struct RecordingClient {
    script: ScriptedClient,
    resolutions: AtomicUsize,
}

impl RecordingClient {
    fn new(label: &str) -> Arc<Self> {
        Arc::new(Self {
            script: ScriptedClient::with_tools(
                (0..64)
                    .map(|index| ToolChatResponse::Message(format!(
                        "{label}: saved factual gist {index}. [Source](https://example.invalid/{label}/{index})"
                    )))
                    .collect(),
            )
            .reporting_usage(vec![Some(crate::llm::TokenUsage {
                input: Some(11), output: Some(7), total: Some(18), ..Default::default()
            }); 64]),
            resolutions: AtomicUsize::new(0),
        })
    }
    pub(super) fn calls(&self) -> (usize, usize) {
        (
            self.resolutions.load(Ordering::SeqCst),
            self.script.requests().len(),
        )
    }
}

#[async_trait::async_trait]
impl LlmClient for RecordingClient {
    fn name(&self) -> String {
        "model-policy-recording-fixture".into()
    }
    fn supports_tools(&self) -> bool {
        true
    }
    async fn resolve_turn(
        &self,
        _: crate::llm::TurnRouteRequest,
    ) -> Result<Option<crate::llm::ResolvedTurn>, crate::llm::LlmError> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    async fn chat_stream(
        &self,
        _: crate::llm::ChatRequest,
    ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
        panic!("the fixed fixture exposes the immutable tool protocol")
    }
    async fn chat_tools(
        &self,
        messages: Vec<ToolMessage>,
        tools: &[crate::llm::ToolSpec],
    ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
        self.script.chat_tools(messages, tools).await
    }
}

pub(super) struct Fixture {
    pub(super) _directory: tempfile::TempDir,
    pub(super) service: Arc<LibraryPreparation>,
    pub(super) models: ModelRegistry,
    pub(super) a: Arc<RecordingClient>,
    pub(super) b: Arc<RecordingClient>,
    pub(super) documents: [String; 3],
    pub(super) parent: String,
    pub(super) child: String,
}

fn model(id: &str) -> Model {
    let reference = if id.contains('/') {
        id.to_owned()
    } else {
        format!("gemini/{id}")
    };
    crate::library_preparation::tests::test_model(&reference)
}
fn scope(folder: Option<&str>, direct: bool) -> Value {
    json!({"kind":if direct {"direct"} else if folder.is_some() {"folder"} else {"root"},"folder_id":folder})
}

#[derive(Serialize)]
struct StoredScope<'a> {
    kind: &'a str,
    folder_id: Option<&'a str>,
}
fn scope_key(value: &Value) -> String {
    crate::store::VersionToken::digest(
        &serde_json::to_string(&StoredScope {
            kind: value["kind"].as_str().unwrap(),
            folder_id: value["folder_id"].as_str(),
        })
        .unwrap(),
    )
}
fn folder_path(service: &LibraryPreparation, scope: &Value) -> PathBuf {
    service.root.join("folder-summaries").join(scope_key(scope))
}
fn cache_bytes(service: &LibraryPreparation) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for directory in ["summaries", "folder-summaries"] {
        if let Ok(entries) = std::fs::read_dir(service.root.join(directory)) {
            for entry in entries {
                let entry = entry.unwrap();
                files.insert(
                    format!("{directory}/{}", entry.file_name().to_string_lossy()),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
    files
}

// Independently construct the PREVIOUS fingerprint algorithm. These are
// persisted schema-2/prompt-4 records, not a new-format fixture that would
// conceal a one-time migration/regeneration of an existing user's notes.
fn seed_legacy_fingerprints(service: &LibraryPreparation) {
    let configuration = service.status().configuration.unwrap();
    let documents = service.store.list().unwrap();
    let folders = service.folders.folders().unwrap();
    let assignments = service
        .folders
        .folders_for(documents.iter().map(|d| d.id.as_str()))
        .unwrap();
    let pending = service.state.lock().unwrap().pending.clone();
    let original = service.folder_summary_scopes().unwrap();
    struct Content {
        fingerprint: String,
        record: Option<Value>,
        coverage: Value,
        total: usize,
        stored: usize,
    }
    struct Context<'a> {
        service: &'a LibraryPreparation,
        configuration: &'a Configuration,
        documents: &'a [crate::store::DocumentMeta],
        folders: &'a [crate::library_folders::FolderRecord],
        assignments: &'a std::collections::HashMap<String, Option<String>>,
        pending: &'a BTreeMap<String, Pending>,
        original: &'a Scopes,
    }
    // Keep every previous-format fingerprint field explicit and independent
    // of the production fingerprint implementation this fixture verifies.
    #[allow(clippy::too_many_arguments)]
    fn save(
        ctx: &Context<'_>,
        folder: Option<&str>,
        direct: bool,
        title: &str,
        count: usize,
        total: usize,
        coverage: Value,
        facts: Vec<Value>,
        mut included: Vec<Value>,
    ) -> Content {
        included.sort_by(|a, b| {
            (a["kind"].as_str(), a["id"].as_str()).cmp(&(b["kind"].as_str(), b["id"].as_str()))
        });
        let scope = scope(folder, direct);
        let legacy_model = ctx
            .configuration
            .model
            .as_ref()
            .map(|m| json!({"provider": m.model.provider, "id": m.model.to_string()}));
        let fingerprint = crate::store::VersionToken::digest(&json!({
            "prompt_version":4,"identity":ctx.service.identity,"scope":scope,"title":title,
            "configuration":[legacy_model,ctx.configuration.generation,ctx.configuration.language],
            "facts":facts,"coverage":coverage,"included":included
        }).to_string());
        let mut record = ctx.original[&(folder.map(str::to_owned), direct)]["record"].clone();
        if !record.is_null() {
            record["membership_fingerprint"] = json!(fingerprint);
            record["included_children"] = json!(included);
            record["coverage"] = coverage.clone();
            record["direct_document_count"] = json!(count);
            record["recursive_document_count"] = json!(total);
            persistence::atomic(
                &folder_path(ctx.service, &scope),
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
        }
        Content {
            fingerprint,
            record: (!record.is_null()).then_some(record),
            coverage,
            total,
            stored: 0,
        }
    }
    fn visit(ctx: &Context<'_>, folder: Option<&str>, title: &str) -> Content {
        let members: Vec<_> = ctx
            .documents
            .iter()
            .filter(|d| !d.archived && ctx.assignments[&d.id].as_deref() == folder)
            .collect();
        let stored = ctx
            .documents
            .iter()
            .filter(|d| ctx.assignments[&d.id].as_deref() == folder)
            .count();
        let mut total = members.len();
        let (mut current, mut waiting, mut failed) = (0, 0, 0);
        let mut facts = Vec::new();
        let mut included = Vec::new();
        for meta in &members {
            let projection = ctx.service.summary_metadata(meta);
            let record = &projection["record"];
            let job = ctx.pending.get(&meta.id);
            facts.push(json!({"document":meta,"pending":job.map(|j|(&j.token,j.body,&j.error)),"record":record}));
            if projection["state"] == "current" {
                current += 1;
                included
                    .push(json!({"kind":"document","id":meta.id,"revision":record["revision"]}));
            } else if job.is_some_and(|j| j.error.is_some()) {
                failed += 1;
            } else {
                waiting += 1;
            }
        }
        let direct_facts = facts.clone();
        let direct_included = included.clone();
        let direct_coverage = json!({"current":current,"pending":waiting,"failed":failed});
        let mut descendants = 0;
        let mut children: Vec<_> = ctx
            .folders
            .iter()
            .filter(|f| f.parent_id.as_deref() == folder)
            .collect();
        children.sort_by(|a, b| a.id.cmp(&b.id));
        for child in children {
            let content = visit(ctx, Some(&child.id), &child.name);
            descendants += content.stored;
            total += content.total;
            facts.push(
                json!({"folder":child,"fingerprint":content.fingerprint,"record":content.record}),
            );
            failed += content.coverage["failed"].as_u64().unwrap() as usize;
            if let Some(record) = content.record {
                current += content.coverage["current"].as_u64().unwrap() as usize;
                waiting += content.coverage["pending"].as_u64().unwrap() as usize;
                included
                    .push(json!({"kind":"folder","id":child.id,"revision":content.fingerprint}));
                assert_eq!(record["coverage"], content.coverage);
            } else {
                waiting += content.total - content.coverage["failed"].as_u64().unwrap() as usize;
            }
        }
        if stored > 0 && (folder.is_none() || descendants > 0) {
            save(
                ctx,
                folder,
                true,
                &format!("Documents in {title}"),
                members.len(),
                members.len(),
                direct_coverage,
                direct_facts,
                direct_included,
            );
        }
        let mut result = save(
            ctx,
            folder,
            false,
            title,
            members.len(),
            total,
            json!({"current":current,"pending":waiting,"failed":failed}),
            facts,
            included,
        );
        result.stored = stored + descendants;
        result
    }
    visit(
        &Context {
            service,
            configuration: &configuration,
            documents: &documents,
            folders: &folders,
            assignments: &assignments,
            pending: &pending,
            original: &original,
        },
        None,
        "Library",
    );
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let (directory, service, root) = super::tests::fixture();
        let parent = service.folders.create(None, "Approvals").unwrap();
        let child = service.folders.create(Some(&parent.id), "Tides").unwrap();
        let direct = service
            .store
            .create("Friday repair", "plain", "")
            .unwrap()
            .id;
        let leaf = service.store.create("Noon tide", "plain", "").unwrap().id;
        service.folders.assign(&direct, Some(&parent.id)).unwrap();
        service.folders.assign(&leaf, Some(&child.id)).unwrap();
        for (id, body) in [
            (&root, "<p>Delivery is due Tuesday.</p>"),
            (&direct, "<p>Friday repair is approved for €320.</p>"),
            (&leaf, "<p>Noon high tide reaches two metres.</p>"),
        ] {
            service
                .store
                .update(id, None, Some(body), "", None)
                .unwrap();
        }
        let a = RecordingClient::new("A");
        let b = RecordingClient::new("B");
        let mut entries = Vec::new();
        for (id, client) in [("gemini/model-a", a.clone()), ("gemini/model-b", b.clone())] {
            let mut entry = super::tests::registry("gemini").snapshot().remove(0);
            entry.id = id.into();
            entry.client = Some(client);
            entries.push(entry);
        }
        let mut other_provider = entries[0].clone();
        other_provider.id = "ollama/model-a".into();
        other_provider.provider = "ollama".into();
        entries.push(other_provider);
        let models = ModelRegistry::fixed(entries);
        service
            .configure(
                Configuration {
                    enabled: true,
                    model: Some(model("model-a")),
                    ..Default::default()
                },
                &models,
            )
            .unwrap();
        for _ in 0..3 {
            service.step(&models).await.unwrap();
        }
        for _ in 0..6 {
            service.folder_step(&models).await.unwrap();
        }
        assert_eq!(
            a.script.requests().len(),
            8,
            "three real fixture document calls and five aggregate calls seed the cache"
        );
        assert_eq!(b.calls(), (0, 0));
        seed_legacy_fingerprints(&service);
        let fixture = Self {
            _directory: directory,
            service,
            models,
            a,
            b,
            documents: [root, direct, leaf],
            parent: parent.id,
            child: child.id,
        };
        assert_complete(&fixture.service, &fixture.documents, "gemini/model-a", 1);
        fixture
    }
    fn choose(&self, id: Option<&str>, enabled: bool, paused: bool) -> Configuration {
        let mut config = self.service.status().configuration.unwrap();
        config.model = id.map(model);
        config.enabled = enabled;
        config.paused = paused;
        self.service.configure(config, &self.models).unwrap();
        self.service.status().configuration.unwrap()
    }
    fn reopen(self) -> Self {
        let Self {
            _directory,
            service,
            models,
            a,
            b,
            documents,
            parent,
            child,
        } = self;
        let (profile, derived, identity, store, folders) = (
            service.profile.clone(),
            service.root.parent().unwrap().to_path_buf(),
            service.identity.clone(),
            service.store.clone(),
            service.folders.clone(),
        );
        assert_eq!(Arc::strong_count(&service), 1);
        drop(service);
        let service = LibraryPreparation::open(profile, derived, identity, store, folders).unwrap();
        Self {
            _directory,
            service,
            models,
            a,
            b,
            documents,
            parent,
            child,
        }
    }
}

fn document_projections(service: &LibraryPreparation, documents: &[String; 3]) -> Vec<Value> {
    documents
        .iter()
        .map(|id| service.summary(id).unwrap())
        .collect()
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: a persisted old Pro preference regenerates historical notes,
// dispatches missing work to Pro or another family, or changes preference/history.
#[tokio::test]
async fn ut_pap_651_gemini_floor_preserves_prepared_notes_and_blocks_future_dispatch() {
    struct EnvironmentGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl Drop for EnvironmentGuard {
        fn drop(&mut self) {
            for (name, value) in &self.0 {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
    let _environment = EnvironmentGuard(
        [
            "PAPYRUS_SYSTEM_TEST_SECRET_READER",
            "PAPYRUS_TEST_971_FLOOR_KEY",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect(),
    );
    std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
    std::env::set_var("PAPYRUS_TEST_971_FLOOR_KEY", "synthetic");
    let gets = Arc::new(AtomicUsize::new(0));
    let unavailable = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let captured = gets.clone();
    let failed = unavailable.clone();
    let server = axum::Router::new().route("/v1beta/models", axum::routing::get(move || {
        let captured = captured.clone(); let failed = failed.clone(); async move {
            captured.fetch_add(1, Ordering::SeqCst);
            let models = ["gemini-3.1-pro-preview", "gemini-4-argon"].map(|id|json!({"name":format!("models/{id}"),"displayName":id,"inputTokenLimit":12345,"supportedGenerationMethods":["generateContent"]}));
            let status = if failed.load(Ordering::SeqCst) { axum::http::StatusCode::SERVICE_UNAVAILABLE } else { axum::http::StatusCode::OK };
            (status, axum::Json(json!({"models":models})))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let old_calls = RecordingClient::new("Old Pro");
    let future_calls = RecordingClient::new("Future Argon");
    let mut configs = Vec::new();
    let mut entries = Vec::new();
    for (id, raw, client) in [
        (
            "gemini/saved-old-pro",
            "gemini-3.1-pro-preview",
            old_calls.clone(),
        ),
        (
            "gemini/current-argon",
            "gemini-4-argon",
            future_calls.clone(),
        ),
    ] {
        let config = crate::config::LlmConfig {
            provider: "gemini".into(),
            model: raw.into(),
            url: base.clone(),
            inference_geo: None,
            api_key_env: Some("PAPYRUS_TEST_971_FLOOR_KEY".into()),
            api_key: Some("synthetic".into()),
            web_search: false,
            thinking_level: None,
            chaining: false,
            context_window: Some(12345),
            file_upload: None,
            native: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 0,
                max_identical_calls: 0,
                max_stale_reads: 0,
                max_no_progress_writes: 0,
                max_request_chars: 0,
            },
        };
        entries.push(crate::model_registry::ModelEntry {
            id: id.into(),
            label: raw.into(),
            provider: "gemini".into(),
            client: Some(client),
            unavailable_reason: None,
            tool_loop: config.tool_loop,
            file_upload: None,
            web_search: false,
            blurb: None,
        });
        configs.push(config);
    }
    let models = ModelRegistry::configured(entries, configs);
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    let fixture = Fixture::new().await;
    let documents_before = document_projections(&fixture.service, &fixture.documents);
    let folders_before = fixture.service.folder_summary_scopes().unwrap();
    let cache_before = cache_bytes(&fixture.service);
    let sources_before: Vec<_> = fixture
        .documents
        .iter()
        .map(|id| fixture.service.store.read(id).unwrap())
        .collect();
    let history_before: Vec<_> = fixture
        .documents
        .iter()
        .map(|id| fixture.service.store.read_chat(id).unwrap())
        .collect();
    let original_calls = fixture.a.calls();
    // Installed preference persistence predates this floor. Load it through
    // the normal service reopen without rewriting its model or generation.
    let mut preference = fixture.service.status().configuration.unwrap();
    preference.model = Some(model("gemini/saved-old-pro"));
    persistence::write_configuration(&fixture.service.profile, &preference).unwrap();
    let preference_path = fixture.service.profile.join("library-preparation.json");
    let preference_bytes = std::fs::read(&preference_path).unwrap();
    let mut fixture = fixture.reopen();
    assert_eq!(
        fixture.service.status().configuration,
        Some(preference.clone())
    );
    fixture.service.step(&models).await.unwrap();
    fixture.service.folder_step(&models).await.unwrap();
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents_before
    );
    assert_eq!(
        fixture.service.folder_summary_scopes().unwrap(),
        folders_before
    );
    assert_eq!(cache_bytes(&fixture.service), cache_before);
    assert_eq!(old_calls.calls(), (0, 0));
    assert_eq!(future_calls.calls(), (0, 0));
    assert_eq!(fixture.a.calls(), original_calls);
    let new = fixture
        .service
        .store
        .create("Future work", "plain", "")
        .unwrap();
    fixture
        .service
        .store
        .update(
            &new.id,
            None,
            Some("<p>Friday calibration must read exactly 47 volts.</p>"),
            "",
            None,
        )
        .unwrap();
    fixture.service.enroll(&new.id, true).unwrap();
    for (stage, expected_gets) in [
        ("before initial discovery", 0),
        ("current catalogue", 1),
        ("failed refresh with retained cache", 2),
    ] {
        if expected_gets > 0 {
            unavailable.store(expected_gets == 2, Ordering::SeqCst);
            models.refresh_catalogues(true).await;
        }
        assert_eq!(gets.load(Ordering::SeqCst), expected_gets, "{stage}");
        assert_eq!(
            models.hosted_error("gemini").is_some(),
            expected_gets == 2,
            "{stage}"
        );
        fixture.service.retry().unwrap();
        fixture.service.step(&models).await.unwrap();
        // The same persisted worker attempts missing work in every catalogue
        // state. No neighbouring registry test substitutes for this dispatch.
        assert_eq!(
            old_calls.calls(),
            (0, 0),
            "below-floor persisted Pro dispatched during {stage}"
        );
        assert_eq!(
            future_calls.calls(),
            (0, 0),
            "retired Pro fell back to current Argon during {stage}"
        );
        assert_eq!(
            fixture.service.status().configuration,
            Some(preference.clone())
        );
        assert_eq!(std::fs::read(&preference_path).unwrap(), preference_bytes);
        assert_eq!(
            fixture.service.summary(&new.id).unwrap()["state"],
            "pending"
        );
        assert_eq!(
            fixture.service.summary(&new.id).unwrap()["record"],
            Value::Null
        );
        assert_eq!(fixture.service.status().failed, 1);
        assert!(
            fixture
                .service
                .status()
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains("Gemini 4")),
            "{stage}"
        );
        assert_eq!(cache_bytes(&fixture.service), cache_before);
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents_before
        );
        for (index, id) in fixture.documents.iter().enumerate() {
            assert_eq!(
                serde_json::to_value(fixture.service.store.read(id).unwrap()).unwrap(),
                serde_json::to_value(&sources_before[index]).unwrap()
            );
            assert_eq!(
                fixture.service.store.read_chat(id).unwrap(),
                history_before[index]
            );
        }
        fixture = fixture.reopen();
        assert_eq!(
            fixture.service.status().configuration,
            Some(preference.clone())
        );
        assert_eq!(std::fs::read(&preference_path).unwrap(), preference_bytes);
        assert_eq!(cache_bytes(&fixture.service), cache_before);
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents_before
        );
        fixture.service.step(&models).await.unwrap();
        assert_eq!(old_calls.calls(), (0, 0));
        assert_eq!(future_calls.calls(), (0, 0));
    }
    server.abort();
}
fn assert_complete(
    service: &LibraryPreparation,
    documents: &[String; 3],
    selected_model: &str,
    generation: u64,
) {
    for id in documents {
        let source = service.store.read(id).unwrap();
        let projection = service.summary(id).unwrap();
        let record = projection["record"].clone();
        assert_eq!(projection.as_object().unwrap().len(), 4);
        assert_eq!(
            projection,
            json!({"document_id":id,"revision":crate::store::VersionToken::derive(&source.meta,&source.body_html).body,"state":"current","record":record})
        );
        assert_eq!(record.as_object().unwrap().len(), 13);
        assert_eq!(
            record,
            json!({"schema":2,"identity":service.identity,"document_id":id,"revision":projection["revision"],"source_modified":source.meta.modified,
            "provider":"gemini","model":selected_model,"generation":generation,"prompt_version":4,"language":"en","summary":record["summary"],"completed_at":record["completed_at"],"usage":record["usage"]})
        );
        assert!(record["summary"].as_str().unwrap().ends_with(')'));
        assert!(record["completed_at"].as_str().unwrap().contains('T'));
        assert_eq!(record["usage"]["total"], 18);
        assert_eq!(service.summary_metadata(&source.meta), projection);
    }
    let scopes = service.folder_summary_scopes().unwrap();
    assert_eq!(scopes.len(), 5);
    for ((folder, direct), projection) in scopes {
        let record = projection["record"].clone();
        let count = projection["recursive_document_count"].as_u64().unwrap();
        assert_eq!(projection.as_object().unwrap().len(), 9);
        assert_eq!(
            projection,
            json!({"identity":service.identity,"scope":scope(folder.as_deref(),direct),"state":"current","direct_document_count":1,"recursive_document_count":count,"coverage":{"current":count,"pending":0,"failed":0},"membership_fingerprint":record["membership_fingerprint"],"record":record,"error":null})
        );
        assert_eq!(record.as_object().unwrap().len(), 16);
        assert_eq!(
            record,
            json!({"schema":2,"identity":service.identity,"scope":projection["scope"],"provider":"gemini","model":selected_model,"generation":generation,"prompt_version":4,"language":"en","membership_fingerprint":projection["membership_fingerprint"],"included_children":record["included_children"],"direct_document_count":1,"recursive_document_count":count,"coverage":projection["coverage"],"summary":record["summary"],"completed_at":record["completed_at"],"usage":record["usage"]})
        );
        assert!(record["included_children"]
            .as_array()
            .is_some_and(|children| !children.is_empty()));
        assert!(record["summary"].as_str().unwrap().ends_with(')'));
        assert!(record["completed_at"].as_str().unwrap().contains('T'));
        assert_eq!(record["usage"]["total"], 18);
    }
}

fn assert_progress(service: &LibraryPreparation, documents: usize, aggregates: usize) {
    let status = service.status();
    assert_eq!(status.completed, documents);
    assert_eq!((status.queued, status.failed, status.excluded), (0, 0, 0));
    assert_eq!(
        serde_json::to_value(status.folders).unwrap(),
        json!({"eligible":aggregates,"completed":aggregates,"queued":0,"failed":0})
    );
}

fn assert_current_document(
    service: &LibraryPreparation,
    id: &str,
    selected_model: &str,
    generation: u64,
    language: &str,
) {
    let source = service.store.read(id).unwrap();
    let projection = service.summary(id).unwrap();
    let record = projection["record"].clone();
    let revision = crate::store::VersionToken::derive(&source.meta, &source.body_html).body;
    assert_eq!(
        projection,
        json!({"document_id":id,"revision":revision,"state":"current","record":record})
    );
    assert_eq!(
        record,
        json!({"schema":2,"identity":service.identity,"document_id":id,"revision":revision,"source_modified":source.meta.modified,
        "provider":"gemini","model":selected_model,"generation":generation,"prompt_version":4,"language":language,
        "summary":record["summary"],"completed_at":record["completed_at"],"usage":serde_json::to_value(crate::llm::TokenUsage {input:Some(11),output:Some(7),total:Some(18),..Default::default()}).unwrap()})
    );
    assert_eq!(record.as_object().unwrap().len(), 13);
    assert!(record["completed_at"].as_str().unwrap().contains('T'));
    assert!(record["summary"].as_str().unwrap().starts_with(
        if selected_model.ends_with("model-a") {
            "A:"
        } else {
            "B:"
        }
    ));
    assert!(record["summary"].as_str().unwrap().ends_with(')'));
    assert_eq!(service.summary_metadata(&source.meta), projection);
}

fn assert_current_aggregate(
    service: &LibraryPreparation,
    key: &(Option<String>, bool),
    selected_model: &str,
    generation: u64,
    language: &str,
) {
    assert_aggregate(service, key, selected_model, generation, language, None);
}

fn assert_aggregate(
    service: &LibraryPreparation,
    key: &(Option<String>, bool),
    selected_model: &str,
    generation: u64,
    language: &str,
    expected_current: Option<usize>,
) {
    let scopes = service.folder_summary_scopes().unwrap();
    let projection = &scopes[key];
    let record = &projection["record"];
    let documents = service.store.list().unwrap();
    let folders = service.folders.folders().unwrap();
    let assignments = service
        .folders
        .folders_for(documents.iter().map(|d| d.id.as_str()))
        .unwrap();
    let direct = documents
        .iter()
        .filter(|d| !d.archived && assignments[&d.id] == key.0)
        .count();
    fn total(
        folder: Option<&str>,
        documents: &[crate::store::DocumentMeta],
        folders: &[crate::library_folders::FolderRecord],
        assignments: &std::collections::HashMap<String, Option<String>>,
    ) -> usize {
        documents
            .iter()
            .filter(|d| !d.archived && assignments[&d.id].as_deref() == folder)
            .count()
            + folders
                .iter()
                .filter(|f| f.parent_id.as_deref() == folder)
                .map(|f| total(Some(&f.id), documents, folders, assignments))
                .sum::<usize>()
    }
    let count = if key.1 {
        direct
    } else {
        total(key.0.as_deref(), &documents, &folders, &assignments)
    };
    let mut included = Vec::new();
    for document in documents
        .iter()
        .filter(|d| !d.archived && assignments[&d.id] == key.0)
    {
        let note = service.summary(&document.id).unwrap();
        if note["state"] == "current" {
            included.push(json!({"kind":"document","id":document.id,"revision":note["revision"]}));
        }
    }
    if !key.1 {
        for folder in folders.iter().filter(|f| f.parent_id == key.0) {
            let child = &scopes[&(Some(folder.id.clone()), false)];
            if !child["record"].is_null() {
                included.push(json!({"kind":"folder","id":folder.id,"revision":child["membership_fingerprint"]}));
            }
        }
    }
    included.sort_by(|a, b| {
        (a["kind"].as_str(), a["id"].as_str()).cmp(&(b["kind"].as_str(), b["id"].as_str()))
    });
    let current = expected_current.unwrap_or(count);
    let coverage = json!({"current":current,"pending":count-current,"failed":0});
    let state = if current == count {
        "current"
    } else {
        "partial"
    };
    assert_eq!(
        projection,
        &json!({"identity":service.identity,"scope":scope(key.0.as_deref(),key.1),"state":state,"direct_document_count":direct,"recursive_document_count":count,"coverage":coverage,"membership_fingerprint":record["membership_fingerprint"],"record":record,"error":null})
    );
    assert_eq!(
        record,
        &json!({"schema":2,"identity":service.identity,"scope":projection["scope"],"provider":"gemini","model":selected_model,"generation":generation,"prompt_version":4,"language":language,
        "membership_fingerprint":projection["membership_fingerprint"],"included_children":included,"direct_document_count":direct,"recursive_document_count":count,"coverage":coverage,
        "summary":record["summary"],"completed_at":record["completed_at"],"usage":serde_json::to_value(crate::llm::TokenUsage {input:Some(11),output:Some(7),total:Some(18),..Default::default()}).unwrap()})
    );
    assert_eq!(projection.as_object().unwrap().len(), 9);
    assert_eq!(record.as_object().unwrap().len(), 16);
    assert!(record["completed_at"].as_str().unwrap().contains('T'));
    assert!(record["summary"].as_str().unwrap().starts_with(
        if selected_model.ends_with("model-a") {
            "A:"
        } else {
            "B:"
        }
    ));
    assert!(record["summary"].as_str().unwrap().ends_with(')'));
}

#[tokio::test]
async fn ut_pap_653_656_model_policy_preserves_complete_legacy_cache_and_progress() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: choosing B hides or rewrites one A record, changes the
    // existing configuration-bound fingerprint, clears completed progress,
    // regenerates once during migration/relaunch, or needs an available model
    // merely to read complete cached facts.
    let mut fixture = Fixture::new().await;
    let documents = document_projections(&fixture.service, &fixture.documents);
    let scopes = fixture.service.folder_summary_scopes().unwrap();
    let bytes = cache_bytes(&fixture.service);
    assert_eq!(bytes.len(), 8);
    let sources: Vec<_> = fixture
        .documents
        .iter()
        .map(|id| fixture.service.store.read(id).unwrap())
        .collect();
    let histories: Vec<_> = fixture
        .documents
        .iter()
        .map(|id| fixture.service.store.read_chat(id).unwrap())
        .collect();
    let calls = fixture.a.calls();
    // Independently vary only provider while keeping the exact model ID.
    // A residual selected-provider comparison must fail this preservation.
    for provider in ["ollama", "gemini"] {
        let mut config = fixture.service.status().configuration.unwrap();
        config.model = Some(crate::library_preparation::tests::test_model_parts(
            provider, "model-a",
        ));
        fixture.service.configure(config, &fixture.models).unwrap();
        assert_complete(&fixture.service, &fixture.documents, "gemini/model-a", 1);
        assert_progress(&fixture.service, 3, 5);
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents
        );
        assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
        assert_eq!(cache_bytes(&fixture.service), bytes);
        fixture.service.step(&fixture.models).await.unwrap();
        fixture.service.folder_step(&fixture.models).await.unwrap();
        assert_eq!(fixture.a.calls(), calls);
        assert_eq!(fixture.b.calls(), (0, 0));
    }
    let mut generation = fixture.service.status().configuration.unwrap().generation;
    for (id, enabled, paused) in [
        (Some("model-b"), true, true),
        (Some("model-b"), true, false),
        (Some("model-a"), true, false),
        (Some("model-b"), true, false),
        (None, false, false),
    ] {
        let previous = fixture.service.status().configuration.unwrap();
        let config = fixture.choose(id, enabled, paused);
        generation += u64::from(previous.model != config.model);
        assert_eq!(
            config,
            Configuration {
                enabled,
                model: id.map(model),
                paused,
                generation,
                language: "en".into(),
            }
        );
        assert_complete(&fixture.service, &fixture.documents, "gemini/model-a", 1);
        assert_progress(&fixture.service, 3, 5);
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents
        );
        assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
        assert_eq!(cache_bytes(&fixture.service), bytes);
        fixture.service.step(&fixture.models).await.unwrap();
        fixture.service.folder_step(&fixture.models).await.unwrap();
        assert_progress(&fixture.service, 3, 5);
        assert_eq!(fixture.a.calls(), calls);
        assert_eq!(fixture.b.calls(), (0, 0));
    }
    fixture.choose(Some("model-b"), true, false);
    fixture = fixture.reopen();
    let unavailable = ModelRegistry::fixed(Vec::new());
    fixture.service.step(&unavailable).await.unwrap();
    fixture.service.folder_step(&unavailable).await.unwrap();
    assert_complete(&fixture.service, &fixture.documents, "gemini/model-a", 1);
    assert_progress(&fixture.service, 3, 5);
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents
    );
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
    assert_eq!(cache_bytes(&fixture.service), bytes);
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
    for (index, id) in fixture.documents.iter().enumerate() {
        let current = fixture.service.store.read(id).unwrap();
        assert_eq!(current.meta, sources[index].meta);
        assert_eq!(current.body_html, sources[index].body_html);
        assert_eq!(
            fixture.service.store.read_chat(id).unwrap(),
            histories[index]
        );
    }
}

#[tokio::test]
async fn ut_pap_653_656_obsolete_metadata_jobs_do_not_hide_complete_notes() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a body=false obsolete error/token overrides valid source
    // facts, changes ancestor coverage/fingerprints or makes B infer again.
    let fixture = Fixture::new().await;
    let documents = document_projections(&fixture.service, &fixture.documents);
    let scopes = fixture.service.folder_summary_scopes().unwrap();
    let bytes = cache_bytes(&fixture.service);
    let calls = fixture.a.calls();
    for (index, id) in fixture.documents.iter().enumerate() {
        let pending = Pending {
            token: format!("old-metadata-{index}"),
            body: false,
            error: Some("Old A metadata-only attempt".into()),
            generation: 1,
            prompt_version: 4,
            enrolled: None,
        };
        persistence::write_pending(&fixture.service.root, id, &pending).unwrap();
        fixture
            .service
            .state
            .lock()
            .unwrap()
            .pending
            .insert(id.clone(), pending);
    }
    fixture.choose(Some("model-b"), true, true);
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents
    );
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
    fixture.choose(Some("model-b"), true, false);
    fixture.service.step(&fixture.models).await.unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_progress(&fixture.service, 3, 5);
    assert!(fixture.service.state.lock().unwrap().pending.is_empty());
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents
    );
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
    assert_eq!(cache_bytes(&fixture.service), bytes);
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
}

#[tokio::test]
async fn ut_pap_653_656_new_policy_only_rebuilds_genuinely_affected_content() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: missing, changed, old failed, schema or prompt work uses
    // A after choosing B, or the unrelated root/direct note is regenerated.
    for fault in ["body", "missing", "failed", "schema", "prompt"] {
        let fixture = Fixture::new().await;
        let before_documents = document_projections(&fixture.service, &fixture.documents);
        let before_scopes = fixture.service.folder_summary_scopes().unwrap();
        let before_bytes = cache_bytes(&fixture.service);
        let affected = &fixture.documents[1];
        match fault {
            "body" | "failed" => {
                fixture
                    .service
                    .store
                    .update(
                        affected,
                        None,
                        Some("<p>Friday repair is now approved for €540.</p>"),
                        "",
                        None,
                    )
                    .unwrap();
                if fault == "failed" {
                    let token = fixture.service.state.lock().unwrap().pending[affected]
                        .token
                        .clone();
                    fixture
                        .service
                        .fail(affected, &token, "A could not prepare changed facts".into())
                        .unwrap();
                }
            }
            "missing" => {
                std::fs::remove_file(fixture.service.root.join("summaries").join(affected)).unwrap()
            }
            "schema" | "prompt" => {
                let mut record = persistence::read_summary(&fixture.service.root, affected)
                    .unwrap()
                    .unwrap();
                if fault == "schema" {
                    record.schema = 1;
                } else {
                    record.prompt_version = 3;
                }
                persistence::write_summary(&fixture.service.root, affected, &record).unwrap();
            }
            _ => unreachable!(),
        }
        let calls = fixture.a.calls();
        let configuration = fixture.choose(Some("model-b"), true, false);
        for _ in 0..3 {
            fixture.service.step(&fixture.models).await.unwrap();
        }
        for _ in 0..5 {
            fixture.service.folder_step(&fixture.models).await.unwrap();
        }
        assert_progress(&fixture.service, 3, 5);
        assert_eq!(fixture.a.calls(), calls);
        assert_eq!(
            fixture.b.calls(),
            (4, 4),
            "{fault}: one document plus parent/direct, parent/recursive and root/recursive"
        );
        let result = fixture.service.summary(affected).unwrap();
        assert_current_document(
            &fixture.service,
            affected,
            "gemini/model-b",
            configuration.generation,
            "en",
        );
        assert_eq!(result["state"], "current");
        assert_eq!(result["record"]["model"], "gemini/model-b");
        assert_eq!(result["record"]["generation"], configuration.generation);
        assert_eq!(result["record"]["schema"], 2);
        assert_eq!(result["record"]["prompt_version"], 4);
        assert_eq!(result["record"].as_object().unwrap().len(), 13);
        assert!(result["record"]["summary"]
            .as_str()
            .unwrap()
            .starts_with("B:"));
        for index in [0, 2] {
            assert_eq!(
                fixture.service.summary(&fixture.documents[index]).unwrap(),
                before_documents[index]
            );
            let key = format!("summaries/{}", fixture.documents[index]);
            assert_eq!(cache_bytes(&fixture.service)[&key], before_bytes[&key]);
        }
        let after = fixture.service.folder_summary_scopes().unwrap();
        for key in [(None, true), (Some(fixture.child.clone()), false)] {
            assert_eq!(after[&key], before_scopes[&key]);
            let file = format!("folder-summaries/{}", scope_key(&after[&key]["scope"]));
            assert_eq!(cache_bytes(&fixture.service)[&file], before_bytes[&file]);
        }
        for key in [
            (None, false),
            (Some(fixture.parent.clone()), false),
            (Some(fixture.parent.clone()), true),
        ] {
            assert_current_aggregate(
                &fixture.service,
                &key,
                "gemini/model-b",
                configuration.generation,
                "en",
            );
            assert_eq!(after[&key].as_object().unwrap().len(), 9);
            assert_eq!(after[&key]["record"].as_object().unwrap().len(), 16);
            assert_eq!(after[&key]["state"], "current");
            assert_eq!(after[&key]["record"]["provider"], "gemini");
            assert_eq!(after[&key]["record"]["model"], "gemini/model-b");
            assert_eq!(
                after[&key]["record"]["generation"],
                configuration.generation
            );
            assert_ne!(
                after[&key]["membership_fingerprint"],
                before_scopes[&key]["membership_fingerprint"]
            );
        }
    }
}

#[tokio::test]
async fn ut_pap_653_656_model_choice_preserves_unchanged_partial_gists() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: the same current/pending facts synthesize again solely
    // because selection or a pending execution token/generation changed.
    let fixture = Fixture::new().await;
    let leaf = &fixture.documents[2];
    std::fs::remove_file(fixture.service.root.join("summaries").join(leaf)).unwrap();
    fixture.service.enroll(leaf, true).unwrap();
    for _ in 0..3 {
        fixture.service.folder_step(&fixture.models).await.unwrap();
    }
    let before = fixture.service.folder_summary_scopes().unwrap();
    let bytes = cache_bytes(&fixture.service);
    let progress = serde_json::to_value(fixture.service.status().folders).unwrap();
    for (key, current) in [
        ((None, false), 2),
        ((Some(fixture.parent.clone()), false), 1),
    ] {
        assert_aggregate(
            &fixture.service,
            &key,
            "gemini/model-a",
            1,
            "en",
            Some(current),
        );
        assert_eq!(before[&key]["state"], "partial");
        assert_eq!(before[&key]["coverage"]["pending"], 1);
        assert_eq!(before[&key]["record"].as_object().unwrap().len(), 16);
    }
    let calls = fixture.a.calls();
    fixture.choose(Some("model-b"), true, true);
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), before);
    assert_eq!(fixture.service.status().completed, 2);
    assert_eq!(
        serde_json::to_value(fixture.service.status().folders).unwrap(),
        progress
    );
    fixture.choose(Some("model-b"), true, false);
    let old_token = fixture.service.state.lock().unwrap().pending[leaf]
        .token
        .clone();
    fixture.service.enroll(leaf, true).unwrap();
    assert_ne!(
        fixture.service.state.lock().unwrap().pending[leaf].token,
        old_token
    );
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), before);
    assert_eq!(cache_bytes(&fixture.service), bytes);
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
    fixture.service.step(&fixture.models).await.unwrap();
    for _ in 0..5 {
        fixture.service.folder_step(&fixture.models).await.unwrap();
    }
    assert_progress(&fixture.service, 3, 5);
    assert_eq!(
        fixture.b.calls(),
        (4, 4),
        "only the missing child and its three ancestors become new work"
    );
    let after = fixture.service.folder_summary_scopes().unwrap();
    for key in [(None, true), (Some(fixture.parent.clone()), true)] {
        assert_eq!(after[&key], before[&key]);
    }
    for key in [
        (None, false),
        (Some(fixture.parent.clone()), false),
        (Some(fixture.child.clone()), false),
    ] {
        assert_current_aggregate(
            &fixture.service,
            &key,
            "gemini/model-b",
            fixture.service.status().configuration.unwrap().generation,
            "en",
        );
        assert_eq!(after[&key]["state"], "current");
        assert_eq!(after[&key]["record"]["model"], "gemini/model-b");
    }
}

#[tokio::test]
async fn ut_pap_653_656_language_and_membership_still_invalidate() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: independence from model accidentally admits another
    // language or changed membership, or rebuilds unrelated direct content.
    let fixture = Fixture::new().await;
    let mut config = fixture.choose(Some("model-b"), true, false);
    config.language = "de".into();
    fixture.service.configure(config, &fixture.models).unwrap();
    assert_eq!(fixture.service.status().completed, 0);
    for id in &fixture.documents {
        assert!(fixture.service.summary(id).unwrap()["record"].is_null());
    }
    for projection in fixture.service.folder_summary_scopes().unwrap().values() {
        assert!(projection["record"].is_null());
    }
    for _ in 0..3 {
        fixture.service.step(&fixture.models).await.unwrap();
    }
    for _ in 0..6 {
        fixture.service.folder_step(&fixture.models).await.unwrap();
    }
    assert_eq!(fixture.b.calls(), (8, 8));
    assert_progress(&fixture.service, 3, 5);
    for id in &fixture.documents {
        assert_eq!(
            fixture.service.summary(id).unwrap()["record"]["language"],
            "de"
        );
        assert_current_document(
            &fixture.service,
            id,
            "gemini/model-b",
            fixture.service.status().configuration.unwrap().generation,
            "de",
        );
    }
    for (key, projection) in fixture.service.folder_summary_scopes().unwrap() {
        assert_eq!(projection["record"]["language"], "de");
        assert_current_aggregate(
            &fixture.service,
            &key,
            "gemini/model-b",
            fixture.service.status().configuration.unwrap().generation,
            "de",
        );
    }

    let fixture = Fixture::new().await;
    let notes = document_projections(&fixture.service, &fixture.documents);
    let before = fixture.service.folder_summary_scopes().unwrap();
    let destination = fixture
        .service
        .folders
        .create(Some(&fixture.parent), "Harbor")
        .unwrap();
    fixture
        .service
        .folders
        .assign(&fixture.documents[2], Some(&destination.id))
        .unwrap();
    fixture.choose(Some("model-b"), true, false);
    fixture.service.step(&fixture.models).await.unwrap();
    for _ in 0..5 {
        fixture.service.folder_step(&fixture.models).await.unwrap();
    }
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        notes
    );
    assert_eq!(fixture.b.calls(), (3, 3));
    assert_progress(&fixture.service, 3, 6);
    let after = fixture.service.folder_summary_scopes().unwrap();
    for key in [(None, true), (Some(fixture.parent.clone()), true)] {
        assert_eq!(after[&key], before[&key]);
    }
    let empty = &after[&(Some(fixture.child.clone()), false)];
    assert_eq!(empty.as_object().unwrap().len(), 9);
    assert_eq!(empty["state"], "empty");
    assert_eq!(empty["recursive_document_count"], 0);
    assert_eq!(
        empty["coverage"],
        json!({"current":0,"pending":0,"failed":0})
    );
    assert!(empty["record"].is_null());
    for key in [
        (None, false),
        (Some(fixture.parent.clone()), false),
        (Some(destination.id), false),
    ] {
        assert_current_aggregate(
            &fixture.service,
            &key,
            "gemini/model-b",
            fixture.service.status().configuration.unwrap().generation,
            "en",
        );
        assert_eq!(after[&key]["state"], "current");
        assert_eq!(after[&key]["record"]["model"], "gemini/model-b");
        assert_eq!(after[&key].as_object().unwrap().len(), 9);
        assert_eq!(after[&key]["record"].as_object().unwrap().len(), 16);
    }
}

#[tokio::test]
async fn ut_pap_653_model_policy_rejects_old_inflight_publication_and_token() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: relaxing completed cache reuse lets an old A reply
    // publish under superseded policy, consume B's token, or change the source.
    struct Held {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        calls: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl LlmClient for Held {
        fn name(&self) -> String {
            "held-old-model".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            _: Vec<ToolMessage>,
            _: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            self.release.notified().await;
            Ok(crate::llm::ToolChatStep::unmeasured(
                ToolChatResponse::Message("Late obsolete A prose".into()),
            ))
        }
    }
    let (_directory, service, id) = super::tests::fixture();
    service
        .store
        .update(
            &id,
            None,
            Some("<p>Friday repair is approved for €320.</p>"),
            "",
            None,
        )
        .unwrap();
    let source = service.store.read(&id).unwrap();
    let history = service.store.read_chat(&id).unwrap();
    let held = Arc::new(Held {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        calls: AtomicUsize::new(0),
    });
    let b = RecordingClient::new("B");
    let mut a_entry = super::tests::registry("gemini").snapshot().remove(0);
    a_entry.id = "gemini/model-a".into();
    a_entry.client = Some(held.clone());
    let mut b_entry = a_entry.clone();
    b_entry.id = "gemini/model-b".into();
    b_entry.client = Some(b.clone());
    let models = Arc::new(ModelRegistry::fixed(vec![a_entry, b_entry]));
    service
        .configure(
            Configuration {
                enabled: true,
                model: Some(model("model-a")),
                ..Default::default()
            },
            &models,
        )
        .unwrap();
    let old = service.status().configuration.unwrap();
    let running_service = service.clone();
    let running_models = models.clone();
    let running = tokio::spawn(async move { running_service.step(&running_models).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), held.entered.notified())
        .await
        .unwrap();
    let token = service.state.lock().unwrap().pending[&id].token.clone();
    let mut changed = old.clone();
    changed.model = Some(model("model-b"));
    changed.paused = true;
    service.configure(changed.clone(), &models).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    held.release.notify_one();
    let late = Summary {
        schema: 2,
        identity: service.identity.clone(),
        document_id: id.clone(),
        revision: crate::store::VersionToken::derive(&source.meta, &source.body_html).body,
        source_modified: source.meta.modified.clone(),
        provider: "gemini".into(),
        model: "gemini/model-a".into(),
        generation: old.generation,
        prompt_version: 4,
        language: "en".into(),
        summary: "Late obsolete A prose".into(),
        completed_at: "2026-10-13T00:00:00Z".into(),
        usage: None,
    };
    assert!(!service.publish(&id, &token, &old, late.clone()).unwrap());
    assert_eq!(b.calls(), (0, 0));
    assert!(service.summary(&id).unwrap()["record"].is_null());
    changed.paused = false;
    service.configure(changed, &models).unwrap();
    service.enroll(&id, true).unwrap();
    let newer = service.state.lock().unwrap().pending[&id].token.clone();
    assert_ne!(newer, token);
    assert!(!service
        .publish(&id, &token, &service.status().configuration.unwrap(), late)
        .unwrap());
    assert_eq!(service.state.lock().unwrap().pending[&id].token, newer);
    service.step(&models).await.unwrap();
    let result = service.summary(&id).unwrap();
    assert_eq!(result["record"]["model"], "gemini/model-b");
    assert_eq!(result["record"]["generation"], 2);
    assert_eq!(held.calls.load(Ordering::SeqCst), 1);
    assert_eq!(b.calls(), (1, 1));
    assert_eq!(service.store.read(&id).unwrap().meta, source.meta);
    assert_eq!(service.store.read(&id).unwrap().body_html, source.body_html);
    assert_eq!(service.store.read_chat(&id).unwrap(), history);
}

#[tokio::test]
async fn ut_pap_656_model_policy_cancels_old_aggregate_without_touching_other_cache() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: an old A aggregate success/error publishes after a B
    // policy switch, poisons B's job, or regenerates unrelated complete scopes.
    struct Held {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
        fail: bool,
        calls: AtomicUsize,
    }
    #[async_trait::async_trait]
    impl LlmClient for Held {
        fn name(&self) -> String {
            "held-old-aggregate-policy".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            _: Vec<ToolMessage>,
            tools: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            assert_eq!(
                tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                vec![
                    "get_folder_summary_info",
                    "list_folder_summary_inputs",
                    "read_folder_summary_input"
                ]
            );
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            self.release.notified().await;
            if self.fail {
                Err(crate::llm::LlmError::Protocol(
                    "Late obsolete A aggregate error".into(),
                ))
            } else {
                Ok(crate::llm::ToolChatStep::unmeasured(
                    ToolChatResponse::Message("Late obsolete A aggregate prose".into()),
                ))
            }
        }
    }
    for fail in [false, true] {
        let fixture = Fixture::new().await;
        let documents = document_projections(&fixture.service, &fixture.documents);
        let before = fixture.service.folder_summary_scopes().unwrap();
        let key = (None, true);
        let path = folder_path(&fixture.service, &before[&key]["scope"]);
        std::fs::remove_file(&path).unwrap();
        let held = Arc::new(Held {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            fail,
            calls: AtomicUsize::new(0),
        });
        let mut entries = fixture.models.snapshot();
        entries
            .iter_mut()
            .find(|e| e.id == "gemini/model-a")
            .unwrap()
            .client = Some(held.clone());
        let models = Arc::new(ModelRegistry::fixed(entries));
        let service = fixture.service.clone();
        let running_models = models.clone();
        let running = tokio::spawn(async move { service.folder_step(&running_models).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), held.entered.notified())
            .await
            .unwrap();
        let captured_job = std::fs::read(
            fixture
                .service
                .root
                .join("folder-pending")
                .join(scope_key(&scope(None, true))),
        )
        .unwrap();
        let chosen = fixture.choose(Some("model-b"), true, true);
        tokio::time::timeout(std::time::Duration::from_secs(5), running)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        held.release.notify_one();
        assert!(
            !path.exists(),
            "obsolete aggregate success must not publish"
        );
        assert_eq!(
            std::fs::read(
                fixture
                    .service
                    .root
                    .join("folder-pending")
                    .join(scope_key(&scope(None, true)))
            )
            .unwrap(),
            captured_job,
            "obsolete success/error must not rewrite the pending job"
        );
        assert_eq!(fixture.b.calls(), (0, 0));
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents
        );
        let unchanged = fixture.service.folder_summary_scopes().unwrap();
        for (scope, projection) in &before {
            if scope != &key {
                assert_eq!(&unchanged[scope], projection);
            }
        }
        fixture.choose(Some("model-b"), true, false);
        fixture.service.folder_step(&fixture.models).await.unwrap();
        fixture.service.folder_step(&fixture.models).await.unwrap();
        assert_progress(&fixture.service, 3, 5);
        assert_current_aggregate(
            &fixture.service,
            &key,
            "gemini/model-b",
            chosen.generation,
            "en",
        );
        assert_eq!(fixture.b.calls(), (1, 1));
        assert_eq!(held.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents
        );
        let after = fixture.service.folder_summary_scopes().unwrap();
        for (scope, projection) in &before {
            if scope != &key {
                assert_eq!(&after[scope], projection);
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_656_cache_policy_retains_prompt_schema_and_child_content_guards() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: accepting an old model's complete notes also accepts an
    // obsolete aggregate schema/prompt or changed child gist, or invalidates
    // the unrelated root/direct and parent/direct content.
    for fault in ["schema", "prompt", "child-summary"] {
        let fixture = Fixture::new().await;
        let before = fixture.service.folder_summary_scopes().unwrap();
        let leaf = (Some(fixture.child.clone()), false);
        if fault == "child-summary" {
            let id = &fixture.documents[2];
            let mut record = persistence::read_summary(&fixture.service.root, id)
                .unwrap()
                .unwrap();
            record.summary =
                "A: updated recorded source gist. [Source](https://example.invalid/updated)".into();
            persistence::write_summary(&fixture.service.root, id, &record).unwrap();
        } else {
            let mut record = before[&leaf]["record"].clone();
            record[if fault == "schema" {
                "schema"
            } else {
                "prompt_version"
            }] = json!(if fault == "schema" { 1 } else { 3 });
            persistence::atomic(
                &folder_path(&fixture.service, &record["scope"]),
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
        }
        let documents = document_projections(&fixture.service, &fixture.documents);
        let chosen = fixture.choose(Some("model-b"), true, false);
        let invalid = fixture.service.folder_summary_scopes().unwrap();
        for key in [
            (None, false),
            (Some(fixture.parent.clone()), false),
            leaf.clone(),
        ] {
            assert!(
                invalid[&key]["record"].is_null(),
                "{fault}: changed content is not current"
            );
        }
        fixture.service.step(&fixture.models).await.unwrap();
        for _ in 0..5 {
            fixture.service.folder_step(&fixture.models).await.unwrap();
        }
        assert_progress(&fixture.service, 3, 5);
        assert_eq!(
            fixture.b.calls(),
            (3, 3),
            "{fault}: three affected aggregate scopes, no document generation"
        );
        assert_eq!(
            document_projections(&fixture.service, &fixture.documents),
            documents
        );
        let after = fixture.service.folder_summary_scopes().unwrap();
        for key in [(None, true), (Some(fixture.parent.clone()), true)] {
            assert_eq!(after[&key], before[&key]);
        }
        for key in [(None, false), (Some(fixture.parent.clone()), false), leaf] {
            assert_current_aggregate(
                &fixture.service,
                &key,
                "gemini/model-b",
                chosen.generation,
                "en",
            );
        }
    }
}

#[tokio::test]
async fn ut_pap_656_model_choice_retries_needed_failed_aggregate_only() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a failed missing aggregate keeps an obsolete A error
    // forever under B, or retrying it regenerates complete sibling scopes.
    let fixture = Fixture::new().await;
    let before = fixture.service.folder_summary_scopes().unwrap();
    let documents = document_projections(&fixture.service, &fixture.documents);
    let key = (None, true);
    std::fs::remove_file(folder_path(&fixture.service, &before[&key]["scope"])).unwrap();
    let stale = fixture.service.folder_summary_scopes().unwrap();
    let job_path = fixture
        .service
        .root
        .join("folder-pending")
        .join(scope_key(&stale[&key]["scope"]));
    persistence::atomic(&job_path,&serde_json::to_vec(&json!({"fingerprint":stale[&key]["membership_fingerprint"],"error":"A transport failed for this missing scope"})).unwrap()).unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_eq!(
        fixture.service.folder_summary_scopes().unwrap()[&key]["state"],
        "failed"
    );
    assert_eq!(fixture.a.script.requests().len(), 8);
    let chosen = fixture.choose(Some("model-b"), true, true);
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_eq!(fixture.b.calls(), (0, 0));
    fixture.choose(Some("model-b"), true, false);
    fixture.service.folder_step(&fixture.models).await.unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_progress(&fixture.service, 3, 5);
    assert_current_aggregate(
        &fixture.service,
        &key,
        "gemini/model-b",
        chosen.generation,
        "en",
    );
    assert_eq!(fixture.b.calls(), (1, 1));
    assert!(!job_path.exists());
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents
    );
    let after = fixture.service.folder_summary_scopes().unwrap();
    for (scope, value) in before {
        if scope != key {
            assert_eq!(after[&scope], value);
        }
    }
}

#[tokio::test]
async fn ut_pap_656_ready_old_error_rechecks_full_configuration_before_job_write() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a ready old transport error stores a terminal failure
    // after policy changed, because semantic membership is still identical.
    // The fixture changes the captured-policy boundary without its normal
    // notification to isolate the ready-response race; this is supporting
    // unit evidence, not a user-perspective or provider qualification.
    use futures::FutureExt;
    struct SwitchFailure {
        service: std::sync::Weak<LibraryPreparation>,
    }
    #[async_trait::async_trait]
    impl LlmClient for SwitchFailure {
        fn name(&self) -> String {
            "ready-old-aggregate-error".into()
        }
        fn supports_tools(&self) -> bool {
            true
        }
        async fn chat_stream(
            &self,
            _: crate::llm::ChatRequest,
        ) -> Result<crate::llm::TokenStream, crate::llm::LlmError> {
            unreachable!()
        }
        async fn chat_tools(
            &self,
            _: Vec<ToolMessage>,
            tools: &[crate::llm::ToolSpec],
        ) -> Result<crate::llm::ToolChatStep, crate::llm::LlmError> {
            assert_eq!(
                tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .collect::<Vec<_>>(),
                vec![
                    "get_folder_summary_info",
                    "list_folder_summary_inputs",
                    "read_folder_summary_input"
                ]
            );
            let service = self.service.upgrade().unwrap();
            let mut config = service.status().configuration.unwrap();
            config.model = Some(model("model-b"));
            config.generation += 1;
            persistence::write_configuration(&service.profile, &config).unwrap();
            service.state.lock().unwrap().configuration = Ok(config);
            Err(crate::llm::LlmError::Protocol(
                "Ready obsolete A transport failure".into(),
            ))
        }
    }
    let fixture = Fixture::new().await;
    let before = fixture.service.folder_summary_scopes().unwrap();
    let key = (None, true);
    std::fs::remove_file(folder_path(&fixture.service, &before[&key]["scope"])).unwrap();
    while fixture.service.wake.notified().now_or_never().is_some() {}
    let mut entries = fixture.models.snapshot();
    entries
        .iter_mut()
        .find(|e| e.id == "gemini/model-a")
        .unwrap()
        .client = Some(Arc::new(SwitchFailure {
        service: Arc::downgrade(&fixture.service),
    }));
    let models = ModelRegistry::fixed(entries);
    fixture.service.folder_step(&models).await.unwrap();
    let job_path = fixture
        .service
        .root
        .join("folder-pending")
        .join(scope_key(&scope(None, true)));
    let job: Value = serde_json::from_slice(&std::fs::read(&job_path).unwrap()).unwrap();
    assert!(
        job["error"].is_null(),
        "obsolete ready errors cannot poison the new policy's unchanged semantic job"
    );
    assert_eq!(fixture.b.calls(), (0, 0));
    fixture.service.folder_step(&fixture.models).await.unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_progress(&fixture.service, 3, 5);
    assert_current_aggregate(&fixture.service, &key, "gemini/model-b", 2, "en");
    assert_eq!(fixture.b.calls(), (1, 1));
}

#[tokio::test]
async fn ut_pap_653_blank_document_attribution_is_not_valid_completed_content() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: removing selected-model equality also admits empty or
    // whitespace provider/model attribution, or repairing it rewrites genuine
    // unrelated notes instead of retaining their original complete fields.
    for field in ["provider", "model"] {
        for blank in ["", " \t\n "] {
            let fixture = Fixture::new().await;
            let id = &fixture.documents[2];
            let before_documents = document_projections(&fixture.service, &fixture.documents);
            let before_scopes = fixture.service.folder_summary_scopes().unwrap();
            let bytes = cache_bytes(&fixture.service);
            let sources: Vec<_> = fixture
                .documents
                .iter()
                .map(|id| fixture.service.store.read(id).unwrap())
                .collect();
            let mut record = serde_json::to_value(
                persistence::read_summary(&fixture.service.root, id)
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            record[field] = json!(blank);
            persistence::atomic(
                &fixture.service.root.join("summaries").join(id),
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let source = fixture.service.store.read(id).unwrap();
            for projection in [
                fixture.service.summary(id).unwrap(),
                fixture.service.summary_metadata(&source.meta),
            ] {
                assert_eq!(
                    projection["state"], "stale",
                    "{field}={blank:?}: invalid actual attribution cannot be current"
                );
                assert!(projection["record"].is_null());
            }
            let invalid = fixture.service.folder_summary_scopes().unwrap();
            for key in [
                (None, false),
                (Some(fixture.parent.clone()), false),
                (Some(fixture.child.clone()), false),
            ] {
                assert!(invalid[&key]["record"].is_null());
            }
            let chosen = fixture.choose(Some("model-b"), true, false);
            for _ in 0..3 {
                fixture.service.step(&fixture.models).await.unwrap();
            }
            for _ in 0..5 {
                fixture.service.folder_step(&fixture.models).await.unwrap();
            }
            assert_progress(&fixture.service, 3, 5);
            assert_eq!(fixture.b.calls(), (4, 4));
            assert_current_document(
                &fixture.service,
                id,
                "gemini/model-b",
                chosen.generation,
                "en",
            );
            let after = fixture.service.folder_summary_scopes().unwrap();
            for key in [(None, true), (Some(fixture.parent.clone()), true)] {
                assert_eq!(after[&key], before_scopes[&key]);
                let path = format!("folder-summaries/{}", scope_key(&after[&key]["scope"]));
                assert_eq!(cache_bytes(&fixture.service)[&path], bytes[&path]);
            }
            for key in [
                (None, false),
                (Some(fixture.parent.clone()), false),
                (Some(fixture.child.clone()), false),
            ] {
                assert_current_aggregate(
                    &fixture.service,
                    &key,
                    "gemini/model-b",
                    chosen.generation,
                    "en",
                );
            }
            for (index, id) in fixture.documents.iter().enumerate() {
                let source = fixture.service.store.read(id).unwrap();
                assert_eq!(source.meta, sources[index].meta);
                assert_eq!(source.body_html, sources[index].body_html);
                if index != 2 {
                    assert_eq!(
                        fixture.service.summary(id).unwrap(),
                        before_documents[index]
                    );
                    let path = format!("summaries/{id}");
                    assert_eq!(cache_bytes(&fixture.service)[&path], bytes[&path]);
                }
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_656_blank_complete_aggregate_attribution_is_not_valid_content() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a new semantic fingerprint admits a complete aggregate
    // with blank actual provider/model, or repairs all notes on model choice.
    for field in ["provider", "model"] {
        for blank in ["", " \t\n "] {
            let fixture = Fixture::new().await;
            let key = (Some(fixture.child.clone()), false);
            let initial = fixture.service.folder_summary_scopes().unwrap();
            std::fs::remove_file(folder_path(&fixture.service, &initial[&key]["scope"])).unwrap();
            // Generate current semantic records through the real worker. An
            // altered creation tuple would already fail a legacy hash, hiding
            // a missing semantic-format attribution guard.
            for _ in 0..5 {
                fixture.service.folder_step(&fixture.models).await.unwrap();
            }
            let before = fixture.service.folder_summary_scopes().unwrap();
            let bytes = cache_bytes(&fixture.service);
            let documents = document_projections(&fixture.service, &fixture.documents);
            let mut record = before[&key]["record"].clone();
            record[field] = json!(blank);
            persistence::atomic(
                &folder_path(&fixture.service, &record["scope"]),
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let invalid = fixture.service.folder_summary_scopes().unwrap();
            for key in [
                (None, false),
                (Some(fixture.parent.clone()), false),
                (Some(fixture.child.clone()), false),
            ] {
                assert_eq!(
                    invalid[&key]["state"], "stale",
                    "{field}={blank:?}: incomplete attribution is not a complete record"
                );
                assert!(invalid[&key]["record"].is_null());
            }
            let chosen = fixture.choose(Some("model-b"), true, false);
            fixture.service.step(&fixture.models).await.unwrap();
            for _ in 0..5 {
                fixture.service.folder_step(&fixture.models).await.unwrap();
            }
            assert_progress(&fixture.service, 3, 5);
            assert_eq!(fixture.b.calls(), (3, 3));
            assert_eq!(
                document_projections(&fixture.service, &fixture.documents),
                documents
            );
            let after = fixture.service.folder_summary_scopes().unwrap();
            for key in [(None, true), (Some(fixture.parent.clone()), true)] {
                assert_eq!(after[&key], before[&key]);
                let path = format!("folder-summaries/{}", scope_key(&after[&key]["scope"]));
                assert_eq!(cache_bytes(&fixture.service)[&path], bytes[&path]);
            }
            for key in [
                (None, false),
                (Some(fixture.parent.clone()), false),
                (Some(fixture.child.clone()), false),
            ] {
                assert_current_aggregate(
                    &fixture.service,
                    &key,
                    "gemini/model-b",
                    chosen.generation,
                    "en",
                );
            }
        }
    }
}

#[tokio::test]
async fn ut_pap_656_blank_partial_aggregate_attribution_is_not_valid_content() {
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: partial coverage launders an empty/whitespace actual
    // provider/model, or repairing it changes its sources/unrelated scopes.
    for field in ["provider", "model"] {
        for blank in ["", " \t\n "] {
            let fixture = Fixture::new().await;
            let id = &fixture.documents[2];
            std::fs::remove_file(fixture.service.root.join("summaries").join(id)).unwrap();
            fixture.service.enroll(id, true).unwrap();
            for _ in 0..3 {
                fixture.service.folder_step(&fixture.models).await.unwrap();
            }
            let before = fixture.service.folder_summary_scopes().unwrap();
            let documents = document_projections(&fixture.service, &fixture.documents);
            let bytes = cache_bytes(&fixture.service);
            let key = (Some(fixture.parent.clone()), false);
            assert_aggregate(&fixture.service, &key, "gemini/model-a", 1, "en", Some(1));
            let mut record = before[&key]["record"].clone();
            record[field] = json!(blank);
            persistence::atomic(
                &folder_path(&fixture.service, &record["scope"]),
                &serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            let invalid = fixture.service.folder_summary_scopes().unwrap();
            assert_eq!(
                invalid[&key]["state"], "stale",
                "{field}={blank:?}: partial actual attribution cannot be current"
            );
            assert!(invalid[&key]["record"].is_null());
            assert!(invalid[&(None, false)]["record"].is_null());
            let chosen = fixture.choose(Some("model-b"), true, false);
            // Inspect only aggregates here; the missing child is independent
            // future work and must not be fabricated by this scope repair.
            for _ in 0..3 {
                fixture.service.folder_step(&fixture.models).await.unwrap();
            }
            assert_eq!(fixture.b.calls(), (2, 2));
            assert_eq!(
                document_projections(&fixture.service, &fixture.documents),
                documents
            );
            assert_aggregate(
                &fixture.service,
                &key,
                "gemini/model-b",
                chosen.generation,
                "en",
                Some(1),
            );
            assert_aggregate(
                &fixture.service,
                &(None, false),
                "gemini/model-b",
                chosen.generation,
                "en",
                Some(2),
            );
            let after = fixture.service.folder_summary_scopes().unwrap();
            for key in [(None, true), (Some(fixture.parent.clone()), true)] {
                assert_eq!(after[&key], before[&key]);
                let path = format!("folder-summaries/{}", scope_key(&after[&key]["scope"]));
                assert_eq!(cache_bytes(&fixture.service)[&path], bytes[&path]);
            }
        }
    }
}

fn source_truth(service: &LibraryPreparation, documents: &[String; 3]) -> Vec<Value> {
    documents.iter().map(|id| {
        let source=service.store.read(id).unwrap();
        json!({"meta":source.meta,"body_html":source.body_html,"history":service.store.read_chat(id).unwrap()})
    }).collect()
}

#[tokio::test]
async fn ut_pap_653_656_failed_policy_save_does_not_reconcile_existing_jobs() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: choosing B clears A's failed journal before policy save,
    // then failed persistence leaves old A policy with silently altered jobs,
    // notes, progress or source/history.
    let fixture = Fixture::new().await;
    let initial = fixture.service.folder_summary_scopes().unwrap();
    let key = (None, true);
    std::fs::remove_file(folder_path(&fixture.service, &initial[&key]["scope"])).unwrap();
    let projection = fixture.service.folder_summary_scopes().unwrap();
    let job_path = fixture
        .service
        .root
        .join("folder-pending")
        .join(scope_key(&projection[&key]["scope"]));
    persistence::atomic(&job_path,&serde_json::to_vec(&json!({"fingerprint":projection[&key]["membership_fingerprint"],"error":"A's durable failed aggregate"})).unwrap()).unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    let job_bytes = std::fs::read(&job_path).unwrap();
    let before_status = serde_json::to_value(fixture.service.status()).unwrap();
    let before_scopes = fixture.service.folder_summary_scopes().unwrap();
    let before_documents = document_projections(&fixture.service, &fixture.documents);
    let before_cache = cache_bytes(&fixture.service);
    let before_sources = source_truth(&fixture.service, &fixture.documents);
    let calls = fixture.a.calls();
    let old = fixture.service.status().configuration.unwrap();
    let config_path = fixture.service.profile.join("library-preparation.json");
    let backup = config_path.with_extension("saved-policy");
    let policy_bytes = std::fs::read(&config_path).unwrap();
    std::fs::rename(&config_path, &backup).unwrap();
    std::fs::create_dir(&config_path).unwrap();
    let mut candidate = old.clone();
    candidate.model = Some(model("model-b"));
    candidate.paused = true;
    assert!(fixture
        .service
        .configure(candidate, &fixture.models)
        .is_err());
    assert_eq!(fixture.service.status().configuration, Some(old));
    assert_eq!(
        serde_json::to_value(fixture.service.status()).unwrap(),
        before_status
    );
    assert_eq!(
        std::fs::read(&job_path).unwrap(),
        job_bytes,
        "failed policy persistence cannot acknowledge/clear the prior failed job"
    );
    assert_eq!(std::fs::read(&backup).unwrap(), policy_bytes);
    assert_eq!(
        fixture.service.folder_summary_scopes().unwrap(),
        before_scopes
    );
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        before_documents
    );
    assert_eq!(cache_bytes(&fixture.service), before_cache);
    assert_eq!(
        source_truth(&fixture.service, &fixture.documents),
        before_sources
    );
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
    std::fs::remove_dir(&config_path).unwrap();
    std::fs::rename(&backup, &config_path).unwrap();
    let chosen = fixture.choose(Some("model-b"), true, false);
    fixture.service.folder_step(&fixture.models).await.unwrap();
    fixture.service.folder_step(&fixture.models).await.unwrap();
    assert_progress(&fixture.service, 3, 5);
    assert_current_aggregate(
        &fixture.service,
        &key,
        "gemini/model-b",
        chosen.generation,
        "en",
    );
    assert_eq!(fixture.b.calls(), (1, 1));
    assert_eq!(
        source_truth(&fixture.service, &fixture.documents),
        before_sources
    );
}

// Unix-only: this test simulates the failure by changing Unix file
// permissions, which Windows does not have (issue #1169 ports it).
#[cfg(unix)]
#[tokio::test]
async fn ut_pap_653_656_postcommit_retry_failure_keeps_acknowledged_policy_truthful() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a derived retry failure falsely reports the successful
    // B policy save as rolled back, swallows its error, clears progress, or
    // modifies source/valid notes while no generation was authorized by read.
    let fixture = Fixture::new().await;
    let before_config = fixture.service.status().configuration.unwrap();
    let before_progress = serde_json::to_value(fixture.service.status().folders).unwrap();
    let before_sources = source_truth(&fixture.service, &fixture.documents);
    let before_documents = document_projections(&fixture.service, &fixture.documents);
    let before_scopes = fixture.service.folder_summary_scopes().unwrap();
    let before_bytes = cache_bytes(&fixture.service);
    let calls = fixture.a.calls();
    let bad_path = fixture
        .service
        .root
        .join("folder-pending")
        .join("corrupt-retry-journal");
    // Issue #1008: a broken derived job is rebuilt, not a failure, so the
    // derived retry fails here on a real write: a failed job it must clear
    // sits in a folder it cannot write.
    let job = br#"{"fingerprint":"unrelated","error":"old failure"}"#;
    persistence::atomic(&bad_path, job).unwrap();
    struct Writable(PathBuf);
    impl Drop for Writable {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
    let directory = bad_path.parent().unwrap().to_path_buf();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    let writable = Writable(directory);
    let mut candidate = before_config.clone();
    candidate.model = Some(model("model-b"));
    candidate.paused = true;
    fixture.service.configure(candidate,&fixture.models).expect("successful policy commit must remain acknowledged despite postcommit derived retry failure");
    let expected = Configuration {
        model: Some(model("model-b")),
        paused: true,
        generation: before_config.generation + 1,
        ..before_config
    };
    let status = fixture.service.status();
    assert_eq!(status.configuration, Some(expected.clone()));
    assert!(
        status
            .last_error
            .as_deref()
            .is_some_and(|error| !error.trim().is_empty()),
        "postcommit retry failure must be visible in status"
    );
    assert_eq!(status.completed, 3);
    assert_eq!(
        serde_json::to_value(status.folders).unwrap(),
        before_progress
    );
    let persisted: Configuration = serde_json::from_slice(
        &std::fs::read(fixture.service.profile.join("library-preparation.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(persisted, expected);
    drop(writable);
    assert_eq!(std::fs::read(&bad_path).unwrap(), job);
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        before_documents
    );
    assert_eq!(
        fixture.service.folder_summary_scopes().unwrap(),
        before_scopes
    );
    assert_eq!(cache_bytes(&fixture.service), before_bytes);
    assert_eq!(
        source_truth(&fixture.service, &fixture.documents),
        before_sources
    );
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
}

// Holding the source lock through the first poll proves the saved read waits;
// releasing it earlier would bypass the prewrite-admission regression.
#[allow(clippy::await_holding_lock)]
#[tokio::test]
async fn ut_pap_653_656_true_body_dirty_withholds_cache_until_saved_read_settles() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // CONFORMANCE: REQ-PAP-358 / UT-PAP-656
    // COUNTEREXAMPLE: a true prewrite/in-flight body guard is ignored because
    // the old saved revision still matches, exposing stale text or consuming
    // its token before the authoritative locked source read can settle.
    let fixture = Fixture::new().await;
    let id = &fixture.documents[2];
    let source = fixture.service.store.read(id).unwrap();
    let documents = document_projections(&fixture.service, &fixture.documents);
    let scopes = fixture.service.folder_summary_scopes().unwrap();
    let bytes = cache_bytes(&fixture.service);
    let truth = source_truth(&fixture.service, &fixture.documents);
    let calls = fixture.a.calls();
    fixture.choose(Some("model-b"), true, false);
    fixture.service.enroll(id, true).unwrap();
    fixture.service.state.lock().unwrap().discovering = false;
    let token = fixture.service.state.lock().unwrap().pending[id]
        .token
        .clone();
    let expected = json!({"document_id":id,"revision":documents[2]["revision"],"state":"pending","record":null});
    assert_eq!(
        fixture.service.summary(id).unwrap(),
        expected,
        "full document summary must respect the true body-dirty admission guard"
    );
    assert_eq!(fixture.service.summary_metadata(&source.meta), expected);
    let pending = fixture.service.folder_summary_scopes().unwrap();
    for key in [
        (None, false),
        (Some(fixture.parent.clone()), false),
        (Some(fixture.child.clone()), false),
    ] {
        assert!(
            pending[&key]["record"].is_null(),
            "true dirty child/ancestor facts must be withheld"
        );
        assert!(pending[&key]["coverage"]["pending"].as_u64().unwrap() > 0);
    }
    for key in [(None, true), (Some(fixture.parent.clone()), true)] {
        assert_eq!(pending[&key], scopes[&key]);
    }
    let lock = fixture.service.store.lock_doc(id);
    let held = lock.lock().unwrap();
    let saved_read = fixture.service.step(&fixture.models);
    tokio::pin!(saved_read);
    assert!(
        futures::poll!(saved_read.as_mut()).is_pending(),
        "actual worker saved read must wait for the held source lock"
    );
    assert_eq!(
        fixture.service.state.lock().unwrap().pending[id].token,
        token,
        "prewrite work cannot be acknowledged before the locked saved read"
    );
    assert_eq!(fixture.service.summary_metadata(&source.meta), expected);
    assert_eq!(cache_bytes(&fixture.service), bytes);
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
    drop(held);
    saved_read.await.unwrap();
    assert!(!fixture
        .service
        .state
        .lock()
        .unwrap()
        .pending
        .contains_key(id));
    assert_eq!(
        document_projections(&fixture.service, &fixture.documents),
        documents
    );
    assert_eq!(fixture.service.folder_summary_scopes().unwrap(), scopes);
    assert_eq!(
        cache_bytes(&fixture.service),
        bytes,
        "verified unchanged-body reuse must preserve full original record bytes"
    );
    assert_eq!(source_truth(&fixture.service, &fixture.documents), truth);
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
}

#[tokio::test]
async fn ut_pap_653_cached_reuse_requires_exact_stored_record_and_real_metadata() {
    // CONFORMANCE: REQ-PAP-355 / UT-PAP-653
    // COUNTEREXAMPLE: a caller labels forged prose/provenance/usage as cached,
    // consumes its token despite policy/pause mismatch, or supplies an invented
    // source marker; genuine metadata-only reuse must retain actual old A
    // attribution/full output under B without inference or source/history edits.
    let fixture = Fixture::new().await;
    let id = &fixture.documents[0];
    let original = persistence::read_summary(&fixture.service.root, id)
        .unwrap()
        .unwrap();
    let before = persistence::read_summary(&fixture.service.root, id)
        .unwrap()
        .unwrap();
    let before_bytes = std::fs::read(fixture.service.root.join("summaries").join(id)).unwrap();
    let truth = source_truth(&fixture.service, &fixture.documents);
    let old_configuration = fixture.service.status().configuration.unwrap();
    let configuration = fixture.choose(Some("model-b"), true, false);
    fixture.service.enroll(id, false).unwrap();
    let token = fixture.service.state.lock().unwrap().pending[id]
        .token
        .clone();
    let pending_bytes = std::fs::read(fixture.service.root.join("pending").join(id)).unwrap();
    let calls = fixture.a.calls();
    let mutations = [
        (
            "summary",
            json!("Forged output, not the actual saved model reply"),
        ),
        ("provider", json!("forged-provider")),
        ("model", json!("forged-model")),
        ("generation", json!(999)),
        ("language", json!("de")),
        ("completed_at", json!("2030-01-01T00:00:00Z")),
        ("usage", Value::Null),
        ("revision", json!("forged-revision")),
        ("source_modified", json!("invented-metadata-marker")),
        ("schema", json!(3)),
        ("prompt_version", json!(5)),
        ("identity", json!("foreign-identity")),
        ("document_id", json!(fixture.documents[1])),
    ];
    for (field, value) in mutations {
        let mut candidate = serde_json::to_value(&original).unwrap();
        candidate[field] = value;
        let candidate: Summary = serde_json::from_value(candidate).unwrap();
        assert!(
            !fixture
                .service
                .reuse_cached(id, &token, &configuration, candidate)
                .unwrap(),
            "cached reuse must reject changed {field}"
        );
        assert_eq!(
            persistence::read_summary(&fixture.service.root, id)
                .unwrap()
                .unwrap(),
            before
        );
        assert_eq!(
            std::fs::read(fixture.service.root.join("summaries").join(id)).unwrap(),
            before_bytes
        );
        assert_eq!(
            std::fs::read(fixture.service.root.join("pending").join(id)).unwrap(),
            pending_bytes
        );
        assert_eq!(source_truth(&fixture.service, &fixture.documents), truth);
    }
    // The same locked real metadata stamp is necessary for NEW publication;
    // all selected-model/generation fields are valid in this independent case.
    let mut fresh_wrong_stamp = original.clone();
    fresh_wrong_stamp.provider = configuration.model.as_ref().unwrap().model.provider.clone();
    fresh_wrong_stamp.model = configuration.model.as_ref().unwrap().model.to_string();
    fresh_wrong_stamp.generation = configuration.generation;
    fresh_wrong_stamp.source_modified = "invented-fresh-source-marker".into();
    assert!(
        !fixture
            .service
            .publish(id, &token, &configuration, fresh_wrong_stamp)
            .unwrap(),
        "fresh output must bind the actual locked source_modified marker"
    );
    assert_eq!(
        std::fs::read(fixture.service.root.join("summaries").join(id)).unwrap(),
        before_bytes
    );
    assert_eq!(
        std::fs::read(fixture.service.root.join("pending").join(id)).unwrap(),
        pending_bytes
    );
    assert_eq!(source_truth(&fixture.service, &fixture.documents), truth);
    assert!(!fixture
        .service
        .reuse_cached(id, "obsolete-token", &configuration, original.clone())
        .unwrap());
    assert!(!fixture
        .service
        .reuse_cached(id, &token, &old_configuration, original.clone())
        .unwrap());
    let cache_path = fixture.service.root.join("summaries").join(id);
    std::fs::remove_file(&cache_path).unwrap();
    assert!(
        !fixture
            .service
            .reuse_cached(id, &token, &configuration, original.clone())
            .unwrap(),
        "a candidate cannot claim reuse when no stored note exists"
    );
    assert!(!cache_path.exists());
    assert_eq!(
        std::fs::read(fixture.service.root.join("pending").join(id)).unwrap(),
        pending_bytes
    );
    persistence::atomic(&cache_path, &before_bytes).unwrap();
    fixture.choose(Some("model-b"), true, true);
    let paused = fixture.service.status().configuration.unwrap();
    assert!(!fixture
        .service
        .reuse_cached(id, &token, &paused, original.clone())
        .unwrap());
    assert_eq!(
        std::fs::read(fixture.service.root.join("pending").join(id)).unwrap(),
        pending_bytes
    );
    assert_eq!(
        std::fs::read(fixture.service.root.join("summaries").join(id)).unwrap(),
        before_bytes
    );
    fixture.choose(Some("model-b"), true, false);
    fixture
        .service
        .store
        .update(id, Some("Metadata-only renamed delivery"), None, "", None)
        .unwrap();
    let source = fixture.service.store.read(id).unwrap();
    assert_ne!(source.meta.modified, original.source_modified);
    assert_eq!(
        crate::store::VersionToken::derive(&source.meta, &source.body_html).body,
        original.revision
    );
    let legitimate_token = fixture.service.state.lock().unwrap().pending[id]
        .token
        .clone();
    let mut rebased = original.clone();
    rebased.source_modified = source.meta.modified.clone();
    let current = fixture.service.status().configuration.unwrap();
    assert!(fixture
        .service
        .reuse_cached(id, &legitimate_token, &current, rebased.clone())
        .unwrap());
    assert_eq!(
        persistence::read_summary(&fixture.service.root, id)
            .unwrap()
            .unwrap(),
        rebased
    );
    assert_eq!(
        serde_json::to_value(&rebased)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        13
    );
    let mut retained = rebased.clone();
    retained.source_modified = original.source_modified.clone();
    assert_eq!(
        retained, original,
        "metadata-only reuse may alter only the locked actual source_modified marker"
    );
    assert_current_document(&fixture.service, id, "gemini/model-a", 1, "en");
    assert!(!fixture
        .service
        .state
        .lock()
        .unwrap()
        .pending
        .contains_key(id));
    assert_eq!(fixture.a.calls(), calls);
    assert_eq!(fixture.b.calls(), (0, 0));
    assert_eq!(fixture.service.store.read(id).unwrap().meta, source.meta);
    assert_eq!(
        fixture.service.store.read(id).unwrap().body_html,
        source.body_html
    );
    assert_eq!(
        fixture.service.store.read_chat(id).unwrap(),
        serde_json::from_value::<Vec<crate::store::ChatTurn>>(truth[0]["history"].clone()).unwrap()
    );
}

#[path = "document_epoch_tests.rs"]
pub(crate) mod epoch_tests;
