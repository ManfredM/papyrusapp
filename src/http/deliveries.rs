// Outgoing delivery queue HTTP and worker (SYS-PAP-133, DET-PAP-228/229).

use crate::deliveries::{new_job, DeliveryJob, DeliveryKind, DeliveryPayload, DeliveryState};
use crate::identities::IdentityRuntime;
use crate::p2p::P2pError;
use crate::store::now_rfc3339;

fn delivery_routes() -> Router<AppState> {
    Router::new()
        .route("/deliveries", get(list_deliveries).post(enqueue_delivery))
        .route(
            "/deliveries/retry-unsettled",
            post(retry_unsettled_deliveries),
        )
        .route("/deliveries/{id}/cancel", post(cancel_delivery))
        .route("/deliveries/{id}/retry", post(retry_delivery))
}

pub fn start_delivery_pumps(state: &AppState) {
    for fingerprint in state.identities.delivery_pump_targets() {
        spawn_delivery_pump(state, &fingerprint);
    }
}

pub(crate) fn spawn_delivery_pump(state: &AppState, fingerprint: &str) {
    if !state.identities.claim_delivery_pump(fingerprint) {
        state
            .identities
            .notify_deliveries(fingerprint)
            .notify_waiters();
        return;
    }
    let state = state.clone();
    let fingerprint = fingerprint.to_string();
    let notify = state.identities.notify_deliveries(&fingerprint);
    let signal = notify.clone();
    tokio::spawn(async move {
        loop {
            if let Some(runtime) = state.identities.runtime_for(&fingerprint) {
                let now = now_rfc3339();
                let jobs = runtime.deliveries.eligible(&now).unwrap_or_default();
                let mut started = 0usize;
                for job in jobs.into_iter().take(2) {
                    if runtime
                        .deliveries
                        .transition(&job.id, DeliveryState::Sending, None, Some(&now))
                        .is_err()
                    {
                        continue;
                    }
                    started += 1;
                    let runtime = runtime.clone();
                    let identities = state.identities.clone();
                    let fingerprint = fingerprint.clone();
                    tokio::spawn(async move {
                        let display_name = identities
                            .list()
                            .into_iter()
                            .find(|profile| profile.fingerprint == fingerprint)
                            .map(|profile| profile.display_name)
                            .unwrap_or_default();
                        let outcome = execute_delivery(&runtime, &job, &display_name).await;
                        let stamp = now_rfc3339();
                        let _ = match outcome {
                            ExecuteOutcome::Delivered { detail } => runtime.deliveries.transition(
                                &job.id,
                                DeliveryState::Delivered,
                                detail,
                                Some(&stamp),
                            ),
                            ExecuteOutcome::Retry { detail } => runtime.deliveries.transition(
                                &job.id,
                                DeliveryState::StillTrying,
                                Some(detail),
                                Some(&stamp),
                            ),
                            ExecuteOutcome::Fatal { detail } => runtime.deliveries.transition(
                                &job.id,
                                DeliveryState::CannotComplete,
                                Some(detail),
                                Some(&stamp),
                            ),
                        };
                        identities.notify_deliveries(&fingerprint).notify_waiters();
                        identities.unbind_if_idle(&fingerprint).await;
                    });
                }
                if started == 0 {
                    let wait = runtime
                        .deliveries
                        .list()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|job| job.state.retryable())
                        .filter_map(|job| job.next_attempt_at)
                        .min();
                    if let Some(when) = wait {
                        if let Ok(parsed) = time::OffsetDateTime::parse(
                            &when,
                            &time::format_description::well_known::Rfc3339,
                        ) {
                            let delay = parsed - time::OffsetDateTime::now_utc();
                            if delay.is_positive() {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(
                                        delay.whole_seconds().max(1) as u64
                                    ),
                                    signal.notified(),
                                )
                                .await;
                                continue;
                            }
                        }
                    }
                    signal.notified().await;
                }
            } else {
                signal.notified().await;
            }
        }
    });
    notify.notify_waiters();
}

enum ExecuteOutcome {
    Delivered { detail: Option<String> },
    Retry { detail: String },
    Fatal { detail: String },
}

fn map_p2p(error: P2pError) -> ExecuteOutcome {
    match error {
        P2pError::Network(message) => {
            let (state, detail) = crate::deliveries::classify_network_failure(&message);
            if state == DeliveryState::CannotComplete {
                ExecuteOutcome::Fatal { detail }
            } else {
                ExecuteOutcome::Retry { detail }
            }
        }
        other => ExecuteOutcome::Fatal {
            detail: other.to_string(),
        },
    }
}

async fn execute_delivery(
    runtime: &IdentityRuntime,
    job: &DeliveryJob,
    display_name: &str,
) -> ExecuteOutcome {
    let Some(p2p) = runtime.p2p.as_ref() else {
        return ExecuteOutcome::Fatal {
            detail: "P2P is unavailable".into(),
        };
    };
    match &job.payload {
        DeliveryPayload::Ask { note } => match p2p.request_connection(&job.peer, note).await {
            Ok(()) => ExecuteOutcome::Delivered { detail: None },
            Err(error) => map_p2p(error),
        },
        DeliveryPayload::Send {
            document_id,
            version,
            publication_index,
            ..
        } => {
            let (Some(index), Some(version)) = (*publication_index, *version) else {
                return ExecuteOutcome::Fatal {
                    detail: "send is missing its signed version".into(),
                };
            };
            let delivery =
                match exact_publication_for_delivery(runtime, document_id, index, version) {
                    Ok(delivery) => delivery,
                    Err(_) => {
                        return ExecuteOutcome::Fatal {
                            detail: "the signed version could not be loaded".into(),
                        }
                    }
                };
            match p2p.send(&job.peer, delivery.artifact.as_bytes()).await {
                Ok(_) => {
                    let _ = runtime.shares.record_peer_once(
                        document_id,
                        version,
                        delivery.entry.index,
                        &job.peer,
                    );
                    ExecuteOutcome::Delivered { detail: None }
                }
                Err(error) => map_p2p(error),
            }
        }
        DeliveryPayload::ReviewShare {
            document_id,
            comment_ids,
        } => match send_claimed_review(runtime, p2p, document_id, comment_ids).await {
            Ok(envelope_id) => ExecuteOutcome::Delivered {
                detail: Some(envelope_id),
            },
            Err(error) => error,
        },
        DeliveryPayload::Redeem {
            invitation,
            reciprocate,
            requested_label,
        } => match redeem_job(
            runtime,
            p2p,
            invitation,
            *reciprocate,
            requested_label,
            display_name,
        )
        .await
        {
            Ok(()) => ExecuteOutcome::Delivered { detail: None },
            Err(error) => error,
        },
        DeliveryPayload::KeyLeaseOffer {
            lease_id,
            grant_token,
        } => {
            if grant_token.trim().is_empty() {
                return ExecuteOutcome::Fatal {
                    detail: "Lent key offer is missing its grant token.".into(),
                };
            }
            let active = runtime
                .key_leases
                .list_lent()
                .ok()
                .and_then(|list| list.into_iter().find(|l| &l.lease_id == lease_id))
                .is_some_and(|l| {
                    l.status == crate::key_leases::KeyLeaseStatus::Active
                        && l.expires_ms > crate::key_leases::now_ms()
                });
            if !active {
                return ExecuteOutcome::Fatal {
                    detail: "Lent key is no longer active.".into(),
                };
            }
            match p2p
                .send_key_lease_message(
                    &job.peer,
                    &crate::peer_transport::protocol::KeyLeasePeerMessage::Offer {
                        grant_token: grant_token.clone(),
                    },
                )
                .await
            {
                Ok(_) => {
                    let _ = runtime
                        .key_leases
                        .set_lent_delivery_status(lease_id, "delivered_p2p");
                    ExecuteOutcome::Delivered { detail: None }
                }
                Err(error) => map_p2p(error),
            }
        }
        DeliveryPayload::KeyLeaseRevoke {
            lease_id,
            revoked_ms,
        } => match p2p
            .send_key_lease_message(
                &job.peer,
                &crate::peer_transport::protocol::KeyLeasePeerMessage::Revoked {
                    lease_id: lease_id.clone(),
                    revoked_ms: *revoked_ms,
                },
            )
            .await
        {
            Ok(_) => ExecuteOutcome::Delivered { detail: None },
            Err(error) => map_p2p(error),
        },
    }
}

async fn send_claimed_review(
    runtime: &IdentityRuntime,
    p2p: &crate::p2p::P2pNode,
    document_id: &str,
    comment_ids: &[String],
) -> Result<String, ExecuteOutcome> {
    let document = runtime
        .store
        .read(document_id)
        .map_err(|error| ExecuteOutcome::Fatal {
            detail: error.to_string(),
        })?;
    let source = source_from_meta(&document.meta).map_err(|error| ExecuteOutcome::Fatal {
        detail: error.to_string(),
    })?;
    let comments = runtime
        .reviews
        .list_local(&source)
        .map_err(|error| ExecuteOutcome::Fatal {
            detail: error.to_string(),
        })?;
    let selected: Vec<_> = comments
        .into_iter()
        .filter(|comment| comment_ids.contains(&comment.id))
        .collect();
    if selected.is_empty() {
        let _ =
            runtime
                .reviews
                .set_state(&source, comment_ids, ReviewDeliveryState::Delivered, None);
        return Ok(String::new());
    }
    let source_html = document
        .source_html
        .as_deref()
        .ok_or_else(|| ExecuteOutcome::Fatal {
            detail: "received document has no exact signed source".into(),
        })?;
    p2p.store()
        .import_artifact(source_html.as_bytes(), "")
        .map_err(map_p2p)?;
    let payload = new_envelope_payload(
        source.clone(),
        source.author.clone(),
        runtime.identity.fingerprint(),
        p2p.endpoint_id(),
        &selected,
    )
    .map_err(|error| ExecuteOutcome::Fatal {
        detail: error.to_string(),
    })?;
    let envelope = SignedReviewEnvelope::sign(payload, &runtime.identity).map_err(|error| {
        ExecuteOutcome::Fatal {
            detail: error.to_string(),
        }
    })?;
    let encoded = envelope.encode().map_err(|error| ExecuteOutcome::Fatal {
        detail: error.to_string(),
    })?;
    let acknowledged = p2p
        .send_review(&source.author, &encoded)
        .await
        .map_err(map_p2p)?;
    if acknowledged != envelope.payload.envelope_id {
        return Err(ExecuteOutcome::Fatal {
            detail: "peer acknowledged a different review envelope".into(),
        });
    }
    let _ = runtime.reviews.set_state(
        &source,
        comment_ids,
        ReviewDeliveryState::Delivered,
        Some(&acknowledged),
    );
    Ok(acknowledged)
}

async fn redeem_job(
    _runtime: &IdentityRuntime,
    p2p: &crate::p2p::P2pNode,
    invitation: &str,
    reciprocate: bool,
    requested_label: &str,
    display_name: &str,
) -> Result<(), ExecuteOutcome> {
    let token = crate::consent::SignedInvitation::decode(invitation).map_err(|error| {
        ExecuteOutcome::Fatal {
            detail: error.to_string(),
        }
    })?;
    crate::consent::verify_invitation(&token).map_err(|error| ExecuteOutcome::Fatal {
        detail: error.to_string(),
    })?;
    match p2p
        .redeem_invitation_named(&token, reciprocate, display_name)
        .await
    {
        Ok(_) => {
            if !requested_label.trim().is_empty() {
                let _ = p2p
                    .store()
                    .rename_peer(&token.payload.issuer, requested_label);
            }
            Ok(())
        }
        Err(P2pError::Invalid(detail))
            if detail.contains("cannot be used") || detail.contains("already been used") =>
        {
            let admitted = p2p
                .store()
                .peer(&token.payload.issuer)
                .ok()
                .and_then(|peer| peer.admitted_at)
                .map(|value| !value.is_empty())
                .unwrap_or(false);
            match crate::deliveries::spent_redeem_state(admitted) {
                crate::deliveries::DeliveryState::Delivered => Ok(()),
                _ => Err(ExecuteOutcome::Fatal {
                    detail: "this invitation is no longer valid".into(),
                }),
            }
        }
        Err(error) => Err(map_p2p(error)),
    }
}

#[derive(Deserialize)]
struct EnqueueDeliveryRequest {
    kind: String,
    #[serde(default)]
    peer: String,
    #[serde(default)]
    peer_label: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    document_id: String,
    #[serde(default)]
    document_title: String,
    #[serde(default)]
    version: Option<u64>,
    #[serde(default)]
    publication_index: Option<u64>,
    #[serde(default)]
    invitation: String,
    #[serde(default)]
    reciprocate: bool,
    #[serde(default)]
    requested_label: String,
}

async fn list_deliveries(State(state): State<AppState>) -> Result<Response, ApiError> {
    spawn_delivery_pump(&state, &state.identities.current().fingerprint);
    let ctx = state.identity_runtime();
    let jobs = ctx.deliveries.list().map_err(ApiError::P2p)?;
    Ok(Json(json!({
        "jobs": jobs.iter().map(DeliveryJob::to_json).collect::<Vec<_>>(),
        "attention_count": jobs.iter().filter(|job| job.state.needs_attention()).count(),
    }))
    .into_response())
}

async fn enqueue_delivery(
    State(state): State<AppState>,
    Json(request): Json<EnqueueDeliveryRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identities.sensitive().await;
    let now = now_rfc3339();
    let mut peer = request.peer;
    let (kind, payload) = match request.kind.as_str() {
        "ask" => (
            DeliveryKind::Ask,
            DeliveryPayload::Ask { note: request.note },
        ),
        "send" => {
            let mut publication_index = request.publication_index;
            let mut version = request.version;
            if publication_index.is_none() || version.is_none() {
                let delivery =
                    current_publication_for_delivery(&state, &ctx, &request.document_id)?;
                version = Some(delivery_version(&ctx, &delivery.entry)?);
                publication_index = Some(delivery.entry.index);
            }
            (
                DeliveryKind::Send,
                DeliveryPayload::Send {
                    document_id: request.document_id,
                    document_title: request.document_title,
                    version,
                    publication_index,
                },
            )
        }
        "review_share" => {
            let document = ctx.store.read(&request.document_id)?;
            let source = source_from_meta(&document.meta)?;
            if peer.is_empty() {
                peer = source.author.clone();
            }
            let selected = ctx.reviews.claim_all_for_sending(&source)?;
            (
                DeliveryKind::ReviewShare,
                DeliveryPayload::ReviewShare {
                    document_id: request.document_id,
                    comment_ids: selected.into_iter().map(|comment| comment.id).collect(),
                },
            )
        }
        "redeem" => {
            if peer.is_empty() {
                if let Ok(token) = crate::consent::SignedInvitation::decode(&request.invitation) {
                    peer = token.payload.issuer.clone();
                }
            }
            (
                DeliveryKind::Redeem,
                DeliveryPayload::Redeem {
                    invitation: request.invitation,
                    reciprocate: request.reciprocate,
                    requested_label: request.requested_label,
                },
            )
        }
        _ => return Err(ApiError::BadRequest("unknown delivery kind".into())),
    };
    let job = new_job(kind, peer, request.peer_label, payload, &now);
    let stored = ctx.deliveries.enqueue(job).map_err(ApiError::P2p)?;
    drop(ctx);
    spawn_delivery_pump(&state, &state.identities.current().fingerprint);
    state
        .identities
        .notify_deliveries(&state.identities.current().fingerprint)
        .notify_waiters();
    Ok(Json(stored.to_json()).into_response())
}

async fn cancel_delivery(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let previous = ctx.deliveries.get(&id).map_err(ApiError::P2p)?;
    let stored = ctx.deliveries.cancel(&id, None).map_err(ApiError::P2p)?;
    if let DeliveryPayload::ReviewShare {
        document_id,
        comment_ids,
    } = &previous.payload
    {
        if let Ok(document) = ctx.store.read(document_id) {
            if let Ok(source) = source_from_meta(&document.meta) {
                let _ =
                    ctx.reviews
                        .set_state(&source, comment_ids, ReviewDeliveryState::Private, None);
            }
        }
    }
    spawn_delivery_pump(&state, &ctx.fingerprint);
    Ok(Json(stored.to_json()).into_response())
}

async fn retry_delivery(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let stored = ctx.deliveries.retry_now(&id, None).map_err(ApiError::P2p)?;
    spawn_delivery_pump(&state, &ctx.fingerprint);
    state
        .identities
        .notify_deliveries(&ctx.fingerprint)
        .notify_waiters();
    Ok(Json(stored.to_json()).into_response())
}

async fn retry_unsettled_deliveries(State(state): State<AppState>) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let jobs = ctx
        .deliveries
        .retry_unsettled(None)
        .map_err(ApiError::P2p)?;
    spawn_delivery_pump(&state, &ctx.fingerprint);
    state
        .identities
        .notify_deliveries(&ctx.fingerprint)
        .notify_waiters();
    Ok(Json(json!({
        "jobs": jobs.iter().map(DeliveryJob::to_json).collect::<Vec<_>>(),
    }))
    .into_response())
}
