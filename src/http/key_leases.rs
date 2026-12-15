// Desktop HTTP API routes for peer AI API key lending
// (REQ-PAP-463, SYS-PAP-260, DET-PAP-487, issue #2336).
// Included into src/api.rs alongside http/drops.rs and http/sharing.rs.

pub(crate) fn key_lease_routes() -> Router<AppState> {
    Router::new()
        .route("/key-leases", get(list_key_leases_route).post(create_key_lease_route))
        .route("/key-leases/revoke-all", post(revoke_all_key_leases_route))
        .route("/key-leases/import", post(import_key_lease_route))
        .route("/key-leases/accept", post(accept_key_lease_route))
        .route("/key-leases/sync-received", post(sync_received_key_leases_route))
        .route("/key-leases/{lease_id}/revoke", post(revoke_key_lease_route))
        .route("/key-leases/{lease_id}/top-up", post(top_up_key_lease_route))
        .route("/key-leases/{lease_id}", delete(delete_key_lease_route))
        .route(
            "/key-leases/borrowed/{lease_id}/confirm",
            post(confirm_borrowed_key_lease_route),
        )
        .route(
            "/key-leases/borrowed/{lease_id}",
            delete(delete_borrowed_key_lease_route),
        )
}

pub fn sync_active_borrowed_leases(state: &AppState) {
    let runtime = state.identity_runtime();
    let leases = runtime.key_leases.list_borrowed().unwrap_or_default();
    let test_key = crate::store_client::shared().and_then(|c| c.test_key().map(str::to_owned));
    state.models.sync_borrowed_leases(
        &leases,
        runtime.identity.clone(),
        runtime.key_leases.clone(),
        test_key,
    );
}

fn resolve_key_lease_store_fingerprint(
    client: &crate::store_client::StoreClient,
    current_fp: &str,
) -> Option<String> {
    if let Some(vault_fp) =
        crate::library_vault::service::get().and_then(|svc| svc.active_vault_fingerprint())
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

fn key_lease_error_response(err: crate::key_leases::KeyLeaseError) -> Response {
    let status = match &err {
        crate::key_leases::KeyLeaseError::InvalidInput(_)
        | crate::key_leases::KeyLeaseError::SignatureInvalid(_)
        | crate::key_leases::KeyLeaseError::Crypto(_) => StatusCode::BAD_REQUEST,
        crate::key_leases::KeyLeaseError::PolicyViolation(_) => StatusCode::UNPROCESSABLE_ENTITY,
        crate::key_leases::KeyLeaseError::NotFound(_) => StatusCode::NOT_FOUND,
        crate::key_leases::KeyLeaseError::Io(_) | crate::key_leases::KeyLeaseError::Json(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    (
        status,
        Json(json!({ "error": "key_lease_error", "message": err.to_string() })),
    )
        .into_response()
}

fn key_lease_store_error_response(error: crate::store_client::StoreError) -> Response {
    let status = match error.code.as_str() {
        "lease_not_found" | "not_found" | "vault_missing" => StatusCode::NOT_FOUND,
        "lease_exists" => StatusCode::CONFLICT,
        "lease_revoked" | "lease_expired" => StatusCode::GONE,
        "vault_not_open" | "ai_provider_forbidden" | "ai_model_mismatch"
        | "ai_capability_forbidden" | "insufficient_scope" => StatusCode::FORBIDDEN,
        "ai_allowance_exhausted" | "lease_exhausted" => StatusCode::TOO_MANY_REQUESTS,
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

fn key_lease_secret_account(provider: &str) -> Option<&'static str> {
    let clean = provider.trim().to_ascii_lowercase();
    let mapped = match clean.as_str() {
        "google" => "gemini",
        "openai-compatible" => "openai",
        other => other,
    };
    crate::secrets::account(mapped)
}

fn eligible_providers_for_lending(prefs: &crate::ui_preferences::UiPreferenceStore) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for (provider, account) in crate::secrets::PROVIDER_KEYS {
        if crate::secrets::get(account).is_some() {
            let selected_opt = crate::llm::endpoints::selected_option(prefs, provider);
            let default_endpoint = selected_opt
                .and_then(|opt| crate::key_leases::endpoint_for_region_option(provider, opt))
                .or_else(|| {
                    crate::key_leases::default_endpoint_for_provider(provider).map(str::to_owned)
                })
                .unwrap_or_else(|| "https://api.openai.com/v1/chat/completions".to_string());
            let default_region = selected_opt.map(|opt| opt.id).unwrap_or("global");
            let default_inference_geo = selected_opt.and_then(|opt| opt.inference_geo);
            let endpoint_options: Vec<serde_json::Value> =
                crate::llm::endpoints::options_for(provider)
                    .iter()
                    .filter_map(|opt| {
                        let endpoint = crate::key_leases::endpoint_for_region_option(provider, opt)?;
                        let host = reqwest::Url::parse(opt.base_url)
                            .ok()
                            .and_then(|u| u.host_str().map(str::to_owned))
                            .unwrap_or_default();
                        Some(json!({
                            "id": opt.id,
                            "label": opt.label,
                            "endpoint": endpoint,
                            "host": host,
                            "inference_geo": opt.inference_geo,
                        }))
                    })
                    .collect();
            out.push(json!({
                "provider": provider,
                "label": crate::model_selection::providers::display_name(provider),
                "default_endpoint": default_endpoint,
                "default_region": default_region,
                "default_inference_geo": default_inference_geo,
                "endpoint_options": endpoint_options,
                "default_model": default_model_for_provider(provider),
            }));
        }
    }
    out.push(json!({
        "provider": "openai-compatible",
        "label": "Custom OpenAI-compatible",
        "default_endpoint": "",
        "default_region": "custom",
        "default_inference_geo": serde_json::Value::Null,
        "endpoint_options": [],
        "default_model": "",
    }));
    out
}

fn eligible_peers_for_lending(
    ctx: &crate::identities::IdentityRuntime,
) -> Vec<serde_json::Value> {
    let Some(p2p) = ctx.p2p.as_ref() else {
        return Vec::new();
    };
    let peers = match p2p.store().list_peers() {
        Ok(peers) => peers,
        Err(_) => return Vec::new(),
    };
    let blocked: std::collections::HashSet<String> = p2p
        .store()
        .list_blocked()
        .unwrap_or_default()
        .into_iter()
        .map(|b| b.identity)
        .collect();
    peers
        .into_iter()
        .filter(|peer| !blocked.contains(&peer.identity))
        .map(|peer| {
            json!({
                "fingerprint": peer.identity,
                "name": peer.label,
            })
        })
        .collect()
}

async fn notify_or_queue_key_lease_revoke(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    lease_id: &str,
    borrower_fp: &str,
    borrower_name: &str,
    revoked_ms: u64,
) {
    let _ = ctx
        .deliveries
        .cancel_key_lease_offer(lease_id, Some(&crate::store::now_rfc3339()));
    let Some(p2p) = ctx.p2p.as_ref() else {
        return;
    };
    let p2p = std::sync::Arc::clone(p2p);
    let deliveries = ctx.deliveries.clone();
    let state = state.clone();
    let owner_fp = ctx.fingerprint.clone();
    let fp = borrower_fp.to_string();
    let label = borrower_name.to_string();
    let id = lease_id.to_string();
    tokio::spawn(async move {
        if p2p
            .send_key_lease_message(
                &fp,
                &crate::peer_transport::protocol::KeyLeasePeerMessage::Revoked {
                    lease_id: id.clone(),
                    revoked_ms,
                },
            )
            .await
            .is_err()
        {
            let now_stamp = crate::store::now_rfc3339();
            let job = crate::deliveries::new_job(
                crate::deliveries::DeliveryKind::KeyLeaseRevoke,
                &fp,
                &label,
                crate::deliveries::DeliveryPayload::KeyLeaseRevoke {
                    lease_id: id,
                    revoked_ms,
                },
                &now_stamp,
            );
            if deliveries.enqueue(job).is_ok() {
                spawn_delivery_pump(&state, &owner_fp);
            }
        }
    });
}

pub(crate) async fn revoke_lent_keys_matching(
    state: &AppState,
    provider_filter: Option<&str>,
    borrower_filter: Option<&str>,
) {
    let ctx = state.identity_runtime();
    let active_lent: Vec<_> = ctx
        .key_leases
        .list_lent()
        .unwrap_or_default()
        .into_iter()
        .filter(|l| l.status == crate::key_leases::KeyLeaseStatus::Active)
        .filter(|l| {
            provider_filter.is_none_or(|p| l.provider.eq_ignore_ascii_case(p))
                && borrower_filter.is_none_or(|b| l.borrower_fingerprint.eq_ignore_ascii_case(b))
        })
        .collect();
    if active_lent.is_empty() {
        return;
    }
    let now = crate::key_leases::now_ms();
    if let Some(client) = crate::store_client::shared() {
        if let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) {
            let req = crate::store_client::RevokeAllKeyLeasesRequest {
                provider: provider_filter.map(|p| p.trim().to_ascii_lowercase()),
                borrower_fingerprint: borrower_filter.map(|b| b.trim().to_ascii_lowercase()),
            };
            let _ = client.revoke_all_key_leases(&store_fp, &req).await;
        }
    }
    for lease in active_lent {
        let _ = ctx.key_leases.update_lent_from_remote(
            &lease.lease_id,
            crate::key_leases::KeyLeaseStatus::Revoked,
            lease.turns_used,
            lease.max_turns,
            lease.input_tokens,
            lease.output_tokens,
            lease.total_tokens,
            lease.expires_ms,
            lease.last_used_ms,
            Some(now),
        );
        notify_or_queue_key_lease_revoke(
            state,
            &ctx,
            &lease.lease_id,
            &lease.borrower_fingerprint,
            &lease.borrower_name,
            now,
        )
        .await;
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateKeyLeaseBody {
    borrower_fingerprint: String,
    provider: String,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    custom_endpoint: bool,
    #[serde(default)]
    custom_endpoint_confirmed: bool,
    #[serde(default)]
    inference_geo: Option<String>,
    allowed_models: Vec<String>,
    #[serde(default = "default_lease_turns")]
    max_turns: u32,
    #[serde(default = "default_lease_expiry_days")]
    expiry_days: u32,
    #[serde(default)]
    allow_web_search: bool,
    #[serde(default)]
    allow_file_uploads: bool,
    #[serde(default)]
    max_output_tokens: Option<u32>,
    #[serde(default)]
    local_note: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

fn default_lease_turns() -> u32 {
    crate::key_leases::DEFAULT_LEASE_TURNS
}

fn default_lease_expiry_days() -> u32 {
    crate::key_leases::DEFAULT_LEASE_EXPIRY_DAYS
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevokeAllBody {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    borrower_fingerprint: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TopUpBody {
    #[serde(default)]
    add_turns: u32,
    #[serde(default)]
    expiry_days: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportGrantBody {
    grant_token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptGrantBody {
    grant_token: String,
    #[serde(default)]
    disclosure_acknowledged: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBorrowedBody {
    #[serde(default)]
    disclosure_acknowledged: bool,
}

async fn list_key_leases_route(State(state): State<AppState>) -> Response {
    let ctx = state.identity_runtime();
    let mut store_connected = false;
    let mut store_error: Option<serde_json::Value> = None;

    if let Some(client) = crate::store_client::shared() {
        if let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) {
            match client.list_key_leases(&store_fp).await {
                Ok(remote_list) => {
                    store_connected = true;
                    for item in remote_list {
                        let _ = ctx.key_leases.update_lent_from_remote(
                            &item.lease_id,
                            crate::key_leases::KeyLeaseStatus::from_store_str(&item.status),
                            item.turns_used,
                            item.max_turns,
                            item.input_tokens,
                            item.output_tokens,
                            item.total_tokens,
                            item.expires_ms,
                            item.last_used_ms,
                            item.revoked_ms,
                        );
                    }
                }
                Err(err) => {
                    store_error = Some(json!({ "code": err.code, "message": err.message }));
                }
            }
        } else {
            store_error = Some(json!({
                "code": "not_connected",
                "message": "Connect this identity or Library Vault to the Papyrus Store to lend keys."
            }));
        }
        for borrowed in ctx.key_leases.list_borrowed().unwrap_or_default() {
            if borrowed.status == crate::key_leases::KeyLeaseStatus::Active {
                let remote_client =
                    crate::store_client::StoreClient::with_origin(&borrowed.store_origin)
                        .with_test_key(client.test_key().map(str::to_owned));
                if let Ok(info) = remote_client.key_lease_info(&borrowed.lease_id).await {
                    let st = crate::key_leases::KeyLeaseStatus::from_store_str(&info.status);
                    let _ = ctx.key_leases.update_borrowed_turns_and_tokens(
                        &borrowed.lease_id,
                        info.turns_used,
                        Some(st),
                        Some(info.input_tokens),
                        Some(info.output_tokens),
                        Some(info.total_tokens),
                    );
                }
            }
        }
    }

    if ctx.deliveries.has_unsettled().unwrap_or(false) {
        spawn_delivery_pump(&state, &ctx.fingerprint);
    }

    sync_active_borrowed_leases(&state);
    let lent = ctx.key_leases.list_lent().unwrap_or_default();
    let per_borrower_totals = crate::key_leases::aggregate_per_borrower_totals(&lent);
    let all_borrowed = ctx.key_leases.list_borrowed_sanitized().unwrap_or_default();
    let (borrowed, pending_borrowed): (Vec<_>, Vec<_>) = all_borrowed
        .into_iter()
        .partition(|b| b.disclosure_acknowledged);

    Json(json!({
        "lent": lent,
        "per_borrower_totals": per_borrower_totals,
        "borrowed": borrowed,
        "pending_borrowed": pending_borrowed,
        "eligible_providers": eligible_providers_for_lending(&state.identities.ui_preferences),
        "eligible_peers": eligible_peers_for_lending(&ctx),
        "store_connected": store_connected,
        "store_error": store_error,
    }))
    .into_response()
}

async fn create_key_lease_route(
    State(state): State<AppState>,
    Json(body): Json<CreateKeyLeaseBody>,
) -> Response {
    let ctx = state.identity_runtime();
    let borrower_fp = body.borrower_fingerprint.trim().to_ascii_lowercase();
    if !crate::key_leases::is_fingerprint(&borrower_fp)
        || borrower_fp.eq_ignore_ascii_case(&ctx.fingerprint)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "Select a verified peer to lend this key to." })),
        )
            .into_response();
    }

    let Some(p2p) = ctx.p2p.as_ref() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "p2p_unavailable", "message": "People connections are unavailable." })),
        )
            .into_response();
    };
    let peers = p2p.store().list_peers().unwrap_or_default();
    let blocked = p2p.store().list_blocked().unwrap_or_default();
    let Some(peer_info) = peers
        .into_iter()
        .find(|p| p.identity.eq_ignore_ascii_case(&borrower_fp))
    else {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "peer_not_found", "message": "Only connected/saved peers in People can borrow an AI key." })),
        )
            .into_response();
    };
    if blocked
        .iter()
        .any(|b| b.identity.eq_ignore_ascii_case(&borrower_fp))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "peer_blocked", "message": "Cannot lend an AI key to a blocked peer." })),
        )
            .into_response();
    }

    if body.max_turns == 0 || body.max_turns > crate::key_leases::MAX_LEASE_TURNS {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "Turn allowance must be between 1 and 1000." })),
        )
            .into_response();
    }
    if body.expiry_days == 0 || body.expiry_days > crate::key_leases::MAX_LEASE_EXPIRY_DAYS {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "Expiry must be between 1 and 90 days." })),
        )
            .into_response();
    }
    let allowed_models: Vec<String> = body
        .allowed_models
        .iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    if allowed_models.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "bad_request", "message": "Choose at least one allowed model." })),
        )
            .into_response();
    }
    if body.custom_endpoint && !body.custom_endpoint_confirmed {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "custom_endpoint_unconfirmed",
                "message": "Confirm the custom destination hostname before lending your key."
            })),
        )
            .into_response();
    }

    let explicit_endpoint = body
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (pref_endpoint, pref_geo) = if !body.custom_endpoint && explicit_endpoint.is_none() {
        crate::llm::endpoints::drop_lease_endpoint(
            &body.provider,
            &state.identities.ui_preferences,
        )
    } else {
        (None, None)
    };
    let effective_endpoint = explicit_endpoint.clone().or(pref_endpoint);

    let validated = match crate::key_leases::validate_endpoint_url(
        &body.provider,
        effective_endpoint.as_deref(),
        body.custom_endpoint,
        crate::key_leases::allow_loopback_endpoint_for_tests(),
    ) {
        Ok(v) => v,
        Err(err) => return key_lease_error_response(err),
    };
    let raw_geo = if body.inference_geo.is_some() {
        body.inference_geo.clone()
    } else if explicit_endpoint.is_none() && !body.custom_endpoint {
        pref_geo
    } else {
        None
    };
    let inference_geo = match crate::key_leases::validate_inference_geo(
        &validated.provider,
        raw_geo.as_deref(),
    ) {
        Ok(geo) => geo,
        Err(err) => return key_lease_error_response(err),
    };

    let raw_api_key = if let Some(explicit) = body.api_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !body.custom_endpoint {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "bad_request", "message": "Built-in providers use your configured Keychain key." })),
            )
                .into_response();
        }
        explicit.to_string()
    } else {
        let Some(account) = key_lease_secret_account(&validated.provider) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "ai_provider_forbidden", "message": "Unsupported AI provider." })),
            )
                .into_response();
        };
        let Some(secret) = crate::secrets::get(account) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "missing_api_key", "message": format!("No API key is configured for {}.", validated.provider) })),
            )
                .into_response();
        };
        secret
    };

    let lender_name = state
        .identities
        .list()
        .into_iter()
        .find(|p| p.fingerprint == ctx.fingerprint)
        .map(|p| p.display_name)
        .unwrap_or_default();
    if !crate::drops::is_valid_sender_display_name(&lender_name, &ctx.fingerprint) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "missing_sender_name",
                "message": "Give this identity a display name in People before lending a key."
            })),
        )
            .into_response();
    }

    let Some(client) = crate::store_client::shared() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "store_unavailable", "message": "Papyrus Store client is unavailable." })),
        )
            .into_response();
    };
    let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "not_connected", "message": "Connect this identity or Library Vault to the Papyrus Store first." })),
        )
            .into_response();
    };

    let borrower_xwing_pk = match peer_info
        .xwing_public_key_b64u
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(pk) => pk.to_string(),
        None => match p2p.fetch_peer_xwing_public_key(&borrower_fp).await {
            Ok(pk) => pk,
            Err(_) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": "peer_xwing_key_unavailable",
                        "message": "Cannot seal this AI key with post-quantum X-Wing encryption yet because this peer's verified post-quantum public key has not been exchanged. Connect while the peer is online or reconnect in People and try again."
                    })),
                )
                    .into_response();
            }
        },
    };

    let lease_id = match crate::key_leases::new_lease_id() {
        Ok(id) => id,
        Err(err) => return key_lease_error_response(err),
    };
    let now = crate::key_leases::now_ms();
    let expires_ms = now + u64::from(body.expiry_days) * 24 * 60 * 60 * 1000;

    let raw_api_key = zeroize::Zeroizing::new(raw_api_key);
    let split = match crate::key_leases::create_split_and_sealed_grant(
        &ctx.identity,
        &lease_id,
        &lender_name,
        &borrower_fp,
        &borrower_xwing_pk,
        &validated.provider,
        &validated.endpoint,
        validated.custom_endpoint,
        inference_geo.clone(),
        allowed_models.clone(),
        body.max_turns,
        body.allow_web_search,
        body.allow_file_uploads,
        body.max_output_tokens,
        expires_ms,
        client.origin(),
        raw_api_key.as_str(),
    ) {
        Ok(created) => created,
        Err(err) => return key_lease_error_response(err),
    };
    drop(raw_api_key);

    let remote_req = crate::store_client::CreateKeyLeaseRequest {
        lease_id: lease_id.clone(),
        borrower_fingerprint: borrower_fp.clone(),
        provider: validated.provider.clone(),
        endpoint: validated.endpoint.clone(),
        custom_endpoint: validated.custom_endpoint,
        inference_geo: inference_geo.clone(),
        allowed_models: allowed_models.clone(),
        share_cloud_b64: split.share_cloud_b64.as_str().to_string(),
        max_turns: body.max_turns,
        allow_web_search: body.allow_web_search,
        allow_file_uploads: body.allow_file_uploads,
        max_output_tokens: body.max_output_tokens,
        lender_name: lender_name.clone(),
        expires_ms,
    };

    let created = match client.create_key_lease(&store_fp, &remote_req).await {
        Ok(info) => info,
        Err(err) => return key_lease_store_error_response(err),
    };

    let grant_token = split.grant_token;
    let delivered_p2p = p2p
        .send_key_lease_message(
            &borrower_fp,
            &crate::peer_transport::protocol::KeyLeasePeerMessage::Offer {
                grant_token: grant_token.clone(),
            },
        )
        .await
        .is_ok();
    let mut queued_p2p = false;
    let delivery_status = if delivered_p2p {
        "delivered_p2p".to_string()
    } else {
        let now_stamp = crate::store::now_rfc3339();
        let job = crate::deliveries::new_job(
            crate::deliveries::DeliveryKind::KeyLeaseOffer,
            &borrower_fp,
            &peer_info.label,
            crate::deliveries::DeliveryPayload::KeyLeaseOffer {
                lease_id: created.lease_id.clone(),
                grant_token: grant_token.clone(),
            },
            &now_stamp,
        );
        if ctx.deliveries.enqueue(job).is_ok() {
            queued_p2p = true;
            "queued_p2p".to_string()
        } else {
            "offline_grant".to_string()
        }
    };

    let local_note = body
        .local_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(280).collect::<String>());

    let record = crate::key_leases::LentKeyLease {
        lease_id: created.lease_id.clone(),
        lender_fingerprint: ctx.fingerprint.clone(),
        lender_name,
        borrower_fingerprint: borrower_fp,
        borrower_name: peer_info.label,
        provider: validated.provider,
        endpoint: validated.endpoint,
        endpoint_host: validated.host,
        custom_endpoint: validated.custom_endpoint,
        inference_geo,
        allowed_models,
        max_turns: created.max_turns,
        turns_used: created.turns_used,
        input_tokens: created.input_tokens,
        output_tokens: created.output_tokens,
        total_tokens: created.total_tokens,
        allow_web_search: created.allow_web_search,
        allow_file_uploads: created.allow_file_uploads,
        max_output_tokens: (created.max_output_tokens > 0).then_some(created.max_output_tokens),
        status: crate::key_leases::KeyLeaseStatus::Active,
        created_ms: created.created_ms,
        expires_ms: created.expires_ms,
        last_used_ms: None,
        revoked_ms: None,
        delivery_status: Some(delivery_status.clone()),
        local_note,
        grant_token: Some(grant_token.clone()),
    };
    if let Err(err) = ctx.key_leases.upsert_lent(record.clone()) {
        return key_lease_error_response(err);
    }
    if queued_p2p {
        spawn_delivery_pump(&state, &ctx.fingerprint);
    }

    (
        StatusCode::CREATED,
        Json(json!({
            "lease": record,
            "grant_token": grant_token,
            "delivery_status": delivery_status,
        })),
    )
        .into_response()
}

async fn revoke_key_lease_route(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
) -> Response {
    let ctx = state.identity_runtime();
    let Some(client) = crate::store_client::shared() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "store_unavailable", "message": "Papyrus Store client is unavailable." })),
        )
            .into_response();
    };
    let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "not_connected", "message": "Connect to the Papyrus Store first." })),
        )
            .into_response();
    };
    let info = match client.revoke_key_lease(&store_fp, &lease_id).await {
        Ok(info) => info,
        Err(err) => return key_lease_store_error_response(err),
    };
    let _ = ctx.key_leases.update_lent_from_remote(
        &lease_id,
        crate::key_leases::KeyLeaseStatus::Revoked,
        info.turns_used,
        info.max_turns,
        info.input_tokens,
        info.output_tokens,
        info.total_tokens,
        info.expires_ms,
        info.last_used_ms,
        info.revoked_ms,
    );
    let peer_label = ctx
        .key_leases
        .list_lent()
        .unwrap_or_default()
        .into_iter()
        .find(|l| l.lease_id == lease_id)
        .map(|l| l.borrower_name)
        .unwrap_or_default();
    notify_or_queue_key_lease_revoke(
        &state,
        &ctx,
        &lease_id,
        &info.borrower_fingerprint,
        &peer_label,
        info.revoked_ms.unwrap_or_else(crate::key_leases::now_ms),
    )
    .await;
    Json(json!({ "lease": info })).into_response()
}

async fn revoke_all_key_leases_route(
    State(state): State<AppState>,
    Json(body): Json<RevokeAllBody>,
) -> Response {
    let ctx = state.identity_runtime();
    let Some(client) = crate::store_client::shared() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "store_unavailable", "message": "Papyrus Store client is unavailable." })),
        )
            .into_response();
    };
    let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "not_connected", "message": "Connect to the Papyrus Store first." })),
        )
            .into_response();
    };
    let res = match client
        .revoke_all_key_leases(
            &store_fp,
            &crate::store_client::RevokeAllKeyLeasesRequest {
                provider: body.provider.clone(),
                borrower_fingerprint: body.borrower_fingerprint.clone(),
            },
        )
        .await
    {
        Ok(r) => r,
        Err(err) => return key_lease_store_error_response(err),
    };
    let now = crate::key_leases::now_ms();
    for id in &res.lease_ids {
        if let Some(existing) = ctx
            .key_leases
            .list_lent()
            .unwrap_or_default()
            .into_iter()
            .find(|l| &l.lease_id == id)
        {
            let _ = ctx.key_leases.update_lent_from_remote(
                id,
                crate::key_leases::KeyLeaseStatus::Revoked,
                existing.turns_used,
                existing.max_turns,
                existing.input_tokens,
                existing.output_tokens,
                existing.total_tokens,
                existing.expires_ms,
                existing.last_used_ms,
                Some(now),
            );
            notify_or_queue_key_lease_revoke(
                &state,
                &ctx,
                id,
                &existing.borrower_fingerprint,
                &existing.borrower_name,
                now,
            )
            .await;
        }
    }
    Json(json!(res)).into_response()
}

async fn top_up_key_lease_route(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    Json(body): Json<TopUpBody>,
) -> Response {
    let ctx = state.identity_runtime();
    if ctx
        .key_leases
        .list_lent()
        .unwrap_or_default()
        .into_iter()
        .all(|l| l.lease_id != lease_id)
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "lease_not_found", "message": "Lent key not found." })),
        )
            .into_response();
    }
    let expires_ms = body
        .expiry_days
        .filter(|d| *d >= 1 && *d <= crate::key_leases::MAX_LEASE_EXPIRY_DAYS)
        .map(|d| crate::key_leases::now_ms() + u64::from(d) * 24 * 60 * 60 * 1000);
    let Some(client) = crate::store_client::shared() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "store_unavailable", "message": "Papyrus Store client is unavailable." })),
        )
            .into_response();
    };
    let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "not_connected", "message": "Connect to the Papyrus Store first." })),
        )
            .into_response();
    };
    let info = match client
        .top_up_key_lease(
            &store_fp,
            &lease_id,
            &crate::store_client::TopUpKeyLeaseRequest {
                add_turns: body.add_turns,
                expires_ms,
            },
        )
        .await
    {
        Ok(info) => info,
        Err(err) => return key_lease_store_error_response(err),
    };
    let _ = ctx.key_leases.update_lent_from_remote(
        &lease_id,
        crate::key_leases::KeyLeaseStatus::from_store_str(&info.status),
        info.turns_used,
        info.max_turns,
        info.input_tokens,
        info.output_tokens,
        info.total_tokens,
        info.expires_ms,
        info.last_used_ms,
        info.revoked_ms,
    );
    Json(json!({ "lease": info })).into_response()
}

async fn delete_key_lease_route(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
) -> Response {
    let ctx = state.identity_runtime();
    if let Some(client) = crate::store_client::shared() {
        if let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) {
            if let Err(err) = client.delete_key_lease(&store_fp, &lease_id).await {
                if err.code != "lease_not_found" {
                    return key_lease_store_error_response(err);
                }
            }
        }
    }
    let _ = ctx
        .deliveries
        .cancel_key_lease_offer(&lease_id, Some(&crate::store::now_rfc3339()));
    let _ = ctx.key_leases.delete_lent(&lease_id);
    Json(json!({ "deleted": true, "lease_id": lease_id })).into_response()
}

async fn import_key_lease_route(
    State(state): State<AppState>,
    Json(body): Json<ImportGrantBody>,
) -> Response {
    let ctx = state.identity_runtime();
    let payload = match crate::key_leases::verify_key_lease_grant(
        &body.grant_token,
        &ctx.fingerprint,
        crate::key_leases::allow_loopback_endpoint_for_tests(),
    ) {
        Ok(p) => p,
        Err(err) => return key_lease_error_response(err),
    };
    let host = reqwest::Url::parse(&payload.endpoint)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let test_key = crate::store_client::shared().and_then(|c| c.test_key().map(str::to_owned));
    let remote = crate::store_client::StoreClient::with_origin(&payload.store_origin)
        .with_test_key(test_key)
        .key_lease_info(&payload.lease_id)
        .await;
    let (status, turns_used, max_turns, expires_ms) = match remote {
        Ok(info) => (
            crate::key_leases::KeyLeaseStatus::from_store_str(&info.status),
            info.turns_used,
            info.max_turns,
            info.expires_ms,
        ),
        Err(err) => return key_lease_store_error_response(err),
    };
    let endpoint_region = crate::key_leases::endpoint_region_label(
        &payload.provider,
        &payload.endpoint,
        payload.inference_geo.as_deref(),
    );
    Json(json!({
        "preview": {
            "lease_id": payload.lease_id,
            "lender_fingerprint": payload.lender_fingerprint,
            "lender_name": payload.lender_name,
            "provider": payload.provider,
            "endpoint_host": host,
            "custom_endpoint": payload.custom_endpoint,
            "inference_geo": payload.inference_geo,
            "endpoint_region": endpoint_region,
            "allowed_models": payload.allowed_models,
            "max_turns": max_turns,
            "turns_used": turns_used,
            "turns_remaining": max_turns.saturating_sub(turns_used),
            "allow_web_search": payload.allow_web_search,
            "allow_file_uploads": payload.allow_file_uploads,
            "expires_ms": expires_ms,
            "status": status,
        }
    }))
    .into_response()
}

async fn accept_key_lease_route(
    State(state): State<AppState>,
    Json(body): Json<AcceptGrantBody>,
) -> Response {
    if !body.disclosure_acknowledged {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "disclosure_required",
                "message": "Acknowledge the lender and endpoint disclosure before accepting this lent key."
            })),
        )
            .into_response();
    }
    let ctx = state.identity_runtime();
    let (payload, share_p2p) = match crate::key_leases::unseal_grant_for_identity(
        &body.grant_token,
        &ctx.identity.secret_seed(),
        &ctx.fingerprint,
        crate::key_leases::allow_loopback_endpoint_for_tests(),
    ) {
        Ok(p) => p,
        Err(err) => return key_lease_error_response(err),
    };
    let host = reqwest::Url::parse(&payload.endpoint)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let test_key = crate::store_client::shared().and_then(|c| c.test_key().map(str::to_owned));
    let info = match crate::store_client::StoreClient::with_origin(&payload.store_origin)
        .with_test_key(test_key)
        .key_lease_info(&payload.lease_id)
        .await
    {
        Ok(info) => info,
        Err(err) => return key_lease_store_error_response(err),
    };
    let status = crate::key_leases::KeyLeaseStatus::from_store_str(&info.status);
    if status != crate::key_leases::KeyLeaseStatus::Active {
        return (
            StatusCode::GONE,
            Json(json!({ "error": "lease_inactive", "message": "This lent key is no longer active." })),
        )
            .into_response();
    }
    let record = crate::key_leases::BorrowedKeyLease {
        lease_id: payload.lease_id,
        lender_fingerprint: payload.lender_fingerprint,
        lender_name: payload.lender_name,
        borrower_fingerprint: ctx.fingerprint.clone(),
        provider: payload.provider,
        endpoint: payload.endpoint,
        endpoint_host: host,
        custom_endpoint: payload.custom_endpoint,
        inference_geo: payload.inference_geo,
        allowed_models: payload.allowed_models,
        max_turns: info.max_turns,
        turns_used: info.turns_used,
        input_tokens: info.input_tokens,
        output_tokens: info.output_tokens,
        total_tokens: info.total_tokens,
        allow_web_search: info.allow_web_search,
        allow_file_uploads: info.allow_file_uploads,
        max_output_tokens: (info.max_output_tokens > 0).then_some(info.max_output_tokens),
        status,
        accepted_at_ms: crate::key_leases::now_ms(),
        expires_ms: info.expires_ms,
        store_origin: payload.store_origin,
        disclosure_acknowledged: true,
        share_p2p: Some(share_p2p),
        received_via_p2p: false,
    };
    let sanitized = record.sanitized();
    if let Err(err) = ctx.key_leases.upsert_borrowed(record) {
        return key_lease_error_response(err);
    }
    if ctx.deliveries.has_unsettled().unwrap_or(false) {
        spawn_delivery_pump(&state, &ctx.fingerprint);
    }

    sync_active_borrowed_leases(&state);
    (StatusCode::CREATED, Json(json!({ "lease": sanitized }))).into_response()
}

async fn confirm_borrowed_key_lease_route(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
    Json(body): Json<ConfirmBorrowedBody>,
) -> Response {
    if !body.disclosure_acknowledged {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "disclosure_required",
                "message": "Acknowledge the lender and endpoint disclosure before accepting this lent key."
            })),
        )
            .into_response();
    }
    let ctx = state.identity_runtime();
    let Some(existing) = ctx.key_leases.get_borrowed(&lease_id).unwrap_or(None) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "lease_not_found", "message": "Pending lent key not found." })),
        )
            .into_response();
    };
    let test_key = crate::store_client::shared().and_then(|c| c.test_key().map(str::to_owned));
    if let Ok(info) = crate::store_client::StoreClient::with_origin(&existing.store_origin)
        .with_test_key(test_key)
        .key_lease_info(&lease_id)
        .await
    {
        let st = crate::key_leases::KeyLeaseStatus::from_store_str(&info.status);
        let _ = ctx.key_leases.update_borrowed_turns_and_tokens(
            &lease_id,
            info.turns_used,
            Some(st),
            Some(info.input_tokens),
            Some(info.output_tokens),
            Some(info.total_tokens),
        );
        if st != crate::key_leases::KeyLeaseStatus::Active {
            return (
                StatusCode::GONE,
                Json(json!({ "error": "lease_inactive", "message": "This lent key is no longer active." })),
            )
                .into_response();
        }
    }
    match ctx.key_leases.confirm_borrowed_disclosure(&lease_id) {
        Ok(confirmed) => {
            if ctx.deliveries.has_unsettled().unwrap_or(false) {
        spawn_delivery_pump(&state, &ctx.fingerprint);
    }

    sync_active_borrowed_leases(&state);
            Json(json!({ "lease": confirmed.sanitized() })).into_response()
        }
        Err(err) => key_lease_error_response(err),
    }
}

async fn sync_received_key_leases_route(State(state): State<AppState>) -> Response {
    let ctx = state.identity_runtime();
    let Some(client) = crate::store_client::shared() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "store_unavailable", "message": "Papyrus Store client is unavailable." })),
        )
            .into_response();
    };
    let Some(store_fp) = resolve_key_lease_store_fingerprint(&client, &ctx.fingerprint) else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "not_connected", "message": "Connect to the Papyrus Store first." })),
        )
            .into_response();
    };
    match client.list_received_key_leases(&store_fp).await {
        Ok(offers) => Json(json!({ "offers": offers })).into_response(),
        Err(err) => key_lease_store_error_response(err),
    }
}

async fn delete_borrowed_key_lease_route(
    State(state): State<AppState>,
    Path(lease_id): Path<String>,
) -> Response {
    let ctx = state.identity_runtime();
    let removed = ctx.key_leases.delete_borrowed(&lease_id).unwrap_or(false);
    if ctx.deliveries.has_unsettled().unwrap_or(false) {
        spawn_delivery_pump(&state, &ctx.fingerprint);
    }

    sync_active_borrowed_leases(&state);
    Json(json!({ "deleted": removed, "lease_id": lease_id })).into_response()
}
