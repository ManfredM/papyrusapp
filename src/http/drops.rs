// Desktop HTTP API routes for encrypted fill-and-return drops
// (REQ-PAP-453, SYS-PAP-255, DET-PAP-477, issue #2055).
// Included into src/api.rs alongside http/store.rs and http/sharing.rs.

pub(crate) fn drop_routes() -> Router<AppState> {
    Router::new()
        .route("/documents/{id}/drops", post(create_document_drop))
        .route("/documents/{id}/drop-return/dismiss", post(dismiss_drop_return_route))
        .route("/drops", get(list_drops_route))
        .route("/drops/poll", post(poll_drops_route))
        .route("/drops/{drop_id}/revoke", post(revoke_drop_route))
        .route("/drops/{drop_id}/email-draft", post(open_drop_email_draft_route))
}

fn unlock_waiting_clone_for_drop(
    ctx: &crate::identities::IdentityRuntime,
    document_id: &str,
    drop_id: &str,
) {
    if let Ok(meta) = ctx.store.read_meta(document_id) {
        if meta
            .waiting_drop
            .as_ref()
            .is_some_and(|wait| wait.drop_id == drop_id)
        {
            let _ = ctx.store.set_waiting_drop(document_id, None);
            ctx.document_search.schedule_upsert(document_id.to_string());
        }
    }
}

#[derive(Deserialize)]
struct CreateDocumentDropRequest {
    recipient_label: String,
    #[serde(default)]
    edit_mode: Option<papyrus_core::drops::DropEditMode>,
    #[serde(default)]
    expiry_days: Option<u32>,
    #[serde(default)]
    ai: Option<CreateDropAiRequest>,
}

#[derive(Deserialize)]
struct CreateDropAiRequest {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default = "default_ai_max_turns")]
    max_turns: u32,
    #[serde(default)]
    endpoint: Option<String>,
}

fn default_ai_max_turns() -> u32 {
    10
}

#[derive(Deserialize)]
struct OpenDropEmailDraftRequest {
    subject: String,
    body: String,
}

fn drop_error_response(err: crate::drops::DropError) -> Response {
    let status = match &err {
        crate::drops::DropError::InvalidInput(_) => StatusCode::BAD_REQUEST,
        crate::drops::DropError::Core(_) | crate::drops::DropError::PolicyViolation(_) => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        crate::drops::DropError::NotFound(_) => StatusCode::NOT_FOUND,
        crate::drops::DropError::SecretStore(_)
        | crate::drops::DropError::Io(_)
        | crate::drops::DropError::Json(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({ "error": "drop_error", "message": err.to_string() })),
    )
        .into_response()
}

fn drop_store_error_response(error: crate::store_client::StoreError) -> Response {
    let status = match error.code.as_str() {
        "vault_full" | "quota_exceeded" => StatusCode::INSUFFICIENT_STORAGE,
        "drop_not_found" | "not_found" | "vault_missing" => StatusCode::NOT_FOUND,
        "drop_exists" | "drop_already_returned" | "drop_not_returned" | "drop_revoked"
        | "drop_expired" => StatusCode::CONFLICT,
        "drop_locked" => StatusCode::LOCKED,
        "vault_not_open" => StatusCode::FORBIDDEN,
        "ai_lease_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "not_connected" | "unauthorized" => StatusCode::UNAUTHORIZED,
        _ => return store_refusal(error),
    };
    (
        status,
        Json(json!({ "error": error.code, "message": error.message })),
    )
        .into_response()
}

/// Resolves the fingerprint whose Store device token authenticates drop requests.
/// Prefers the library-wide active Vault owner so secondary identities in a
/// Vault-backed library share Vault Store access, falling back to the active identity.
fn resolve_drop_store_fingerprint(
    client: &crate::store_client::StoreClient,
    current_fp: &str,
) -> Option<String> {
    if let Some(vault_fp) = crate::library_vault::service::get()
        .and_then(|svc| svc.active_vault_fingerprint())
    {
        if matches!(client.device_token(&vault_fp), Ok(Some(_))) {
            return Some(vault_fp);
        }
    }
    if matches!(client.device_token(current_fp), Ok(Some(_))) {
        return Some(current_fp.to_string());
    }
    None
}

fn normalized_drop_provider(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => Some("openai"),
        "anthropic" => Some("anthropic"),
        "gemini" => Some("gemini"),
        "google" => Some("google"),
        "xai" => Some("xai"),
        "moonshot" => Some("moonshot"),
        "deepseek" => Some("deepseek"),
        "ollama-cloud" => Some("ollama-cloud"),
        _ => None,
    }
}

fn secret_account_for_provider(provider: &str) -> Option<&'static str> {
    let mapped = if provider == "google" { "gemini" } else { provider };
    crate::secrets::account(mapped)
}

fn default_model_for_provider(provider: &str) -> &'static str {
    match provider {
        "openai" => "gpt-5.4",
        "anthropic" => "claude-sonnet-4-5",
        "gemini" | "google" => "gemini-2.5-pro",
        "xai" => "grok-3",
        "moonshot" => "kimi-k2",
        "deepseek" => "deepseek-chat",
        "ollama-cloud" => "gpt-oss:120b",
        _ => "gpt-5.4",
    }
}

fn configured_drop_ai_models(state: &AppState) -> Vec<serde_json::Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut configured_providers = Vec::new();
    let mut out = Vec::new();
    for entry in state.models.snapshot() {
        let Some(provider) = normalized_drop_provider(&entry.provider) else {
            continue;
        };
        let Some(account) = secret_account_for_provider(provider) else {
            continue;
        };
        if crate::secrets::get(account).is_none() {
            continue;
        }
        if !configured_providers.contains(&provider) {
            configured_providers.push(provider);
        }
        let mut bare_model = entry
            .id
            .strip_prefix(&format!("{provider}/"))
            .or_else(|| entry.id.strip_prefix(&format!("{}/", entry.provider)))
            .unwrap_or(&entry.id)
            .to_string();
        let is_placeholder = bare_model == "auto"
            || bare_model.ends_with("-auto-router")
            || bare_model.ends_with("-catalogue")
            || bare_model == provider
            || bare_model.is_empty();
        if is_placeholder {
            bare_model = default_model_for_provider(provider).to_string();
        }
        if !seen.insert((provider.to_string(), bare_model.clone())) {
            continue;
        }
        let label = if is_placeholder {
            format!("{} — {bare_model}", entry.label)
        } else {
            entry.label.clone()
        };
        out.push(json!({
            "id": format!("{provider}/{bare_model}"),
            "label": label,
            "provider": provider,
            "model": bare_model,
        }));
    }
    for provider in ["openai", "anthropic", "gemini", "xai", "moonshot", "deepseek", "ollama-cloud"] {
        let Some(account) = secret_account_for_provider(provider) else {
            continue;
        };
        if crate::secrets::get(account).is_some() {
            let model = default_model_for_provider(provider).to_string();
            if seen.insert((provider.to_string(), model.clone())) {
                out.push(json!({
                    "id": format!("{provider}/{model}"),
                    "label": format!("{provider} ({model})"),
                    "provider": provider,
                    "model": model,
                }));
            }
        }
    }
    out
}

fn resolve_ai_lease(
    state: &AppState,
    ai: &CreateDropAiRequest,
) -> Result<
    (papyrus_core::drops::DropAiDisclosure, Option<crate::store_client::DropAiLeaseSpec>),
    Box<Response>,
> {
    if !ai.enabled {
        return Ok((
            papyrus_core::drops::DropAiDisclosure {
                enabled: false,
                provider: None,
                model: None,
                max_turns: 0,
            },
            None,
        ));
    }
    if ai.max_turns == 0 || ai.max_turns > 1000 {
        return Err(Box::new((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "AI turn limit must be between 1 and 1000." })),
        )
            .into_response()));
    }
    let snapshot = state.models.snapshot();
    let matched = ai.model_id.as_deref().and_then(|wanted| {
        snapshot
            .iter()
            .find(|entry| entry.id == wanted)
            .cloned()
    });
    let raw_provider = ai
        .provider
        .as_deref()
        .or_else(|| matched.as_ref().map(|e| e.provider.as_str()))
        .ok_or_else(|| {
            Box::new((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "bad_request", "message": "Select a hosted AI model to lease." })),
            )
                .into_response())
        })?;
    let provider = normalized_drop_provider(raw_provider).ok_or_else(|| {
        Box::new((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "ai_provider_forbidden",
                "message": "Only hosted providers can be leased to non-Papyrus recipients."
            })),
        )
            .into_response())
    })?;
    let bare_model = ai
        .model
        .as_deref()
        .or_else(|| {
            matched.as_ref().map(|entry| {
                entry
                    .id
                    .strip_prefix(&format!("{provider}/"))
                    .or_else(|| entry.id.strip_prefix(&format!("{}/", entry.provider)))
                    .unwrap_or(&entry.id)
            })
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Box::new((
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "bad_request", "message": "Select a hosted AI model name." })),
            )
                .into_response())
        })?
        .to_string();

    let account = secret_account_for_provider(provider).ok_or_else(|| {
        Box::new((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "ai_provider_forbidden", "message": "Unsupported hosted AI provider." })),
        )
            .into_response())
    })?;
    let api_key = crate::secrets::get(account).ok_or_else(|| {
        Box::new((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "missing_api_key",
                "message": format!("No configured API key found for provider '{provider}'. Add it in Settings → Provider keys first.")
            })),
        )
            .into_response())
    })?;

    let (regional_endpoint, inference_geo) =
        crate::llm::endpoints::drop_lease_endpoint(provider, &state.identities.ui_preferences);
    let endpoint = if cfg!(any(test, debug_assertions, feature = "development-build")) {
        ai.endpoint.clone().or(regional_endpoint)
    } else {
        regional_endpoint
    };

    Ok((
        papyrus_core::drops::DropAiDisclosure {
            enabled: true,
            provider: Some(provider.to_string()),
            model: Some(bare_model.clone()),
            max_turns: ai.max_turns,
        },
        Some(crate::store_client::DropAiLeaseSpec {
            lease_source: "sender_key".to_string(),
            provider: provider.to_string(),
            model: bare_model,
            api_key,
            max_turns: ai.max_turns,
            endpoint,
            inference_geo,
        }),
    ))
}

fn active_sender_display_name(state: &AppState, fingerprint: &str) -> Option<String> {
    state
        .identities
        .list()
        .into_iter()
        .find(|p| p.fingerprint == fingerprint)
        .map(|p| p.display_name.trim().to_string())
        .filter(|name| crate::drops::is_valid_sender_display_name(name, fingerprint))
}

async fn create_document_drop(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(req): Json<CreateDocumentDropRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.sensitive_identity().await?;
    let sender_fingerprint = ctx.identity.fingerprint();
    let Some(sender_name) = active_sender_display_name(&state, &sender_fingerprint) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "missing_sender_name",
                "message": "Set a display name for your identity in People before sending a document to fill in."
            })),
        )
            .into_response());
    };
    let recipient_trimmed = req.recipient_label.trim().to_string();
    if recipient_trimmed.is_empty() || recipient_trimmed.len() > 256 {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "drop_error",
                "message": "Enter who this document is for (local label only)."
            })),
        )
            .into_response());
    }
    let client = match store_client() {
        Ok(client) => client,
        Err(resp) => return Ok(*resp),
    };
    let Some(store_fp) = resolve_drop_store_fingerprint(&client, &sender_fingerprint) else {
        return Ok((
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": "not_connected",
                "message": "Turn on the Vault in Settings → Vault before sending a document to fill in."
            })),
        )
            .into_response());
    };
    let (ai_disclosure, ai_lease) = match req.ai.as_ref() {
        Some(ai) => match resolve_ai_lease(&state, ai) {
            Ok(pair) => pair,
            Err(resp) => return Ok(*resp),
        },
        None => (
            papyrus_core::drops::DropAiDisclosure {
                enabled: false,
                provider: None,
                model: None,
                max_turns: 0,
            },
            None,
        ),
    };

    let source_doc = ctx.store.read(&id)?;
    if source_doc.meta.immutable {
        return Err(ApiError::Store(StoreError::Immutable(id)));
    }
    if source_doc.meta.waiting_drop.is_some() {
        return Err(ApiError::Store(StoreError::WaitingForDrop(id)));
    }

    // Freeze or reuse unchanged version on the source template so every sent copy
    // traces cleanly to an exact template version.
    let source_pub = current_publication_for_delivery(&state, &ctx, &id)?;
    let source_version = ctx
        .ledger
        .version_for_entry(&source_pub.entry)
        .map_err(ApiError::Ledger)?;

    let source_folder = ctx.folders.folder_for(&id)?;
    let source_css = match state.designs.css(&source_doc.meta.design) {
        Ok(css) => css,
        Err(_) => state.designs.css(state.designs.default_design())?,
    };
    let base_title = source_doc.meta.title.trim();
    let clone_title = if base_title.is_empty() {
        recipient_trimmed.clone()
    } else {
        format!("{base_title} — {recipient_trimmed}")
    };

    let clone_meta = ctx.store.clone_for_drop(
        &id,
        &clone_title,
        source_version,
        &source_pub.entry.content_hash,
        source_css,
    )?;
    if let Some(ref folder_id) = source_folder {
        if let Err(err) = ctx.folders.assign(&clone_meta.id, Some(folder_id)) {
            let _ = ctx.store.abandon_create(&clone_meta.id);
            return Err(err.into());
        }
    }

    let rollback_clone = |clone_id: &str| {
        let _ = ctx.folders.remove_document(clone_id);
        let _ = ctx.store.abandon_create(clone_id);
    };

    let clone_canonical = match standalone_for_delivery(&state, &ctx.store, &clone_meta.id)
        .and_then(|s| {
            ctx.sources
                .canonical_with_references(&clone_meta.id, &s)
                .map_err(ApiError::from)
        }) {
        Ok(c) => c,
        Err(err) => {
            rollback_clone(&clone_meta.id);
            return Err(err);
        }
    };

    let prepared = match ctx.drops.build_outbound_drop(crate::drops::CreateDropInput {
        document_id: clone_meta.id.clone(),
        document_version: Some(0),
        source_document_id: Some(id.clone()),
        source_version: Some(source_version),
        title: clone_meta.title.clone(),
        sender_name,
        sender_fingerprint: sender_fingerprint.clone(),
        canonical_html: clone_canonical.clone(),
        recipient_label: recipient_trimmed,
        edit_mode: req.edit_mode,
        expiry_days: req.expiry_days,
        ai: ai_disclosure,
    }) {
        Ok(prepared) => prepared,
        Err(err) => {
            rollback_clone(&clone_meta.id);
            return Ok(drop_error_response(err));
        }
    };

    let remote_req = crate::store_client::CreateDropRequest {
        drop_id: prepared.record.drop_id.clone(),
        unlock_verifier_hash: prepared.unlock_verifier_hash.clone(),
        outbound_b64: prepared.outbound_b64.clone(),
        expires_ms: prepared.record.expires_ms,
        ai: ai_lease,
    };

    if let Err(err) = client.create_drop(&store_fp, &remote_req).await {
        let _ = ctx.drops.remove_local_drop(&prepared.record.drop_id);
        rollback_clone(&clone_meta.id);
        return Ok(drop_store_error_response(err));
    }

    // Store accepted the drop: freeze Version 0 on the clone and lock it until returned or revoked.
    freeze_publication(&ctx, &clone_meta.id, &clone_canonical)?;
    let waiting_meta = ctx.store.set_waiting_drop(
        &clone_meta.id,
        Some(crate::document_store::model::DocumentDropWait {
            drop_id: prepared.record.drop_id.clone(),
            recipient_label: prepared.record.recipient_label.clone(),
            sent_at: prepared.record.created_at.clone(),
            edit_mode: match prepared.record.edit_mode {
                papyrus_core::drops::DropEditMode::FillOpenParts => "fill_open_parts".to_string(),
                papyrus_core::drops::DropEditMode::FullEdit => "full_edit".to_string(),
            },
            expires_ms: prepared.record.expires_ms,
        }),
    )?;
    ctx.document_search.schedule_upsert(waiting_meta.id.clone());

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "drop": prepared.record,
            "cloned_document": waiting_meta,
            "source_version": source_version,
            "drop_url": prepared.drop_url,
            "unlock_code": prepared.unlock_code,
            "email_link_draft": prepared.email_link_draft,
            "email_code_draft": prepared.email_code_draft,
        })),
    )
        .into_response())
}

async fn list_drops_route(State(state): State<AppState>) -> Response {
    let ctx = state.identities.current();
    let fp = ctx.identity.fingerprint();
    let ai_models = configured_drop_ai_models(&state);
    let mut store_connected = false;
    let mut store_error: Option<String> = None;

    let drops = match store_client() {
        Ok(client) => {
            if let Some(store_fp) = resolve_drop_store_fingerprint(&client, &fp) {
                store_connected = true;
                match client.list_drops(&store_fp).await {
                    Ok(remote) => {
                        let updates: Vec<crate::drops::RemoteDropUpdate> = remote
                            .into_iter()
                            .map(|r| crate::drops::RemoteDropUpdate {
                                drop_id: r.drop_id,
                                status: r.status,
                                ai_turns_used: r.ai_turns_used,
                            })
                            .collect();
                        let _ = ctx.drops.reconcile_remote_statuses(&updates);
                    }
                    Err(err)
                        if matches!(
                            err.code.as_str(),
                            "vault_not_open" | "vault_missing" | "unauthorized" | "not_connected"
                        ) =>
                    {
                        store_connected = false;
                        store_error = Some(err.code);
                    }
                    Err(_) => {}
                }
            } else {
                store_error = Some("vault_required".to_string());
            }
            ctx.drops.list()
        }
        Err(_) => {
            store_error = Some("vault_required".to_string());
            ctx.drops.list()
        }
    };

    let sender_name = active_sender_display_name(&state, &fp);

    match drops {
        Ok(list) => {
            for rec in &list {
                if matches!(
                    rec.status,
                    crate::drops::DropStatus::Expired
                        | crate::drops::DropStatus::Revoked
                        | crate::drops::DropStatus::Locked
                ) {
                    unlock_waiting_clone_for_drop(&ctx, &rec.document_id, &rec.drop_id);
                }
            }
            Json(json!({
                "drops": list,
                "store_connected": store_connected,
                "store_error": store_error,
                "sender_name": sender_name,
                "web_origin": crate::drops::web_origin(),
                "ai_models": ai_models,
            }))
            .into_response()
        }
        Err(err) => drop_error_response(err),
    }
}

async fn poll_drops_route(State(state): State<AppState>) -> Result<Response, ApiError> {
    let ctx = state.sensitive_identity().await?;
    let fp = ctx.identity.fingerprint();
    let client = match store_client() {
        Ok(client) => client,
        Err(resp) => return Ok(*resp),
    };
    let store_fp = resolve_drop_store_fingerprint(&client, &fp).unwrap_or_else(|| fp.clone());
    let remote = match client.list_drops(&store_fp).await {
        Ok(items) => items,
        Err(err) => return Ok(drop_store_error_response(err)),
    };
    let updates: Vec<crate::drops::RemoteDropUpdate> = remote
        .into_iter()
        .map(|r| crate::drops::RemoteDropUpdate {
            drop_id: r.drop_id,
            status: r.status,
            ai_turns_used: r.ai_turns_used,
        })
        .collect();
    let reconciled = match ctx.drops.reconcile_remote_statuses(&updates) {
        Ok(list) => list,
        Err(err) => return Ok(drop_error_response(err)),
    };
    for rec in &reconciled {
        if matches!(
            rec.status,
            crate::drops::DropStatus::Expired
                | crate::drops::DropStatus::Revoked
                | crate::drops::DropStatus::Locked
        ) {
            unlock_waiting_clone_for_drop(&ctx, &rec.document_id, &rec.drop_id);
        }
    }
    let fallback_peer_store;
    let peer_store = match ctx.p2p.as_ref() {
        Some(p2p) => p2p.store(),
        None => {
            fallback_peer_store = crate::p2p::PeerStore::new(ctx.profile_dir.clone())
                .map_err(ApiError::P2p)?;
            &fallback_peer_store
        }
    };

    let mut picked_up = Vec::new();
    for rec in &reconciled {
        if rec.status != crate::drops::DropStatus::Returned {
            continue;
        }
        let envelope_bytes = match client.fetch_drop_return(&store_fp, &rec.drop_id).await {
            Ok(bytes) => bytes,
            Err(err) => return Ok(drop_store_error_response(err)),
        };
        let receipt = match ctx
            .drops
            .process_return_ciphertext(&rec.drop_id, &envelope_bytes)
        {
            Ok(r) => r,
            Err(err) => return Ok(drop_error_response(err)),
        };

        let mut target_document_id: Option<String> = None;
        let mut upgraded_version: Option<u64> = None;
        if let Ok(existing_meta) = ctx.store.read_meta(&rec.document_id) {
            if !existing_meta.immutable {
                let mut ops: Vec<crate::document_state::StateOperation> = Vec::new();
                for key in &receipt.deleted {
                    let path: Vec<String> = key
                        .split('.')
                        .filter(|seg| !seg.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !path.is_empty() {
                        ops.push(crate::document_state::StateOperation::Delete { path });
                    }
                }
                for (key, val) in &receipt.state {
                    let path: Vec<String> = key
                        .split('.')
                        .filter(|seg| !seg.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !path.is_empty() {
                        ops.push(crate::document_state::StateOperation::Set {
                            path,
                            value: val.clone(),
                        });
                    }
                }
                let css = match state.designs.css(&existing_meta.design) {
                    Ok(c) => c,
                    Err(_) => state.designs.css(state.designs.default_design())?,
                };
                let full_edit_body = if receipt.edit_mode == papyrus_core::drops::DropEditMode::FullEdit {
                    Some(receipt.body_html.as_str())
                } else {
                    None
                };
                ctx.store.apply_drop_return(
                    &rec.document_id,
                    full_edit_body,
                    &receipt.text,
                    &ops,
                    css,
                    crate::document_store::model::DocumentDropReturn {
                        drop_id: receipt.drop_id.clone(),
                        recipient_label: receipt.recipient_label.clone(),
                        returned_at: receipt.returned_at.clone(),
                        note: receipt.note.clone(),
                        entries_count: receipt.entry_count,
                        dismissed: false,
                    },
                )?;
                let upgraded_standalone = standalone_for_delivery(&state, &ctx.store, &rec.document_id)?;
                let upgraded_canonical = ctx
                    .sources
                    .canonical_with_references(&rec.document_id, &upgraded_standalone)?;
                let frozen = freeze_publication(&ctx, &rec.document_id, &upgraded_canonical)?;
                let ver = ctx
                    .ledger
                    .version_for_entry(&frozen.entry)
                    .map_err(ApiError::Ledger)?;
                ctx.document_search.schedule_upsert(rec.document_id.clone());
                target_document_id = Some(rec.document_id.clone());
                upgraded_version = Some(ver);
            }
        }

        let artifact = peer_store
            .receive_drop_return(&receipt, &fp, target_document_id, upgraded_version)
            .map_err(ApiError::P2p)?;
        if let Err(err) = ctx.drops.mark_picked_up(&rec.drop_id, &artifact.name) {
            return Ok(drop_error_response(err));
        }
        // Purge remote drop ciphertext and metadata immediately after confirmation.
        let _ = client.delete_drop(&store_fp, &rec.drop_id).await;
        picked_up.push(artifact);
    }

    let final_drops = ctx.drops.list().map_err(|err| {
        ApiError::BadRequest(err.to_string())
    })?;
    Ok(Json(json!({
        "picked_up": picked_up,
        "drops": final_drops,
    }))
    .into_response())
}

async fn dismiss_drop_return_route(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let updated = ctx.store.dismiss_drop_return_notice(&id)?;
    Ok(Json(updated).into_response())
}

async fn revoke_drop_route(
    State(state): State<AppState>,
    Path(drop_id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.sensitive_identity().await?;
    let fp = ctx.identity.fingerprint();
    if let Ok(client) = store_client() {
        let store_fp = resolve_drop_store_fingerprint(&client, &fp).unwrap_or(fp);
        match client.revoke_drop(&store_fp, &drop_id).await {
            Ok(()) => {}
            Err(err)
                if matches!(
                    err.code.as_str(),
                    "drop_not_found" | "drop_revoked" | "drop_expired" | "not_connected"
                ) => {}
            Err(err) => return Ok(drop_store_error_response(err)),
        }
    }
    match ctx.drops.mark_revoked(&drop_id) {
        Ok(record) => {
            unlock_waiting_clone_for_drop(&ctx, &record.document_id, &record.drop_id);
            Ok(Json(json!({ "drop": record })).into_response())
        }
        Err(err) => Ok(drop_error_response(err)),
    }
}

async fn open_drop_email_draft_route(
    State(_state): State<AppState>,
    Path(_drop_id): Path<String>,
    Json(req): Json<OpenDropEmailDraftRequest>,
) -> Response {
    let subject = req.subject.trim();
    let body = req.body.trim();
    if subject.is_empty() || body.is_empty() || subject.len() > 512 || body.len() > 32768 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "Email draft subject and body are required." })),
        )
            .into_response();
    }
    match crate::share::open_email_draft(subject, body).await {
        Ok(crate::share::Opened::Mail(name)) => Json(json!({ "ok": true, "opened": name })).into_response(),
        Err(err) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "mail_draft_failed", "message": err.to_string() })),
        )
            .into_response(),
    }
}
