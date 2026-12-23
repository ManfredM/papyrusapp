use crate::authoring::persistence::ConversationPersistence;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChatDialogRequest {
    message: String,
    comment_target: Option<String>,
    /// DET-PAP-181: an Address action is completed only with the document
    /// write it produced; ordinary dialog turns leave this absent.
    review_action: Option<ReviewActionScope>,
    /// REQ-PAP-362 / DET-PAP-355: a captured human approval, never prompt authority.
    parallel_replacement: Option<crate::parallel_passages::ParallelOffer>,
    /// REQ-PAP-427 / DET-PAP-434: unified model choice record `{ model, route?, thinking? }`.
    #[serde(default)]
    model_choice: Option<crate::model_selection::ModelChoice>,
    /// A skill invoked with `/name` for this turn (REQ-PAP-042); ignored when
    /// absent or naming no installed skill. Kept for single-skill compatibility
    /// alongside `skills`.
    #[serde(default)]
    skill: Option<String>,
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): ordered list of `/name` skills
    /// invoked for this turn. Combined with legacy `skill` when present.
    #[serde(default)]
    skills: Vec<String>,
    /// REQ-PAP-460 / DET-PAP-484 (issue #2202): ordered list of mentioned source
    /// IDs referenced via `@` in this turn; validated server-side against the
    /// conversation's attached sources.
    #[serde(default)]
    mentions: Vec<String>,
    /// DET-PAP-262: true only when the editor's native host injected the
    /// versioned hidden-browser handshake before this turn began.
    #[serde(default)]
    native_website_browser: Option<String>,
    /// DET-PAP-453: present only when the editor's native host registered its
    /// live canvas screenshot capability before this turn began.
    #[serde(default)]
    native_document_screenshot: Option<String>,
    /// DET-PAP-478 (issue #2115): true when the request comes from an editor
    /// session with a live `#canvas` iframe attached.
    #[serde(default)]
    live_canvas: bool,
    /// REQ-PAP-402 / DET-PAP-404: Try again names the timestamp of the
    /// failure it replaces; that failed attempt leaves the history when this
    /// instruction is recorded.
    #[serde(default)]
    replaces_failure: Option<String>,
    /// REQ-PAP-422 / DET-PAP-427 (issue #1702): Continue on a paused or
    /// stopped plan; the turn resumes at the plan's next unfinished step.
    #[serde(default)]
    continue_plan: bool,
    /// REQ-PAP-441 / DET-PAP-458 (issue #1936): explicit confirmation to proceed
    /// unshielded when Privacy Shield was enabled for this conversation on another
    /// host and is unavailable on the current host.
    #[serde(default)]
    acknowledge_shield_downgrade: bool,
    /// Legacy helper flag accepted and ignored for backward compatibility (IT-PAP-150).
    #[serde(default)]
    #[allow(dead_code)]
    several_helpers: Option<bool>,
    /// REQ-PAP-467 / DET-PAP-491 (issue #2359): read-only active version or comparison view.
    #[serde(default)]
    active_version_view: Option<crate::authoring::ActiveVersionView>,
    /// Issue #2380 / REQ-PAP-471 / DET-PAP-495: true when this turn was triggered by
    /// a handoff/injection from another chat; enforces depth-1 recursion limits and
    /// busy-turn refusal.
    #[serde(default)]
    delegated_handoff: bool,
}

impl ChatDialogRequest {
    /// REQ-PAP-356 / DET-PAP-349 (issue #2425): expose raw `@` mention URIs/IDs
    /// so adapted Library sessions can validate active-identity mentions.
    pub(crate) fn mentions(&self) -> &[String] {
        &self.mentions
    }
}

#[derive(Deserialize)]
struct ToolLoopContinuationRequest {
    decision: crate::tool_loop_continuation::LoopContinuationDecision,
}

/// REQ-PAP-021 / issue #448: answer a guard pause without creating a second
/// chat request. The pending id is single-use and identity/document-bound.
async fn decide_tool_loop_continuation(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<ToolLoopContinuationRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity_scope = state.identity_runtime().profile_dir.display().to_string();
    state
        .loop_continuations
        .decide(&identity_scope, &id, &request_id, request.decision)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

/// REQ-PAP-458 / DET-PAP-481 (issue #2186): answer a pending `ask_user`
/// prompt without creating a second chat turn. The request id is single-use,
/// bound to `(identity_scope, scope_id)`, and preserved on validation errors.
async fn answer_user_question(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(submission): Json<crate::authoring::questions::QuestionSubmission>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity_scope = state.identity_runtime().profile_dir.display().to_string();
    let exchange = state
        .user_questions
        .respond(&identity_scope, &id, &request_id, submission)
        .map_err(|error| match error {
            crate::authoring::questions::QuestionResponseError::NotFound => {
                ApiError::Store(StoreError::NotFound)
            }
            crate::authoring::questions::QuestionResponseError::InvalidInput(msg) => {
                ApiError::BadRequest(msg)
            }
        })?;
    Ok(Json(json!({ "ok": true, "exchange": exchange })))
}

fn persist_document_usage(
    store: &dyn ConversationPersistence,
    document_id: &str,
    calls: &[(String, Option<crate::llm::TokenUsage>)],
    provider: &str,
) -> Option<crate::document_store::usage::DocumentUsage> {
    if calls.is_empty() {
        return store.read_usage(document_id).ok();
    }
    let (provider_name, model_name) = match provider.split_once('/') {
        Some((p, m)) if !m.trim().is_empty() => (p, Some(m)),
        _ => (provider, None),
    };
    match store.account_calls(document_id, calls, Some(provider_name), model_name) {
        Ok(account) => Some(account),
        Err(error) => {
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] document usage persist failed: {error}");
            }
            None
        }
    }
}

fn persist_turn_activity(
    store: &dyn ConversationPersistence,
    document_id: Option<&str>,
    document_title: &str,
    model: &str,
    result: &authoring::ToolLoopResult,
) {
    if !result.tool_observations.is_empty() {
        if let Err(error) = store.record_tool_calls(&result.tool_observations) {
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] tool activity persist failed: {error}");
            }
        }
    }
    for draft in &result.code_mode_runs {
        let record = crate::document_store::usage::CodeModeRunRecord {
            id: format!("run-{}", crate::llm::mint_usage_call_id()),
            timestamp: crate::store::now_rfc3339(),
            document_id: document_id.map(str::to_string),
            document_title: document_title.to_string(),
            model: model.to_string(),
            outcome: draft.outcome.clone(),
            failure_kind: draft.failure_kind.clone(),
            error_message: draft.error_message.clone(),
            error_line: draft.error_line,
            duration_ms: draft.duration_ms,
            nested_count: draft.nested_count,
            edits: draft.edits,
            edits_undone: draft.edits_undone,
            privacy_shield: draft.privacy_shield,
            script: draft.script.clone(),
            script_truncated: false,
            nested_calls: draft.nested_calls.clone(),
            printed: draft.printed.clone(),
            result_json: draft.result_json.clone(),
            error_text: draft.error_text.clone(),
        };
        if let Err(error) = store.record_code_mode_run(record) {
            if crate::debug_enabled() {
                eprintln!("[papyrus-debug] code mode run persist failed: {error}");
            }
        }
    }
}

fn persist_failed_request_usage(
    store: &dyn ConversationPersistence,
    document_id: &str,
    error: &crate::llm::LlmError,
    provider: &str,
) -> Option<crate::llm::TokenUsage> {
    let usage = error.accounted_usage()?.clone();
    persist_document_usage(
        store,
        document_id,
        &[(crate::llm::mint_usage_call_id(), Some(usage.clone()))],
        provider,
    );
    Some(usage)
}

fn accounted_failure_usage(
    store: &crate::store::DocumentStore,
    document_id: &str,
    error: &crate::llm::LlmError,
    provider: &str,
    context_window: Option<u64>,
) -> serde_json::Value {
    let spent = persist_failed_request_usage(store, document_id, error, provider);
    let mut turn_usage = crate::llm::TurnUsage::default();
    turn_usage.record(spent.clone());
    let document_usage = store.read_usage(document_id).ok();
    attach_document_usage(
        usage_json(&turn_usage, context_window),
        crate::document_store::usage::breakdown_for_calls(&[(
            crate::llm::mint_usage_call_id(),
            spent,
        )]),
        document_usage.as_ref(),
    )
}

fn emit_failed_compose(
    helpers: &crate::helpers::HelperOrchestrator,
    store: &crate::store::DocumentStore,
    document_id: &str,
    message: &str,
    usage: &serde_json::Value,
    etag: &str,
    body_html: Option<&str>,
) {
    let mut turn = crate::store::ChatTurn::now("assistant", message);
    turn.usage = usage.is_object().then_some(usage.clone());
    let _ = store.append_chat(document_id, &[turn]);
    helpers.finish_compose(document_id);
    let mut event = json!({
        "type": "expired",
        "error": message,
        "usage": usage,
        "etag": etag,
    });
    if let Some(body) = body_html {
        event["body_html"] = json!(body);
    }
    helpers.emit(document_id, event);
}

fn authoring_continuation_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/design-workspaces/{workspace_id}/tool-loop-continuations/{request_id}",
            post(decide_tool_loop_continuation),
        )
        .route(
            "/design-workspaces/{workspace_id}/user-questions/{request_id}",
            post(answer_user_question),
        )
        .route(
            "/design-workspaces/{workspace_id}/helper-jobs",
            get(list_helper_jobs),
        )
        .route(
            "/design-workspaces/{workspace_id}/helper-jobs/stop-all",
            post(stop_all_helper_jobs),
        )
        .route(
            "/design-workspaces/{workspace_id}/chat/stop",
            post(stop_chat_turns),
        )
        .route(
            "/design-workspaces/{workspace_id}/helper-jobs/{job_id}/stop",
            post(stop_helper_job),
        )
        .route(
            "/design-workspaces/{workspace_id}/helper-events",
            get(helper_events),
        )
        .route(
            "/design-workspaces/{workspace_id}/helper-consents",
            post(decide_helper_consent),
        )
        .route(
            "/library/workspaces/{workspace_id}/tool-loop-continuations/{request_id}",
            post(decide_tool_loop_continuation),
        )
        .route(
            "/library/workspaces/{workspace_id}/user-questions/{request_id}",
            post(answer_user_question),
        )
        .route(
            "/library/workspaces/{workspace_id}/helper-jobs",
            get(list_helper_jobs),
        )
        .route(
            "/library/workspaces/{workspace_id}/helper-jobs/stop-all",
            post(stop_all_helper_jobs),
        )
        .route(
            "/library/workspaces/{workspace_id}/chat/stop",
            post(stop_chat_turns),
        )
        .route(
            "/library/workspaces/{workspace_id}/helper-jobs/{job_id}/stop",
            post(stop_helper_job),
        )
        .route(
            "/library/workspaces/{workspace_id}/helper-events",
            get(helper_events),
        )
        .route(
            "/library/workspaces/{workspace_id}/helper-consents",
            post(decide_helper_consent),
        )
        .route(
            "/documents/{id}/tool-loop-continuations/{request_id}",
            post(decide_tool_loop_continuation),
        )
        .route(
            "/documents/{id}/user-questions/{request_id}",
            post(answer_user_question),
        )
        .route(
            "/documents/{id}/helper-jobs",
            get(list_helper_jobs).post(assign_helper_jobs),
        )
        .route("/documents/{id}/chat/stop", post(stop_chat_turns))
        .route(
            "/documents/{id}/helper-jobs/stop-all",
            post(stop_all_helper_jobs),
        )
        .route(
            "/documents/{id}/helper-jobs/{job_id}/stop",
            post(stop_helper_job),
        )
        .route(
            "/documents/{id}/helper-jobs/{job_id}/changes",
            post(submit_helper_changes),
        )
        .route(
            "/documents/{id}/helper-jobs/finish",
            post(finish_helper_jobs),
        )
        .route("/documents/{id}/helper-events", get(helper_events))
        .route(
            "/documents/{id}/helper-consents",
            post(decide_helper_consent),
        )
        .route(
            "/documents/{id}/turns/active",
            get(list_active_durable_turns),
        )
        .route("/documents/{id}/turns/{turn_id}", get(get_durable_turn))
        .route(
            "/documents/{id}/turns/{turn_id}/events",
            get(tail_durable_turn_events),
        )
        .route(
            "/documents/{id}/turns/{turn_id}/stop",
            post(stop_durable_turn),
        )
        .route(
            "/documents/{id}/turns/{turn_id}/decision",
            post(submit_durable_turn_decision),
        )
}

#[derive(Deserialize)]
struct DurableTurnEventsQuery {
    #[serde(default)]
    cursor: u64,
}

#[derive(Deserialize)]
struct DurableTurnDecisionRequest {
    decision_id: String,
    choice: String,
    #[serde(default)]
    note: Option<String>,
}

fn durable_turn_error(
    err: papyrus_core::stores::CoreStoreError,
) -> (StatusCode, Json<serde_json::Value>) {
    use papyrus_core::stores::CoreStoreError;
    match err {
        CoreStoreError::InvalidInput(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": msg })))
        }
        CoreStoreError::NotFound => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "durable turn not found" })),
        ),
        CoreStoreError::PreconditionFailed { current } => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "precondition failed", "current": current })),
        ),
        CoreStoreError::Immutable(msg) => (StatusCode::CONFLICT, Json(json!({ "error": msg }))),
        CoreStoreError::Corrupt(msg) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": msg })),
        ),
        CoreStoreError::Blob(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        ),
    }
}

fn durable_turn_store(state: &AppState) -> papyrus_core::turns::DurableTurnStore {
    let ctx = state.identity_runtime();
    let blob_store = Arc::new(papyrus_core::blob_store::FsBlobStore::new(&ctx.profile_dir));
    papyrus_core::turns::DurableTurnStore::new(blob_store)
}

/// REQ-PAP-443 / DET-PAP-462 (issue #1938): active and recent durable turn IDs for `id`.
async fn list_active_durable_turns(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<papyrus_core::turns::ActiveTurnsIndex>, (StatusCode, Json<serde_json::Value>)> {
    let turns = durable_turn_store(&state);
    let active = turns.get_active(&id).await.map_err(durable_turn_error)?;
    Ok(Json(active.value))
}

/// REQ-PAP-443 / DET-PAP-462 (issue #1938): persisted durable turn snapshot.
async fn get_durable_turn(
    State(state): State<AppState>,
    Path((id, turn_id)): Path<(String, String)>,
) -> Result<Json<papyrus_core::turns::DurableTurnState>, (StatusCode, Json<serde_json::Value>)> {
    let turns = durable_turn_store(&state);
    let snapshot = turns
        .get_state(&id, &turn_id)
        .await
        .map_err(durable_turn_error)?;
    Ok(Json(snapshot.value))
}

/// REQ-PAP-443 / DET-PAP-462 (issue #1938): cursor-tailed event log (`?cursor=<n>`).
async fn tail_durable_turn_events(
    State(state): State<AppState>,
    Path((id, turn_id)): Path<(String, String)>,
    Query(query): Query<DurableTurnEventsQuery>,
) -> Result<Json<papyrus_core::turns::EventTail>, (StatusCode, Json<serde_json::Value>)> {
    let turns = durable_turn_store(&state);
    let tail = turns
        .tail_events(&id, &turn_id, query.cursor)
        .await
        .map_err(durable_turn_error)?;
    Ok(Json(tail))
}

/// REQ-PAP-443 / DET-PAP-462 (issue #1938): store-backed Stop flag + live turn stop.
async fn stop_durable_turn(
    State(state): State<AppState>,
    Path((id, turn_id)): Path<(String, String)>,
) -> Result<Json<papyrus_core::turns::DurableTurnState>, (StatusCode, Json<serde_json::Value>)> {
    let turns = durable_turn_store(&state);
    let now = crate::store::now_rfc3339();
    let updated = turns
        .request_stop(&id, &turn_id, &now)
        .await
        .map_err(durable_turn_error)?;
    let ctx = state.identity_runtime();
    if let Some(stop_wait) = ctx.turn_stops.stop(&id) {
        stop_wait.await;
    }
    Ok(Json(updated.value))
}

/// REQ-PAP-443 / DET-PAP-462 (issue #1938): resolve a pending user decision.
async fn submit_durable_turn_decision(
    State(state): State<AppState>,
    Path((id, turn_id)): Path<(String, String)>,
    Json(req): Json<DurableTurnDecisionRequest>,
) -> Result<Json<papyrus_core::turns::DurableTurnState>, (StatusCode, Json<serde_json::Value>)> {
    let decision_id = req.decision_id.trim();
    let choice = req.choice.trim();
    if decision_id.is_empty() || choice.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "decision_id and choice must not be empty" })),
        ));
    }
    let now = crate::store::now_rfc3339();
    let resolution = papyrus_core::turns::DecisionResolution {
        choice: choice.to_string(),
        note: req.note,
        recorded_at: now.clone(),
    };
    let turns = durable_turn_store(&state);
    let updated = turns
        .submit_decision(&id, &turn_id, decision_id, resolution, &now)
        .await
        .map_err(durable_turn_error)?;
    Ok(Json(updated.value))
}

#[derive(Deserialize)]
struct AssignHelpersRequest {
    jobs: serde_json::Value,
    #[serde(default)]
    run: bool,
}

#[derive(Deserialize)]
struct SubmitChangesRequest {
    #[allow(dead_code)]
    records: serde_json::Value,
}

#[derive(Deserialize)]
struct HelperConsentRequest {
    allow: bool,
}

async fn decide_helper_consent(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(req): Json<HelperConsentRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let doc = ctx.store.read(&id)?;
    state.helpers.decide_consent(&id, req.allow);
    if !req.allow {
        state.helpers.stop_active(&id, &doc.body_html);
    }
    Ok(Json(json!({ "ok": true })))
}

async fn assign_helper_jobs(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(req): Json<AssignHelpersRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let doc = ctx.store.read(&id)?;
    let value = state
        .helpers
        .assign_from_json(&id, &doc.body_html, &req.jobs)
        .map_err(ApiError::BadRequest)?;
    if req.run {
        let choice =
            document_writing_choice(&state, &id)?.ok_or_else(|| ApiError::ModelUnavailable {
                reference: None,
                reason: "No model is chosen; choose a model first.".into(),
            })?;
        state
            .models
            .ensure_catalogue(Some(&choice.model.to_string()))
            .await;
        let resolved = crate::model_selection::resolve(
            &state.models,
            crate::model_selection::Function::Writing,
            &choice,
            "",
            &[],
        )
        .await
        .map_err(|refusal| ApiError::ModelUnavailable {
            reference: Some(refusal.reference.to_string()),
            reason: refusal.reason,
        })?;
        let model = &resolved.entry;
        let llm = resolved.client;
        if let Some(jobs) = value["jobs"].as_array() {
            let handles = jobs
                .iter()
                .filter_map(|job| {
                    Some(crate::helpers::JobHandle {
                        job_id: job["job_id"].as_str()?.to_string(),
                        helper_name: job["helper"].as_str()?.to_string(),
                        anchors: job["anchors"]
                            .as_array()?
                            .iter()
                            .filter_map(|a| a.as_str().map(str::to_string))
                            .collect(),
                        status: crate::helpers::JobStatus::Started,
                        model_kind: crate::helpers::ModelKind::Hosted,
                    })
                })
                .collect();
            spawn_helper_jobs(
                state.clone(),
                llm,
                model.tool_loop,
                id.clone(),
                handles,
                crate::helpers::HelperTurnCapabilities {
                    model_id: model.id.clone(),
                    model_label: model.label.clone(),
                    provider: model.provider.clone(),
                    file_upload: model.file_upload.clone(),
                    native_website_browser: false,
                    native_document_screenshot: false,
                },
                None,
                None,
            );
        }
    }
    Ok(Json(value))
}

fn conversation_helper_body(state: &AppState, id: &str) -> Result<String, ApiError> {
    let ctx = state.identity_runtime();
    if state.conversation_identity.is_some() {
        if id.starts_with("lib-") {
            ctx.library_conversation.view(id)?;
            return Ok(String::new());
        }
        ctx.style_workspaces
            .content_view(id)
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
        Ok(String::new())
    } else {
        Ok(ctx.store.read(id)?.body_html)
    }
}

async fn list_helper_jobs(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let body = conversation_helper_body(&state, &id)?;
    Ok(Json(state.helpers.list_jobs(&id, &body)))
}

async fn stop_all_helper_jobs(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let body = conversation_helper_body(&state, &id)?;
    state.helpers.stop_active(&id, &body);
    if state.conversation_identity.is_some() && id.starts_with("lib-") {
        state
            .identity_runtime()
            .library_conversation
            .wait_until_idle(&id)
            .await?;
    }
    Ok(Json(json!({ "ok": true })))
}

/// REQ-PAP-047 / DET-PAP-015 (issue #1048): server-confirmed Stop. Cancels
/// every live turn of this owner and answers only once each has finished,
/// which is after it released its provider request; no deadline.
async fn stop_chat_turns(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Json<serde_json::Value> {
    let stops = state.identity_runtime().turn_stops.clone();
    match stops.stop(&id) {
        Some(finished) => {
            finished.await;
            Json(json!({ "stopped": true }))
        }
        None => Json(json!({ "stopped": false })),
    }
}

async fn stop_helper_job(
    DocumentState(state): DocumentState,
    Path((id, job_id)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let body = conversation_helper_body(&state, &id)?;
    state
        .helpers
        .stop(&id, &body, &job_id)
        .map_err(ApiError::BadRequest)?;
    maybe_spawn_compose(&state, &id);
    Ok(Json(json!({ "ok": true })))
}

async fn submit_helper_changes(
    DocumentState(state): DocumentState,
    Path((id, _job_id)): Path<(String, String)>,
    Json(_req): Json<SubmitChangesRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let _ = ctx.store.read(&id)?;
    Err(ApiError::BadRequest(
        "parallel helpers gather and prepare information; they do not write the live document. Submit a report instead."
            .into(),
    ))
}

async fn finish_helper_jobs(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let _ = ctx.store.read(&id)?;
    Err(ApiError::BadRequest(
        "parallel helpers gather and prepare information; they do not write the live document. The main conversation writes from reports."
            .into(),
    ))
}

async fn helper_events(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let body = conversation_helper_body(&state, &id)?;
    let mut rx = state.helpers.subscribe();
    let backlog = state.helpers.backlog_events(&id, &body);
    let helpers = state.helpers.clone();
    let stream = async_stream::stream! {
        for payload in backlog {
            yield Ok::<String, std::convert::Infallible>(ndjson_line(payload));
        }
        if !helpers.has_active(&id) {
            while let Ok(more) = rx.try_recv() {
                if more.document_id == id {
                    yield Ok(ndjson_line(more.payload));
                }
            }
            return;
        }
        loop {
            match rx.recv().await {
                Ok(event) if event.document_id == id => {
                    yield Ok(ndjson_line(event.payload));
                    if !helpers.has_active(&id) {
                        while let Ok(more) = rx.try_recv() {
                            if more.document_id == id {
                                yield Ok(ndjson_line(more.payload));
                            }
                        }
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Ok(_) => {}
            }
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

fn ndjson_line(value: serde_json::Value) -> String {
    value.to_string() + "\n"
}

type NdjsonStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = Result<String, std::convert::Infallible>> + Send>>;

fn ndjson_response(stream: NdjsonStream) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}

struct LiveTurnDropGuard {
    tracker: Arc<crate::conversation_live::LiveConversationTracker>,
    identity: String,
    document_id: String,
    turn_id: String,
    settled: bool,
}

impl Drop for LiveTurnDropGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.tracker
                .finish_if_active(&self.identity, &self.document_id, &self.turn_id, true);
        }
    }
}

fn track_turn_stream(
    tracker: Arc<crate::conversation_live::LiveConversationTracker>,
    identity: String,
    document_id: String,
    turn_id: String,
    inner: NdjsonStream,
) -> NdjsonStream {
    use futures::StreamExt;
    let stream = async_stream::stream! {
        let mut guard = LiveTurnDropGuard {
            tracker: tracker.clone(),
            identity: identity.clone(),
            document_id: document_id.clone(),
            turn_id: turn_id.clone(),
            settled: false,
        };
        let mut inner = inner;
        while let Some(item) = inner.next().await {
            let Ok(ref line) = item;
            if let Ok(event) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                if matches!(
                    event.get("type").and_then(|v| v.as_str()),
                    Some("done" | "error" | "review_anchor_conflict")
                ) {
                    guard.settled = true;
                }
                tracker.apply_event(&identity, &document_id, &turn_id, &event);
            }
            yield item;
        }
        if !guard.settled {
            guard.settled = true;
            tracker.finish_if_active(&identity, &document_id, &turn_id, false);
        }
    };
    Box::pin(stream)
}

// Keep content capability and immutable approval explicit at the worker boundary.
#[allow(clippy::too_many_arguments)]
fn spawn_helper_jobs(
    state: AppState,
    llm: Arc<dyn LlmClient>,
    loop_config: crate::config::ToolLoopConfig,
    document_id: String,
    handles: Vec<crate::helpers::JobHandle>,
    capabilities: crate::helpers::HelperTurnCapabilities,
    content: Option<Arc<dyn crate::authoring::content::ConversationContentAdapter>>,
    parallel_scope: Option<Arc<crate::parallel_passages::CapturedParallelScope>>,
) {
    state
        .helpers
        .remember_compose_llm(&document_id, llm.clone(), loop_config);
    state
        .helpers
        .remember_capabilities(&document_id, capabilities);
    for handle in handles {
        if !matches!(
            handle.status,
            crate::helpers::JobStatus::Started | crate::helpers::JobStatus::Running
        ) {
            continue;
        }
        let llm = state.helpers.llm_for(&handle.helper_name, &llm);
        let llm = llm.unbound_helper_client().unwrap_or(llm);
        let state = state.clone();
        let job_document = document_id.clone();
        let job_id = handle.job_id.clone();
        let helper_name = handle.helper_name.clone();
        let orch = state.helpers.clone();
        let stored_document = job_document.clone();
        let stored_job = job_id.clone();
        let content = content.as_ref().map(|adapter| adapter.helper_snapshot());
        let parallel_scope = parallel_scope.clone();
        let join = tokio::spawn(async move {
            let failure_state = state.clone();
            let failure_document = job_document.clone();
            let failure_job = job_id.clone();
            failure_state
                .helpers
                .run_worker(
                    &failure_document,
                    &failure_job,
                    crate::helpers::scope_job(
                        failure_job.clone(),
                        run_helper_fill(
                            state,
                            llm,
                            loop_config,
                            job_document,
                            job_id,
                            helper_name,
                            content,
                            parallel_scope,
                        ),
                    ),
                )
                .await;
            maybe_spawn_compose(&failure_state, &failure_document);
        });
        orch.store_task(&stored_document, &stored_job, join);
    }
}

fn maybe_spawn_compose(state: &AppState, document_id: &str) {
    if !state.helpers.begin_compose_if_ready(document_id) {
        return;
    }
    let Some((llm, loop_config)) = state.helpers.take_compose_run(document_id) else {
        state.helpers.finish_compose(document_id);
        return;
    };
    state
        .helpers
        .emit(document_id, json!({ "type": "composing" }));
    let compose_state = state.clone();
    let compose_doc = document_id.to_string();
    let helpers = state.helpers.clone();
    let stored_doc = document_id.to_string();
    let join = tokio::spawn(async move {
        run_compose(compose_state, llm, loop_config, compose_doc).await;
    });
    helpers.store_task(&stored_doc, "__compose__", join);
}

/// REQ-PAP-240 (issue #1650): what every helper and compose request says
/// instead of carrying the document.
/// REQ-PAP-240 (issue #1659): compose reads the reports like the document.
const REPORTS_BY_TOOLS: &str = "The reports are not included either: each entry lists a job's size and sections. Read them with read_report (job_id, and the offset of a section or of the next part).";
const DOCUMENT_BY_TOOLS: &str = "The document is not included in this message. Read what you need with get_outline (the list of elements with their ids) and read_element (one element's HTML).";

/// REQ-PAP-240 (issue #1650): a helper's opening request — instruction, title,
/// research context and, for anchored work, the passages to read by id.
fn helper_opening(
    instruction: &str,
    title: &str,
    research_prompt: &str,
    snapshot: &str,
    anchors: &[String],
) -> String {
    let mut text = format!("{instruction}\n\nTask title: {title}\n\n");
    if !research_prompt.trim().is_empty() {
        text.push_str(research_prompt.trim_end());
        text.push_str("\n\n");
    }
    text.push_str(DOCUMENT_BY_TOOLS);
    if !anchors.is_empty() {
        text.push_str("\n\nYour passages (read each with read_element):\n");
        text.push_str(&crate::helpers::passage_lines(snapshot, anchors).join("\n"));
    }
    text
}

// Execution context and inherited approval have separate authority lifetimes.
#[allow(clippy::too_many_arguments)]
async fn run_helper_fill(
    state: AppState,
    llm: Arc<dyn LlmClient>,
    loop_config: crate::config::ToolLoopConfig,
    document_id: String,
    job_id: String,
    helper_name: String,
    content: Option<Arc<dyn crate::authoring::content::ConversationContentAdapter>>,
    parallel_scope: Option<Arc<crate::parallel_passages::CapturedParallelScope>>,
) {
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let ctx = state.identity_runtime();
    let parallel_domain = parallel_scope.map(|scope| {
        crate::parallel_passages::ParallelTurnDomain::research(scope, ctx.store.clone())
    });
    let doc = if content.is_none() {
        match ctx.store.read(&document_id) {
            Ok(doc) => Some(doc),
            Err(_) => {
                state.helpers.fail(
                    &document_id,
                    &job_id,
                    "document unavailable while starting helper",
                );
                maybe_spawn_compose(&state, &document_id);
                return;
            }
        }
    } else {
        None
    };
    let source_body = doc
        .as_ref()
        .map(|d| d.body_html.clone())
        .unwrap_or_default();
    let persistence: Arc<dyn ConversationPersistence> = content
        .as_ref()
        .map(|a| a.persistence())
        .unwrap_or_else(|| ctx.store.clone());
    let job = state
        .helpers
        .with_state(&document_id, &source_body, |helper| {
            helper.mark_running(&job_id);
            helper.job(&job_id).map(|job| {
                (
                    job.snapshot.clone(),
                    job.instruction.clone(),
                    job.anchors.clone(),
                    job.title.clone(),
                )
            })
        });
    let Some((snapshot, instruction, anchors, title)) = job else {
        maybe_spawn_compose(&state, &document_id);
        return;
    };
    state.helpers.emit(
        &document_id,
        json!({
            "type": "running",
            "job_id": job_id,
            "helper": helper_name,
            "title": title,
            "anchors": anchors
        }),
    );
    // REQ-PAP-318 / DET-PAP-313: use the immutable dispatch snapshot, not
    // the parent admission context, which may precede provisional edits.
    let mut research_prompt = content
        .as_ref()
        .map(|adapter| format!("{}\n{}", adapter.instructions(), adapter.context()))
        .unwrap_or_else(|| state.helpers.research_context(&document_id).0);
    let plugins = state.plugins.authoring_snapshot();
    let capabilities = state.helpers.capabilities(&document_id);
    let file_upload = capabilities
        .as_ref()
        .and_then(|caps| caps.file_upload.clone());
    let native_website_browser = capabilities
        .as_ref()
        .is_some_and(|caps| caps.native_website_browser);
    let native_document_screenshot = capabilities
        .as_ref()
        .is_some_and(|caps| caps.native_document_screenshot);
    let in_process = capabilities
        .as_ref()
        .map(|caps| crate::config::local_file_handoff(&caps.provider))
        .unwrap_or(false);
    let mut specs = authoring::helper_tool_specs_with_native_capabilities(
        file_upload.as_ref(),
        in_process,
        native_website_browser,
        native_document_screenshot,
    );
    if let Some(adapter) = &content {
        specs.retain(|tool| {
            matches!(
                tool.name.as_str(),
                "read_chat_history"
                    | "submit_report"
                    | "file_read"
                    | "line_count"
                    | "search_files"
                    | "list_directory"
                    | "view_image"
            )
        });
        specs.extend(adapter.tools());
    }
    specs.extend(plugins.reader_tool_specs());
    authoring::model_tools::configure_skill_tool_specs(&mut specs, &plugins.skills);
    let helper_sources = ctx
        .sources
        .list_model_context(&document_id)
        .unwrap_or_default();
    authoring::model_tools::configure_source_tool_specs(&mut specs, &helper_sources, true);
    let library = authoring::model_tools::library::LibraryTurn::new(
        state.identities.clone(),
        state.identity_runtime(),
    );
    specs.extend(library.specs());
    let specs = authoring::unique_tool_specs(specs);
    let read_tools = specs.iter().any(|spec| {
        matches!(
            spec.name.as_str(),
            "list_directory" | "file_read" | "line_count" | "search_files"
        )
    });
    if content.is_some() {
        research_prompt.push_str(&authoring::source_prompt_section(
            &helper_sources,
            read_tools,
            &ctx.sources.reference_designs(&document_id),
        ));
    }
    let helper_integrations = authoring::integrations_prompt_section(
        &plugins.reader_integration_summaries(),
        crate::authoring::local_tools::uses_progressive_catalogue(&llm.name()),
    );
    let mut messages = vec![
        crate::llm::ToolMessage::System(format!(
            "Parallel helpers gather and prepare information. Do this task titled {title}. When finished, call submit_report with job_id={job_id} and your findings — facts, critique, notes, suggested wording, or proposed edits. You do not write the live document. The main conversation will write it from every report. Do not assign helpers or change the live page.{helper_integrations}"
        )),
        // REQ-PAP-240 (issue #1650): the helper starts like the main
        // conversation — its task, never the document. It reads the dispatch
        // snapshot through get_outline and read_element, so a request costs
        // what the task needs, not what the document weighs.
        crate::llm::ToolMessage::User(helper_opening(
            &instruction,
            &title,
            &research_prompt,
            &snapshot,
            &anchors,
        )),
    ];
    let source_store = ctx.sources.clone();
    let search = state.search.clone();
    let history = persistence.read_chat(&document_id).unwrap_or_default();
    let components = doc
        .as_ref()
        .and_then(|d| state.designs.components(&d.meta.design).ok())
        .map(|c| c.to_vec())
        .unwrap_or_default();
    let canvas_inspect = state.canvas_inspect.clone();
    let document_screenshot = state.document_screenshot.clone();
    let helper_turn_id = format!("helper-{job_id}");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let helpers = state.helpers.clone();
    let events_doc = document_id.clone();
    let inspect_store = canvas_inspect.clone();
    let screenshot_store = document_screenshot.clone();
    let inspect_turn = helper_turn_id.clone();
    let website_store = source_store.clone();
    let website_turn = helper_turn_id.clone();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if helper_live_event(&ev) {
                helpers.emit(&events_doc, ev);
            }
        }
        inspect_store.finish_turn(&inspect_turn);
        screenshot_store.finish_turn(&inspect_turn);
        website_store.website_browser().finish_turn(&website_turn);
        website_store.illustrations().finish_turn(&website_turn);
    });
    authoring::local_tools::prepare_messages(&llm.name(), &mut messages);
    let first = match async {
        // DET-PAP-355: stale delegated authority cannot open another model call.
        if let Some(domain) = &parallel_domain {
            crate::authoring::turn::ConversationDomain::check_live(domain)?;
        }
        llm.chat_tools(
            messages.clone(),
            &authoring::local_tools::opening(&llm.name(), &specs),
        )
        .await
    }
    .await
    {
        Ok(step) => step,
        Err(error) => {
            if crate::debug_enabled() {
                eprintln!(
                    "[papyrus-debug] helper fill chat_tools failed job={job_id} helper={helper_name}: {error}"
                );
            }
            let spent = persist_failed_request_usage(
                persistence.as_ref(),
                &document_id,
                &error,
                &llm.name(),
            );
            state
                .helpers
                .fail_with_usage(&document_id, &job_id, &error.to_string(), spent);
            state.helpers.emit(
                &document_id,
                json!({ "type": "expired", "job_id": job_id, "helper": helper_name, "error": error.to_string() }),
            );
            maybe_spawn_compose(&state, &document_id);
            return;
        }
    };
    let model_id = capabilities
        .as_ref()
        .map(|caps| caps.model_id.as_str())
        .unwrap_or("");
    let model_label = capabilities
        .as_ref()
        .map(|caps| caps.model_label.as_str())
        .unwrap_or("");
    let provider = capabilities
        .as_ref()
        .map(|caps| caps.provider.as_str())
        .unwrap_or("");
    let destination = crate::llm::endpoints::upload_destination(
        &llm.name(),
        provider,
        &state.identities.ui_preferences,
    );
    let browser = file_upload.as_ref().filter(|capability| {
        native_website_browser && capability.mime_types.iter().any(|mime| mime == "image/png")
    });
    let loop_result = crate::helpers::scope(
        state.helpers.clone(),
        crate::helpers::scope_job(
            job_id.clone(),
            authoring::turn::run_conversation_tool_loop(
                llm.as_ref(),
                messages,
                &specs,
                snapshot,
                first,
                &tx,
                loop_config,
                state.strict_html,
                &history,
                &components,
                &plugins,
                Some((source_store.as_ref(), document_id.as_str(), search.as_ref())),
                read_tools,
                file_upload
                    .as_ref()
                    .map(|capability| authoring::UploadContext {
                        sources: source_store.as_ref(),
                        document_id: document_id.as_str(),
                        turn_id: helper_turn_id.as_str(),
                        capability,
                        model_id,
                        model_label,
                        destination: destination.as_str(),
                        provider,
                        auto_approve_uploads: state
                            .identities
                            .tool_settings
                            .auto_approve_cloud_uploads(),
                    }),
                Some(authoring::InspectContext {
                    store: canvas_inspect.as_ref(),
                    screenshot: native_document_screenshot.then_some(document_screenshot.as_ref()),
                    document_id: document_id.as_str(),
                    turn_id: helper_turn_id.as_str(),
                    auto_verify_scripts: false,
                }),
                browser.map(|capability| authoring::BrowserContext {
                    store: source_store.website_browser(),
                    document_id: document_id.as_str(),
                    turn_id: helper_turn_id.as_str(),
                    capability,
                    model_id,
                    model_label,
                    destination: destination.as_str(),
                    provider,
                }),
                doc.as_ref().map(|d| {
                    (
                        state.designs.as_ref(),
                        d.meta.design.as_str(),
                        d.meta.title.as_str(),
                    )
                }),
                None,
                false,
                None,
                parallel_domain
                    .as_ref()
                    .map(|domain| domain as &dyn crate::authoring::turn::ConversationDomain)
                    .or_else(|| content.as_ref().map(|a| a.domain())),
                Some(&library),
                None,
            ),
        ),
    )
    .await;
    let outcome = match loop_result {
        Ok(outcome) => {
            state
                .helpers
                .with_state(&document_id, &source_body, |helper| {
                    helper.record_usage(&job_id, outcome.usage)
                });
            persist_document_usage(
                persistence.as_ref(),
                &document_id,
                &outcome.usage_calls,
                &llm.name(),
            );
            persist_turn_activity(
                persistence.as_ref(),
                Some(&document_id),
                doc.as_ref().map(|d| d.meta.title.as_str()).unwrap_or(""),
                &llm.name(),
                &outcome,
            );
            outcome
        }
        Err(error) => {
            let spent = persist_failed_request_usage(
                persistence.as_ref(),
                &document_id,
                &error,
                &llm.name(),
            );
            state
                .helpers
                .fail_with_usage(&document_id, &job_id, &error.to_string(), spent);
            state.helpers.emit(
                &document_id,
                json!({ "type": "expired", "job_id": job_id, "helper": helper_name, "error": error.to_string() }),
            );
            maybe_spawn_compose(&state, &document_id);
            return;
        }
    };
    let has_report = state
        .helpers
        .with_state(&document_id, &source_body, |helper| {
            helper
                .job(&job_id)
                .is_some_and(|job| job.report.as_ref().is_some_and(|report| !report.is_empty()))
        });
    if !has_report {
        if let Some(message) = outcome.failed.clone().or_else(|| {
            outcome
                .interrupted
                .then(|| "helper stopped before finishing".to_string())
        }) {
            let spent = outcome
                .usage_calls
                .last()
                .and_then(|(_, usage)| usage.clone());
            state
                .helpers
                .fail_with_usage(&document_id, &job_id, &message, spent);
            state.helpers.emit(
                &document_id,
                json!({ "type": "expired", "job_id": job_id, "helper": helper_name, "error": message }),
            );
            maybe_spawn_compose(&state, &document_id);
            return;
        }
    }
    let missing_report = state
        .helpers
        .with_state(&document_id, &source_body, |helper| {
            helper.job(&job_id).is_some_and(|job| {
                job.report.as_ref().is_none_or(|report| report.is_empty())
                    && matches!(
                        job.status,
                        crate::helpers::JobStatus::Started | crate::helpers::JobStatus::Running
                    )
            })
        });
    if missing_report {
        state.helpers.fail(
            &document_id,
            &job_id,
            "helper finished without submitting its result",
        );
        state.helpers.emit(
            &document_id,
            json!({
                "type": "expired",
                "job_id": job_id,
                "helper": helper_name,
                "title": title,
                "error": "no report",
            }),
        );
        maybe_spawn_compose(&state, &document_id);
        return;
    }
    state
        .helpers
        .with_state(&document_id, "", |helper| helper.finish_report(&job_id));
    state.helpers.emit(
        &document_id,
        json!({"type":"completed", "job_id":job_id,
        "helper":helper_name, "title":title, "anchors":anchors, "report_available":true}),
    );
    maybe_spawn_compose(&state, &document_id);
}

async fn run_compose(
    state: AppState,
    llm: Arc<dyn LlmClient>,
    loop_config: crate::config::ToolLoopConfig,
    document_id: String,
) {
    let ctx = state.identity_runtime();
    let Ok(doc) = ctx.store.read(&document_id) else {
        state.helpers.finish_compose(&document_id);
        return;
    };
    // REQ-PAP-240 (issue #1659): an index of the reports; compose reads
    // them with read_report in parts, like the document.
    let reports = state.helpers.settled_report_index_json(&document_id);
    let capabilities = state.helpers.capabilities(&document_id);
    let (model_label, provider) = capabilities
        .as_ref()
        .map(|caps| (caps.model_label.clone(), caps.provider.clone()))
        .unwrap_or_else(|| (llm.name(), String::new()));
    let file_upload = capabilities
        .as_ref()
        .and_then(|caps| caps.file_upload.clone());
    let model_id = capabilities
        .as_ref()
        .map(|caps| caps.model_id.clone())
        .unwrap_or_default();
    let native_website_browser = capabilities
        .as_ref()
        .is_some_and(|caps| caps.native_website_browser);
    let native_document_screenshot = capabilities
        .as_ref()
        .is_some_and(|caps| caps.native_document_screenshot);
    let plugins = state.plugins.authoring_snapshot();
    let compose_sources = ctx
        .sources
        .list_model_context(&document_id)
        .unwrap_or_default();
    let mut specs = model_tool_specs_with_native(
        file_upload.as_ref(),
        crate::config::local_file_handoff(&provider),
        false,
        crate::doc_images::has_crop_source(&doc.body_html),
        native_website_browser,
        native_document_screenshot,
        illustrations_enabled(&state),
    );
    specs.retain(|spec| {
        !matches!(
            spec.name.as_str(),
            "plan_work" | "assign_helpers" | "list_helper_jobs" | "plan_steps"
        )
    });
    specs.push(authoring::read_report_tool_spec());
    authoring::model_tools::configure_skill_tool_specs(&mut specs, &plugins.skills);
    specs.extend(plugins.tool_specs());
    authoring::model_tools::configure_source_tool_specs(&mut specs, &compose_sources, true);
    let library = authoring::model_tools::library::LibraryTurn::new(
        state.identities.clone(),
        state.identity_runtime(),
    );
    specs.extend(library.specs());
    let specs = authoring::unique_tool_specs(specs);
    let read_tools = specs.iter().any(|spec| {
        matches!(
            spec.name.as_str(),
            "list_directory" | "file_read" | "line_count" | "search_files"
        )
    });
    let mut system = crate::provider_runtime::policy(&provider).system_prompt();
    system.push_str(crate::authoring::prompt::compose_prompt_clause());
    system.push_str(&authoring::integrations_prompt_section(
        &plugins.integration_summaries(),
        crate::authoring::local_tools::uses_progressive_catalogue(&llm.name()),
    ));
    let mut messages = vec![
        crate::llm::ToolMessage::System(system),
        // REQ-PAP-240 (issue #1650): compose reads the current document
        // through the reading tools, exactly like the main conversation.
        crate::llm::ToolMessage::User(format!(
            "Write the live document from these reports as source material. You are the only writer. {DOCUMENT_BY_TOOLS} {REPORTS_BY_TOOLS}\n\nReports: {reports}"
        )),
    ];
    let source_store = ctx.sources.clone();
    let search = state.search.clone();
    let history = ctx.store.read_chat(&document_id).unwrap_or_default();
    let components = state
        .designs
        .components(&doc.meta.design)
        .map(|components| components.to_vec())
        .unwrap_or_default();
    let canvas_inspect = state.canvas_inspect.clone();
    let document_screenshot = state.document_screenshot.clone();
    let compose_turn_id = format!("compose-{document_id}");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // DET-PAP-227: forward write progress onto helper-events. Discarding
    // the channel made compose look hung: the bar stayed frozen and the
    // page did not change until the whole loop finished.
    let helpers = state.helpers.clone();
    let events_doc = document_id.clone();
    let inspect_store = canvas_inspect.clone();
    let screenshot_store = document_screenshot.clone();
    let inspect_turn = compose_turn_id.clone();
    let website_store = source_store.clone();
    let website_turn = compose_turn_id.clone();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if helper_live_event(&ev) {
                helpers.emit(&events_doc, ev);
            }
        }
        inspect_store.finish_turn(&inspect_turn);
        screenshot_store.finish_turn(&inspect_turn);
        website_store.website_browser().finish_turn(&website_turn);
        website_store.illustrations().finish_turn(&website_turn);
    });
    authoring::local_tools::prepare_messages(&llm.name(), &mut messages);
    let first = match llm
        .chat_tools(
            messages.clone(),
            &authoring::local_tools::opening(&llm.name(), &specs),
        )
        .await
    {
        Ok(step) => step,
        Err(error) => {
            let usage = accounted_failure_usage(
                &ctx.store,
                &document_id,
                &error,
                &llm.name(),
                llm.context_window(),
            );
            emit_failed_compose(
                &state.helpers,
                &ctx.store,
                &document_id,
                &error.to_string(),
                &usage,
                "",
                None,
            );
            return;
        }
    };
    let destination = crate::llm::endpoints::upload_destination(
        &llm.name(),
        &provider,
        &state.identities.ui_preferences,
    );
    let browser = file_upload.as_ref().filter(|capability| {
        native_website_browser && capability.mime_types.iter().any(|mime| mime == "image/png")
    });
    let loop_result = crate::helpers::scope(
        state.helpers.clone(),
        authoring::turn::run_conversation_tool_loop(
            llm.as_ref(),
            messages,
            &specs,
            doc.body_html.clone(),
            first,
            &tx,
            loop_config,
            state.strict_html,
            &history,
            &components,
            &plugins,
            Some((source_store.as_ref(), document_id.as_str(), search.as_ref())),
            read_tools,
            file_upload
                .as_ref()
                .map(|capability| authoring::UploadContext {
                    sources: source_store.as_ref(),
                    document_id: document_id.as_str(),
                    turn_id: compose_turn_id.as_str(),
                    capability,
                    model_id: model_id.as_str(),
                    model_label: model_label.as_str(),
                    destination: destination.as_str(),
                    provider: provider.as_str(),
                    auto_approve_uploads: state
                        .identities
                        .tool_settings
                        .auto_approve_cloud_uploads(),
                }),
            Some(authoring::InspectContext {
                store: canvas_inspect.as_ref(),
                screenshot: native_document_screenshot.then_some(document_screenshot.as_ref()),
                document_id: document_id.as_str(),
                turn_id: compose_turn_id.as_str(),
                auto_verify_scripts: false,
            }),
            browser.map(|capability| authoring::BrowserContext {
                store: source_store.website_browser(),
                document_id: document_id.as_str(),
                turn_id: compose_turn_id.as_str(),
                capability,
                model_id: model_id.as_str(),
                model_label: model_label.as_str(),
                destination: destination.as_str(),
                provider: provider.as_str(),
            }),
            Some((
                state.designs.as_ref(),
                doc.meta.design.as_str(),
                doc.meta.title.as_str(),
            )),
            None,
            false,
            None,
            None,
            Some(&library),
            Some(authoring::IllustrationContext {
                tool_settings: &state.identities.tool_settings,
                models: &state.models,
                consent: source_store.illustrations(),
                document_id: document_id.as_str(),
                turn_id: compose_turn_id.as_str(),
                writing_provider: provider.as_str(),
                writing_model_label: model_label.as_str(),
                backend_override: None,
            }),
        ),
    )
    .await;
    let outcome = match loop_result {
        Ok(outcome) => outcome,
        Err(error) => {
            let usage = accounted_failure_usage(
                &ctx.store,
                &document_id,
                &error,
                &llm.name(),
                llm.context_window(),
            );
            emit_failed_compose(
                &state.helpers,
                &ctx.store,
                &document_id,
                &error.to_string(),
                &usage,
                "",
                None,
            );
            return;
        }
    };
    let document_usage = persist_document_usage(
        &state.identity_runtime().store,
        &document_id,
        &outcome.usage_calls,
        &llm.name(),
    );
    persist_turn_activity(
        &state.identity_runtime().store,
        Some(&document_id),
        &doc.meta.title,
        &llm.name(),
        &outcome,
    );
    let usage = attach_document_usage(
        usage_json(&outcome.usage, llm.context_window()),
        crate::document_store::usage::breakdown_for_calls(&outcome.usage_calls),
        document_usage.as_ref(),
    );
    let persist = state.helpers.persist_lock(&document_id);
    let _guard = persist.lock().await;
    if ctx.store.read(&document_id).is_err() {
        state.helpers.finish_compose(&document_id);
        return;
    }
    let body_changed = outcome.body != doc.body_html;
    if body_changed {
        let Ok(expected) = ctx.store.version_token(&document_id) else {
            state.helpers.finish_compose(&document_id);
            return;
        };
        if ctx
            .store
            .update_with_css_resolver(
                &document_id,
                None,
                Some(&outcome.body),
                Some(&expected),
                crate::store::HistoryKind::Direct,
                catalog_css_resolver(&state),
            )
            .is_err()
        {
            state.helpers.finish_compose(&document_id);
            state.helpers.emit(
                &document_id,
                json!({ "type": "expired", "error": "compose could not save", "usage": usage }),
            );
            return;
        }
        ctx.document_search.schedule_upsert(document_id.clone());
        if let Ok(saved) = ctx.store.read(&document_id) {
            emit_document_event(
                &state.identities,
                &ctx,
                &document_id,
                "local",
                crate::document_events::DocumentEventKind::DocumentChanged,
                Some(&saved.body_html),
                Some(saved.meta.modified),
            );
        }
    }
    let etag = ctx
        .store
        .version_token(&document_id)
        .ok()
        .map(|token| token.encode())
        .unwrap_or_default();
    let failed = outcome.failed.clone().or_else(|| {
        outcome
            .interrupted
            .then(|| outcome.reply.clone())
            .filter(|reply| !reply.trim().is_empty())
            .or_else(|| {
                outcome
                    .interrupted
                    .then(|| "compose stopped early".to_string())
            })
    });
    if let Some(message) = failed {
        emit_failed_compose(
            &state.helpers,
            &ctx.store,
            &document_id,
            &message,
            &usage,
            &etag,
            body_changed.then_some(outcome.body.as_str()),
        );
        return;
    }
    let reply = if outcome.reply.trim().is_empty() {
        "The overview is in the document.".to_string()
    } else {
        outcome.reply.clone()
    };
    let mut turn = crate::store::ChatTurn::now("assistant", &reply);
    turn.usage = usage.is_object().then_some(usage.clone());
    let _ = ctx.store.append_chat(&document_id, &[turn]);
    state.helpers.finish_compose(&document_id);
    state.helpers.emit(
        &document_id,
        composed_event(&outcome.body, &reply, &model_label, &etag, &usage),
    );
}

/// DET-PAP-227: helper and compose forward write progress and inspection
/// requests, not token deltas. Deltas would overflow the 64-slot
/// helper-events broadcast and drop `composed`, leaving the putting-together
/// bar frozen.
fn helper_live_event(ev: &serde_json::Value) -> bool {
    matches!(
        ev.get("type").and_then(|v| v.as_str()),
        Some(
            "tool"
                | "canvas"
                | "canvas_inspect_required"
                | "canvas_screenshot_required"
                | "file_upload_consent_required"
                | "model_file_upload"
                | "source_consent_required"
                | "website_consent_required"
                | "website_browser_request"
                | "website_capture"
                | "illustration_cloud_consent_required"
                | "illustration_progress"
        )
    )
}

#[cfg(test)]
fn compose_live_event(ev: &serde_json::Value) -> bool {
    helper_live_event(ev)
}

/// DET-PAP-227: Mode A compose finished — body, conductor note, and the
/// post-write version token so the next chat If-Match is not stale.
fn composed_event(
    body_html: &str,
    reply: &str,
    model: &str,
    etag: &str,
    usage: &serde_json::Value,
) -> serde_json::Value {
    json!({
        "type": "composed",
        "body_html": body_html,
        "reply": reply,
        "model": model,
        "etag": etag,
        "usage": usage,
    })
}

/// DET-PAP-061: wire form of a committed turn's changed regions. `null` when the
/// turn changed nothing, so the client reveals nothing rather than guessing.
/// Targets are document-order element indices; `fallback` is the nearest
/// surviving context, or `null` for the document-level fallback.
fn reveal_json(changes: &crate::tools::ChangeSet) -> serde_json::Value {
    if changes.is_empty() {
        return serde_json::Value::Null;
    }
    json!({ "targets": changes.targets, "fallback": changes.fallback })
}

/// DET-PAP-095: wire form of a completed turn's token account. `tokens` is
/// JSON `null` when any counted provider call went unmeasured — a partial sum
/// presented as a total is a wrong number. `coverage` names that honesty:
/// complete, partial, or unavailable. Known This answer and Document so far
/// values still attach. `context_window` is `null` when the selected model
/// declares no capacity; the counts are then still shown, without a share.
/// `cached` is the turn's provider-stated cache reads — present with the
/// counts, possibly `0`, which the note omits rather than announces
/// (DET-PAP-096 3a).
fn usage_json(usage: &crate::llm::TurnUsage, context_window: Option<u64>) -> serde_json::Value {
    let coverage = if usage.tokens().is_some() {
        "complete"
    } else if usage.measured_calls() > 0 {
        "partial"
    } else {
        "unavailable"
    };
    let mut result = json!({
        "tokens": usage.tokens(),
        "context_used": usage.peak(),
        "context_window": context_window,
        "cached": usage.cached(),
        "coverage": coverage,
    });
    // Keep every existing provider's zero-cache wire result byte-compatible;
    // Anthropic's non-zero cache writes remain visible and durable.
    if let Some(cache_creation) = usage.cache_creation() {
        if cache_creation > 0 {
            result["cache_creation"] = json!(cache_creation);
        }
    }
    // DET-PAP-450 (issue #1810): only a local engine states these, so every
    // other turn serializes exactly as before.
    if let Some(reused) = usage.reused() {
        result["reused"] = json!(reused);
    }
    if let Some((read_ms, write_ms)) = usage.engine_time() {
        result["read_ms"] = json!(read_ms);
        result["write_ms"] = json!(write_ms);
    }
    result
}

fn attach_document_usage(
    mut usage: serde_json::Value,
    answer: Option<crate::document_store::usage::CategoryBreakdown>,
    document: Option<&crate::document_store::usage::DocumentUsage>,
) -> serde_json::Value {
    if usage.is_null() {
        usage = json!({
            "tokens": serde_json::Value::Null,
            "context_used": serde_json::Value::Null,
            "context_window": serde_json::Value::Null,
            "cached": serde_json::Value::Null,
            "coverage": "unavailable",
        });
    }
    if let Some(answer) = answer {
        usage["answer"] = json!({
            "input": answer.input,
            "thinking": answer.thinking,
            "cache": answer.cache,
            "output": answer.output,
        });
    }
    if let Some(document) = document {
        usage["document"] = json!({
            "tokens": document.consumed.known,
            "coverage": document.consumed.coverage,
            "input": document.input,
            "thinking": document.thinking,
            "cache": document.cache,
            "output": document.output,
        });
    }
    usage
}

fn context_maintenance_json(
    mut usage: serde_json::Value,
    calls: &[Option<crate::llm::TokenUsage>],
    capacity: Option<u64>,
) -> serde_json::Value {
    if calls.is_empty() {
        return usage;
    }
    if usage.is_null() {
        usage = json!({"tokens":null,"context_used":null,"context_window":capacity,"cached":null});
    }
    usage["maintenance"] = json!(calls
        .iter()
        .map(|call| call.as_ref().map(|call| json!({
            "input":call.input,"cached":call.cached,"output":call.output,"total":call.total,
        })))
        .collect::<Vec<_>>());
    usage
}

/// CONFORMANCE: REQ-PAP-436 / UT-PAP-1115
/// COUNTEREXAMPLE: the reuse stays out of the Cache category, a partial time
/// sum is presented as the turn's time, or a hosted turn gains a key.
#[test]
fn ut_pap_1115_engine_reuse_and_timings_reach_the_turn_usage() {
    use crate::document_store::usage::{normalize_usage, CategoryCoverage, CategoryValue};
    use crate::llm::llama_server::map_step_usage;
    use crate::llm::{TokenUsage, TurnUsage};
    let stated = json!({
        "prompt_tokens": 13039, "completion_tokens": 157, "total_tokens": 13196,
        "prompt_tokens_details": {"cached_tokens": 12000}
    });
    // (1) every output of the mapping.
    let call = map_step_usage(
        Some(&stated),
        Some(&json!({"prompt_ms": 3120.4, "predicted_ms": 8263.6, "prompt_n": 1039})),
    )
    .expect("stated usage");
    assert_eq!(
        (
            call.input,
            call.output,
            call.total,
            call.cached,
            call.cache_creation
        ),
        (Some(13039), Some(157), Some(13196), None, None)
    );
    assert!(!call.total_required);
    let details = call.details.clone().expect("details");
    assert_eq!(details.reused_prompt_tokens, Some(12000));
    assert_eq!(
        (details.read_ms, details.write_ms),
        (Some(3120), Some(8264))
    );
    assert_eq!(
        (details.thinking_tokens, details.thinking_tokens_partial),
        (None, false)
    );

    // (2) a time that is not stated never unmeasures the call.
    for (label, timings) in [
        ("absent", None),
        (
            "string",
            Some(json!({"prompt_ms": "3120", "predicted_ms": "8263"})),
        ),
        (
            "negative",
            Some(json!({"prompt_ms": -1.0, "predicted_ms": -0.5})),
        ),
        (
            "null",
            Some(json!({"prompt_ms": null, "predicted_ms": null})),
        ),
        ("not an object", Some(json!([3120, 8263]))),
    ] {
        let mapped = map_step_usage(Some(&stated), timings.as_ref())
            .unwrap_or_else(|| panic!("{label} stays measured"));
        let details = mapped.details.expect("the reuse is still stated");
        assert_eq!((details.read_ms, details.write_ms), (None, None), "{label}");
        assert_eq!(details.reused_prompt_tokens, Some(12000), "{label}");
        assert_eq!(
            (mapped.input, mapped.output, mapped.total),
            (Some(13039), Some(157), Some(13196)),
            "{label}"
        );
    }
    let one_time = map_step_usage(Some(&stated), Some(&json!({"prompt_ms": 7.5})))
        .unwrap()
        .details
        .unwrap();
    assert_eq!((one_time.read_ms, one_time.write_ms), (Some(8), None));
    assert!(
        map_step_usage(None, Some(&json!({"prompt_ms": 1.0, "predicted_ms": 2.0}))).is_none(),
        "times without a usage are not a usage"
    );
    let untimed_plain = map_step_usage(
        Some(&json!({"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18})),
        None,
    )
    .unwrap();
    assert_eq!(untimed_plain.details, None, "nothing stated, no details");

    // (3) the categories of one call.
    let categories = normalize_usage(&call);
    assert_eq!(
        categories.input,
        CategoryValue::complete(1039),
        "Input is what was read anew"
    );
    assert_eq!(
        categories.cache,
        CategoryValue::complete(12000),
        "Cache is the reuse"
    );
    assert_eq!(categories.output, CategoryValue::complete(157));
    assert_eq!(categories.thinking.coverage, CategoryCoverage::Unavailable);
    let mut beyond = call.clone();
    beyond.details.as_mut().unwrap().reused_prompt_tokens = Some(13040);
    let categories = normalize_usage(&beyond);
    assert_eq!(categories.input.coverage, CategoryCoverage::Unavailable);
    assert_eq!(categories.cache.coverage, CategoryCoverage::Unavailable);
    let mut priced = call.clone();
    priced.cached = Some(500);
    let categories = normalize_usage(&priced);
    assert_eq!(
        categories.cache,
        CategoryValue::complete(500),
        "a priced read wins"
    );
    assert_eq!(categories.input, CategoryValue::complete(12539));

    // (4) the turn and its wire form.
    let opening = map_step_usage(
        Some(&json!({
            "prompt_tokens": 12327, "completion_tokens": 327, "total_tokens": 12654,
            "prompt_tokens_details": {"cached_tokens": 0}
        })),
        Some(&json!({"prompt_ms": 48000.0, "predicted_ms": 17000.0})),
    )
    .unwrap();
    let mut turn = TurnUsage::default();
    turn.record(Some(opening.clone()));
    turn.record(Some(call.clone()));
    assert_eq!(turn.reused(), Some(12000));
    assert_eq!(turn.engine_time(), Some((51120, 25264)));
    assert_eq!(turn.cached(), Some(0), "never a priced cache read");
    assert_eq!(
        usage_json(&turn, Some(262144)),
        json!({
            "tokens": 25850, "context_used": 13196, "context_window": 262144,
            "cached": 0, "coverage": "complete",
            "reused": 12000, "read_ms": 51120, "write_ms": 25264,
        })
    );

    // (5) a partial time sum is not the turn's time; an unmeasured call hides all three.
    let mut untimed = turn;
    untimed.record(map_step_usage(Some(&stated), None));
    assert_eq!(untimed.engine_time(), None);
    assert_eq!(untimed.reused(), Some(24000));
    let wire = usage_json(&untimed, None);
    assert_eq!(wire["reused"], json!(24000));
    assert!(
        wire.get("read_ms").is_none() && wire.get("write_ms").is_none(),
        "{wire}"
    );
    let mut unmeasured = turn;
    unmeasured.record(None);
    assert_eq!(
        (unmeasured.reused(), unmeasured.engine_time()),
        (None, None)
    );
    let wire = usage_json(&unmeasured, None);
    for key in ["reused", "read_ms", "write_ms"] {
        assert!(wire.get(key).is_none(), "{key} in {wire}");
    }

    // (6) a hosted turn gains no key.
    let mut hosted = TurnUsage::default();
    hosted.record(Some(TokenUsage {
        input: Some(100),
        output: Some(50),
        total: Some(150),
        cached: Some(30),
        ..Default::default()
    }));
    assert_eq!((hosted.reused(), hosted.engine_time()), (None, None));
    assert_eq!(
        usage_json(&hosted, Some(1000)),
        json!({"tokens": 150, "context_used": 150, "context_window": 1000, "cached": 30, "coverage": "complete"})
    );

    // (7) a helper's calls are part of the same sums.
    let mut helper = TurnUsage::default();
    helper.record(Some(call));
    let mut merged = TurnUsage::default();
    merged.record(Some(opening));
    merged.merge(helper);
    assert_eq!(merged.reused(), Some(12000));
    assert_eq!(merged.engine_time(), Some((51120, 25264)));
    let mut with_hosted = merged;
    with_hosted.merge(hosted);
    assert_eq!(with_hosted.reused(), Some(12000));
    assert_eq!(
        with_hosted.engine_time(),
        None,
        "a call without times ends the sum"
    );
}

#[test]
fn attach_document_usage_projects_this_answer_and_running_total() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-556
    // COUNTEREXAMPLE: the completed-answer payload still carries only a turn
    // total, so This answer cannot show categories or the document so far.
    let answer = crate::document_store::usage::CategoryBreakdown {
        input: crate::document_store::usage::CategoryValue::complete(70),
        thinking: crate::document_store::usage::CategoryValue::complete(20),
        cache: crate::document_store::usage::CategoryValue::complete(30),
        output: crate::document_store::usage::CategoryValue::complete(30),
    };
    let document = crate::document_store::usage::DocumentUsage {
        schema: 1,
        origin: crate::document_store::usage::UsageOrigin::Fresh,
        input: answer.input,
        thinking: answer.thinking,
        cache: answer.cache,
        output: answer.output,
        consumed: crate::document_store::usage::CategoryValue::complete(150),
        calls: Default::default(),
    };
    let attached = attach_document_usage(
        json!({"tokens": 150, "context_used": 150, "context_window": 1000, "cached": 30}),
        Some(answer),
        Some(&document),
    );
    assert_eq!(attached["answer"]["input"]["known"], 70);
    assert_eq!(attached["answer"]["thinking"]["known"], 20);
    assert_eq!(attached["answer"]["cache"]["known"], 30);
    assert_eq!(attached["answer"]["output"]["known"], 30);
    assert_eq!(attached["document"]["tokens"], 150);
    assert_eq!(attached["document"]["coverage"], "complete");
    let partial = attach_document_usage(serde_json::Value::Null, Some(answer), Some(&document));
    assert_eq!(partial["tokens"], serde_json::Value::Null);
    assert_eq!(partial["coverage"], "unavailable");
    assert_eq!(partial["answer"]["input"]["known"], 70);
    assert_eq!(partial["document"]["tokens"], 150);
}

#[test]
fn ut_pap_556_incomplete_turn_total_keeps_this_answer_and_document() {
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-556
    // COUNTEREXAMPLE: a null turn total drops both summaries, or missing
    // usage becomes a complete zero.
    let answer = crate::document_store::usage::CategoryBreakdown {
        input: crate::document_store::usage::CategoryValue::complete(40),
        thinking: crate::document_store::usage::CategoryValue::unavailable(),
        cache: crate::document_store::usage::CategoryValue::complete(10),
        output: crate::document_store::usage::CategoryValue::complete(20),
    };
    let document = crate::document_store::usage::DocumentUsage {
        schema: 1,
        origin: crate::document_store::usage::UsageOrigin::Fresh,
        input: answer.input,
        thinking: answer.thinking,
        cache: answer.cache,
        output: answer.output,
        consumed: crate::document_store::usage::CategoryValue::partial(70),
        calls: Default::default(),
    };
    let attached = attach_document_usage(
        json!({"tokens": null, "coverage": "partial"}),
        Some(answer),
        Some(&document),
    );
    assert!(attached["tokens"].is_null());
    assert_eq!(attached["coverage"], "partial");
    assert_eq!(attached["answer"]["input"]["known"], 40);
    assert_eq!(attached["answer"]["thinking"]["coverage"], "unavailable");
    assert_eq!(attached["document"]["coverage"], "partial");
    assert_eq!(attached["document"]["tokens"], 70);
}

#[test]
fn ut_pap_354_usage_json_keeps_partial_coverage_without_inventing_a_total() {
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-308 / UT-PAP-354
    // COUNTEREXAMPLE: one unmeasured counted call hides the payload or
    // becomes a complete zero total.
    let mut complete = crate::llm::TurnUsage::default();
    complete.record(Some(crate::llm::TokenUsage {
        input: Some(20),
        output: Some(4),
        total: Some(24),
        total_required: false,
        cached: Some(0),
        cache_creation: None,
        details: None,
    }));
    let complete_json = usage_json(&complete, Some(1000));
    assert_eq!(complete_json["coverage"], "complete");
    assert_eq!(complete_json["tokens"], 24);

    let mut partial = complete;
    partial.record(None);
    let partial_json = usage_json(&partial, Some(1000));
    assert!(partial_json["tokens"].is_null());
    assert_eq!(partial_json["coverage"], "partial");
    assert_eq!(partial.counted_calls(), 2);
    assert_eq!(partial.measured_calls(), 1);

    let missing = usage_json(&crate::llm::TurnUsage::default(), None);
    assert!(missing["tokens"].is_null());
    assert_eq!(missing["coverage"], "unavailable");
    assert_ne!(missing["tokens"], 0);
}

#[test]
fn ut_pap_479_durable_maintenance_preserves_every_count_and_unknown_total() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-479
    // COUNTEREXAMPLE: absent maintenance becomes zero, a failed turn reports a
    // partial total, or adding Grok accounting changes another provider's shape.
    let measured = crate::llm::TokenUsage::from_fields(
        &json!({"i":31,"o":7,"t":38}),
        "i",
        "o",
        Some("t"),
        Some(11),
    )
    .unwrap();
    let zero = crate::llm::TokenUsage::from_fields(
        &json!({"i":0,"o":0,"t":0}),
        "i",
        "o",
        Some("t"),
        Some(0),
    )
    .unwrap();
    let result = context_maintenance_json(
        json!(null),
        &[Some(measured), None, Some(zero)],
        Some(500000),
    );
    assert_eq!(
        result,
        json!({"tokens":null,"context_used":null,"context_window":500000,"cached":null,
        "maintenance":[{"input":31,"cached":11,"output":7,"total":38},null,{"input":0,"cached":0,"output":0,"total":0}]})
    );
    let original = json!({"tokens":99,"context_used":50,"cached":8,"context_window":2000});
    assert_eq!(
        context_maintenance_json(original.clone(), &[], Some(2000)),
        original
    );
    assert_eq!(
        context_maintenance_json(json!(null), &[], None),
        json!(null)
    );
    let recorded = context_maintenance_json(original.clone(), &[None], Some(2000));
    for (key, value) in original.as_object().unwrap() {
        assert_eq!(&recorded[key], value);
    }
    assert_eq!(recorded["maintenance"], json!([null]));
}

/// Whose words an assistant turn records (REQ-PAP-109 / DET-PAP-078).
///
/// `Model` is the model's own reply and is shown verbatim — it is not ours to
/// translate. `Condition` is a line Papyrus itself authored: the English is the
/// durable record, and `code` is what a client resolves through the interface
/// catalog, so the line still reads in the user's language when the log is
/// re-rendered from stored history. Making this a choice rather than a plain
/// `&str` is the point: a new Papyrus-authored line cannot be added without
/// deciding, in the open, which of the two it is.
enum TurnText<'a> {
    Model(&'a str),
    Condition { english: &'a str, code: &'a str },
}

const STOPPED_CHAT_OUTCOME: &str = "Stopped before the model completed. The document is unchanged.";

/// REQ-PAP-018 / issue #99: persist the user side before model work and
/// guarantee one terminal assistant-side record even when the response body is
/// dropped by the Stop control. The history tool receives a snapshot taken
/// before `start`, so the current instruction is not echoed back to its model.
struct ChatTurnRecorder {
    store: Arc<dyn ConversationPersistence>,
    document_id: String,
    terminal_recorded: bool,
    route: Option<crate::llm::ModelRoute>,
    usage: Option<serde_json::Value>,
    context_client: Option<Arc<dyn LlmClient>>,
    conversation_lease: Option<Box<dyn crate::llm::ConversationLease>>,
    /// DET-PAP-017 (issue #934): set only once the turn's edit is persisted;
    /// every other ending records that the document did not change.
    committed: bool,
    /// REQ-PAP-402 / DET-PAP-404: the recorded failure was temporary.
    retryable: bool,
    /// DET-PAP-404: the stored terminal turn's timestamp, which a live Try
    /// again names as the failure it replaces.
    terminal_timestamp: Option<String>,
    /// REQ-PAP-422 / DET-PAP-427: the turn's delivery plan, stored on the
    /// terminal turn whichever way the turn ends.
    delivery: Option<crate::authoring::delivery_plan::Shared>,
    /// REQ-PAP-356 / DET-PAP-349 (issue #1933): structured library items
    /// presented by this turn, persisted on the terminal turn.
    library_items: Option<crate::store::LibraryPresentation>,
    /// REQ-PAP-458 / DET-PAP-481 (issue #2186): structured clarifying-question
    /// exchanges resolved during this turn, persisted on the terminal turn.
    questions: Option<crate::authoring::questions::Shared>,
}

/// REQ-PAP-460 / DET-PAP-484 (issue #2202): server-derived and server-validated
/// metadata persisted on a user `ChatTurn`.
#[derive(Clone, Default)]
struct UserTurnReferences {
    comment_reference: Option<crate::store::CommentReference>,
    mentions: Vec<crate::store::ChatTurnMention>,
    skills: Vec<String>,
}

fn requested_skill_names(req: &ChatDialogRequest) -> Vec<String> {
    let mut names = Vec::new();
    for raw in req.skills.iter().chain(req.skill.iter()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !names.iter().any(|existing: &String| existing == trimmed) {
            names.push(trimmed.to_string());
        }
    }
    names
}

fn activate_requested_skills(
    plugins: &crate::plugins::authoring::PluginAuthoringSnapshot,
    req: &ChatDialogRequest,
) -> Vec<crate::plugins::authoring::ActivatedPluginSkill> {
    let mut activated = Vec::new();
    for name in requested_skill_names(req) {
        if let Ok(skill) = plugins.activate_skill(&name) {
            if !activated
                .iter()
                .any(|item: &crate::plugins::authoring::ActivatedPluginSkill| {
                    item.skill.name == skill.skill.name
                })
            {
                activated.push(skill);
            }
        }
    }
    activated
}

fn resolve_turn_references(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    conversation_id: &str,
    req: &ChatDialogRequest,
    adapter_comment_reference: Option<crate::store::CommentReference>,
) -> UserTurnReferences {
    let comment_reference = adapter_comment_reference.or_else(|| {
        req.comment_target
            .as_deref()
            .and_then(crate::store::CommentReference::from_target_html)
    });
    let mentions = if req.mentions.is_empty() {
        Vec::new()
    } else {
        // REQ-PAP-356 / DET-PAP-349 (issue #2425): resolve library document/folder
        // mentions directly against the bound active identity even when sources.json
        // is empty or absent; fall back to attached sources for other IDs.
        let attached = ctx.sources.list_model_context(conversation_id).ok();
        let mut resolved = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for source_id in &req.mentions {
            let clean = source_id.trim();
            if clean.is_empty() || !seen.insert(clean.to_string()) {
                continue;
            }
            if let Some(doc_id) = clean.strip_prefix("document://library/") {
                if crate::store::valid_id(doc_id) {
                    if let Ok(meta) = ctx.store.read_meta(doc_id) {
                        resolved.push(crate::store::ChatTurnMention {
                            source_id: clean.to_string(),
                            kind: "library_document".to_string(),
                            label: meta.title,
                            document_id: Some(meta.id),
                            folder_id: None,
                        });
                    }
                }
            } else if let Some(folder_id) = clean.strip_prefix("folder://library/") {
                if let Ok(Some(folder)) = ctx.folders.folder(folder_id) {
                    resolved.push(crate::store::ChatTurnMention {
                        source_id: clean.to_string(),
                        kind: "library_folder".to_string(),
                        label: folder.name,
                        document_id: None,
                        folder_id: Some(folder.id),
                    });
                }
            } else if let Some(source) = attached
                .as_ref()
                .and_then(|list| list.sources.iter().find(|s| s.id == clean))
            {
                let kind = if source.referenced_document().is_some() {
                    "library_document"
                } else if source.referenced_library_folder().is_some() {
                    "library_folder"
                } else {
                    source.kind.as_str()
                };
                resolved.push(crate::store::ChatTurnMention {
                    source_id: source.id.clone(),
                    kind: kind.to_string(),
                    label: source.name.clone(),
                    document_id: source.referenced_document().map(str::to_string),
                    folder_id: source.referenced_library_folder().map(str::to_string),
                });
            }
        }
        resolved
    };
    let plugins = state.plugins.authoring_snapshot();
    let skills = activate_requested_skills(&plugins, req)
        .into_iter()
        .map(|s| s.skill.name)
        .collect();
    UserTurnReferences {
        comment_reference,
        mentions,
        skills,
    }
}

impl ChatTurnRecorder {
    fn start(
        store: Arc<dyn ConversationPersistence>,
        document_id: &str,
        user_message: &str,
        replaces_failure: Option<&str>,
        refs: &UserTurnReferences,
    ) -> Result<Self, StoreError> {
        let mut user_turn = ChatTurn::now("user", user_message);
        user_turn.comment_reference = refs.comment_reference.clone();
        user_turn.mentions = refs.mentions.clone();
        user_turn.skills = refs.skills.clone();
        let user = [user_turn];
        match replaces_failure {
            Some(failure) => {
                store.append_chat_replacing(document_id, failure, &user)?;
            }
            None => store.append_chat(document_id, &user)?,
        }
        Ok(Self {
            store,
            document_id: document_id.to_string(),
            terminal_recorded: false,
            route: None,
            usage: None,
            context_client: None,
            conversation_lease: None,
            committed: false,
            retryable: false,
            terminal_timestamp: None,
            delivery: None,
            library_items: None,
            questions: None,
        })
    }

    fn set_delivery(&mut self, delivery: crate::authoring::delivery_plan::Shared) {
        self.delivery = Some(delivery);
    }

    fn set_library_items(&mut self, items: Option<crate::store::LibraryPresentation>) {
        self.library_items = items;
    }

    fn set_questions(&mut self, questions: crate::authoring::questions::Shared) {
        self.questions = Some(questions);
    }

    fn mark_committed(&mut self) {
        self.committed = true;
    }

    fn set_route(&mut self, route: crate::llm::ModelRoute) {
        self.route = Some(route);
    }

    fn set_usage(&mut self, usage: serde_json::Value) {
        // REQ-PAP-308: persist known This answer / Document so far so reload
        // can render them. A JSON null still means "no usage object".
        self.usage = usage.is_object().then_some(usage);
    }

    fn usage_persisted(&self) -> bool {
        self.usage.is_some()
    }

    /// REQ-PAP-109 / DET-PAP-078: every recorded assistant turn states, at the
    /// call site, whose words it holds. There is no third option, so a line
    /// Papyrus authored cannot reach the chat log without the code a client
    /// needs to render it in the reader's language — the omission that left
    /// German users reading English prose in their own history.
    fn complete(&mut self, text: TurnText<'_>) -> Result<(), StoreError> {
        let mut turn = match text {
            TurnText::Model(reply) => ChatTurn::now("assistant", reply),
            TurnText::Condition { english, code } => {
                ChatTurn::now_with_notice("assistant", english, code)
            }
        };
        turn.route = self.route.clone();
        turn.usage = self.usage.clone();
        if let Some(delivery) = &self.delivery {
            let delivery = delivery.lock().expect("delivery state");
            turn.plan = delivery.plan.as_ref().map(|plan| plan.settled());
            // Steps saved during the turn changed the document even when the
            // last step did not.
            self.committed |= delivery.saved;
        }
        turn.changed = Some(self.committed);
        turn.retryable = self.retryable.then_some(true);
        turn.library_items = self.library_items.clone();
        if let Some(questions) = &self.questions {
            turn.questions = questions.exchanges();
        }
        let timestamp = turn.timestamp.clone();
        if let Some(client) = &self.context_client {
            let accounted = context_maintenance_json(
                turn.usage.clone().unwrap_or(serde_json::Value::Null),
                &client.context_maintenance_usage(),
                client.context_window(),
            );
            turn.usage = (!accounted.is_null()).then_some(accounted);
        }
        self.store.append_chat(&self.document_id, &[turn])?;
        self.terminal_recorded = true;
        self.terminal_timestamp = Some(timestamp);
        // Issue #1575 / DET-PAP-341: a recorded failure is a complete change.
        record_failed_outcome();
        if let Some(client) = &self.context_client {
            let history = canonical_visible_history(&self.store.read_chat(&self.document_id)?);
            if client.finish_context_history(&history).is_err() {
                // The canonical record is already durable. A stale/failed
                // private checkpoint reconstructs from it on the next turn.
                eprintln!("[papyrus] private conversation checkpoint not advanced; canonical chat retained");
            }
        }
        Ok(())
    }

    fn fail(&mut self, message: &str) -> Result<(), StoreError> {
        self.fail_retryable(message, false)
    }

    /// REQ-PAP-402 / DET-PAP-404: record a failure and whether it was
    /// temporary, so Try again is offered again when the history is shown.
    fn fail_retryable(&mut self, message: &str, retryable: bool) -> Result<(), StoreError> {
        self.retryable = retryable;
        let english = format!("⚠ {message}");
        self.complete(TurnText::Condition {
            english: &english,
            code: "server_error",
        })
    }
}

impl Drop for ChatTurnRecorder {
    fn drop(&mut self) {
        if self.terminal_recorded {
            return;
        }
        if let Err(error) = self.complete(TurnText::Condition {
            english: STOPPED_CHAT_OUTCOME,
            code: "stopped",
        }) {
            eprintln!(
                "[papyrus] could not persist stopped chat outcome for '{}': {error}",
                self.document_id
            );
        }
    }
}

/// DET-PAP-015: dialog turn as an NDJSON stream. The document is written
/// only in the success path with complete markers (DD-007).
/// DET-PAP-068: a refused commit is rendered as assistant text, so it needs a
/// complete sentence rather than the store's bare fact. No re-apply is offered
/// for a turn: repeating it is a fresh model request with a fresh cost and a
/// possibly different result, not a replay of a known change.
fn stale_turn_message(error: StoreError) -> String {
    match error {
        StoreError::VersionMismatch { .. } => "This document changed while this turn was running, so its changes were not saved. The document shown is the current one.".to_string(),
        StoreError::LockedContent(reason) => reason,
        other => other.to_string(),
    }
}

enum ReviewScopedCommit {
    Committed(Box<DocumentMeta>),
    Conflict(Box<ReviewActionProposal>),
}

enum ConversationCommit {
    Committed(serde_json::Value),
    Conflict(Box<ReviewActionProposal>),
}

fn review_after_body(before: &str, proposed: &str) -> String {
    let carried = match (
        crate::tools::state_json(before),
        crate::tools::state_json(proposed),
    ) {
        (Some(saved), _) => crate::tools::set_state_json(proposed, &saved),
        (None, Some(_)) => crate::tools::strip_state(proposed),
        (None, None) => proposed.to_string(),
    };
    crate::tools::anchor_preserving(before, &carried)
}

/// DET-PAP-181 / REQ-PAP-201 (issue #511): the scoped commit is synchronous —
/// the action mutex, staged-proposal file I/O, and the fsync'ing document
/// writer — and must never contend for its lock inline on an executor
/// thread: that can starve the very stream that would emit `done`.
/// Issue #1443 / DET-PAP-367 (DD-174): write a turn's chosen title after its
/// body, guarded only on the title the turn started from. Returns the renamed
/// metadata and the package's new version token.
pub(crate) fn commit_turn_title(
    store: &crate::store::DocumentStore,
    designs: &crate::designs::DesignCatalog,
    id: &str,
    title: &str,
    turn_token: &VersionToken,
) -> Result<(crate::store::DocumentMeta, String), StoreError> {
    let meta = store.update_with_css_resolver(
        id,
        Some(title),
        None,
        Some(turn_token),
        crate::store::HistoryKind::Assistant,
        |design| {
            designs
                .css(design)
                .map(str::to_owned)
                .map_err(|e| StoreError::Corrupt(e.to_string()))
        },
    )?;
    let saved = store.read(id)?;
    Ok((
        meta,
        VersionToken::derive(&saved.meta, &saved.body_html).encode(),
    ))
}

fn collect_valid_source_docs(
    ctx: &crate::identities::IdentityRuntime,
    prepended_doc_id: Option<&str>,
    source_document_ids: &[String],
) -> Result<Vec<String>, String> {
    let mut doc_sources = Vec::new();
    let mut seen_docs = std::collections::HashSet::new();
    if let Some(doc_id) = prepended_doc_id {
        if seen_docs.insert(doc_id.to_string()) {
            doc_sources.push(doc_id.to_string());
        }
    }
    for doc_id in source_document_ids {
        if seen_docs.insert(doc_id.clone()) {
            doc_sources.push(doc_id.clone());
        }
    }
    for doc_id in &doc_sources {
        let meta = ctx
            .store
            .read_meta(doc_id)
            .map_err(|_| format!("document '{doc_id}' is not in this library"))?;
        if meta.archived {
            return Err(format!("archived document '{doc_id}' cannot be attached"));
        }
    }
    Ok(doc_sources)
}

fn collect_valid_source_folders(
    ctx: &crate::identities::IdentityRuntime,
    source_folder_ids: &[String],
) -> Result<Vec<String>, String> {
    let mut folder_sources = Vec::new();
    let mut seen_folders = std::collections::HashSet::new();
    for fid in source_folder_ids {
        if seen_folders.insert(fid.clone()) {
            match ctx.folders.folder(fid) {
                Ok(Some(_)) => folder_sources.push(fid.clone()),
                Ok(None) => return Err(format!("folder '{fid}' is not in this library")),
                Err(error) => return Err(error.to_string()),
            }
        }
    }
    Ok(folder_sources)
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: attach only not-yet-attached
/// documents and folders to `target_document_id`; roll back only the sources
/// added by this call if any step fails so pre-existing sources stay untouched.
fn attach_sources_atomically_to_existing(
    ctx: &crate::identities::IdentityRuntime,
    target_document_id: &str,
    doc_sources: &[String],
    folder_sources: &[String],
) -> Result<(), String> {
    let existing = ctx
        .sources
        .list(target_document_id)
        .map_err(|error| error.to_string())?;
    let existing_docs: std::collections::HashSet<String> = existing
        .sources
        .iter()
        .filter_map(|s| s.referenced_document().map(str::to_string))
        .collect();
    let existing_folders: std::collections::HashSet<String> = existing
        .sources
        .iter()
        .filter_map(|s| s.referenced_library_folder().map(str::to_string))
        .collect();
    let mut added_source_ids: Vec<String> = Vec::new();
    let rollback = |added: &[String]| {
        for source_id in added {
            let _ = ctx.sources.remove(target_document_id, source_id);
        }
    };
    for doc_id in doc_sources {
        if existing_docs.contains(doc_id) {
            continue;
        }
        match ctx.sources.reference_document(target_document_id, doc_id) {
            Ok(updated) => {
                if let Some(added) = updated
                    .sources
                    .iter()
                    .find(|s| s.referenced_document() == Some(doc_id.as_str()))
                {
                    added_source_ids.push(added.id.clone());
                }
            }
            Err(error) => {
                rollback(&added_source_ids);
                return Err(error.to_string());
            }
        }
    }
    for fid in folder_sources {
        if existing_folders.contains(fid) {
            continue;
        }
        match ctx
            .sources
            .reference_library_folder(target_document_id, fid)
        {
            Ok(updated) => {
                if let Some(added) = updated
                    .sources
                    .iter()
                    .find(|s| s.referenced_library_folder() == Some(fid.as_str()))
                {
                    added_source_ids.push(added.id.clone());
                }
            }
            Err(error) => {
                rollback(&added_source_ids);
                return Err(error.to_string());
            }
        }
    }
    Ok(())
}

/// Issue #2372 / REQ-PAP-470 / DET-PAP-494: create the requested empty document,
/// place it in the target folder, attach deduplicated read-only context sources,
/// and return the terminal handoff descriptor. Any placement or attachment failure
/// rolls back the created package completely.
fn commit_created_document(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    current_document_id: &str,
    req: &authoring::CreatedDocumentRequest,
) -> Result<serde_json::Value, String> {
    if let Some(folder_id) = req.folder_id.as_deref() {
        match ctx.folders.folder(folder_id) {
            Ok(Some(_)) => {}
            Ok(None) => return Err(format!("folder '{folder_id}' is not in this library")),
            Err(error) => return Err(error.to_string()),
        }
    }
    let catalogue = ctx
        .style_workspaces
        .published_catalogue_snapshot(&state.designs)
        .map_err(|error| error.to_string())?;
    let design = match req.design.as_deref() {
        Some(key) => key.to_string(),
        None => ctx
            .style_workspaces
            .default_design_key(&catalogue)
            .map_err(|error| error.to_string())?,
    };
    let css = catalogue.css(&design).map_err(|error| error.to_string())?;
    let doc_sources = collect_valid_source_docs(
        ctx,
        req.attach_current_document.then_some(current_document_id),
        &req.source_document_ids,
    )?;
    let folder_sources = collect_valid_source_folders(ctx, &req.source_folder_ids)?;
    let meta = ctx
        .store
        .create(&req.title, &design, css)
        .map_err(|error| error.to_string())?;
    if let Err(error) = place_created(&ctx.store, &ctx.folders, &meta.id, req.folder_id.as_deref())
    {
        return Err(match error {
            ApiError::Folders(fe) => fe.to_string(),
            ApiError::Store(se) => se.to_string(),
            _ => "could not place created document".to_string(),
        });
    }
    if let Err(error) =
        attach_sources_atomically_to_existing(ctx, &meta.id, &doc_sources, &folder_sources)
    {
        let _ = ctx.folders.remove_document(&meta.id);
        let _ = ctx.store.abandon_create(&meta.id);
        return Err(error);
    }
    ctx.document_search.schedule_upsert(meta.id.clone());
    crate::library_thumbnails::invalidate(&ctx.store.dir(&meta.id));
    Ok(json!({
        "kind": "document",
        "identity_ref": ctx.fingerprint,
        "document_id": meta.id,
        "title": meta.title,
        "design": meta.design,
        "folder_id": req.folder_id,
        "handoff": { "request": req.prompt },
    }))
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: attach existing library sources
/// to the originating document atomically at turn completion.
fn commit_attached_sources(
    ctx: &crate::identities::IdentityRuntime,
    current_document_id: &str,
    req: &authoring::AttachLibrarySourcesRequest,
) -> Result<serde_json::Value, String> {
    if req
        .source_document_ids
        .iter()
        .any(|id| id == current_document_id)
    {
        return Err("cannot attach a document as a source of itself".into());
    }
    let doc_sources = collect_valid_source_docs(ctx, None, &req.source_document_ids)?;
    let folder_sources = collect_valid_source_folders(ctx, &req.source_folder_ids)?;
    attach_sources_atomically_to_existing(ctx, current_document_id, &doc_sources, &folder_sources)?;
    Ok(json!({
        "document_id": current_document_id,
        "source_document_ids": doc_sources,
        "source_folder_ids": folder_sources,
    }))
}

/// Issue #2380 / REQ-PAP-471 / DET-PAP-495: re-validate the target existing
/// document (existence, non-archived, editability & idleness when a prompt is
/// requested), attach any requested sources cleanly, and return the handoff.
fn commit_opened_document(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    current_document_id: &str,
    req: &authoring::OpenDocumentRequest,
) -> Result<serde_json::Value, (String, &'static str)> {
    if req.document_id == current_document_id {
        return Err((
            "document_id names the currently open document".into(),
            "unavailable",
        ));
    }
    let target_meta = ctx.store.read_meta(&req.document_id).map_err(|_| {
        (
            format!("document '{}' is not in this library", req.document_id),
            "unavailable",
        )
    })?;
    if target_meta.archived {
        return Err((
            format!("archived document '{}' cannot be opened", target_meta.title),
            "unavailable",
        ));
    }
    if req.prompt.is_some() {
        if target_meta.immutable || target_meta.waiting_drop.is_some() {
            return Err((
                format!(
                    "'{}' is read-only and cannot accept a chat prompt",
                    target_meta.title
                ),
                "read_only",
            ));
        }
        if state
            .identities
            .live_conversations
            .is_active(&ctx.fingerprint, &req.document_id)
        {
            return Err((
                format!(
                    "'{}' already has an active conversation turn",
                    target_meta.title
                ),
                "busy",
            ));
        }
    }
    if req
        .source_document_ids
        .iter()
        .any(|id| id == &req.document_id)
    {
        return Err((
            "cannot attach target document as a source of itself".into(),
            "unavailable",
        ));
    }
    let doc_sources = collect_valid_source_docs(
        ctx,
        req.attach_current_document.then_some(current_document_id),
        &req.source_document_ids,
    )
    .map_err(|err| (err, "unavailable"))?;
    let folder_sources = collect_valid_source_folders(ctx, &req.source_folder_ids)
        .map_err(|err| (err, "unavailable"))?;
    attach_sources_atomically_to_existing(ctx, &req.document_id, &doc_sources, &folder_sources)
        .map_err(|err| (err, "unavailable"))?;
    let mut payload = json!({
        "kind": "document",
        "identity_ref": ctx.fingerprint,
        "document_id": target_meta.id,
        "title": target_meta.title,
        "mode": req.mode,
    });
    if let Some(ref prompt) = req.prompt {
        payload["handoff"] = json!({ "request": prompt });
    }
    Ok(payload)
}

async fn apply_deferred_library_handoffs(
    state: &AppState,
    ctx: &std::sync::Arc<crate::identities::IdentityRuntime>,
    document_id: &str,
    outcome: &authoring::ToolLoopResult,
    event: &mut serde_json::Value,
) {
    if let Some(attach_req) = outcome.attached_sources.clone() {
        let ctx_bg = ctx.clone();
        let doc_id_bg = document_id.to_string();
        let attach_result = tokio::task::spawn_blocking(move || {
            commit_attached_sources(&ctx_bg, &doc_id_bg, &attach_req)
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        match attach_result {
            Ok(attached) => {
                event["attached_sources"] = attached;
            }
            Err(error) => {
                if crate::debug_enabled() {
                    eprintln!(
                        "[papyrus-debug] chat_with_tools: attach_library_source refused: {error}"
                    );
                }
                event["attach_source_refused"] = json!(true);
            }
        }
    }
    if let Some(created_req) = outcome.created_document.clone() {
        let state_bg = state.clone();
        let ctx_bg = ctx.clone();
        let doc_id_bg = document_id.to_string();
        let created_result = tokio::task::spawn_blocking(move || {
            commit_created_document(&state_bg, &ctx_bg, &doc_id_bg, &created_req)
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result);
        match created_result {
            Ok(created) => {
                event["created_document"] = created;
            }
            Err(error) => {
                if crate::debug_enabled() {
                    eprintln!(
                        "[papyrus-debug] chat_with_tools: create_document commit refused: {error}"
                    );
                }
                event["create_document_refused"] = json!(true);
            }
        }
    }
    if let Some(open_req) = outcome.opened_document.clone() {
        let state_bg = state.clone();
        let ctx_bg = ctx.clone();
        let doc_id_bg = document_id.to_string();
        let open_result = tokio::task::spawn_blocking(move || {
            commit_opened_document(&state_bg, &ctx_bg, &doc_id_bg, &open_req)
        })
        .await
        .map_err(|error| (error.to_string(), "unavailable"))
        .and_then(|result| result);
        match open_result {
            Ok(opened) => {
                event["opened_document"] = opened;
            }
            Err((error, reason)) => {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] chat_with_tools: open_document commit refused ({reason}): {error}");
                }
                event["open_document_refused"] = json!(true);
                event["open_document_refused_reason"] = json!(reason);
            }
        }
    } else if let Some(reason) = outcome.open_document_refused_reason {
        event["open_document_refused"] = json!(true);
        event["open_document_refused_reason"] = json!(reason);
    }
    if outcome.create_version_requested {
        let sensitive = match state.sensitive_identity().await {
            Ok(sensitive) => sensitive,
            Err(_) => {
                if crate::debug_enabled() {
                    eprintln!(
                        "[papyrus-debug] chat_with_tools: create_version sensitive gate refused"
                    );
                }
                event["create_version_refused"] = json!(true);
                return;
            }
        };
        if sensitive.fingerprint != ctx.fingerprint {
            event["create_version_refused"] = json!(true);
            return;
        }
        let state_bg = state.clone();
        let ctx_bg = sensitive.clone();
        let doc_id_bg = document_id.to_string();
        let created = tokio::task::spawn_blocking(move || {
            create_document_version_owned(&state_bg, &ctx_bg, &doc_id_bg, None)
        })
        .await
        .map_err(|error| StoreError::Corrupt(error.to_string()))
        .and_then(|result| result);
        match created {
            Ok(version) => {
                if version.created {
                    if let Ok(saved) = ctx.store.read(document_id) {
                        emit_document_event(
                            &state.identities,
                            &sensitive,
                            document_id,
                            "local",
                            crate::document_events::DocumentEventKind::DocumentChanged,
                            Some(&saved.body_html),
                            Some(saved.meta.modified.clone()),
                        );
                    }
                }
                event["created_version"] = json!({
                    "version": version.version,
                    "index": version.index,
                    "created": version.created,
                    "content_hash": version.content_hash,
                    "timestamp": version.timestamp,
                    "export": version.export,
                });
            }
            Err(error) => {
                if crate::debug_enabled() {
                    eprintln!(
                        "[papyrus-debug] chat_with_tools: create_version refused: {error}"
                    );
                }
                event["create_version_refused"] = json!(true);
            }
        }
    } else if let Some(version) = outcome.create_version_unchanged {
        event["created_version"] = json!({
            "version": version,
            "created": false,
        });
    }
}

async fn commit_review_scoped_blocking(
    state: AppState,
    ctx: std::sync::Arc<crate::identities::IdentityRuntime>,
    doc: crate::store::Document,
    proposed_body: String,
    proposed_design: Option<String>,
    turn_token: VersionToken,
    scope: Option<ReviewActionScope>,
) -> Result<ReviewScopedCommit, String> {
    tokio::task::spawn_blocking(move || {
        commit_review_scoped(
            &state,
            ctx.as_ref(),
            &doc,
            &proposed_body,
            proposed_design.as_deref(),
            &turn_token,
            scope.as_ref(),
        )
    })
    .await
    .map_err(|error| format!("review-scoped commit task failed: {error}"))?
}

/// DET-PAP-181: the review scope surrounds the existing atomic document
/// writer. A conflicting candidate is staged before that writer is called;
/// an accepted candidate is journalled until its Addressed sidecar lands.
fn commit_review_scoped(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    doc: &crate::store::Document,
    proposed_body: &str,
    proposed_design: Option<&str>,
    turn_token: &VersionToken,
    scope: Option<&ReviewActionScope>,
) -> Result<ReviewScopedCommit, String> {
    // REQ-PAP-201: decisions and newly received reviews use the same action
    // lock, so the unresolved conflict set remains fixed from inspection
    // through document persistence and the Addressed sidecar transition.
    let _action_guard = scope
        .map(|_| {
            ctx.reviews
                .action_guard()
                .map_err(|error| error.to_string())
        })
        .transpose()?;
    if let Some(scope) = scope {
        let affected = ctx
            .reviews
            .affected_unresolved(&doc.meta.id, scope, &doc.body_html, proposed_body)
            .map_err(|error| error.to_string())?;
        if !affected.is_empty() {
            let proposal = ctx
                .reviews
                .stage_proposal(ReviewActionProposalDraft {
                    source_document_id: doc.meta.id.clone(),
                    scope: scope.clone(),
                    before_token: turn_token.encode(),
                    before_body: doc.body_html.clone(),
                    before_design: doc.meta.design.clone(),
                    proposed_body: proposed_body.to_string(),
                    proposed_design: proposed_design.map(str::to_string),
                    affected,
                })
                .map_err(|error| error.to_string())?;
            return Ok(ReviewScopedCommit::Conflict(Box::new(proposal)));
        }
        let after_body = review_after_body(&doc.body_html, proposed_body);
        let after_design = proposed_design.unwrap_or(&doc.meta.design).to_string();
        ctx.reviews
            .begin_journal(&ReviewActionJournal {
                source_document_id: doc.meta.id.clone(),
                scope: scope.clone(),
                before_body: doc.body_html.clone(),
                before_design: doc.meta.design.clone(),
                after_body,
                after_design,
            })
            .map_err(|error| error.to_string())?;
    }

    let persisted = ctx
        .store
        .update_from_turn_with_kind(
            &doc.meta.id,
            &doc.body_html,
            proposed_body,
            (
                proposed_design,
                if scope.is_some() {
                    crate::store::HistoryKind::Review
                } else {
                    crate::store::HistoryKind::Assistant
                },
            ),
            turn_token,
            |design| {
                state
                    .designs
                    .css(design)
                    .map(str::to_owned)
                    .map_err(|error| StoreError::Corrupt(error.to_string()))
            },
        )
        .map_err(stale_turn_message);
    let meta = match persisted {
        Ok(meta) => meta,
        Err(error) => {
            if scope.is_some() {
                let _ = ctx.reviews.clear_journal();
            }
            return Err(error);
        }
    };
    ctx.document_search.schedule_upsert(doc.meta.id.clone());
    if let Ok(saved) = ctx.store.read(&doc.meta.id) {
        emit_document_event(
            &state.identities,
            ctx,
            &doc.meta.id,
            "local",
            crate::document_events::DocumentEventKind::DocumentChanged,
            Some(&saved.body_html),
            Some(saved.meta.modified),
        );
    }
    if let Some(scope) = scope {
        ctx.reviews
            .mark_addressed_guarded(scope)
            .map_err(|error| error.to_string())?;
        ctx.reviews
            .clear_journal()
            .map_err(|error| error.to_string())?;
    }
    Ok(ReviewScopedCommit::Committed(Box::new(meta)))
}

fn parse_workspace_choice(
    value: &serde_json::Value,
) -> Option<crate::model_selection::ModelChoice> {
    if value.is_null() {
        return None;
    }
    if let Ok(choice) = serde_json::from_value::<crate::model_selection::ModelChoice>(value.clone())
    {
        return Some(choice);
    }
    let model_id = value.get("modelId").and_then(|v| v.as_str());
    let route_mode = value.get("routeMode").and_then(|v| v.as_str());
    let thinking_effort = value.get("thinkingEffort").and_then(|v| v.as_str());
    crate::model_selection::ModelChoice::from_writing_profile(model_id, route_mode, thinking_effort)
        .ok()
        .flatten()
}

/// Read the current identity's `newDocumentDefault` `ModelChoice` from
/// `papyrus-workspace:<fp>`.
pub(crate) fn identity_default_writing_choice(
    state: &AppState,
) -> Option<crate::model_selection::ModelChoice> {
    let ctx = state.identity_runtime();
    let prefs = state.identities.ui_preferences.all().ok()?;
    let raw = prefs.get(&format!("papyrus-workspace:{}", ctx.fingerprint))?;
    let envelope = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    envelope
        .get("newDocumentDefault")
        .and_then(parse_workspace_choice)
}

/// Read a document's stored writing `ModelChoice` (or the identity's
/// `newDocumentDefault`) from `papyrus-workspace:<fp>`.
pub(crate) fn document_writing_choice(
    state: &AppState,
    document_id: &str,
) -> Result<Option<crate::model_selection::ModelChoice>, ApiError> {
    let ctx = state.identity_runtime();
    let prefs = state
        .identities
        .ui_preferences
        .all()
        .map_err(ApiError::BadRequest)?;
    let key = format!("papyrus-workspace:{}", ctx.fingerprint);
    let Some(raw) = prefs.get(&key) else {
        return Ok(None);
    };
    let Ok(envelope) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Ok(None);
    };
    if let Some(profile) = envelope
        .get("profiles")
        .and_then(|p| p.get(document_id))
        .and_then(parse_workspace_choice)
    {
        return Ok(Some(profile));
    }
    Ok(envelope
        .get("newDocumentDefault")
        .and_then(parse_workspace_choice))
}

/// Common admission owns provider leases, canonical history and failure recording.
async fn admit_conversation(
    state: &AppState,
    store: Arc<dyn ConversationPersistence>,
    id: &str,
    req: &ChatDialogRequest,
    fallback_choice: Option<crate::model_selection::ModelChoice>,
    adapter_comment_reference: Option<crate::store::CommentReference>,
) -> Result<
    (
        Vec<ChatTurn>,
        ChatTurnRecorder,
        crate::model_selection::resolve::PreparedChoice,
    ),
    ApiError,
> {
    let choice = req.model_choice.clone().or(fallback_choice);
    state
        .models
        .ensure_catalogue(choice.as_ref().map(|c| c.model.to_string()).as_deref())
        .await;
    let ctx = state.identity_runtime();
    let user_message = req.message.clone();
    let refs = resolve_turn_references(state, &ctx, id, req, adapter_comment_reference);
    // REQ-PAP-273/275: serialize before snapshotting/appending history, so a
    // waiting turn never binds a prefix captured ahead of its predecessor.
    let prepared = choice.as_ref().map(|c| {
        crate::model_selection::resolve::prepare_choice(
            &state.models,
            crate::model_selection::Function::Writing,
            c,
        )
    });
    // REQ-PAP-273 / DET-PAP-269 (issue #1628): a turn with another provider
    // than this owner's last releases every provider's earlier conversation
    // before the selected provider's lease and binding.
    if let Some(Ok(prepared)) = &prepared {
        let key = crate::llm::ConversationKey {
            profile_dir: ctx.profile_dir.clone(),
            document_id: id.to_string(),
        };
        if let Err(error) = crate::provider_runtime::switch_conversation_provider(
            &state.provider_host(),
            &key,
            &prepared.entry.provider,
        )
        .await
        {
            eprintln!("[papyrus] provider switch not settled: {error}");
            let message = "Papyrus could not clear the earlier conversation with this model. Try again in a moment.".to_string();
            let mut recorder = ChatTurnRecorder::start(
                store,
                id,
                &user_message,
                req.replaces_failure.as_deref(),
                &refs,
            )?;
            recorder.fail_retryable(&message, true)?;
            return Err(ApiError::BadRequest(message));
        }
    }
    let conversation_lease = match &prepared {
        Some(Ok(prepared)) => {
            prepared
                .client
                .acquire_conversation_lease(crate::llm::ConversationScope {
                    profile_dir: &ctx.profile_dir,
                    document_id: id,
                })
                .await
        }
        _ => None,
    };
    // DD-015: snapshot earlier turns before the current user record is added.
    // DET-PAP-404: a failed attempt this retry replaces is not earlier dialog.
    let mut history = store.read_chat(id)?;
    if let Some(failure) = req.replaces_failure.as_deref() {
        crate::authoring::persistence::drop_failed_attempt(&mut history, failure);
    }
    let mut recorder = ChatTurnRecorder::start(
        store,
        id,
        &user_message,
        req.replaces_failure.as_deref(),
        &refs,
    )?;
    recorder.conversation_lease = conversation_lease;

    // REQ-PAP-428 / DET-PAP-436: resolve without substitution; selection
    // failures are terminal chat outcomes too so the instruction stays visible.
    let prepared = match prepared {
        Some(Ok(prepared)) => prepared,
        Some(Err(refusal)) => {
            recorder.fail(&refusal.reason)?;
            return Err(ApiError::ModelUnavailable {
                reference: Some(refusal.reference.to_string()),
                reason: refusal.reason,
            });
        }
        None => {
            let reason = "No model is chosen; choose a model first.".to_string();
            recorder.fail(&reason)?;
            return Err(ApiError::ModelUnavailable {
                reference: None,
                reason,
            });
        }
    };
    Ok((history, recorder, prepared))
}

async fn chat_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ChatDialogRequest>,
) -> Result<Response, ApiError> {
    let (_turn_id, stream) = chat_document_stream(
        state,
        id,
        headers,
        req,
        papyrus_companion::ConversationSendOrigin::Composer,
        None,
    )
    .await?;
    Ok(ndjson_response(stream))
}

async fn chat_document_stream(
    state: AppState,
    id: String,
    headers: HeaderMap,
    req: ChatDialogRequest,
    origin: papyrus_companion::ConversationSendOrigin,
    client_message_id: Option<String>,
) -> Result<(String, NdjsonStream), ApiError> {
    let fallback_choice = if req.model_choice.is_none() {
        document_writing_choice(&state, &id)?
    } else {
        None
    };
    let ctx = state.identity_runtime();
    let doc = {
        let _action_guard = ctx.reviews.action_guard()?;
        recover_review_journal_guarded(ctx.as_ref())?;
        ctx.store.read(&id)?
    };
    if doc.meta.immutable {
        return Err(ApiError::Store(StoreError::Immutable(id)));
    }
    if doc.meta.waiting_drop.is_some() {
        return Err(ApiError::Store(StoreError::WaitingForDrop(id)));
    }
    // DET-PAP-068: the turn is built from *these* bytes, so this is the state
    // its commit may assume. Captured once here and held for the whole turn;
    // a change landing meanwhile refuses the commit rather than erasing it.
    let turn_token = VersionToken::derive(&doc.meta, &doc.body_html);
    let parallel_scope = if let Some(approval) = &req.parallel_replacement {
        if req.review_action.is_some() {
            return Err(ApiError::BadRequest(
                "parallel replacement cannot be combined with review scope".into(),
            ));
        }
        let expected = required_expectation(&headers, &ctx.store, &id)?;
        if expected != turn_token {
            return Err(ApiError::Store(StoreError::VersionMismatch {
                current: Box::new(turn_token),
            }));
        }
        let scope = crate::parallel_passages::CapturedParallelScope::capture(
            &doc.body_html,
            approval,
            &ctx.fingerprint,
            &id,
            &expected.encode(),
        )
        .map_err(ApiError::BadRequest)?;
        let check_choice = req.model_choice.as_ref().or(fallback_choice.as_ref());
        let supports_tools = check_choice
            .and_then(|c| {
                crate::model_selection::resolve::prepare_choice(
                    &state.models,
                    crate::model_selection::Function::Writing,
                    c,
                )
                .ok()
            })
            .is_some_and(|p| p.client.supports_tools());
        if !supports_tools {
            return Err(ApiError::BadRequest(
                "parallel replacement requires a tool-capable model".into(),
            ));
        }
        Some(Arc::new(scope))
    } else {
        None
    };
    // If the client sent its own expectation, check it now rather than after a
    // long turn — a client working from a stale view should learn immediately.
    if let Some(raw) = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
    {
        if VersionToken::decode(raw) != Some(turn_token.clone()) {
            return Err(ApiError::Store(StoreError::VersionMismatch {
                current: Box::new(turn_token),
            }));
        }
    }
    // Issue #2380 / REQ-PAP-471 / DET-PAP-495: refuse delegated injections if the
    // target document already has a live conversation turn before admitting history.
    if req.delegated_handoff
        && state
            .identities
            .live_conversations
            .is_active(&ctx.fingerprint, &id)
    {
        return Err(ApiError::TurnActive);
    }
    let (history, mut recorder, prepared) =
        admit_conversation(&state, ctx.store.clone(), &id, &req, fallback_choice, None).await?;
    let llm = prepared.client.clone();
    if crate::debug_enabled() {
        eprintln!(
            "[papyrus-debug] chat_document: id={id} message_len={} comment_target={} llm={} supports_tools={}",
            req.message.len(),
            req.comment_target.is_some(),
            llm.name(),
            llm.supports_tools(),
        );
    }
    let live_turn_id = crate::model_uploads::new_turn_id();
    state.identities.live_conversations.begin_turn(
        &ctx.fingerprint,
        &id,
        &live_turn_id,
        origin,
        &req.message,
        client_message_id.as_deref(),
    );
    // Tool path (DD-008): tool-capable models edit via the toolset.
    if llm.supports_tools() {
        match chat_with_tools_stream(
            state.clone(),
            ConversationContent::Document {
                document: Box::new(doc),
                token: turn_token,
                parallel_scope,
            },
            req,
            prepared,
            history,
            recorder,
        )
        .await
        {
            Ok(inner) => {
                let tracked = track_turn_stream(
                    state.identities.live_conversations.clone(),
                    ctx.fingerprint.clone(),
                    id,
                    live_turn_id.clone(),
                    inner,
                );
                return Ok((live_turn_id, tracked));
            }
            Err(error) => {
                state.identities.live_conversations.finish_if_active(
                    &ctx.fingerprint,
                    &id,
                    &live_turn_id,
                    true,
                );
                return Err(error);
            }
        }
    }

    // Stateless turn (DD-013): current document + instruction, no history.
    // Forced skills (REQ-PAP-042 / REQ-PAP-460): models without tools can't call
    // use_skill, so `/name` invocations prepend the skill instructions.
    let plugins = state.plugins.authoring_snapshot();
    let forced_skills = activate_requested_skills(&plugins, &req);
    let forced_skill_names: Vec<String> = forced_skills
        .iter()
        .map(|activated| activated.skill.name.clone())
        .collect();
    let effective_message = if forced_skills.is_empty() {
        req.message.clone()
    } else {
        let instructions = forced_skills
            .iter()
            .map(|activated| {
                format!(
                    "Apply the '{}' skill's instructions to this request:\n{}",
                    activated.skill.name, activated.skill.instructions
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        format!("{instructions}\n\nUser request: {}", req.message)
    };
    let request = authoring::build_request(&doc, &effective_message, req.comment_target.as_deref());
    let initial_phase = if llm.requires_model_load() {
        "loading"
    } else {
        "generating"
    };
    // Unreachable LLM fails here, before any stream starts → 502.
    let tokens_result = llm.chat_stream(request).await;
    if let Err(ref e) = tokens_result {
        if crate::debug_enabled() {
            eprintln!("[papyrus-debug] chat_document: chat_stream failed: {e}");
        }
    }
    let mut tokens = match tokens_result {
        Ok(tokens) => tokens,
        Err(error) => {
            recorder.fail(&error.to_string())?;
            state.identities.live_conversations.finish_if_active(
                &ctx.fingerprint,
                &id,
                &live_turn_id,
                true,
            );
            return Err(ApiError::Llm(error));
        }
    };
    let live_tracker = state.identities.live_conversations.clone();
    let live_identity = ctx.fingerprint.clone();
    let live_doc_id = id.clone();
    let stream_state = state.clone();
    let stream_doc = doc.clone();
    let stream = async_stream::stream! {
        let state = stream_state;
        let doc = stream_doc;
        use futures::StreamExt;
        // Flush the NDJSON response immediately. Native models load lazily and
        // a 20 GB checkpoint can otherwise leave Safari waiting for the first
        // response byte long enough to surface its generic "Load failed" error.
        yield Ok::<String, std::convert::Infallible>(ndjson_line(
            json!({ "type": "phase", "phase": initial_phase, "model": llm.name() }),
        ));
        for name in &forced_skill_names {
            yield Ok::<String, std::convert::Infallible>(ndjson_line(json!({ "type": "skill", "name": name })));
        }
        let mut full = String::new();
        while let Some(item) = tokens.next().await {
            match item {
                Ok(text) => {
                    full.push_str(&text);
                    yield Ok::<String, std::convert::Infallible>(ndjson_line(
                        json!({ "type": "delta", "text": text }),
                    ));
                }
                Err(e) => {
                    let message = e.to_string();
                    let visible = match recorder.fail(&message) {
                        Ok(()) => message,
                        Err(store_error) => store_error.to_string(),
                    };
                    yield Ok(ndjson_line(json!({ "type": "error", "message": visible })));
                    return;
                }
            }
        }
        let reply = authoring::extract_reply(&full);
        match authoring::extract_document(&full) {
            None => {
                let assistant_text = if reply.is_empty() {
                    // Papyrus's own placeholder for a silent model: carry the
                    // code so history reads it in the user's language.
                    TurnText::Condition { english: "(no changes)", code: "no_reply" }
                } else {
                    TurnText::Model(&reply)
                };
                if let Err(error) = recorder.complete(assistant_text) {
                    yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                    return;
                }
                yield Ok(ndjson_line(json!({ "type": "done", "changed": false, "reply": reply })));
            }
            Some(body) => {
                // REQ-PAP-162 (DD-109): the model wrote from the placeholder
                // view; the full bytes return before anything is stored. An
                // unresolvable handle leaves the document unchanged rather
                // than storing a hollow image.
                let map = crate::doc_images::embedded_map([doc.body_html.as_str()]);
                let body = match crate::doc_images::reinflate(&body, &map) {
                    Ok(body) => body,
                    Err(unknown) => {
                        let message = format!(
                            "I wasn't able to apply that change — it referenced an image that is not in this document ({unknown}). The document is unchanged; please try rephrasing what you'd like edited."
                        );
                        let outcome = recorder.complete(TurnText::Condition {
                            english: &message,
                            code: "image_unresolved",
                        });
                        if let Err(error) = outcome {
                            yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                            return;
                        }
                        // DET-PAP-147 / REQ-PAP-109 (issue #325): the SAME
                        // `notice` field the tool path uses. Shipped under a
                        // second name, the code reached no client and the
                        // live bubble showed this English until the history
                        // reload replaced it.
                        yield Ok(ndjson_line(json!({ "type": "done", "changed": false, "reply": message, "notice": "image_unresolved" })));
                        return;
                    }
                };
                let persisted = commit_review_scoped_blocking(
                    state.clone(),
                    ctx.clone(),
                    doc.clone(),
                    body.clone(),
                    None,
                    turn_token.clone(),
                    req.review_action.clone(),
                )
                .await;
                match persisted {
                    Ok(ReviewScopedCommit::Committed(meta)) => {
                        recorder.mark_committed();
                        let assistant_text = if reply.is_empty() {
                            TurnText::Condition {
                                english: "(updated the document)",
                                code: "updated",
                            }
                        } else {
                            TurnText::Model(&reply)
                        };
                        if let Err(error) = recorder.complete(assistant_text) {
                            yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                            return;
                        }
                        yield Ok(ndjson_line(
                            json!({ "type": "done", "changed": true, "reply": reply, "meta": meta }),
                        ));
                    }
                    Ok(ReviewScopedCommit::Conflict(proposal)) => {
                        if let Err(error) = recorder.complete(TurnText::Condition {
                            english: "The proposed edit would remove another unresolved review passage.",
                            code: "review_anchor_conflict",
                        }) {
                            yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                            return;
                        }
                        yield Ok(ndjson_line(json!({
                            "type": "review_anchor_conflict",
                            "token": proposal.token,
                            "affected": proposal.affected,
                        })));
                    }
                    Err(message) => {
                        let visible = match recorder.fail(&message) {
                            Ok(()) => message,
                            Err(store_error) => store_error.to_string(),
                        };
                        yield Ok(ndjson_line(json!({ "type": "error", "message": visible })));
                    }
                }
            }
        }
    };

    let tracked = track_turn_stream(
        live_tracker,
        live_identity,
        live_doc_id,
        live_turn_id.clone(),
        Box::pin(stream),
    );
    Ok((live_turn_id, tracked))
}

fn several_helpers_advertised(provider: &str) -> bool {
    crate::config::serving_origin(provider).is_some_and(|origin| !origin.local)
}

struct WebsiteBrowserTurnGuard {
    sources: Arc<LocalSourceStore>,
    turn_id: String,
}

impl Drop for WebsiteBrowserTurnGuard {
    fn drop(&mut self) {
        self.sources.website_browser().finish_turn(&self.turn_id);
        self.sources.illustrations().finish_turn(&self.turn_id);
    }
}

fn illustrations_enabled(state: &AppState) -> bool {
    state
        .identities
        .tool_settings
        .get()
        .ok()
        .and_then(|s| {
            s.illustrations
                .effective_provider(state.models.has_gemini_key())
        })
        .is_some()
}

struct DocumentScreenshotTurnGuard {
    store: Arc<crate::document_screenshot::DocumentScreenshotStore>,
    turn_id: String,
}

impl Drop for DocumentScreenshotTurnGuard {
    fn drop(&mut self) {
        self.store.finish_turn(&self.turn_id);
    }
}

/// DET-PAP-020: tool-loop dialog turn. Runs the model's tool calls against a
/// working copy of the document, emits `tool`/`canvas` events, and persists the
/// result once on completion.
fn model_tool_specs_with_native(
    file_upload: Option<&crate::config::FileUploadCapability>,
    in_process: bool,
    several_helpers: bool,
    has_document_images: bool,
    native_website_browser: bool,
    native_document_screenshot: bool,
    illustrations_enabled: bool,
) -> Vec<crate::llm::ToolSpec> {
    let mut specs = authoring::tool_specs();
    // REQ-PAP-351 / UT-PAP-635: admit preparation at the actual main-conversation boundary.
    specs.extend(authoring::model_tools::listening_tool_spec());
    if has_document_images {
        specs.push(authoring::cut_and_paste_tool_spec());
    }
    if illustrations_enabled {
        specs.push(authoring::generate_illustration_tool_spec());
    }
    // DET-PAP-072: inspection carries no image, so it is offered to every
    // model regardless of file-upload capability.
    specs.extend(authoring::inspection_tool_specs());
    // DD-112 / REQ-PAP-088 (issue #1195): the capability gates what a model
    // can open natively. The reading tools are Papyrus's own local text reads
    // and `insert_image` transmits nothing, so both stay for every model.
    if let Some(capability) = file_upload {
        specs.push(authoring::upload_tool_spec(
            &capability.mime_types,
            in_process,
        ));
        // REQ-PAP-163: looking at a document image is a transmission and
        // needs a declared image type.
        if capability
            .mime_types
            .iter()
            .any(|mime| mime.starts_with("image/"))
        {
            specs.push(authoring::view_image_tool_spec(in_process));
        }
        if native_website_browser && capability.mime_types.iter().any(|mime| mime == "image/png") {
            specs.extend(authoring::model_tools::website_tool_specs());
        }
        // REQ-PAP-438 / DET-PAP-453: live canvas screenshot requires both
        // a registered native host and PNG image input capability.
        if native_document_screenshot
            && capability.mime_types.iter().any(|mime| mime == "image/png")
        {
            specs.push(authoring::screenshot_document_tool_spec(in_process));
        }
    }
    if !several_helpers {
        specs.retain(|spec| {
            !matches!(
                spec.name.as_str(),
                "plan_work" | "assign_helpers" | "list_helper_jobs" | "read_report"
            )
        });
    }
    specs
}

#[cfg(test)]
fn model_tool_specs_with_browser(
    file_upload: Option<&crate::config::FileUploadCapability>,
    in_process: bool,
    several_helpers: bool,
    has_document_images: bool,
    native_website_browser: bool,
) -> Vec<crate::llm::ToolSpec> {
    model_tool_specs_with_native(
        file_upload,
        in_process,
        several_helpers,
        has_document_images,
        native_website_browser,
        false,
        false,
    )
}

#[cfg(test)]
fn model_tool_specs(
    file_upload: Option<&crate::config::FileUploadCapability>,
    in_process: bool,
    several_helpers: bool,
    has_document_images: bool,
) -> Vec<crate::llm::ToolSpec> {
    model_tool_specs_with_browser(
        file_upload,
        in_process,
        several_helpers,
        has_document_images,
        false,
    )
}

pub(crate) async fn chat_adapted_content(
    state: AppState,
    adapter: Arc<dyn crate::authoring::content::ConversationContentAdapter>,
    req: ChatDialogRequest,
) -> Result<Response, ApiError> {
    if req.comment_target.is_some()
        || req.review_action.is_some()
        || req.parallel_replacement.is_some()
    {
        return Err(ApiError::BadRequest(
            "document review fields are not valid for this content conversation".into(),
        ));
    }
    adapter.domain().check_live().map_err(ApiError::Llm)?;
    let fallback_choice = if req.model_choice.is_none() {
        let runtime = state.identity_runtime();
        let ws_choice = runtime
            .library_conversation
            .view(adapter.id())
            .ok()
            .and_then(|v| v.model_selection)
            .or_else(|| {
                runtime
                    .style_workspaces
                    .content_view(adapter.id())
                    .ok()
                    .and_then(|v| v.get("modelSelection").and_then(parse_workspace_choice))
            });
        match ws_choice {
            Some(c) => Some(c),
            None => document_writing_choice(&state, adapter.id())?,
        }
    } else {
        None
    };
    let adapter_comment_reference = adapter.comment_reference();
    let (history, mut recorder, prepared) = admit_conversation(
        &state,
        adapter.persistence(),
        adapter.id(),
        &req,
        fallback_choice,
        adapter_comment_reference,
    )
    .await?;
    if !prepared.client.supports_tools() {
        let message = "This model does not support content editing tools.";
        recorder.fail(message)?;
        return Err(ApiError::BadRequest(message.into()));
    }
    chat_with_tools(
        state,
        ConversationContent::Adapted(adapter),
        req,
        prepared,
        history,
        recorder,
    )
    .await
}

enum ConversationContent {
    Document {
        document: Box<crate::store::Document>,
        token: VersionToken,
        parallel_scope: Option<Arc<crate::parallel_passages::CapturedParallelScope>>,
    },
    Adapted(Arc<dyn crate::authoring::content::ConversationContentAdapter>),
}

async fn chat_with_tools(
    state: AppState,
    content: ConversationContent,
    req: ChatDialogRequest,
    prepared: crate::model_selection::resolve::PreparedChoice,
    history: Vec<ChatTurn>,
    recorder: ChatTurnRecorder,
) -> Result<Response, ApiError> {
    let stream = chat_with_tools_stream(state, content, req, prepared, history, recorder).await?;
    Ok(ndjson_response(stream))
}

async fn chat_with_tools_stream(
    state: AppState,
    content: ConversationContent,
    req: ChatDialogRequest,
    prepared: crate::model_selection::resolve::PreparedChoice,
    history: Vec<ChatTurn>,
    mut recorder: ChatTurnRecorder,
) -> Result<NdjsonStream, ApiError> {
    let llm = prepared.client;
    let loop_config = prepared.entry.tool_loop;
    let model_id = prepared.entry.id;
    let model_label = prepared.entry.label;
    let file_upload = prepared.entry.file_upload;
    let provider = prepared.entry.provider;
    let selection = prepared.selection;
    let ctx = state.identity_runtime();
    let (mut doc, mut turn_token, adapter, parallel_scope) = match content {
        ConversationContent::Document {
            document,
            token,
            parallel_scope,
        } => (Some(*document), Some(token), None, parallel_scope),
        ConversationContent::Adapted(adapter) => (None, None, Some(adapter), None),
    };
    let parallel_domain = parallel_scope.as_ref().map(|scope| {
        crate::parallel_passages::ParallelTurnDomain::new(scope.clone(), ctx.store.clone())
    });
    let document_id = doc
        .as_ref()
        .map(|d| d.meta.id.clone())
        .unwrap_or_else(|| adapter.as_ref().unwrap().id().to_owned());

    // Built-in editing tools + any connected MCP server's tools (REQ-PAP-043).
    // REQ-PAP-088 (issue #1195): attached sources are readable under every
    // model — reading is Papyrus's own local text read; the declaration gates
    // only native receipt (`upload_file`, `view_image`).
    let source_capable = true;
    // REQ-PAP-426 / DET-PAP-432 (issue #1719): a local engine reads the tools
    // and the system message first and reuses that read only while both are
    // byte-identical, so a local document turn keeps per-document facts out
    // of them. Adapted content keeps its own contract.
    let local_opening = adapter.is_none() && crate::authoring::local_tools::is_local(&llm.name());
    let plugins = state.plugins.authoring_snapshot();
    // Forced skills (REQ-PAP-042 / REQ-PAP-460) and skill-gated MCP servers
    // (REQ-PAP-043, issue #2291): resolve explicit `/<skill>` invocations before
    // building tool specs so gated MCP servers unlock only for turns that
    // explicitly invoked a Skill from the same plugin installation.
    let forced_skills = activate_requested_skills(&plugins, &req);
    let invoked_skill_installations: std::collections::BTreeSet<String> = forced_skills
        .iter()
        .map(|activated| activated.installation_id.clone())
        .collect();
    let plugins = Arc::new(plugins.for_invoked_skill_installations(&invoked_skill_installations));
    let native_document_screenshot = req
        .native_document_screenshot
        .as_deref()
        .is_some_and(|host_id| state.document_screenshot.host_registered(host_id));
    let mut specs = model_tool_specs_with_native(
        file_upload.as_ref(),
        crate::config::local_file_handoff(&provider),
        several_helpers_advertised(&provider),
        doc.as_ref()
            .is_some_and(|d| local_opening || crate::doc_images::has_crop_source(&d.body_html)),
        // REQ-PAP-272 (issue #1361): providers with their own search never get these.
        crate::llm::web_search::website_tools_allowed(
            &provider,
            req.native_website_browser
                .as_deref()
                .is_some_and(|host_id| ctx.sources.website_browser().host_registered(host_id)),
        ),
        native_document_screenshot,
        doc.is_some() && illustrations_enabled(&state),
    );
    if let Some(adapter) = &adapter {
        // REQ-PAP-314: adapted primary turns keep destination-gated file
        // handoff alongside their live source readers.
        specs.retain(|tool| {
            matches!(
                tool.name.as_str(),
                "read_chat_history"
                    | "plan_work"
                    | "assign_helpers"
                    | "list_helper_jobs"
                    | "file_read"
                    | "line_count"
                    | "search_files"
                    | "list_directory"
                    | "upload_file"
                    | "ask_user"
            )
        });
        specs.extend(adapter.tools());
    }
    authoring::model_tools::configure_skill_tool_specs(&mut specs, &plugins.skills);
    specs.extend(crate::provider_runtime::policy(&provider).tool_specs());
    specs.extend(if adapter.is_some() {
        plugins.reader_tool_specs()
    } else {
        plugins.tool_specs()
    });
    // DD-013 / DET-PAP-269: compose the opening messages after binding, when
    // actual history availability is known. No document body is preloaded.
    // Discovery (DD-023): skill names + descriptions ride in the system prompt.
    // DD-112: the listing — names, kinds, ids, never content — reaches every
    // model, because `insert_image`'s placement is unexpressible without it,
    // and every model may read them (REQ-PAP-088, issue #1195).
    // REQ-PAP-153: the live titles, so the model names a referenced document
    // the way the user's own window does.
    let chat_sources = ctx.sources.list_model_context(&document_id)?;
    if local_opening {
        authoring::model_tools::configure_local_source_tool_specs(
            &mut specs,
            source_capable,
            !chat_sources.sources.is_empty(),
        );
    } else {
        authoring::model_tools::configure_source_tool_specs(
            &mut specs,
            &chat_sources,
            source_capable,
        );
    }
    let library = authoring::model_tools::library::LibraryTurn::new(
        state.identities.clone(),
        state.identity_runtime(),
    );
    specs.extend(library.specs());
    // REQ-PAP-430 / DET-PAP-440 (issue #1756, #2318): the script tool, offered
    // to every tool-capable model while the helper is present, unless disabled
    // by `PAPYRUS_SCRIPT_TOOL=0` (DD-207).
    let script_spec = crate::script_tool::offered_spec(&specs, &llm.name());
    crate::script_tool::log_offer(&llm.name(), script_spec.is_some());
    specs.extend(script_spec);
    // REQ-PAP-171: each reference's live design name rides beside its title.
    let reference_designs = ctx.sources.reference_designs(&document_id);
    let source_prompt =
        authoring::source_prompt_section(&chat_sources, source_capable, &reference_designs);
    let routing_source_context = Some(source_prompt.clone());
    // REQ-PAP-422 / DET-PAP-427 (issue #1702): stepwise delivery belongs to
    // the main conversation of a document; adapted content, parallel passage
    // turns and comment edits keep their own scope and are not offered it.
    let delivery_eligible =
        adapter.is_none() && parallel_scope.is_none() && req.comment_target.is_none();
    let mut prompt_suffix = String::new();
    if several_helpers_advertised(&provider) {
        prompt_suffix.push_str(crate::authoring::prompt::several_helpers_prompt_clause());
    }
    prompt_suffix.push_str(&authoring::skills_prompt_section(&plugins.skills));
    let integrations = if adapter.is_some() {
        plugins.reader_integration_summaries()
    } else {
        plugins.integration_summaries()
    };
    prompt_suffix.push_str(&authoring::integrations_prompt_section(
        &integrations,
        crate::authoring::local_tools::uses_progressive_catalogue(&llm.name()),
    ));
    // The plan rule is an instruction, so it comes before the source section,
    // which ends with the sources' JSON. Progressive-catalogue turns keep
    // plan_steps discoverable via find_tools + call_tool and omit the inline prose.
    if delivery_eligible && !crate::authoring::local_tools::uses_progressive_catalogue(&llm.name())
    {
        prompt_suffix.push_str("\n\n");
        prompt_suffix.push_str(crate::authoring::prompt::PLAN_STEPS_RULE);
    }
    let clone_lock_note = doc
        .as_ref()
        .is_some_and(|d| !d.meta.inherited_locks.is_empty())
        .then_some("This document is a copy containing parts locked by its original author (`data-papyrus-locked`). Those locked parts cannot be edited, deleted, replaced, or unlocked, while all other parts remain editable.");
    if !local_opening {
        prompt_suffix.push_str(&source_prompt);
        if let Some(note) = clone_lock_note {
            prompt_suffix.push_str("\n\n");
            prompt_suffix.push_str(note);
        }
    }
    // Forced skills (REQ-PAP-042 / REQ-PAP-460): `/name` invocations load all
    // requested skills up front so multiple commands in one turn apply cleanly.
    let forced_prompts: Vec<String> = forced_skills
        .iter()
        .map(|activated| {
            format!(
                "The user invoked the '{}' skill from '{}'. Follow its instructions for this turn:\n{}",
                activated.skill.name, activated.owner, activated.skill.instructions
            )
        })
        .collect();
    let user_content = match &req.comment_target {
        // REQ-PAP-162 (issue #1650): the commented element leaves as the same
        // placeholder view build_request and read_element give.
        Some(target) => format!(
            "The user attached a comment to this element (which may be nested inside \
             other elements; revise only it and keep any enclosing wrapper and all \
             other elements byte-identical):\n{}\n\nComment: {}",
            crate::doc_images::substitute(target),
            req.message
        ),
        None => req.message.clone(),
    };
    let user_content = if local_opening {
        if let Some(note) = clone_lock_note {
            format!("{note}\n\n{user_content}")
        } else {
            user_content
        }
    } else {
        user_content
    };
    let user_content = match req
        .active_version_view
        .as_ref()
        .and_then(|view| view.prompt_note())
    {
        Some(note) if !user_content.is_empty() => format!("{note}\n\n{user_content}"),
        Some(note) => note,
        None => user_content,
    };
    if !delivery_eligible {
        specs.retain(|spec| spec.name != authoring::delivery_plan::TOOL);
    }
    let questions_eligible = parallel_scope.is_none();
    if !questions_eligible {
        specs.retain(|spec| spec.name != authoring::questions::TOOL);
    }
    if adapter.is_some() || parallel_scope.is_some() || req.review_action.is_some() {
        specs.retain(|spec| {
            !matches!(
                spec.name.as_str(),
                "create_document"
                    | "create_version"
                    | "find_library_documents"
                    | "attach_library_source"
                    | "open_document"
            )
        });
    }
    // Issue #2380 / REQ-PAP-471 / DET-PAP-495: delegated turns run at depth 1 and
    // cannot chain into another document handoff or creation.
    if req.delegated_handoff {
        specs.retain(|spec| !matches!(spec.name.as_str(), "create_document" | "open_document"));
    }
    let resume = if delivery_eligible && req.continue_plan {
        authoring::delivery_plan::latest_unfinished_plan(&history).and_then(|mut plan| {
            let step = plan.resume_point()?;
            Some((plan, step))
        })
    } else {
        None
    };
    let user_content = match &resume {
        Some((plan, step)) => {
            let mut briefed = plan.clone();
            briefed.steps[*step].state = authoring::delivery_plan::StepState::Working;
            authoring::delivery_plan::step_brief(&plan.request, &briefed, *step)
        }
        None => user_content,
    };
    let opening_specs = if resume.is_some() {
        authoring::delivery_plan::step_specs(&specs)
    } else {
        specs.clone()
    };
    let delivery = authoring::delivery_plan::new_turn(resume.map(|(mut plan, step)| {
        plan.steps[step].state = authoring::delivery_plan::StepState::Working;
        plan.steps[step].changed = false;
        (plan, step)
    }));
    if delivery_eligible {
        recorder.set_delivery(delivery.clone());
    }
    let mut original_body = doc
        .as_ref()
        .map(|d| d.body_html.clone())
        .unwrap_or_default();
    let routing_content = adapter
        .as_ref()
        .map(|a| a.context())
        .unwrap_or_else(|| original_body.clone());
    // DD-015: the caller snapshots previous turns before persisting this turn's
    // user record; that snapshot backs the read_chat_history tool.
    // DD-016: the document design's components back list_components/read_component.
    let components = match doc
        .as_ref()
        .map(|d| state.designs.components(&d.meta.design))
        .transpose()
    {
        Ok(components) => components.map(|c| c.to_vec()).unwrap_or_default(),
        Err(error) => {
            recorder.fail(&error.to_string())?;
            return Err(ApiError::Design(error));
        }
    };
    let sources = ctx.sources.clone();
    let canvas_inspect = state.canvas_inspect.clone();
    let document_screenshot = state.document_screenshot.clone();
    let identity_scope = ctx.profile_dir.display().to_string();
    let turn_questions = questions_eligible.then(|| {
        let tracker = authoring::questions::new_turn(
            state.user_questions.clone(),
            identity_scope.clone(),
            document_id.clone(),
        );
        recorder.set_questions(tracker.clone());
        tracker
    });
    let turn_id = crate::model_uploads::new_turn_id();
    // DET-PAP-102: `provider` is the resolved model entry's own, not a prefix
    // parsed off the client's display name. Consent, the capability
    // fingerprint, and the in-process decision all key off it, so it must come
    // from configuration rather than from a string a client chooses.
    let forced_names: Vec<String> = forced_skills
        .into_iter()
        .map(|activated| activated.skill.name)
        .collect();
    let policy = crate::provider_runtime::policy(&provider);
    // DET-PAP-430 / DET-PAP-436: level and route were already validated and
    // applied by `prepare_choice`, so a refused level never waits for a
    // resident weights file to be verified.
    let requires_model_load = llm.requires_model_load();
    let initial_phase = policy.initial_phase(requires_model_load);
    // REQ-PAP-025 (issue #1361): the Search the web switch, read once per turn.
    let web_search_off = crate::llm::web_search::supported(&provider)
        && !crate::llm::web_search::enabled(&state.identities.ui_preferences, &provider);
    // REQ-PAP-238 / DET-PAP-223: reasoning progress is an automatic transient
    // projection for every capable model; there is no per-user visibility
    // preference in the request contract.
    let emit_reasoning_summary = true;
    let routing_instruction = req.message.clone();
    let provider_host = state.provider_host();
    let routing_ctx = ctx.clone();
    let routing_document_id = document_id.clone();
    // REQ-PAP-047 / issue #1048: registered before the stream so a Stop that
    // arrives while it starts still finds it.
    let turn_stop = ctx.turn_stops.register(&document_id);
    let shield_available = state.models.privacy_shield_dir().is_some();
    let acknowledge_shield_downgrade = req.acknowledge_shield_downgrade;
    let stream = async_stream::stream! {
        // First local, so it is dropped last: after every provider request
        // guard the turn holds, which is what a confirmed Stop waits for.
        let turn_stop = turn_stop;
        let mut llm = llm;
        if web_search_off {
            if let Some(without) = llm.without_web_search() {
                llm = without;
            }
        }
        // REQ-PAP-378 / DD-181: the privacy shield wraps the hosted client once,
        // before routing, so routing, every step and the helpers pass through it.
        // It never falls back to sending unshielded.
        if shield_available {
            match crate::shield::for_turn(&routing_ctx.profile_dir, &routing_document_id, &provider).await {
                Ok(crate::shield::TurnShield::On(session)) => {
                    llm = crate::shield::ShieldClient::wrap_with_excluded_mcp(
                        llm,
                        session,
                        plugins.shield_excluded_mcp_tools(),
                    );
                }
                Ok(crate::shield::TurnShield::Off) => {}
                Err(message) => {
                    let visible = match recorder.fail(&message) {
                        Ok(()) => message,
                        Err(store_error) => store_error.to_string(),
                    };
                    yield Ok(ndjson_line(json!({"type": "error", "message": visible})));
                    return;
                }
            }
        } else {
            match crate::shield::store::check_downgrade(
                &routing_ctx.profile_dir,
                &routing_document_id,
                &provider,
                false,
                acknowledge_shield_downgrade,
            ) {
                Ok(None) => {}
                Ok(Some(block)) => {
                    let visible = match recorder.fail(&block.message) {
                        Ok(()) => block.message,
                        Err(store_error) => store_error.to_string(),
                    };
                    yield Ok(ndjson_line(json!({
                        "type": "error",
                        "code": "privacy_shield_downgrade_required",
                        "choice": block.choice,
                        "message": visible,
                    })));
                    return;
                }
                Err(message) => {
                    let visible = match recorder.fail(&message) {
                        Ok(()) => message,
                        Err(store_error) => store_error.to_string(),
                    };
                    yield Ok(ndjson_line(json!({"type": "error", "message": visible})));
                    return;
                }
            }
        }
        let _upload_turn = UploadTurnGuard { sources: sources.clone(), turn_id: turn_id.clone() };
        // Establish the response before a cold native model download/load. In
        // particular, tool-capable native models must not leave the browser
        // waiting without status while the first chat_tools call prepares 20GB+
        // of weights.
        yield Ok::<String, std::convert::Infallible>(ndjson_line(json!({
            "type": "phase",
            "phase": initial_phase,
            "model": llm.name(),
        })));
        let mut router_usage = None;
        let mut router_called = false;
        let mut compaction_usage = None;
        let mut compaction_called = false;
        match policy.prepare(llm.clone(), crate::provider_runtime::Preparation {
            host: provider_host.clone(),
            runtime: routing_ctx.clone(),
            document_id: routing_document_id.clone(),
            document_body: routing_content.clone(),
            request: crate::llm::TurnRouteRequest {
                instruction: routing_instruction,
                selection: selection.clone(),
                insight: None,
                document_context: None,
                source_context: routing_source_context,
                visible_history: canonical_visible_history(&history),
                scope: Some(crate::llm::ConversationKey {profile_dir:routing_ctx.profile_dir.clone(),document_id:routing_document_id.clone()}),
                available_tools: specs.clone(),
            },
        })
            .await
        {
            Ok(Some(resolved)) => {
                router_called = resolved.route.router_model.is_some();
                router_usage = resolved.router_usage;
                compaction_called = resolved.compaction_called;
                compaction_usage = resolved.compaction_usage;
                recorder.set_route(resolved.route.clone());
                yield Ok(ndjson_line(json!({
                    "type": "model_route",
                    "route": resolved.route,
                    "router_usage": router_usage.as_ref().map(preflight_usage_json),
                    "compaction_called": compaction_called,
                    "compaction_usage": compaction_usage.as_ref().map(preflight_usage_json),
                })));
                llm = resolved.client;
            }
            Ok(None) => {}
            Err(error) => {
                // REQ-PAP-354 / IT-PAP-268: persist one dispatched classifier call
                // before terminal history, including unknown-cost observations.
                let failed_usage = if matches!(error.inner(), crate::llm::LlmError::Accounted(..)) {
                    let calls = vec![(crate::llm::mint_usage_call_id(), error.accounted_usage().cloned())];
                    let document_usage = persist_document_usage(
                        &recorder.store, &recorder.document_id, &calls, &provider,
                    );
                    let persisted = document_usage.is_some();
                    let mut turn_usage = crate::llm::TurnUsage::default();
                    turn_usage.record(calls[0].1.clone());
                    let usage = attach_document_usage(
                        usage_json(&turn_usage, llm.context_window()),
                        crate::document_store::usage::breakdown_for_calls(&calls),
                        document_usage.as_ref(),
                    );
                    recorder.set_usage(usage.clone());
                    Some((usage, persisted))
                } else { None };
                let message = error.to_string();
                let visible = match recorder.fail_retryable(&message, error.is_retryable_in_dialog()) {
                    Ok(()) => message,
                    Err(store_error) => store_error.to_string(),
                };
                let mut failure = json!({ "type": "error", "message": visible, "cause": error.failure_cause(), "retryable": error.is_retryable_in_dialog(), "failure_timestamp": recorder.terminal_timestamp });
                if let Some((usage, persisted)) = failed_usage {
                    failure["usage"] = usage;
                    failure["usage_persisted"] = json!(persisted);
                }
                yield Ok(ndjson_line(failure));
                return;
            }
        }
        // DET-PAP-224/227: helper fill and compose must use this turn's
        // execution client. Installing the hook before resolve_turn would
        // hand OpenAI Automatic's virtual client to helpers, whose
        // chat_tools is a protocol error and never reaches the company.
        let native_website_browser = crate::llm::web_search::website_tools_allowed(
            &provider,
            req.native_website_browser.as_deref().is_some_and(|host_id| {
                sources.website_browser().host_registered(host_id)
            }),
        );
        let coordination = if several_helpers_advertised(&provider) {
        let helper_state = state.clone();
        let helper_llm = llm.unbound_helper_client().unwrap_or_else(|| llm.clone());
        let helper_loop_config = loop_config;
        let helper_label = model_label.clone();
        let helper_provider = provider.clone();
        let helper_capabilities = crate::helpers::HelperTurnCapabilities {
            model_id: model_id.clone(),
            model_label: helper_label.clone(),
            provider: helper_provider.clone(),
            file_upload: file_upload.clone(),
            native_website_browser,
            native_document_screenshot,
        };
        let helper_content = adapter.clone();
        let helper_parallel_scope = parallel_scope.clone();
        let coordination = state.helpers.coordinate(&document_id, std::sync::Arc::new(move |doc_id, handles| {
                spawn_helper_jobs(
                    helper_state.clone(),
                    helper_llm.clone(),
                    helper_loop_config,
                    doc_id,
                    handles,
                    helper_capabilities.clone(),
                    helper_content.clone(),
                    helper_parallel_scope.clone(),
                );
            })).await;
        state.helpers.set_research_context(&document_id, adapter.as_ref().map(|a| format!("{}\n{}\n{}", a.instructions(), a.context(), source_prompt)).unwrap_or_else(|| source_prompt.clone()), &specs);
        Some(coordination)
        } else { None };
        let destination = crate::llm::endpoints::upload_destination(
            &llm.name(),
            &provider,
            &state.identities.ui_preferences,
        );
        // Bind only the main authoring client. The helper hook above retains
        // its own unbound client and cannot inherit this conversation's state.
        let conversation_context = match llm.bind_conversation(
            crate::llm::ConversationScope {
                profile_dir: &routing_ctx.profile_dir,
                document_id: &routing_document_id,
            },
            &canonical_visible_history(&history),
        ).await {
            Ok(Some(bound)) => {
                recorder.context_client = Some(bound.client.clone());
                llm = bound.client;
                Some(bound.context)
            }
            Ok(None) => None,
            Err(error) => {
                let message = error.to_string();
                let _ = recorder.fail(&message);
                yield Ok(ndjson_line(json!({"type":"error","message":message})));
                return;
            }
        };
        // REQ-PAP-020 / REQ-PAP-273: shared policy consumes context facts,
        // never native IDs or provider storage paths. Helpers remain unbound.
        let system_prompt = if let Some(adapter) = &adapter {
            format!("{}\n{}\n{}", adapter.instructions(), adapter.context(), authoring::prompt::history_prompt(conversation_context.is_some_and(|c| c.history == crate::llm::HistoryAvailability::Included)))
        } else { llm.authoring_system_prompt().unwrap_or_else(|| conversation_context.map_or_else(
            || policy.system_prompt(),
            |context| authoring::prompt::tool_system_prompt_with_history(context.history),
        )) };
        let scoped_prompt=parallel_scope.as_ref().map(|scope|scope.instructions()).unwrap_or_default();
        let mut messages = vec![ToolMessage::System(system_prompt + &prompt_suffix + "\n" + &scoped_prompt)];
        for prompt in forced_prompts {
            messages.push(ToolMessage::System(prompt));
        }
        if let Some(prompt) = conversation_context.filter(|_| adapter.is_none()).and_then(|context| {
            authoring::prompt::conversation_revision_prompt(
                context, &crate::ledger::content_hash(original_body.as_bytes()),
            )
        }) {
            messages.push(ToolMessage::System(prompt));
        }
        // DET-PAP-432: applied last, so a comment target and a plan step's
        // brief keep their own text after the source section.
        let user_content = if local_opening {
            crate::authoring::local_tools::user_message(&source_prompt, &user_content)
        } else {
            user_content
        };
        messages.push(ToolMessage::User(user_content));
        let _website_browser_turn = native_website_browser.then(|| WebsiteBrowserTurnGuard {
            sources: sources.clone(),
            turn_id: turn_id.clone(),
        });
        let _document_screenshot_turn =
            native_document_screenshot.then(|| DocumentScreenshotTurnGuard {
                store: document_screenshot.clone(),
                turn_id: turn_id.clone(),
            });
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        // REQ-PAP-423: a resumed plan is shown before its next step starts.
        let resumed_plan = delivery.lock().expect("delivery state").plan.as_ref().map(|plan| plan.event());
        if let Some(event) = resumed_plan {
            yield Ok::<String, std::convert::Infallible>(ndjson_line(event));
        }
        // REQ-PAP-422 / DET-PAP-427 rule 3: each step's request repeats the
        // turn's system instructions and carries one brief, nothing else.
        let step_system: Vec<ToolMessage> = messages
            .iter()
            .filter(|message| matches!(message, ToolMessage::System(_)))
            .cloned()
            .collect();
        let step_specs = authoring::delivery_plan::step_specs(&specs);
        let step_source_section = local_opening.then(|| source_prompt.clone());
        let step_saved: std::sync::Arc<std::sync::Mutex<Option<(crate::store::Document, VersionToken)>>> = Default::default();
        // Announce forced (/name) skills up front (REQ-PAP-042 / REQ-PAP-460).
        for name in &forced_names {
            yield Ok::<String, std::convert::Infallible>(ndjson_line(json!({ "type": "skill", "name": name })));
        }
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] chat_with_tools: id={} sending initial chat_tools request, {} messages, {} tools",
                document_id, messages.len(), specs.len(),
            );
        }
        // DET-PAP-020 3d (DD-068 revised): the turn's provider-held chain,
        // created only for an opted-in entry and disclosed before anything is
        // stored. Its Drop guarantees deletion on every exit, Stop included.
        let mut chain = llm
            .supports_chaining()
            .then(|| crate::llm::ChainState::new(llm.clone()));
        if chain.is_some() || llm.retains_document_context() || llm.context_cleanup_pending() {
            yield Ok(ndjson_line(json!({
                "type": "provider_memory",
                "model": llm.name(),
                "provider": provider,
                "persistent": llm.retains_document_context(),
                "cleanup_pending": llm.context_cleanup_pending(),
            })));
        }
        // DD-127: drain the event channel while the opening call runs, so its
        // streamed text reaches the wire as it is written rather than queuing
        // behind the call's completion.
        let mut initial = Box::pin(initial_tool_response(
            llm.clone(),
            messages.clone(),
            opening_specs.clone(),
            requires_model_load,
            tx.clone(),
            emit_reasoning_summary,
            chain.as_mut(),
        ));
        let first_result = loop {
            tokio::select! {
                Some(ev) = rx.recv() => {
                    yield Ok::<String, std::convert::Infallible>(ndjson_line(ev));
                }
                result = &mut initial => break Some(result),
                _ = turn_stop.cancelled() => break None,
            }
        };
        drop(initial);
        let Some(first_result) = first_result else {
            // Issue #1048: a confirmed Stop during the opening call. Dropping
            // the call above released its provider request.
            while let Ok(ev) = rx.try_recv() {
                yield Ok(ndjson_line(ev));
            }
            if let Some(chain) = chain.as_mut() {
                chain.close().await;
            }
            if let Err(error) = recorder.complete(TurnText::Condition { english: STOPPED_CHAT_OUTCOME, code: "stopped" }) {
                yield Ok(ndjson_line(json!({"type":"error","message":error.to_string()})));
            } else {
                yield Ok(ndjson_line(json!({"type":"done","changed":false,"reply":STOPPED_CHAT_OUTCOME,"notice":"stopped"})));
            }
            return;
        };
        let first = match first_result {
            Ok(response) => response,
            Err(error) => {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] chat_with_tools: initial chat_tools call FAILED: {error}");
                }
                let mut accounted = Vec::new();
                if let Some(spent) = error.accounted_usage() {
                    accounted.push((crate::llm::mint_usage_call_id(), Some(spent.clone())));
                }
                if router_called {
                    accounted.push((crate::llm::mint_usage_call_id(), router_usage.clone()));
                }
                let document_usage = persist_document_usage(
                    &recorder.store,
                    &recorder.document_id,
                    &accounted,
                    &llm.name(),
                );
                let answer = crate::document_store::usage::breakdown_for_calls(&accounted);
                let mut opening_usage = crate::llm::TurnUsage::default();
                for (_, spent) in &accounted {
                    opening_usage.record(spent.clone());
                }
                let usage = attach_document_usage(
                    usage_json(&opening_usage, llm.context_window()),
                    answer,
                    document_usage.as_ref(),
                );
                recorder.set_usage(usage.clone());
                let message = error.to_string();
                let visible = match recorder.fail_retryable(&message, error.is_retryable_in_dialog()) {
                    Ok(()) => message,
                    Err(store_error) => store_error.to_string(),
                };
                yield Ok(ndjson_line(json!({
                    "type": "error",
                    "message": visible,
                    "cause": error.failure_cause(),
                    "retryable": error.is_retryable_in_dialog(),
                    "failure_timestamp": recorder.terminal_timestamp,
                    "usage": usage,
                    "usage_persisted": recorder.usage_persisted(),
                })));
                return;
            }
        };
        yield Ok(ndjson_line(json!({ "type": "phase", "phase": "generating", "model": llm.name() })));
        let helpers_orch = state.helpers.clone();
        // REQ-PAP-422 / DET-PAP-427 (issue #1702): the loop below runs the
        // opening request and, when it recorded a plan, every step after it
        // as a fresh short request; finished steps are saved as they finish.
        let delivery_drive = async {
        let mut messages = messages;
        let mut first = first;
        let mut body = original_body.clone();
        let mut loop_specs = opening_specs.clone();
        let mut chain_once = chain.as_mut();
        let mut saved_doc = doc.clone();
        let mut saved_token = turn_token.clone();
        let mut spent = crate::llm::TurnUsage::default();
        let mut spent_calls = Vec::new();
        let mut spent_tools = Vec::new();
        let mut spent_runs = Vec::new();
        let mut chosen_design = None;
        let mut chosen_title = None;
        let mut chosen_states = Vec::new();
        let mut chosen_created_document = None;
        let mut chosen_attached_sources: Option<authoring::AttachLibrarySourcesRequest> = None;
        let mut chosen_opened_document = None;
        let mut chosen_open_document_refused_reason: Option<&'static str> = None;
        let mut chosen_create_version_requested = false;
        let mut chosen_create_version_unchanged: Option<u64> = None;
        loop {
        let result = authoring::turn::run_conversation_tool_loop_with_versions(
            llm.as_ref(),
            messages,
            &loop_specs,
            body.clone(),
            first,
            &tx,
            loop_config,
            state.strict_html,
            &history,
            &components,
            plugins.as_ref(),
            // DD-112: the store is supplied under every model, and so are the
            // reading tools (REQ-PAP-088, issue #1195).
            Some((
                sources.as_ref(),
                document_id.as_str(),
                state.search.as_ref(),
            )),
            source_capable,
            file_upload.as_ref().map(|capability| authoring::UploadContext {
                sources: sources.as_ref(),
                document_id: document_id.as_str(),
                turn_id: turn_id.as_str(),
                capability,
                model_id: model_id.as_str(),
                model_label: model_label.as_str(),
                destination: destination.as_str(),
                provider: provider.as_str(),
                auto_approve_uploads: state
                    .identities
                    .tool_settings
                    .auto_approve_cloud_uploads(),
            }),
            Some(authoring::InspectContext {
                store: canvas_inspect.as_ref(),
                screenshot: native_document_screenshot.then_some(document_screenshot.as_ref()),
                document_id: document_id.as_str(),
                turn_id: turn_id.as_str(),
                auto_verify_scripts: req.live_canvas,
            }),
            file_upload.as_ref().filter(|capability| {
                native_website_browser
                    && capability.mime_types.iter().any(|mime| mime == "image/png")
            }).map(|capability| authoring::turn::BrowserContext {
                store: sources.website_browser(),
                document_id: document_id.as_str(),
                turn_id: turn_id.as_str(),
                capability,
                model_id: model_id.as_str(),
                model_label: model_label.as_str(),
                destination: destination.as_str(),
                provider: provider.as_str(),
            }),
            // DET-PAP-157: the catalog and the design being replaced, so
            // apply_design validates strictly and names what it undoes.
            doc.as_ref().map(|d| (state.designs.as_ref(), d.meta.design.as_str(), d.meta.title.as_str())),
            Some(authoring::LoopContinuationContext {
                store: &state.loop_continuations,
                identity_scope: identity_scope.as_str(),
                document_id: document_id.as_str(),
            }),
            emit_reasoning_summary,
            chain_once.take(),
            parallel_domain.as_ref().map(|domain| domain as &dyn crate::authoring::turn::ConversationDomain).or_else(||adapter.as_ref().map(|a| a.domain())),
            Some(&library),
            doc.as_ref().map(|_| authoring::IllustrationContext {
                tool_settings: &state.identities.tool_settings,
                models: &state.models,
                consent: sources.illustrations(),
                document_id: document_id.as_str(),
                turn_id: turn_id.as_str(),
                writing_provider: provider.as_str(),
                writing_model_label: model_label.as_str(),
                backend_override: None,
            }),
            doc.as_ref().map(|_| authoring::turn::VersionContext {
                runtime: routing_ctx.as_ref(),
                document_id: document_id.as_str(),
                live_conversations: Some(state.identities.live_conversations.as_ref()),
            }),
        ).await;
        let phase = {
            let ds = delivery.lock().expect("delivery state");
            match ds.phase {
                authoring::delivery_plan::Phase::Opening if ds.plan.is_none() => None,
                phase => Some(phase),
            }
        };
        // An ordinary turn: no plan was recorded.
        let Some(phase) = phase else { return result; };
        let step_failure = |error: String, body: String, changes, spent: crate::llm::TurnUsage, spent_calls, spent_tools, spent_runs, design, title, states| {
            let mut ds = delivery.lock().expect("delivery state");
            ds.paused = true;
            let authoring::delivery_plan::Phase::Step(step) = ds.phase else { unreachable!("a step failed outside a step") };
            let plan = ds.plan.as_mut().expect("recorded plan");
            plan.steps[step].state = authoring::delivery_plan::StepState::Failed;
            plan.steps[step].error = Some(error.clone());
            let _ = tx.send(plan.event());
            let total = plan.steps.len();
            authoring::ToolLoopResult {
                body,
                reply: format!("Step {} of {total} could not finish: {error} The finished steps are in the document.", step + 1),
                write_attempted: false,
                locked_refused: false,
                watchdog_stopped: false,
                changes,
                usage: spent,
                usage_calls: spent_calls,
                design,
                title,
                state_operations: states,
                created_document: None,
                attached_sources: None,
                opened_document: None,
                open_document_refused_reason: None,
                create_version_requested: false,
                create_version_unchanged: None,
                interrupted: false,
                failed: None,
                failed_cause: None,
                failed_retryable: false,
                tool_observations: spent_tools,
                code_mode_runs: spent_runs,
            }
        };
        let mut outcome = match result {
            Ok(outcome) => outcome,
            Err(error) if matches!(phase, authoring::delivery_plan::Phase::Step(_)) => {
                spent.record(error.accounted_usage().cloned());
                return Ok(step_failure(error.to_string(), body, Default::default(), spent, spent_calls, spent_tools, spent_runs, chosen_design, chosen_title, chosen_states));
            }
            Err(error) => return Err(error),
        };
        spent.merge(std::mem::take(&mut outcome.usage));
        spent_calls.append(&mut outcome.usage_calls);
        spent_tools.append(&mut outcome.tool_observations);
        spent_runs.append(&mut outcome.code_mode_runs);
        if outcome.design.is_some() { chosen_design = outcome.design.take(); }
        if outcome.title.is_some() { chosen_title = outcome.title.take(); }
        if outcome.created_document.is_some() { chosen_created_document = outcome.created_document.take(); }
        if let Some(attached) = outcome.attached_sources.take() {
            let entry = chosen_attached_sources.get_or_insert(authoring::AttachLibrarySourcesRequest {
                source_document_ids: Vec::new(),
                source_folder_ids: Vec::new(),
            });
            for doc_id in attached.source_document_ids {
                if !entry.source_document_ids.contains(&doc_id) {
                    entry.source_document_ids.push(doc_id);
                }
            }
            for fid in attached.source_folder_ids {
                if !entry.source_folder_ids.contains(&fid) {
                    entry.source_folder_ids.push(fid);
                }
            }
        }
        if outcome.opened_document.is_some() {
            chosen_opened_document = outcome.opened_document.take();
            chosen_open_document_refused_reason = None;
        } else if outcome.open_document_refused_reason.is_some() {
            chosen_open_document_refused_reason = outcome.open_document_refused_reason.take();
        }
        if outcome.create_version_requested {
            chosen_create_version_requested = true;
            chosen_create_version_unchanged = None;
        } else if outcome.create_version_unchanged.is_some() {
            chosen_create_version_unchanged = outcome.create_version_unchanged.take();
        }
        chosen_states.append(&mut outcome.state_operations);
        let next = match phase {
            authoring::delivery_plan::Phase::Opening => {
                let mut ds = delivery.lock().expect("delivery state");
                let plan = ds.plan.as_mut().expect("recorded plan");
                plan.request = req.message.clone();
                body = outcome.body;
                plan.first_pending()
            }
            authoring::delivery_plan::Phase::Step(step) => {
                if outcome.failed.is_some() || outcome.interrupted {
                    let error = outcome.failed.clone().unwrap_or_else(|| "The model stopped before finishing this step.".into());
                    return Ok(step_failure(error, outcome.body, outcome.changes, spent, spent_calls, spent_tools, spent_runs, chosen_design, chosen_title, chosen_states));
                }
                let next = {
                    let mut ds = delivery.lock().expect("delivery state");
                    let plan = ds.plan.as_mut().expect("recorded plan");
                    plan.steps[step].state = authoring::delivery_plan::StepState::Done;
                    plan.steps[step].result = authoring::delivery_plan::step_result(&outcome.reply);
                    let _ = tx.send(plan.event());
                    plan.first_pending()
                };
                if next.is_none() {
                    // The last step: the route commits it like any turn.
                    outcome.usage = spent;
                    outcome.usage_calls = spent_calls;
                    outcome.tool_observations = spent_tools;
                    outcome.code_mode_runs = spent_runs;
                    outcome.design = chosen_design;
                    outcome.title = chosen_title;
                    outcome.created_document = chosen_created_document;
                    outcome.attached_sources = chosen_attached_sources;
                    outcome.opened_document = chosen_opened_document;
                    outcome.open_document_refused_reason = chosen_open_document_refused_reason;
                    outcome.create_version_requested = chosen_create_version_requested;
                    outcome.create_version_unchanged = chosen_create_version_unchanged;
                    outcome.state_operations = chosen_states;
                    return Ok(outcome);
                }
                body = outcome.body;
                next
            }
        };
        let Some(step) = next else {
            // A plan whose steps are all done already (nothing to carry out).
            return Ok(authoring::ToolLoopResult { body, reply: String::new(), write_attempted: false, locked_refused: false, watchdog_stopped: false, changes: Default::default(), usage: spent, usage_calls: spent_calls, design: chosen_design, title: chosen_title, state_operations: chosen_states, created_document: chosen_created_document, attached_sources: chosen_attached_sources, opened_document: chosen_opened_document, open_document_refused_reason: chosen_open_document_refused_reason, create_version_requested: chosen_create_version_requested, create_version_unchanged: chosen_create_version_unchanged, interrupted: false, failed: None, failed_cause: None, failed_retryable: false, tool_observations: spent_tools, code_mode_runs: spent_runs });
        };
        // DET-PAP-427 rule 5: a finished step that changed the document is
        // saved as its own version before the next step starts.
        if matches!(phase, authoring::delivery_plan::Phase::Step(_)) {
            if let (Some(before), Some(token)) = (saved_doc.clone(), saved_token.clone()) {
                if body != before.body_html {
                    let store = ctx.store.clone();
                    let id = document_id.clone();
                    let proposed = body.clone();
                    let designs = state.designs.clone();
                    let saved = tokio::task::spawn_blocking(move || {
                        store.update_from_turn_with_kind(&id, &before.body_html, &proposed, (None, crate::store::HistoryKind::Assistant), &token, |design| {
                            designs.css(design).map(str::to_owned).map_err(|error| StoreError::Corrupt(error.to_string()))
                        })?;
                        store.read(&id)
                    }).await;
                    match saved {
                        Ok(Ok(saved)) => {
                            let token = VersionToken::derive(&saved.meta, &saved.body_html);
                            ctx.document_search.schedule_upsert(document_id.clone());
                            emit_document_event(
                                &state.identities,
                                &ctx,
                                &document_id,
                                "local",
                                crate::document_events::DocumentEventKind::DocumentChanged,
                                Some(&saved.body_html),
                                Some(saved.meta.modified.clone()),
                            );
                            body = saved.body_html.clone();
                            *step_saved.lock().expect("step save") = Some((saved.clone(), token.clone()));
                            saved_doc = Some(saved);
                            saved_token = Some(token);
                            delivery.lock().expect("delivery state").saved = true;
                        }
                        Ok(Err(error)) => {
                            let message = stale_turn_message(error);
                            return Ok(step_failure(message, body, Default::default(), spent, spent_calls, spent_tools, spent_runs, chosen_design, chosen_title, chosen_states));
                        }
                        Err(error) => return Err(crate::llm::LlmError::Unavailable(format!("could not save the finished step: {error}"))),
                    }
                }
            }
        }
        {
            let mut ds = delivery.lock().expect("delivery state");
            ds.phase = authoring::delivery_plan::Phase::Step(step);
            let plan = ds.plan.as_mut().expect("recorded plan");
            plan.steps[step].state = authoring::delivery_plan::StepState::Working;
            let brief = authoring::delivery_plan::step_brief(&plan.request, plan, step);
            let _ = tx.send(plan.event());
            messages = step_system.clone();
            // DET-PAP-432: a step's request is its own user message, so it
            // carries the source section a local system message no longer has.
            messages.push(ToolMessage::User(match &step_source_section {
                Some(section) => crate::authoring::local_tools::user_message(section, &brief),
                None => brief,
            }));
        }
        loop_specs = step_specs.clone();
        first = match initial_tool_response(
            llm.clone(),
            messages.clone(),
            loop_specs.clone(),
            false,
            tx.clone(),
            emit_reasoning_summary,
            None,
        ).await {
            Ok(first) => first,
            Err(error) => {
                spent.record(error.accounted_usage().cloned());
                return Ok(step_failure(error.to_string(), body, Default::default(), spent, spent_calls, spent_tools, spent_runs, chosen_design, chosen_title, chosen_states));
            }
        };
        }
        };
        let delivery_scoped: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> =
            Box::pin(authoring::delivery_plan::scope(
                delivery.clone(),
                Box::pin(delivery_drive),
            ));
        let question_scoped: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> =
            match turn_questions.clone() {
                Some(tracker) => Box::pin(authoring::questions::scope(tracker, delivery_scoped)),
                None => delivery_scoped,
            };
        let loop_fut = crate::helpers::split_scope(crate::helpers::scope(helpers_orch, question_scoped));
        let mut loop_fut = Box::pin(loop_fut);

        // REQ-PAP-356 / IT-PAP-270: a pending decision must cross the live
        // WebKit fetch boundary. Blank NDJSON lines are transport-only; they
        // impose no model deadline, operation or usage entry.
        let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(1));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let result = loop {
            tokio::select! {
                Some(ev) = rx.recv() => {
                    yield Ok::<String, std::convert::Infallible>(ndjson_line(ev));
                }
                res = &mut loop_fut => break Some(res),
                _ = keepalive.tick() => yield Ok("\n".to_string()),
                _ = turn_stop.cancelled() => break None,
            }
        };
        drop(loop_fut);
        // REQ-PAP-422 / DET-PAP-427 rule 5: steps saved during the turn moved
        // the document's version; the turn's own commit builds on the last one.
        if let Some((saved, token)) = step_saved.lock().expect("step save").take() {
            original_body = saved.body_html.clone();
            turn_token = Some(token);
            doc = Some(saved);
        }
        let delivery_saved = delivery.lock().expect("delivery state").saved;
        let delivery_paused = delivery.lock().expect("delivery state").paused;
        // Issue #1048: a confirmed Stop ends the turn like a helper-cancelled
        // one; dropping the loop above released its provider requests.
        let stop_requested = result.is_none();
        let helper_cancelled = stop_requested || (coordination.is_some() && state.helpers.was_cancelled(&document_id));
        if let Some((body, token)) = coordination.as_ref().and_then(|_| state.helpers.saved_version(&document_id)) {
            if let Some(doc) = doc.as_mut() { doc.body_html = body; turn_token = Some(token); }
        }
        // REQ-PAP-240 (issue #1659): a report batch's writer read and edited
        // the body current at settlement; the turn commits on that version
        // when nothing changed it since, and stays refused otherwise.
        else if let Some(adopted) = coordination.as_ref().and_then(|_| state.helpers.adopted_body(&document_id)) {
            if let Ok(stored) = ctx.store.read(&document_id) {
                if stored.body_html == adopted {
                    turn_token = Some(VersionToken::derive(&stored.meta, &stored.body_html));
                    original_body = adopted;
                    if let Some(doc) = doc.as_mut() { *doc = stored; }
                }
            }
        }
        if coordination.is_some() { state.helpers.finish_compose(&document_id); }
        // Keep parent ownership through final persistence; RAII releases it on return.
        while let Ok(ev) = rx.try_recv() {
            yield Ok(ndjson_line(ev));
        }
        // DD-068 revised: the answer has ended — delete the turn's stored
        // chain now, explicitly; the state's Drop covers every path that
        // cannot reach this line.
        if let Some(chain) = chain.as_mut() {
            chain.close().await;
        }
        if helper_cancelled {
            // REQ-PAP-240 / DET-PAP-227: explicit Stop remains a localized
            // stopped outcome, including a reload racing with batch settlement.
            if let Err(error) = recorder.complete(TurnText::Condition { english: STOPPED_CHAT_OUTCOME, code: "stopped" }) {
                yield Ok(ndjson_line(json!({"type":"error","message":error.to_string()})));
            } else {
                yield Ok(ndjson_line(json!({"type":"done","changed":delivery_saved,"reply":STOPPED_CHAT_OUTCOME,"notice":"stopped"})));
            }
            return;
        }
        // A Stop always took the branch above.
        let Some(result) = result else { return; };
        if let Err(error) = llm.finish_document_context().await {
            let message = error.to_string();
            let _ = recorder.fail(&message);
            yield Ok(ndjson_line(json!({"type":"error","message":message})));
            return;
        }

        let mut outcome = match result {
            Ok(r) => r,
            Err(e) => {
                if crate::debug_enabled() {
                    eprintln!("[papyrus-debug] chat_with_tools: run_tool_loop FAILED: {e}");
                }
                let mut accounted = Vec::new();
                if let Some(spent) = e.accounted_usage() {
                    accounted.push((crate::llm::mint_usage_call_id(), Some(spent.clone())));
                }
                if router_called {
                    accounted.push((crate::llm::mint_usage_call_id(), router_usage.clone()));
                }
                let document_usage = persist_document_usage(
                    &recorder.store,
                    &recorder.document_id,
                    &accounted,
                    &llm.name(),
                );
                let answer = crate::document_store::usage::breakdown_for_calls(&accounted);
                let mut opening_usage = crate::llm::TurnUsage::default();
                for (_, spent) in &accounted {
                    opening_usage.record(spent.clone());
                }
                let usage = attach_document_usage(
                    usage_json(&opening_usage, llm.context_window()),
                    answer,
                    document_usage.as_ref(),
                );
                recorder.set_usage(usage.clone());
                let message = e.to_string();
                let visible = match recorder.fail_retryable(&message, e.is_retryable_in_dialog()) {
                    Ok(()) => message,
                    Err(store_error) => store_error.to_string(),
                };
                yield Ok(ndjson_line(json!({
                    "type": "error",
                    "message": visible,
                    "cause": e.failure_cause(),
                    "retryable": e.is_retryable_in_dialog(),
                    "failure_timestamp": recorder.terminal_timestamp,
                    "usage": usage,
                    "usage_persisted": recorder.usage_persisted(),
                })));
                return;
            }
        };
        let mut accounted = outcome.usage_calls.clone();
        if compaction_called {
            // REQ-PAP-194: compaction is a distinct paid preflight call. A
            // missing provider measurement makes the complete turn unknown.
            accounted.push((crate::llm::mint_usage_call_id(), compaction_usage.clone()));
            outcome.usage.record(compaction_usage);
        }
        if outcome.interrupted && recorder.context_client.is_some() {
            // REQ-PAP-274 / IT-PAP-183: preserving an edit does not turn the
            // failed Grok request's unmeasured cost into a complete subtotal.
            accounted.push((crate::llm::mint_usage_call_id(), None));
            outcome.usage.record(None);
        }
        for maintenance in llm.context_maintenance_usage() {
            accounted.push((crate::llm::mint_usage_call_id(), maintenance.clone()));
            outcome.usage.record(maintenance);
        }
        if router_called {
            // REQ-PAP-194: classification is a real paid call. Recording it as
            // its own call preserves both the summed total and the max-call
            // context peak, and withholds a partial total when it was unmeasured.
            accounted.push((crate::llm::mint_usage_call_id(), router_usage.clone()));
            outcome.usage.record(router_usage);
        }
        let document_usage =
            persist_document_usage(&recorder.store, &recorder.document_id, &accounted, &llm.name());
        persist_turn_activity(
            &recorder.store,
            Some(&recorder.document_id),
            outcome
                .title
                .as_deref()
                .or_else(|| doc.as_ref().map(|d| d.meta.title.as_str()))
                .unwrap_or(""),
            &llm.name(),
            &outcome,
        );
        let answer = crate::document_store::usage::breakdown_for_calls(&accounted);
        if let Some(domain)=&parallel_domain {
            let refused=domain.refusal().or_else(||(outcome.interrupted || outcome.failed.is_some()).then(||"Parallel replacement was interrupted; no counterpart changes were saved.".to_string()));
            if let Some(message)=refused {
                let usage=attach_document_usage(usage_json(&outcome.usage,llm.context_window()),answer,document_usage.as_ref());
                recorder.set_usage(usage.clone()); let _=recorder.fail(&message);
                yield Ok(ndjson_line(json!({"type":"error","message":message,"usage":usage,"usage_persisted":recorder.usage_persisted()}))); return;
            }
            match domain.scope.validate_candidate(&original_body,&outcome.body,outcome.design.as_deref()) {
                Ok(body)=>outcome.body=body,
                Err(message)=>{let _=recorder.fail(&message);yield Ok(ndjson_line(json!({"type":"error","message":message})));return;}
            }
        }
        if let Some(message) = outcome.failed.clone() {
            let usage = attach_document_usage(
                usage_json(&outcome.usage, llm.context_window()),
                answer,
                document_usage.as_ref(),
            );
            recorder.set_usage(usage.clone());
            let visible = match recorder.fail_retryable(&message, outcome.failed_retryable) {
                Ok(()) => message,
                Err(store_error) => store_error.to_string(),
            };
            yield Ok(ndjson_line(json!({
                "type": "error",
                "message": visible,
                "cause": outcome.failed_cause.as_deref().unwrap_or("model"),
                "retryable": outcome.failed_retryable,
                "failure_timestamp": recorder.terminal_timestamp,
                "usage": usage,
                "usage_persisted": recorder.usage_persisted(),
            })));
            return;
        }
        if crate::debug_enabled() {
            eprintln!(
                "[papyrus-debug] chat_with_tools: loop finished, reply_len={} body_len={} (was {})",
                outcome.reply.len(), outcome.body.len(), original_body.len(),
            );
        }

        // DD-122: a turn that chose a design changed the document even when
        // no body byte moved — the design-only turn commits and reveals.
        let changed = adapter.as_ref().is_some_and(|a| a.domain().has_changes()) || outcome.body != original_body || outcome.design.is_some() || outcome.title.is_some() || !outcome.state_operations.is_empty();
        let any_effect = changed
            || outcome.created_document.is_some()
            || outcome.attached_sources.is_some()
            || outcome.opened_document.is_some()
            || outcome.create_version_requested
            || outcome.create_version_unchanged.is_some();
        // Honesty guard: if the model tried to edit but nothing actually took
        // effect, do NOT show its (often falsely confident) success claim —
        // tell the user the truth. Pure Q&A (no write attempted) keeps the
        // model's reply. Watchdog replies are already honest changed/unchanged
        // verdicts; keep their explanation instead of replacing it with the
        // generic no-op text.
        let honesty_fired = !any_effect
            && outcome.write_attempted
            && !outcome.watchdog_stopped
            && !outcome.locked_refused
            && outcome.open_document_refused_reason.is_none();
        let reply = if honesty_fired {
            authoring::UNAPPLIED_REPLY.to_string()
        } else if !changed && outcome.locked_refused && outcome.reply.trim().is_empty() {
            crate::reader_access::CLONE_LOCKED_REASON.to_string()
        } else {
            outcome.reply.clone()
        };
        // DD-064 / DET-PAP-078: a Papyrus-authored user-facing condition crosses
        // the API as a stable code the client localizes, not as English prose.
        // The English `reply` is still carried (it is the persisted ledger record
        // and a fallback for a client that ignores the code), but a live client
        // renders the localized notice instead. Internal debug logs stay English.
        // DET-PAP-020 4a (DD-132): a turn that stopped on a provider fault
        // after editing carries its own condition — the edits below are
        // committed, and the record says the answer stopped early.
        let notice = if honesty_fired {
            Some("unapplied")
        } else if outcome.interrupted {
            Some("interrupted")
        } else if delivery_paused {
            // REQ-PAP-422: a step failed; the finished steps are saved.
            Some("plan_paused")
        } else {
            None::<&str>
        };
        if crate::debug_enabled() {
            // One-line per-turn verdict: exactly why the user saw what they saw.
            eprintln!(
                "[papyrus-debug] chat_with_tools: OUTCOME changed={changed} write_attempted={} watchdog_stopped={} honesty_guard_fired={honesty_fired} model_reply={:?}",
                outcome.write_attempted, outcome.watchdog_stopped, outcome.reply,
            );
        }
        let authored_code = if !reply.is_empty() {
            None
        } else if changed {
            Some("updated")
        } else {
            Some("no_reply")
        };
        let assistant_text = if !reply.is_empty() {
            reply.clone()
        } else if changed {
            "(updated the document)".to_string()
        } else {
            "(no changes)".to_string()
        };
        // Note the invoked skill(s) in the stored turn (REQ-PAP-042 / REQ-PAP-460).
        let assistant_text = if forced_names.is_empty() {
            assistant_text
        } else {
            format!("{assistant_text} (skill: {})", forced_names.join(", "))
        };
        // DET-PAP-095: what this answer cost, measured over the whole turn, and
        // the capacity of the request Papyrus actually made.
        let usage = attach_document_usage(
            usage_json(&outcome.usage, llm.context_window()),
            answer,
            document_usage.as_ref(),
        );
        recorder.set_usage(usage.clone());
        // CONFORMANCE: REQ-PAP-273 / ST-PAP-217
        // COUNTEREXAMPLE: the browser guesses durable usage from a provider
        // name and renders both the persisted and transient note.
        let usage_persisted = recorder.usage_persisted();
        let presented_library_items = adapter.as_ref().and_then(|a| a.presented_library_items());
        recorder.set_library_items(presented_library_items.clone());
        if !changed {
            // REQ-PAP-109: store the code beside the English text when the
            // condition is Papyrus's own, so the reload that follows this turn
            // re-renders it in the user's language rather than in English.
            let recorded = recorder.complete(match notice.or(authored_code) {
                Some(code) => TurnText::Condition { english: &assistant_text, code },
                None => TurnText::Model(&assistant_text),
            });
            if let Err(error) = recorded {
                yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                return;
            }
            let mut done = json!({ "type": "done", "changed": false, "reply": reply, "notice": notice, "usage": usage, "usage_persisted": usage_persisted });
            if adapter.is_none() {
                apply_deferred_library_handoffs(&state, &ctx, &document_id, &outcome, &mut done).await;
            }
            crate::provider_runtime::after_turn(provider_host.clone(),ctx.clone(),document_id.clone(),&provider,&selection);
            // REQ-PAP-422: steps saved earlier in the turn changed the document.
            if delivery_saved { done["changed"] = json!(true); }
            if let Some(items) = &presented_library_items { done["library_items"] = json!(items); }
            yield Ok(ndjson_line(done));
            return;
        }
        // DET-PAP-157: one atomic write carries the turn's body and, when the
        // turn chose one, its design — one version check, one visible act.
        let persisted = if let Some(adapter) = adapter.clone() {
            tokio::task::spawn_blocking(move || adapter.commit())
                .await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()))
                .map(|workspace| ConversationCommit::Committed(json!({"workspace": workspace})))
        } else if let Some(scope)=&parallel_scope {
            let store=ctx.store.clone(); let id=document_id.clone(); let before=original_body.clone(); let body=outcome.body.clone(); let token=turn_token.clone().expect("document version"); let scope=scope.clone(); let catalog=state.designs.clone();
            let persisted=tokio::task::spawn_blocking(move||store.update_from_parallel_turn(&id,&before,&body,&token,&scope,|design|catalog.css(design).map(str::to_owned).map_err(|e|StoreError::Corrupt(e.to_string())))).await.map_err(|e|e.to_string()).and_then(|r|r.map_err(stale_turn_message));
            persisted.and_then(|meta|{
                let saved=ctx.store.read(&document_id).map_err(|e|e.to_string())?;
                let etag=VersionToken::derive(&saved.meta,&saved.body_html).encode();
                ctx.document_search.schedule_upsert(document_id.clone());state.helpers.sync_body(&document_id,&saved.body_html);
                crate::provider_runtime::document_changed(state.provider_host(),ctx.clone(),&document_id,&saved.body_html);
                emit_document_event(
                    &state.identities,
                    &ctx,
                    &document_id,
                    "local",
                    crate::document_events::DocumentEventKind::DocumentChanged,
                    Some(&saved.body_html),
                    Some(saved.meta.modified.clone()),
                );
                Ok(ConversationCommit::Committed(json!({"meta":meta,"etag":etag})))
            })
        } else if (outcome.title.is_some() || !outcome.state_operations.is_empty()) && outcome.body == original_body && outcome.design.is_none() {
            // Issue #1443 / DET-PAP-367: a rename-only turn writes the title alone.
            // Issue #1533 / DET-PAP-409: a state-only turn writes its state alone.
            Ok(ConversationCommit::Committed(json!({"meta": doc.as_ref().expect("document content").meta})))
        } else {
            commit_review_scoped_blocking(state.clone(), ctx.clone(), doc.clone().expect("document content"),
                outcome.body.clone(), outcome.design.clone(), turn_token.clone().expect("document version"), req.review_action.clone()).await
                .map(|result| match result {
                    ReviewScopedCommit::Committed(meta) => ConversationCommit::Committed(json!({"meta": meta})),
                    ReviewScopedCommit::Conflict(proposal) => ConversationCommit::Conflict(proposal),
                })
        };
        // Issue #1443 / DET-PAP-367 (DD-174): the turn's rename is its own
        // write after the body, guarded only on the title the turn began with.
        let mut rename_refused = false;
        let persisted = match (persisted, outcome.title.clone()) {
            (Ok(commit), Some(title)) if adapter.is_none() => {
                let store = ctx.store.clone();
                let id = document_id.clone();
                let token = turn_token.clone().expect("document version");
                let designs = state.designs.clone();
                let renamed = tokio::task::spawn_blocking(move || commit_turn_title(&store, &designs, &id, &title, &token))
                    .await.map_err(|e| StoreError::Corrupt(e.to_string())).and_then(|r| r);
                match (renamed, commit) {
                    (Ok((meta, etag)), ConversationCommit::Committed(mut result)) => {
                        ctx.document_search.schedule_upsert(document_id.clone());
                        if let Ok(saved) = ctx.store.read(&document_id) {
                            emit_document_event(
                                &state.identities,
                                &ctx,
                                &document_id,
                                "local",
                                crate::document_events::DocumentEventKind::DocumentChanged,
                                Some(&saved.body_html),
                                Some(meta.modified.clone()),
                            );
                        }
                        result["meta"] = json!(meta);
                        if result.get("etag").is_some() { result["etag"] = json!(etag); }
                        Ok(ConversationCommit::Committed(result))
                    }
                    (Ok(_), conflict) => { ctx.document_search.schedule_upsert(document_id.clone()); Ok(conflict) }
                    (Err(_), commit) => { rename_refused = true; Ok(commit) }
                }
            }
            (persisted, _) => persisted,
        };
        // Issue #1533 / DET-PAP-409 (DD-196): the turn's state operations are
        // written after the body against the stored state, so they merge with
        // what the reader entered meanwhile and survive DET-PAP-162's carry.
        let mut state_refused = false;
        let persisted = match persisted {
            Ok(ConversationCommit::Committed(mut result)) if adapter.is_none() && !outcome.state_operations.is_empty() => {
                let store = ctx.store.clone();
                let id = document_id.clone();
                let operations = outcome.state_operations.clone();
                let designs = state.designs.clone();
                let written = tokio::task::spawn_blocking(move || {
                    let token = store.version_token(&id)?;
                    let (meta, _, body) = store.update_state(&id, &operations, &token, |design| {
                        designs.css(design).map(str::to_owned).map_err(|e| StoreError::Corrupt(e.to_string()))
                    })?;
                    let etag = store.version_token(&id)?.encode();
                    Ok::<_, StoreError>((meta, etag, body))
                }).await.map_err(|e| StoreError::Corrupt(e.to_string())).and_then(|r| r);
                match written {
                    Ok((meta, etag, body)) => {
                        ctx.document_search.schedule_upsert(document_id.clone());
                        crate::provider_runtime::document_changed(state.provider_host(), ctx.clone(), &document_id, &body);
                        emit_document_event(
                            &state.identities,
                            &ctx,
                            &document_id,
                            "local",
                            crate::document_events::DocumentEventKind::StateChanged,
                            Some(&body),
                            Some(meta.modified.clone()),
                        );
                        result["meta"] = json!(meta);
                        if result.get("etag").is_some() { result["etag"] = json!(etag); }
                    }
                    Err(error) => {
                        if crate::debug_enabled() {
                            eprintln!("[papyrus-debug] chat_with_tools: the turn's state write was refused: {error}");
                        }
                        state_refused = true;
                    }
                }
                Ok(ConversationCommit::Committed(result))
            }
            persisted => persisted,
        };
        match persisted {
            Ok(ConversationCommit::Committed(content_result)) => {
                recorder.mark_committed();
                if let Err(error) = recorder.complete(match notice.or(authored_code) {
                    Some(code) => TurnText::Condition { english: &assistant_text, code },
                    None => TurnText::Model(&assistant_text),
                }) {
                    yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                    return;
                }
                crate::provider_runtime::after_turn(provider_host.clone(),ctx.clone(),document_id.clone(),&provider,&selection);
                let mut event = json!({
                        "type": "done",
                        "changed": true,
                        "reply": reply,
                        // DD-132: a committed turn can now carry a Papyrus-authored
                        // condition too — an answer that stopped early still wrote
                        // something. Without the code here the live render would
                        // show this English sentence instead of the reader's own.
                        // `None` for every ordinary committed turn, as before.
                        "notice": notice,
                        // DET-PAP-061: only this terminal committed event carries
                        // a reveal; intermediate canvas paints must not scroll.
                        "reveal": reveal_json(&outcome.changes),
                        "usage": usage,
                        "usage_persisted": usage_persisted,
                        // Issue #1443 / REQ-PAP-369: the author renamed it meanwhile.
                        "rename_refused": rename_refused,
                        // Issue #1533 / DET-PAP-409: the turn's state write was refused.
                        "state_refused": state_refused,
                    });
                if let Some(fields) = content_result.as_object() { for (key, value) in fields { event[key] = value.clone(); } }
                if let Some(items) = &presented_library_items { event["library_items"] = json!(items); }
                if adapter.is_none() {
                    apply_deferred_library_handoffs(&state, &ctx, &document_id, &outcome, &mut event).await;
                }
                yield Ok(ndjson_line(event));
            }
            Ok(ConversationCommit::Conflict(proposal)) => {
                if let Err(error) = recorder.complete(TurnText::Condition {
                    english: "The proposed edit would remove another unresolved review passage.",
                    code: "review_anchor_conflict",
                }) {
                    yield Ok(ndjson_line(json!({ "type": "error", "message": error.to_string() })));
                    return;
                }
                yield Ok(ndjson_line(json!({
                    "type": "review_anchor_conflict",
                    "token": proposal.token,
                    "affected": proposal.affected,
                    "usage": usage,
                })));
            }
            Err(message) => {
                let visible = match recorder.fail(&message) {
                    Ok(()) => message,
                    Err(store_error) => store_error.to_string(),
                };
                yield Ok(ndjson_line(json!({ "type": "error", "message": visible })));
            }
        }
    };

    Ok(Box::pin(stream))
}

struct WeakAppState {
    identities: std::sync::Weak<crate::identities::IdentityRegistry>,
    designs: Arc<DesignCatalog>,
    plugins: Arc<crate::plugins::service::PluginService>,
    token: Arc<SessionToken>,
    models: Arc<ModelRegistry>,
    strict_html: bool,
    search: Arc<crate::local_search::SearchLimits>,
    canvas_inspect: Arc<crate::canvas_inspect::CanvasInspectStore>,
    document_screenshot: Arc<crate::document_screenshot::DocumentScreenshotStore>,
    loop_continuations: Arc<crate::tool_loop_continuation::LoopContinuationStore>,
    user_questions: Arc<crate::authoring::questions::UserQuestionStore>,
    speech: crate::speech::acquire::SharedSpeechState,
    speech_engine: Arc<crate::llm::speech::SpeechEngine>,
    dictation_tickets: Arc<crate::security::DictationTickets>,
    force_first_open_guide: bool,
    first_open_session_done: Arc<std::sync::atomic::AtomicBool>,
    helpers: crate::helpers::HelperOrchestrator,
    protected_library: Option<Arc<crate::protected_library::ProtectedLibraryHandle>>,
}

impl WeakAppState {
    fn from_state(state: &AppState) -> Self {
        Self {
            identities: Arc::downgrade(&state.identities),
            designs: state.designs.clone(),
            plugins: state.plugins.clone(),
            token: state.token.clone(),
            models: state.models.clone(),
            strict_html: state.strict_html,
            search: state.search.clone(),
            canvas_inspect: state.canvas_inspect.clone(),
            document_screenshot: state.document_screenshot.clone(),
            loop_continuations: state.loop_continuations.clone(),
            user_questions: state.user_questions.clone(),
            speech: state.speech.clone(),
            speech_engine: state.speech_engine.clone(),
            dictation_tickets: state.dictation_tickets.clone(),
            force_first_open_guide: state.force_first_open_guide,
            first_open_session_done: state.first_open_session_done.clone(),
            helpers: state.helpers.clone(),
            protected_library: state.protected_library.clone(),
        }
    }

    fn upgrade(&self) -> Option<AppState> {
        let identities = self.identities.upgrade()?;
        Some(AppState {
            identities,
            document_owner: None,
            conversation_identity: None,
            designs: self.designs.clone(),
            plugins: self.plugins.clone(),
            token: self.token.clone(),
            models: self.models.clone(),
            strict_html: self.strict_html,
            search: self.search.clone(),
            canvas_inspect: self.canvas_inspect.clone(),
            document_screenshot: self.document_screenshot.clone(),
            loop_continuations: self.loop_continuations.clone(),
            user_questions: self.user_questions.clone(),
            speech: self.speech.clone(),
            speech_engine: self.speech_engine.clone(),
            dictation_tickets: self.dictation_tickets.clone(),
            force_first_open_guide: self.force_first_open_guide,
            first_open_session_done: self.first_open_session_done.clone(),
            helpers: self.helpers.clone(),
            protected_library: self.protected_library.clone(),
        })
    }
}

fn companion_choice_label(
    listing: &crate::model_selection::ModelListing,
    choice: &crate::model_selection::ModelChoice,
    fallback: &str,
) -> String {
    let target = choice.model.to_string();
    for group in &listing.providers {
        for row in &group.models {
            if row.reference == target {
                if row.automatic {
                    if let Some(route_mode) = choice.route.as_deref() {
                        if let Some(matched) = row
                            .routes
                            .as_ref()
                            .and_then(|rs| rs.iter().find(|r| r.mode == route_mode))
                        {
                            return matched.label.clone();
                        }
                        return format!("{} ({route_mode})", row.label);
                    }
                    return format!("{} · Auto", row.label);
                }
                return row.label.clone();
            }
        }
    }
    fallback.to_string()
}

struct AppCompanionAuthoringHost {
    state: WeakAppState,
}

#[async_trait::async_trait]
impl crate::conversation_live::CompanionAuthoringHost for AppCompanionAuthoringHost {
    async fn send(
        &self,
        request: papyrus_companion::ConversationSendRequest,
    ) -> Result<papyrus_companion::Response, papyrus_companion::Error> {
        let doc_ref = papyrus_companion::DocumentRef {
            identity: request.identity.clone(),
            source: request.source.clone(),
            document_id: request.document_id.clone(),
        };
        let refuse = |reason: &str, detail: &str| papyrus_companion::Response::ConversationSent {
            document: doc_ref.clone(),
            accepted: false,
            turn_id: None,
            client_message_id: request.client_message_id.clone(),
            reason: Some(reason.to_string()),
            detail: Some(detail.to_string()),
        };
        let Some(state) = self.state.upgrade() else {
            return Ok(refuse("unavailable", "Server is shutting down."));
        };
        if let Some(turn_id) = state.identities.live_conversations.lookup_recent_admission(
            &request.identity,
            &request.document_id,
            &request.client_message_id,
        ) {
            return Ok(papyrus_companion::Response::ConversationSent {
                document: doc_ref,
                accepted: true,
                turn_id: Some(turn_id),
                client_message_id: request.client_message_id,
                reason: None,
                detail: None,
            });
        }
        match request.source {
            papyrus_companion::Source::Inbox => {
                return Ok(refuse(
                    "received-document",
                    "Received documents in your Inbox cannot be changed by a conversation.",
                ));
            }
            papyrus_companion::Source::Publication => {
                return Ok(refuse(
                    "not-writable",
                    "Signed versions are read-only and cannot continue conversations.",
                ));
            }
            papyrus_companion::Source::Local => {}
        }
        let owner = match state
            .identities
            .companion_document_owner(&request.identity, &request.document_id)
            .await
        {
            Ok(Some(owner)) => owner,
            Ok(None) => {
                return Ok(refuse(
                    "not-writable",
                    "Retired identities cannot continue conversations.",
                ));
            }
            Err(_) => {
                return Ok(refuse(
                    "not-found",
                    "This document is no longer in your library.",
                ));
            }
        };
        let doc = match owner.runtime.store.read(&request.document_id) {
            Ok(doc) => doc,
            Err(_) => {
                return Ok(refuse(
                    "not-found",
                    "This document is no longer in your library.",
                ));
            }
        };
        if doc.meta.immutable {
            return Ok(refuse(
                "received-document",
                "Signed received documents cannot be changed by a conversation.",
            ));
        }
        if owner.runtime.turn_stops.is_live(&request.document_id)
            || state.helpers.has_active(&request.document_id)
            || state
                .identities
                .live_conversations
                .is_active(&request.identity, &request.document_id)
        {
            return Ok(refuse(
                "chat-busy",
                "Another turn is already running for this document.",
            ));
        }
        let mut bound_state = state.clone();
        bound_state.document_owner = Some(owner.clone());
        bound_state.designs = owner
            .runtime
            .style_workspaces
            .published_catalogue_snapshot(&state.designs)
            .map_err(|_| papyrus_companion::Error("Cannot load document designs"))?;

        // Check REQ-PAP-285 model readiness before admitting or appending history.
        let choice = match document_writing_choice(&bound_state, &request.document_id) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Ok(refuse(
                    "no-model",
                    "No model is chosen on the computer; choose a model there first.",
                ));
            }
            Err(_) => {
                return Ok(refuse(
                    "no-model",
                    "Could not read the document's model selection on the computer.",
                ));
            }
        };
        bound_state
            .models
            .ensure_catalogue(Some(&choice.model.to_string()))
            .await;
        if let Err(refusal) = crate::model_selection::resolve::prepare_choice(
            &bound_state.models,
            crate::model_selection::Function::Writing,
            &choice,
        ) {
            return Ok(refuse("no-model", &refusal.reason));
        }

        let chat_req = ChatDialogRequest {
            message: request.text.clone(),
            comment_target: None,
            review_action: None,
            parallel_replacement: None,
            model_choice: None,
            skill: None,
            skills: Vec::new(),
            mentions: Vec::new(),
            native_website_browser: None,
            native_document_screenshot: None,
            live_canvas: false,
            replaces_failure: None,
            continue_plan: false,
            several_helpers: None,
            active_version_view: None,
            acknowledge_shield_downgrade: false,
            delegated_handoff: false,
        };
        match chat_document_stream(
            bound_state,
            request.document_id.clone(),
            HeaderMap::new(),
            chat_req,
            request.origin,
            Some(request.client_message_id.clone()),
        )
        .await
        {
            Ok((turn_id, mut stream)) => {
                tokio::spawn(async move {
                    use futures::StreamExt;
                    while stream.next().await.is_some() {}
                });
                Ok(papyrus_companion::Response::ConversationSent {
                    document: doc_ref,
                    accepted: true,
                    turn_id: Some(turn_id),
                    client_message_id: request.client_message_id,
                    reason: None,
                    detail: None,
                })
            }
            Err(ApiError::ModelUnavailable { reason, .. }) => Ok(refuse("no-model", &reason)),
            Err(ApiError::Store(StoreError::Immutable(_))) => Ok(refuse(
                "received-document",
                "Signed received documents cannot be changed by a conversation.",
            )),
            Err(ApiError::Store(StoreError::WaitingForDrop(_))) => Ok(refuse(
                "waiting-for-drop",
                "This document is locked while waiting for a fill-in response. Revoke the fill-in link first.",
            )),
            Err(ApiError::Llm(err)) => Ok(refuse("not-sent", &err.to_string())),
            Err(ApiError::BadRequest(msg)) => Ok(refuse("not-sent", &msg)),
            Err(ApiError::Store(err)) => Ok(refuse("not-sent", &err.to_string())),
            Err(_) => Ok(refuse("not-sent", "Could not start the conversation turn.")),
        }
    }

    async fn stop(
        &self,
        request: papyrus_companion::ConversationStopRequest,
    ) -> Result<papyrus_companion::Response, papyrus_companion::Error> {
        let doc_ref = papyrus_companion::DocumentRef {
            identity: request.identity.clone(),
            source: request.source.clone(),
            document_id: request.document_id.clone(),
        };
        let Some(state) = self.state.upgrade() else {
            return Ok(papyrus_companion::Response::ConversationStopped {
                document: doc_ref,
                stopped: false,
            });
        };
        let owner = match state
            .identities
            .companion_document_owner(&request.identity, &request.document_id)
            .await
        {
            Ok(Some(owner)) => owner,
            _ => {
                return Ok(papyrus_companion::Response::ConversationStopped {
                    document: doc_ref,
                    stopped: false,
                });
            }
        };
        if let Ok(doc) = owner.runtime.store.read(&request.document_id) {
            state
                .helpers
                .stop_active(&request.document_id, &doc.body_html);
        }
        let stopped = match owner.runtime.turn_stops.stop(&request.document_id) {
            Some(finished) => {
                finished.await;
                true
            }
            None => false,
        };
        Ok(papyrus_companion::Response::ConversationStopped {
            document: doc_ref,
            stopped,
        })
    }

    async fn model_status(
        &self,
        identity: &str,
        document_id: &str,
    ) -> (bool, Option<String>, Option<String>) {
        let Some(state) = self.state.upgrade() else {
            return (
                false,
                None,
                Some("Document or identity is unavailable.".to_string()),
            );
        };
        let Ok(Some(owner)) = state
            .identities
            .companion_document_owner(identity, document_id)
            .await
        else {
            return (
                false,
                None,
                Some("Document or identity is unavailable.".to_string()),
            );
        };
        let mut bound_state = state;
        bound_state.document_owner = Some(owner);
        let choice = match document_writing_choice(&bound_state, document_id) {
            Ok(Some(c)) => c,
            Ok(None) => {
                return (
                    false,
                    None,
                    Some("No model is chosen on the computer; choose a model there first.".into()),
                );
            }
            Err(_) => {
                return (
                    false,
                    None,
                    Some("Could not read the document's model selection.".into()),
                );
            }
        };
        bound_state
            .models
            .ensure_catalogue(Some(&choice.model.to_string()))
            .await;
        match crate::model_selection::resolve::prepare_choice(
            &bound_state.models,
            crate::model_selection::Function::Writing,
            &choice,
        ) {
            Ok(prepared) => {
                let listing = crate::model_selection::listing(
                    &bound_state.models,
                    &bound_state.identities.ui_preferences,
                    crate::model_selection::Function::Writing,
                );
                let label = companion_choice_label(&listing, &choice, &prepared.entry.label);
                (true, Some(label), None)
            }
            Err(refusal) => (false, None, Some(refusal.reason)),
        }
    }

    async fn active_thinking(&self, identity: &str, document_id: &str) -> Option<String> {
        let state = self.state.upgrade()?;
        let owner = state
            .identities
            .companion_document_owner(identity, document_id)
            .await
            .ok()??;
        let mut bound_state = state;
        bound_state.document_owner = Some(owner);
        document_writing_choice(&bound_state, document_id)
            .ok()
            .flatten()
            .and_then(|c| c.thinking)
    }

    async fn models_list(
        &self,
        identity: &str,
        source: papyrus_companion::Source,
        document_id: &str,
    ) -> Result<papyrus_companion::Response, papyrus_companion::Error> {
        let doc_ref = papyrus_companion::DocumentRef {
            identity: identity.to_string(),
            source,
            document_id: document_id.to_string(),
        };
        let Some(state) = self.state.upgrade() else {
            return Err(papyrus_companion::Error("Server is shutting down."));
        };
        let owner = state
            .identities
            .companion_document_owner(identity, document_id)
            .await
            .map_err(|_| papyrus_companion::Error("Document or identity is unavailable."))?
            .ok_or(papyrus_companion::Error("Identity is unavailable."))?;
        let mut bound_state = state;
        bound_state.document_owner = Some(owner);
        let listing = crate::model_selection::listing(
            &bound_state.models,
            &bound_state.identities.ui_preferences,
            crate::model_selection::Function::Writing,
        );
        let active_choice = document_writing_choice(&bound_state, document_id)
            .ok()
            .flatten();
        let active = active_choice
            .as_ref()
            .map(|c| papyrus_companion::CompanionModelChoice {
                model: c.model.to_string(),
                route: c.route.clone(),
                thinking: c.thinking.clone(),
            });
        let active_label = active_choice
            .as_ref()
            .map(|c| companion_choice_label(&listing, c, &c.model.to_string()));
        let mut models = Vec::new();
        for group in listing.providers {
            for row in group.models {
                let ready = row.status == crate::model_selection::RowStatus::Ready;
                let unavailable_reason = if ready {
                    None
                } else {
                    row.status_detail.as_ref().and_then(|d| {
                        d.get("reason")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                    }).or_else(|| match row.status {
                        crate::model_selection::RowStatus::NeedsKey => {
                            Some("Add an API key in desktop Settings.".into())
                        }
                        crate::model_selection::RowStatus::Download => {
                            Some("Finish downloading this model on your computer.".into())
                        }
                        _ => Some("Unavailable on your computer.".into()),
                    })
                };
                let (thinking_levels, thinking_default) = match row.thinking {
                    Some(spec) => (spec.levels, Some(spec.default)),
                    None => (Vec::new(), None),
                };
                let routes = row
                    .routes
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| papyrus_companion::CompanionRouteOption {
                        mode: r.mode,
                        label: r.label,
                        efforts: r.efforts,
                        default_effort: r.default,
                    })
                    .collect();
                models.push(papyrus_companion::CompanionModelOption {
                    reference: row.reference,
                    provider: row.provider,
                    provider_name: group.name.clone(),
                    runs: group.runs.to_string(),
                    label: row.label,
                    automatic: row.automatic,
                    ready,
                    unavailable_reason,
                    thinking_levels,
                    thinking_default,
                    routes,
                });
            }
        }
        Ok(papyrus_companion::Response::ModelsListed {
            document: doc_ref,
            active,
            active_label,
            models,
        })
    }

    async fn set_document_model(
        &self,
        request: papyrus_companion::SetDocumentModelRequest,
    ) -> Result<papyrus_companion::Response, papyrus_companion::Error> {
        let doc_ref = papyrus_companion::DocumentRef {
            identity: request.identity.clone(),
            source: request.source.clone(),
            document_id: request.document_id.clone(),
        };
        if request.source != papyrus_companion::Source::Local {
            return Ok(papyrus_companion::Response::Refused);
        }
        let Some(state) = self.state.upgrade() else {
            return Err(papyrus_companion::Error("Server is shutting down."));
        };
        let owner = state
            .identities
            .companion_document_owner(&request.identity, &request.document_id)
            .await
            .map_err(|_| papyrus_companion::Error("Document or identity is unavailable."))?
            .ok_or(papyrus_companion::Error("Identity is unavailable."))?;
        let doc = owner
            .runtime
            .store
            .read(&request.document_id)
            .map_err(|_| papyrus_companion::Error("Document is unavailable."))?;
        if doc.meta.immutable {
            return Ok(papyrus_companion::Response::Refused);
        }
        let mut bound_state = state.clone();
        bound_state.document_owner = Some(owner.clone());
        let model_ref = crate::model_selection::ModelRef::parse(&request.choice.model)
            .map_err(|_| papyrus_companion::Error("Invalid model reference."))?;
        let choice = crate::model_selection::ModelChoice::new(
            model_ref,
            request.choice.route.clone(),
            request.choice.thinking.clone(),
        )
        .map_err(|_| papyrus_companion::Error("Invalid model selection."))?;
        bound_state
            .models
            .ensure_catalogue(Some(&choice.model.to_string()))
            .await;
        let prepared = match crate::model_selection::resolve::prepare_choice(
            &bound_state.models,
            crate::model_selection::Function::Writing,
            &choice,
        ) {
            Ok(prepared) => prepared,
            Err(refusal) => {
                return Ok(papyrus_companion::Response::Error {
                    message: refusal.reason,
                });
            }
        };
        // Persist in papyrus-workspace:<fp> profiles[document_id].
        let fp = owner.runtime.fingerprint.clone();
        let key = format!("papyrus-workspace:{fp}");
        let prefs_map = state
            .identities
            .ui_preferences
            .all()
            .map_err(|_| papyrus_companion::Error("Cannot read workspace preferences."))?;
        let mut envelope = prefs_map
            .get(&key)
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        if !envelope.get("profiles").is_some_and(|v| v.is_object()) {
            envelope["profiles"] = json!({});
        }
        let persisted_choice = crate::model_selection::ModelChoice {
            model: choice.model.clone(),
            route: prepared.route.clone(),
            thinking: prepared.thinking.clone(),
        };
        envelope["profiles"][&request.document_id] =
            serde_json::to_value(&persisted_choice)
                .map_err(|_| papyrus_companion::Error("Cannot encode model selection."))?;
        let encoded = serde_json::to_string(&envelope)
            .map_err(|_| papyrus_companion::Error("Cannot encode workspace preferences."))?;
        state
            .identities
            .ui_preferences
            .set(&key, Some(encoded))
            .map_err(|_| papyrus_companion::Error("Cannot save model selection."))?;
        state.identities.publish_document_event(
            &request.identity,
            "local",
            &request.document_id,
            crate::document_events::DocumentEventKind::ConversationUpdated,
            None,
            None,
        );
        let listing = crate::model_selection::listing(
            &bound_state.models,
            &bound_state.identities.ui_preferences,
            crate::model_selection::Function::Writing,
        );
        let model_label =
            companion_choice_label(&listing, &persisted_choice, &prepared.entry.label);
        Ok(papyrus_companion::Response::DocumentModelSet {
            document: doc_ref,
            active: papyrus_companion::CompanionModelChoice {
                model: persisted_choice.model.to_string(),
                route: persisted_choice.route,
                thinking: persisted_choice.thinking,
            },
            model_label,
            model_ready: true,
        })
    }
}

pub fn register_companion_authoring_host(state: &AppState) {
    state
        .identities
        .set_companion_authoring(Arc::new(AppCompanionAuthoringHost {
            state: WeakAppState::from_state(state),
        }));
}

fn preflight_usage_json(usage: &crate::llm::TokenUsage) -> serde_json::Value {
    let details = usage.details.as_ref();
    json!({
        "input": usage.input,
        "output": usage.output,
        "total": usage.total,
        "cached": usage.cached,
        "cache_creation": usage.cache_creation,
        "cache_creation_5m": details.and_then(|value| value.cache_creation_5m),
        "cache_creation_1h": details.and_then(|value| value.cache_creation_1h),
        "thinking_tokens": details.and_then(|value| value.thinking_tokens),
        "web_search_requests": details.and_then(|value| value.web_search_requests),
        "web_fetch_requests": details.and_then(|value| value.web_fetch_requests),
        "service_tier": details.and_then(|value| value.service_tier.as_deref()),
        "inference_geo": details.and_then(|value| value.inference_geo.as_deref()),
    })
}

fn canonical_visible_history(history: &[ChatTurn]) -> Vec<ToolMessage> {
    let mut visible = Vec::new();
    let mut index = 0;
    while index < history.len() {
        let turn = &history[index];
        let stopped_pair = turn.role == "user"
            && history.get(index + 1).is_some_and(|next| {
                next.role == "assistant" && next.notice.as_deref() == Some("stopped")
            });
        if stopped_pair {
            index += 2;
            continue;
        }
        match turn.role.as_str() {
            "user" => visible.push(ToolMessage::User(turn.model_history_text())),
            "assistant" if turn.notice.is_none() => {
                visible.push(ToolMessage::Assistant(turn.text.clone()));
            }
            _ => {}
        }
        index += 1;
    }
    visible
}

struct UploadTurnGuard {
    sources: Arc<LocalSourceStore>,
    turn_id: String,
}

impl Drop for UploadTurnGuard {
    fn drop(&mut self) {
        self.sources.uploads().finish_turn(&self.turn_id);
    }
}

/// A cold mistral.rs builder performs substantial synchronous network, file,
/// and model-construction work from inside its async poll. Keep that poll off
/// Tokio's request workers after the stream has yielded `phase: loading`, so
/// Hyper can flush the first body frame while weights are still downloading.
async fn initial_tool_response(
    llm: Arc<dyn LlmClient>,
    mut messages: Vec<ToolMessage>,
    specs: Vec<crate::llm::ToolSpec>,
    isolate_blocking_load: bool,
    // DD-127: the opening call streams like every loop call — its deltas ride
    // the same channel the caller is already draining onto the wire.
    deltas: tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
    emit_reasoning_summary: bool,
    // DET-PAP-020 3d: the turn's chain covers the opening call too — it is the
    // call that stores the conversation. Only chaining-capable cloud entries
    // carry one, so the blocking native-load path below never sees it.
    chain: Option<&mut crate::llm::ChainState>,
) -> Result<crate::llm::ToolChatStep, LlmError> {
    authoring::local_tools::prepare_messages(&llm.name(), &mut messages);
    let specs = authoring::local_tools::opening(&llm.name(), &specs);
    let summary_deltas = deltas.clone();
    let blocking_deltas = summary_deltas.clone();
    let activity_deltas = summary_deltas.clone();
    let on_text = move |text: &str| {
        let _ = deltas.send(json!({ "type": "delta", "text": text }));
    };
    let on_summary = move |text: &str| {
        if emit_reasoning_summary {
            let _ = summary_deltas.send(json!({ "type": "reasoning_summary_delta", "text": text }));
        }
    };
    // REQ-PAP-047 / DET-PAP-016 4a2 (issue #1619): the opening step reports
    // the model's activity like every later step.
    let on_activity = move |activity: crate::llm::ModelActivity| {
        let _ = activity_deltas.send(activity.event());
    };
    let streams = crate::llm::ToolStreamSinks {
        output: &on_text,
        reasoning_summary: &on_summary,
        activity: &on_activity,
    };
    if let Some(chain) = chain {
        return llm
            .chat_tools_chained(messages, &specs, chain, streams)
            .await;
    }
    if !isolate_blocking_load {
        return llm.chat_tools_stream(messages, &specs, streams).await;
    }

    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let blocking_summaries = blocking_deltas.clone();
        let on_text = move |text: &str| {
            let _ = blocking_deltas.send(json!({ "type": "delta", "text": text }));
        };
        let on_summary = move |text: &str| {
            if emit_reasoning_summary {
                let _ = blocking_summaries
                    .send(json!({ "type": "reasoning_summary_delta", "text": text }));
            }
        };
        runtime.block_on(async move {
            llm.chat_tools_stream(
                messages,
                &specs,
                crate::llm::ToolStreamSinks {
                    output: &on_text,
                    reasoning_summary: &on_summary,
                    ..crate::llm::ToolStreamSinks::silent()
                },
            )
            .await
        })
    })
    .await
    .map_err(|error| LlmError::Unavailable(format!("native model loading task stopped: {error}")))?
}

#[cfg(test)]
mod rename_commit_tests {
    use super::*;

    /// Issue #1443 / DET-PAP-367 / DD-174: the turn's title is written after the
    /// body, guarded only on the title the turn started from.
    #[test]
    fn ut_pap_879_turn_title_commit_is_guarded_on_the_title_only() {
        // CONFORMANCE: REQ-PAP-369 / UT-PAP-879
        // COUNTEREXAMPLE: a concurrent paragraph edit refuses the rename, the
        // author's concurrent rename is overwritten, or the body is touched.
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::store::DocumentStore::new(dir.path().join("documents"), "abcdef12".repeat(8))
                .unwrap();
        let designs = crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap();
        let meta = store.create("Draft", "plain", "").unwrap();
        store
            .update(&meta.id, None, Some("<p>Original</p>"), "", None)
            .unwrap();
        // Rename alone: title written, body bytes identical, token returned.
        let token = store.version_token(&meta.id).unwrap();
        let body = store.read(&meta.id).unwrap().body_html;
        let (renamed, etag) =
            commit_turn_title(&store, &designs, &meta.id, "Interview analysis", &token).unwrap();
        assert_eq!(renamed.title, "Interview analysis");
        let saved = store.read(&meta.id).unwrap();
        assert_eq!(saved.meta.title, "Interview analysis");
        assert_eq!(saved.body_html, body);
        assert_eq!(etag, store.version_token(&meta.id).unwrap().encode());
        // A body change after the turn began does not refuse the rename.
        let token = store.version_token(&meta.id).unwrap();
        store
            .update(
                &meta.id,
                None,
                Some("<p>Author edited meanwhile</p>"),
                "",
                None,
            )
            .unwrap();
        commit_turn_title(&store, &designs, &meta.id, "Second name", &token).unwrap();
        let saved = store.read(&meta.id).unwrap();
        assert_eq!(saved.meta.title, "Second name");
        assert!(saved.body_html.contains("Author edited meanwhile"));
        // The author's own rename after the turn began wins.
        let token = store.version_token(&meta.id).unwrap();
        store
            .update(&meta.id, Some("Mine"), None, "", None)
            .unwrap();
        let refused = commit_turn_title(&store, &designs, &meta.id, "Model name", &token);
        assert!(
            matches!(refused, Err(StoreError::VersionMismatch { .. })),
            "{refused:?}"
        );
        assert_eq!(store.read(&meta.id).unwrap().meta.title, "Mine");
    }
}

#[cfg(test)]
mod turn_recovery_tests {
    use super::*;

    fn turn(role: &str, text: &str, timestamp: &str, retryable: Option<bool>) -> ChatTurn {
        ChatTurn {
            timestamp: timestamp.into(),
            retryable,
            ..ChatTurn::now(role, text)
        }
    }

    fn failed_history() -> Vec<ChatTurn> {
        vec![
            turn("user", "First", "T1", None),
            turn("assistant", "Done.", "T2", None),
            turn("user", "Shorten section 2", "T3", None),
            turn("assistant", "⚠ LLM unavailable: busy", "T4", Some(true)),
        ]
    }

    /// Issue #1597 / DET-PAP-404: a retried instruction replaces only its own
    /// failed attempt, in every conversation store.
    #[test]
    fn ut_pap_969_a_retry_replaces_only_its_own_failed_attempt() {
        // CONFORMANCE: REQ-PAP-402 / UT-PAP-969
        // COUNTEREXAMPLE: a retry leaves the failed attempt behind, removes a
        // turn that was not the failed attempt, or a permanent failure is
        // stored as temporary.
        let texts = |turns: &[ChatTurn]| turns.iter().map(|t| t.text.clone()).collect::<Vec<_>>();

        // The pure rule.
        let mut history = failed_history();
        assert!(crate::authoring::persistence::drop_failed_attempt(
            &mut history,
            "T4"
        ));
        assert_eq!(texts(&history), ["First", "Done."]);
        for (mut history, failure) in [
            (failed_history(), "T2"),
            (failed_history(), "other"),
            (
                {
                    let mut h = failed_history();
                    h[3].retryable = None;
                    h
                },
                "T4",
            ),
            (
                {
                    let mut h = failed_history();
                    h[3].retryable = Some(false);
                    h
                },
                "T4",
            ),
            (
                {
                    let mut h = failed_history();
                    h.push(turn("assistant", "Later note", "T5", None));
                    h
                },
                "T4",
            ),
            (
                {
                    let mut h = failed_history();
                    h[2].role = "assistant".into();
                    h
                },
                "T4",
            ),
            (vec![turn("assistant", "⚠ busy", "T4", Some(true))], "T4"),
            (Vec::new(), "T4"),
        ] {
            let before = history.clone();
            assert!(!crate::authoring::persistence::drop_failed_attempt(
                &mut history,
                failure
            ));
            assert_eq!(history, before, "nothing removed for {failure}");
        }

        // The document store: one write drops the attempt and appends.
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::store::DocumentStore::new(dir.path().join("documents"), "abcdef12".repeat(8))
                .unwrap();
        let meta = store.create("Draft", "plain", "").unwrap();
        store.append_chat(&meta.id, &failed_history()).unwrap();
        let retried = [turn("user", "Shorten section 2", "T6", None)];
        assert!(store
            .append_chat_replacing(&meta.id, "T4", &retried)
            .unwrap());
        assert_eq!(
            texts(&store.read_chat(&meta.id).unwrap()),
            ["First", "Done.", "Shorten section 2"]
        );
        // Naming a failure that is no longer the tail only appends.
        assert!(!store
            .append_chat_replacing(&meta.id, "T4", &retried)
            .unwrap());
        assert_eq!(store.read_chat(&meta.id).unwrap().len(), 4);

        // The Library conversation store follows the same rule.
        let profile = tempfile::tempdir().unwrap();
        let library = crate::library_conversation::LibraryConversationStore::new(
            profile.path(),
            &"ab".repeat(16),
        );
        let id = library.open().unwrap().id;
        library.append_chat(&id, &failed_history()).unwrap();
        assert!(library.append_chat_replacing(&id, "T4", &retried).unwrap());
        assert_eq!(
            texts(&library.read_chat(&id).unwrap()),
            ["First", "Done.", "Shorten section 2"]
        );

        // The recorder stores the mark only for a temporary failure.
        let store: Arc<dyn ConversationPersistence> = Arc::new(store);
        for (retryable, stored) in [(true, Some(true)), (false, None)] {
            let mut recorder = ChatTurnRecorder::start(
                store.clone(),
                &meta.id,
                "Again",
                None,
                &UserTurnReferences::default(),
            )
            .unwrap();
            recorder
                .fail_retryable("LLM unavailable: busy", retryable)
                .unwrap();
            let history = store.read_chat(&meta.id).unwrap();
            let failure = history.last().unwrap();
            assert_eq!(failure.retryable, stored);
            assert_eq!(
                recorder.terminal_timestamp.as_deref(),
                Some(failure.timestamp.as_str())
            );
            let json = serde_json::to_value(failure).unwrap();
            assert_eq!(json.get("retryable").is_some(), retryable, "{json}");
        }
        // Start with replaces_failure drops the temporary failure just recorded.
        let mut recorder = ChatTurnRecorder::start(
            store.clone(),
            &meta.id,
            "Again",
            None,
            &UserTurnReferences::default(),
        )
        .unwrap();
        recorder
            .fail_retryable("LLM unavailable: busy", true)
            .unwrap();
        let failure = recorder.terminal_timestamp.clone().unwrap();
        let before = store.read_chat(&meta.id).unwrap().len();
        let _retry = ChatTurnRecorder::start(
            store.clone(),
            &meta.id,
            "Again",
            Some(&failure),
            &UserTurnReferences::default(),
        )
        .unwrap();
        let after = store.read_chat(&meta.id).unwrap();
        assert_eq!(
            after.len(),
            before - 1,
            "failed pair out, retried instruction in"
        );
        assert_eq!(after.last().unwrap().text, "Again");
        assert!(after.iter().all(|t| t.timestamp != failure));
    }
}
