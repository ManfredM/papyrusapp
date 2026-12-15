/// REQ-PAP-441 / DET-PAP-457 (issue #1936): runtime host capability manifest.
pub(crate) fn host_capabilities(state: &AppState) -> crate::platform::CapabilityManifest {
    crate::platform::CapabilityManifest::for_host(
        crate::platform::current(),
        crate::ambient::admitted(),
        state.models.privacy_shield_dir().is_some(),
        crate::platform::local_models_supported(),
    )
}

/// GET /api/capabilities — runtime capability manifest for the active host.
async fn capabilities_info(
    State(state): State<AppState>,
) -> Json<crate::platform::CapabilityManifest> {
    Json(host_capabilities(&state))
}

/// GET /api/node — this node's public identity (no private key material).
async fn node_info(State(state): State<AppState>) -> Json<serde_json::Value> {
    let ctx = state.identity_runtime();
    let capabilities = host_capabilities(&state);
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "build_kind": BUILD_KIND,
        "build_branch": DEVELOPMENT_BRANCH,
        // REQ-PAP-363 (issue #1092): whether the ambient listening workspace is offered.
        "ambient_listening": crate::ambient::admitted(),
        // REQ-PAP-253 / REQ-PAP-256 (issue #1154): the platform, its secret
        // store, and whether this build offers local dictation at all.
        "platform": crate::platform::current().as_str(),
        "secure_store": crate::platform::secure_store_name(),
        "dictation_available": crate::platform::dictation_available(),
        // REQ-PAP-441 (issue #1936): full capability manifest.
        "capabilities": capabilities,
        "fingerprint": ctx.identity.fingerprint(),
        "algorithm": "ed25519",
        "proof_algorithm": papyrus_proof::PROOF_ALG_ED25519_ML_DSA_65,
        "pq_fingerprint": ctx.identity.ml_dsa_65_fingerprint(),
        "p2p_endpoint": ctx.p2p.as_ref().map(|p| p.endpoint_id()),
        "first_open_guide": state.presented_first_open_guide().as_str(),
    }))
}

/// POST /api/first-open-guide/complete — persist that the walkthrough is done.
async fn complete_first_open_guide(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .identities
        .complete_first_open_guide()
        .map_err(ApiError::Identities)?;
    state
        .first_open_session_done
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(Json(json!({
        "first_open_guide": state.presented_first_open_guide().as_str(),
    })))
}

fn first_open_guide_routes() -> Router<AppState> {
    Router::new().route(
        "/first-open-guide/complete",
        post(complete_first_open_guide),
    )
}

#[cfg(test)]
mod build_kind_tests {
    use super::{classify_build, BUILD_KIND, DEVELOPMENT_BRANCH};

    mod branch_identity_contract {
        include!("../../build_support/branch_identity.rs");
    }

    /// TEST-EVIDENCE: UT-PAP-075
    /// UT-PAP-075: both compile-profile branches have one exact public value,
    /// and this test binary reports the branch Rust actually compiled.
    #[test]
    fn compile_time_build_kind_is_exact() {
        // CONFORMANCE: REQ-PAP-096 / UT-PAP-075
        // COUNTEREXAMPLE: a debug binary reports release, carries an empty or
        // control-bearing identity, optimized Dev reports release, or a
        // shipping release projection leaks a branch.
        assert_eq!(classify_build(true, false), "development");
        assert_eq!(classify_build(true, true), "development");
        assert_eq!(classify_build(false, true), "development");
        assert_eq!(classify_build(false, false), "release");
        assert_eq!(
            BUILD_KIND,
            if cfg!(any(debug_assertions, feature = "development-build")) {
                "development"
            } else {
                "release"
            }
        );
        if cfg!(any(debug_assertions, feature = "development-build")) {
            let branch = DEVELOPMENT_BRANCH.expect("development builds carry source identity");
            assert_eq!(branch, env!("PAPYRUS_BUILD_BRANCH"));
            assert!(!branch.is_empty());
            assert!(!branch.chars().any(char::is_control));
        } else {
            assert_eq!(DEVELOPMENT_BRANCH, None);
        }
    }

    #[test]
    fn development_branch_variants_are_exact_and_safe() {
        // CONFORMANCE: REQ-PAP-096 / UT-PAP-075
        // COUNTEREXAMPLE: detached or unavailable source state masquerades as
        // a named branch, or command output can inject a second banner line.
        use branch_identity_contract::resolve_outputs;

        assert_eq!(
            resolve_outputs(
                Some("feature/screenshots-α\n".as_bytes()),
                Some(b"0123456789ab\n")
            ),
            "feature/screenshots-α"
        );
        assert_eq!(
            resolve_outputs(None, Some(b"0123456789ab\n")),
            "detached@0123456789ab"
        );
        assert_eq!(
            resolve_outputs(Some(b"feature/ok\ninjected\n"), Some(b"abcdef012345\n")),
            "detached@abcdef012345"
        );
        assert_eq!(resolve_outputs(None, Some(b"too-short\n")), "unavailable");
        assert_eq!(resolve_outputs(None, None), "unavailable");
        assert_eq!(resolve_outputs(Some(b"\n"), None), "unavailable");
        assert_eq!(resolve_outputs(Some(b"bad\tbranch"), None), "unavailable");
        assert_eq!(resolve_outputs(Some(&[0xff]), None), "unavailable");
        assert_eq!(resolve_outputs(None, Some(b"zzzzzzzzzzzz")), "unavailable");
    }

    #[test]
    fn development_build_inputs_are_explicit() {
        // CONFORMANCE: REQ-PAP-096 / UT-PAP-075
        // COUNTEREXAMPLE: an implicit Git scan treats the managed worktree as
        // bare, or the build input inventory omits an embedded source root.
        // DD-094: inspect the checkout this test runs in, not the one that
        // compiled a potentially shared-cache test artifact.
        let manifest = crate::library_fs::read_to_string("Cargo.toml").expect("runtime package manifest");
        let inputs = manifest
            .lines()
            .find(|line| line.starts_with("include = "))
            .unwrap();
        for root in [
            "build.rs",
            "build_support/**",
            "src/**",
            "static/**",
            "tests/**",
            "specs/**",
            "papyrus.yaml",
        ] {
            assert!(inputs.contains(&format!("\"{root}\"")), "missing {root}");
        }
    }
}

#[derive(Deserialize)]
struct IdentityAttestationQuery {
    alg: Option<String>,
}

/// GET /api/identity/attestation — opt-in dual-signed attestation binding this
/// node's classical Ed25519 fingerprint to its post-quantum verifying key.
async fn identity_key_attestation(
    State(state): State<AppState>,
    Query(query): Query<IdentityAttestationQuery>,
) -> Result<Response, ApiError> {
    let suite = match query.alg.as_deref() {
        None => papyrus_proof::ProofSuite::HybridMlDsa65,
        Some(raw) => papyrus_proof::ProofSuite::from_alg(raw)
            .ok_or_else(|| ApiError::BadRequest(format!("unsupported attestation alg: {raw}")))?,
    };
    let timestamp = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "2026-12-10T00:00:00Z".to_string());
    let ctx = state.identity_runtime();
    let attestation = ctx.identity.key_binding_attestation(suite, timestamp)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(attestation),
    )
        .into_response())
}

/// POST /api/identity/backup — deliberate ciphertext export (REQ-PAP-071).
async fn export_identity_backup(State(state): State<AppState>) -> Result<Response, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.identities.sensitive().await;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(ctx.identity.export_recovery()?),
    )
        .into_response())
}

#[derive(Deserialize)]
struct IdentityNameRequest {
    name: Option<String>,
}

#[derive(Deserialize)]
struct IdentityRestoreRequest {
    backup: String,
    recovery_code: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct IdentityBackupVerifyRequest {
    backup: String,
    recovery_code: String,
}

#[derive(Deserialize)]
struct IdentityRetireRequest {
    confirmation: String,
    verified_backup_digest: Option<String>,
    acknowledgement: Option<String>,
}

/// GET /api/identities — non-secret list of every profile plus the active
/// fingerprint (DET-PAP-060). Never key bytes, never backup material.
async fn list_identities(State(state): State<AppState>) -> Response {
    // Both collections travel on one read: the identity surface shows them
    // together, and a second fetch would be a second way for one panel to fail
    // (DET-PAP-158).
    Json(json!({
        "identities": state.identities.list(),
        "retired": state.identities.list_retired(),
    }))
    .into_response()
}

/// DELETE /api/identities/{fingerprint}/retired — destroy a set-aside identity:
/// its key material, its documents, its history, and the record naming it
/// (REQ-PAP-173). Refused for anything that is not a recorded retired identity,
/// a live fingerprint included, because the lookup consults the retired records
/// alone (DD-124).
async fn delete_retired_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let profile = state.identities.retired_profile_path(&fingerprint)?;
    let _cleanup = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::DeleteRetiredProfile(profile),
        None,
    )
    .await
    .map_err(ApiError::BadRequest)?;
    state.identities.delete_retired(&fingerprint)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// POST /api/identities — create a brand-new identity profile. The active
/// profile is unchanged; creation never selects implicitly.
async fn create_identity(
    State(state): State<AppState>,
    Json(request): Json<IdentityNameRequest>,
) -> Result<Response, ApiError> {
    let record = state
        .identities
        .create(request.name.as_deref().unwrap_or(""))
        .await?;
    Ok(Json(json!(record)).into_response())
}

/// GET /api/identities/{fingerprint}/documents — the document count and the
/// bytes those documents occupy for one live identity (issue #899). Package
/// metadata only; measured off the async runtime.
async fn identity_documents(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let identities = state.identities.clone();
    let footprint = tokio::task::spawn_blocking(move || identities.document_footprint(&fingerprint))
        .await
        .map_err(|error| ApiError::BadRequest(format!("cannot measure documents: {error}")))??;
    Ok(Json(json!(footprint)).into_response())
}

/// PUT /api/identities/{fingerprint} — rename the device-local label only.
async fn rename_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityNameRequest>,
) -> Result<Response, ApiError> {
    state
        .identities
        .rename(&fingerprint, request.name.as_deref().unwrap_or(""))?;
    Ok(Json(json!({ "renamed": true })).into_response())
}

#[derive(Deserialize)]
struct IdentityReceptionRequest {
    enabled: bool,
}

/// PUT /api/identities/{fingerprint}/reception — the stay-reachable
/// preference (REQ-PAP-141): fingerprint-addressed, busy-refused while an
/// identity-sensitive operation holds the gate, atomic in the index, and
/// effective promptly — no restart, no identity switch.
async fn set_identity_reception(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityReceptionRequest>,
) -> Result<Response, ApiError> {
    let record = state
        .identities
        .set_background_reception(&fingerprint, request.enabled)
        .await?;
    Ok(Json(json!({
        "fingerprint": record.fingerprint,
        "background_reception": record.background_reception,
    }))
    .into_response())
}

/// PUT /api/identities/{fingerprint}/requests — the ask-to-connect
/// preference (REQ-PAP-146). Off by default; governs who may knock, never who
/// has already been let in.
async fn set_identity_accept_requests(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityReceptionRequest>,
) -> Result<Response, ApiError> {
    let record = state
        .identities
        .set_accept_requests(&fingerprint, request.enabled)
        .await?;
    Ok(Json(json!({
        "fingerprint": record.fingerprint,
        "accept_requests": record.accept_requests,
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityDefaultStyleRequest {
    style: String,
}

/// GET /api/identities/{fingerprint}/default-style — read one established
/// identity's saved styles and effective default style without switching or
/// writing disk (REQ-PAP-396 / DET-PAP-396, issue #2326).
async fn get_identity_default_style(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let view = state
        .identities
        .default_style_view(&fingerprint, &state.designs)
        .await?;
    Ok(Json(json!({
        "fingerprint": fingerprint,
        "default_style": view.default_style,
        "explicit": view.explicit,
        "styles": view.styles,
    }))
    .into_response())
}

/// PUT /api/identities/{fingerprint}/default-style — persist one established
/// identity's default style for new documents without switching the active
/// identity (REQ-PAP-396 / DET-PAP-396, issue #2326).
async fn set_identity_default_style(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityDefaultStyleRequest>,
) -> Result<Response, ApiError> {
    let view = state
        .identities
        .set_default_style(&fingerprint, &state.designs, &request.style)
        .await?;
    Ok(Json(json!({
        "fingerprint": fingerprint,
        "default_style": view.default_style,
        "explicit": view.explicit,
        "styles": view.styles,
    }))
    .into_response())
}

/// Resolve the active profile's transport, which owns its consent store.
fn active_p2p(state: &AppState) -> Result<Arc<crate::p2p::P2pNode>, ApiError> {
    state
        .identity_runtime()
        .p2p
        .clone()
        .ok_or_else(|| ApiError::BadRequest("P2P is unavailable".into()))
}

fn build_connection_rows(
    peer_store: &crate::p2p::PeerStore,
    consent_store: &crate::consent::ConsentStore,
) -> Result<Vec<serde_json::Value>, ApiError> {
    let peers = peer_store.list_peers().map_err(ApiError::P2p)?;
    let connections = consent_store.list_consent().map_err(ApiError::Consent)?;
    Ok(connections
        .into_iter()
        .map(|connection| {
            let label = peers
                .iter()
                .find(|peer| peer.identity == connection.identity)
                .map(|peer| peer.label.clone())
                .unwrap_or_default();
            json!({
                "identity": connection.identity,
                "granted_at": connection.granted_at,
                "origin": connection.origin,
                "receive_suspended": connection.receive_suspended,
                "label": label,
            })
        })
        .collect())
}

fn resolve_identity_peer_stores(
    state: &AppState,
    fingerprint: &str,
) -> Result<(String, std::path::PathBuf, crate::p2p::PeerStore, crate::consent::ConsentStore), ApiError> {
    let dir = state.identities.established_profile_dir(fingerprint)?;
    let validated = fingerprint.to_string();
    if let Some(p2p) = state.identities.bound_endpoint(&validated) {
        return Ok((validated, dir, p2p.store().clone(), p2p.consent().clone()));
    }
    let peer_store = crate::p2p::PeerStore::new(dir.clone()).map_err(ApiError::P2p)?;
    let consent_store = crate::consent::ConsentStore::new(dir.clone()).map_err(ApiError::Consent)?;
    Ok((validated, dir, peer_store, consent_store))
}

/// GET /api/identities/{fingerprint}/people — read-only people projection for
/// any established identity without selecting or mutating it (REQ-PAP-395 /
/// DET-PAP-395, issue #2246).
async fn identity_people(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let identities = state.identities.clone();
    let payload = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, ApiError> {
        let dir = identities.established_profile_dir(&fingerprint)?;
        let peer_store = crate::p2p::PeerStore::open_readonly(dir.clone());
        let consent_store = crate::consent::ConsentStore::open_readonly(dir.clone());
        let share_store = crate::shares::ShareStore::new(&dir);
        let doc_store =
            crate::store::DocumentStore::for_companion_read(dir.join("documents"), fingerprint);
        let peers = build_peer_rows(&peer_store, &consent_store, &share_store)?;
        let connections = build_connection_rows(&peer_store, &consent_store)?;
        let inbox_grouped = peer_store.list_inbox_grouped().map_err(ApiError::P2p)?;
        let shares_peers = build_shares_peers(&share_store, &doc_store)?;
        Ok(json!({
            "peers": peers,
            "connections": connections,
            "inbox_grouped": inbox_grouped,
            "shares": { "peers": shares_peers },
        }))
    })
    .await
    .map_err(|error| ApiError::BadRequest(format!("cannot read people: {error}")))??;
    Ok(Json(payload).into_response())
}

async fn rename_identity_peer(
    State(state): State<AppState>,
    Path((fingerprint, identity)): Path<(String, String)>,
    Json(request): Json<RenamePeerRequest>,
) -> Result<Response, ApiError> {
    let sensitive = state.identities.sensitive().await;
    let (validated, dir, peer_store, _) = resolve_identity_peer_stores(&state, &fingerprint)?;
    let authors = if validated == sensitive.fingerprint {
        (*sensitive.authors).clone()
    } else {
        crate::authors::AuthorStore::new(&dir)
    };
    let peer = update_peer_in_stores(&peer_store, &authors, &identity, &request)?;
    Ok(Json(json!(peer)).into_response())
}

async fn forget_identity_peer(
    State(state): State<AppState>,
    Path((fingerprint, identity)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let _sensitive = state.identities.sensitive().await;
    let (_, _, peer_store, consent_store) = resolve_identity_peer_stores(&state, &fingerprint)?;
    crate::consent::forget_person(&peer_store, &consent_store, &identity)
        .map_err(ApiError::Consent)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn set_identity_connection_reception(
    State(state): State<AppState>,
    Path((fingerprint, identity)): Path<(String, String)>,
    Json(request): Json<ConnectionReceptionRequest>,
) -> Result<Response, ApiError> {
    let _sensitive = state.identities.sensitive().await;
    let (_, _, _, consent_store) = resolve_identity_peer_stores(&state, &fingerprint)?;
    consent_store
        .set_receive_suspended(&identity, !request.enabled)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "enabled": request.enabled })).into_response())
}

async fn block_identity_for_profile(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<BlockIdentityRequest>,
) -> Result<Response, ApiError> {
    let _sensitive = state.identities.sensitive().await;
    let (_, _, peer_store, consent_store) = resolve_identity_peer_stores(&state, &fingerprint)?;
    let blocked = crate::consent::block_identity(
        &peer_store,
        &consent_store,
        &request.identity,
        &request.label,
    )
    .map_err(ApiError::Consent)?;
    Ok(Json(json!(blocked)).into_response())
}

async fn unblock_identity_for_profile(
    State(state): State<AppState>,
    Path((fingerprint, identity)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let _sensitive = state.identities.sensitive().await;
    let (_, _, peer_store, _) = resolve_identity_peer_stores(&state, &fingerprint)?;
    crate::consent::unblock_identity(&peer_store, &identity).map_err(ApiError::Consent)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn withdraw_identity_invitation(
    State(state): State<AppState>,
    Path((fingerprint, invitation_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let _sensitive = state.identities.sensitive().await;
    let (_, _, _, consent_store) = resolve_identity_peer_stores(&state, &fingerprint)?;
    consent_store
        .withdraw_invitation(&invitation_id)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "withdrawn": true })).into_response())
}

/// GET /api/connections — identities that may send to me, with how each was
/// granted. Joined with the peer registry for the device-local name, which is
/// presentation only and never an identity claim.
async fn list_connections(State(state): State<AppState>) -> Result<Response, ApiError> {
    let p2p = active_p2p(&state)?;
    let rows = build_connection_rows(p2p.store(), p2p.consent())?;
    Ok(Json(json!(rows)).into_response())
}

/// DELETE /api/connections/{identity} — end a connection. Forward-only:
/// everything already received stays, and the peer remains somewhere the user
/// can send to.
async fn disconnect_connection(
    State(state): State<AppState>,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    active_p2p(&state)?
        .consent()
        .revoke(&identity)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "disconnected": true })).into_response())
}

#[derive(Deserialize)]
struct ConnectionReceptionRequest {
    enabled: bool,
}

/// PUT /api/connections/{identity}/reception — DET-PAP-212 receive-off suspends.
async fn set_connection_reception(
    State(state): State<AppState>,
    Path(identity): Path<String>,
    Json(request): Json<ConnectionReceptionRequest>,
) -> Result<Response, ApiError> {
    active_p2p(&state)?
        .consent()
        .set_receive_suspended(&identity, !request.enabled)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "enabled": request.enabled })).into_response())
}

#[derive(Deserialize)]
struct InvitationRequest {
    #[serde(default)]
    days: Option<i64>,
}

/// POST /api/invitations — issue an invitation for out-of-band delivery. The
/// encoded token is returned here once; it is never embedded in a published
/// artifact, because an artifact is made to be forwarded (REQ-PAP-145).
async fn create_invitation(
    State(state): State<AppState>,
    Json(request): Json<InvitationRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identities.sensitive().await;
    let p2p = active_p2p(&state)?;
    // The invitation offers the issuer's own device-local name, so the
    // recipient has something better than a fingerprint to name them by. It is
    // a suggestion the recipient edits, never a verified claim.
    let display_name = state
        .identities
        .list()
        .into_iter()
        .find(|profile| profile.fingerprint == ctx.fingerprint)
        .map(|profile| profile.display_name)
        .unwrap_or_default();
    let paths = p2p.ready_invitation_paths().await.map_err(ApiError::P2p)?;
    let token = p2p
        .consent()
        .issue_invitation(
            &ctx.identity,
            &p2p.endpoint_id(),
            request
                .days
                .unwrap_or(crate::consent::DEFAULT_INVITATION_TTL_DAYS),
            &display_name,
            &paths,
        )
        .map_err(ApiError::Consent)?;
    let encoded = token.encode().map_err(ApiError::Consent)?;
    Ok(Json(json!({
        "invitation_id": token.payload.invitation_id,
        "expires_at": token.payload.expires_at,
        "invitation": encoded,
    }))
    .into_response())
}

async fn list_invitations(State(state): State<AppState>) -> Result<Response, ApiError> {
    Ok(Json(json!(active_p2p(&state)?
        .consent()
        .list_invitations()
        .map_err(ApiError::Consent)?))
    .into_response())
}

/// DELETE /api/invitations/{id} — withdraw an unused invitation. Refuses
/// loudly on a used one rather than misleading the user about what it undid.
async fn withdraw_invitation(
    State(state): State<AppState>,
    Path(invitation_id): Path<String>,
) -> Result<Response, ApiError> {
    active_p2p(&state)?
        .consent()
        .withdraw_invitation(&invitation_id)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "withdrawn": true })).into_response())
}

fn default_reciprocate() -> bool {
    true
}

#[derive(Deserialize)]
struct RedeemRequest {
    invitation: String,
    /// REQ-PAP-150: open the return direction in the same act. Defaulted
    /// false, so a body without it — or from an older client — grants nothing.
    /// Consent is never created by omission.
    /// REQ-PAP-150: both directions open at Accept. A body may still set
    /// this false for tests; omission now means both ways.
    #[serde(default = "default_reciprocate")]
    reciprocate: bool,
}

/// POST /api/connections/redeem — use an invitation somebody gave *me*, so I
/// may send to them.
async fn redeem_invitation(
    State(state): State<AppState>,
    Json(request): Json<RedeemRequest>,
) -> Result<Response, ApiError> {
    let token =
        crate::consent::SignedInvitation::decode(&request.invitation).map_err(ApiError::Consent)?;
    crate::consent::verify_invitation(&token).map_err(ApiError::Consent)?;
    let ctx = state.identity_runtime();
    let display_name = state
        .identities
        .list()
        .into_iter()
        .find(|profile| profile.fingerprint == ctx.fingerprint)
        .map(|profile| profile.display_name)
        .unwrap_or_default();
    let reciprocated = active_p2p(&state)?
        .redeem_invitation_named(&token, request.reciprocate, &display_name)
        .await
        .map_err(ApiError::P2p)?;
    Ok(Json(json!({
        "redeemed": true,
        "identity": token.payload.issuer,
        // Echoed so the client can prefill its naming field with what the
        // inviter calls themselves — a suggestion, presented as such.
        "suggested_name": crate::consent::usable_suggested_name(&token.payload.display_name),
        // What actually happened, not what was asked for: a blocked issuer
        // gains nothing however the request was phrased, and the surface must
        // report the connection it really has. This never leaves the machine,
        // so telling the local user costs the blocked identity no knowledge.
        "reciprocated": reciprocated,
    }))
    .into_response())
}

#[derive(Deserialize)]
struct ConnectionRequestBody {
    identity: String,
    #[serde(default)]
    note: String,
}

/// POST /api/connections/request — ask someone to connect. Reaches them only
/// if they have opened that door.
async fn request_connection(
    State(state): State<AppState>,
    Json(request): Json<ConnectionRequestBody>,
) -> Result<Response, ApiError> {
    // The ask records its own evidence (DET-PAP-137); the route only asks.
    active_p2p(&state)?
        .request_connection(&request.identity, &request.note)
        .await
        .map_err(ApiError::P2p)?;
    Ok(Json(json!({ "requested": true })).into_response())
}

async fn list_connection_requests(State(state): State<AppState>) -> Result<Response, ApiError> {
    Ok(Json(json!(active_p2p(&state)?
        .consent()
        .list_requests()
        .map_err(ApiError::Consent)?))
    .into_response())
}

async fn approve_request(
    State(state): State<AppState>,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    let p2p = active_p2p(&state)?;
    // Read the requester's endpoint before approving consumes the request.
    let endpoint = p2p
        .consent()
        .list_requests()
        .map_err(ApiError::Consent)?
        .into_iter()
        .find(|request| request.identity == identity)
        .map(|request| request.endpoint)
        .unwrap_or_else(|| identity.clone());
    p2p.consent()
        .approve_request(&identity)
        .map_err(ApiError::Consent)?;
    // Accepting somebody makes the connection mutual, so a reply needs no
    // second introduction. A failure here never revokes the consent granted.
    let _ = p2p.store().connect_peer(&identity, &endpoint);
    Ok(Json(json!({ "approved": true })).into_response())
}

async fn decline_request(
    State(state): State<AppState>,
    Path(identity): Path<String>,
) -> Result<Response, ApiError> {
    active_p2p(&state)?
        .consent()
        .decline_request(&identity)
        .map_err(ApiError::Consent)?;
    Ok(Json(json!({ "declined": true })).into_response())
}

/// GET /api/identities/arrivals — the opaque cross-identity arrival token
/// (REQ-PAP-140). It changes when a non-active identity receives a document
/// and carries nothing else: no fingerprint, no title, no author, no count.
async fn identity_arrivals(State(state): State<AppState>) -> Response {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "token": state.identities.arrival_token() })),
    )
        .into_response()
}

/// POST /api/identities/{fingerprint}/select — atomic explicit switch; the
/// client re-loads so every surface shows the new identity's context.
async fn select_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let runtime = state.identities.select(&fingerprint).await?;
    sync_active_borrowed_leases(&state);
    Ok(Json(json!({
        "active_fingerprint": runtime.fingerprint,
        "refresh_required": true,
    }))
    .into_response())
}

/// REQ-PAP-392 / DET-PAP-392 (issue #1488): a refusal names every reason, so
/// the move Dialog can say why in plain words; nothing changed.
fn move_error_response(error: crate::identities::MoveError) -> Result<Response, ApiError> {
    use crate::identities::MoveError as E;
    match error {
        E::Refused(refusals) => {
            let reason = refusals.first().map(|r| r.reason).unwrap_or("refused");
            let message = E::Refused(refusals.clone()).to_string();
            Ok((
                StatusCode::CONFLICT,
                Json(json!({ "error": reason, "message": message, "refusals": refusals })),
            )
                .into_response())
        }
        E::Identity(error) => Err(ApiError::Identities(error)),
        E::Store(error) => Err(ApiError::Store(error)),
        E::Folder(error) => Err(ApiError::Folders(error)),
    }
}

/// POST /api/identities/{fingerprint}/move-preview — what moving a folder or
/// document of the active identity there would do, changing nothing.
async fn preview_identity_move(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<crate::identities::MoveRequest>,
) -> Result<Response, ApiError> {
    match state.identities.preview_move(&fingerprint, &request).await {
        Ok(preview) => Ok(Json(preview).into_response()),
        Err(error) => move_error_response(error),
    }
}

/// GET /api/identities/{fingerprint}/folders — the folders of another
/// identity, where a move may land (REQ-PAP-392).
async fn identity_move_destinations(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    match state.identities.move_destinations(&fingerprint).await {
        Ok(folders) => Ok(Json(json!({ "folders": folders })).into_response()),
        Err(error) => move_error_response(error),
    }
}

#[derive(serde::Deserialize)]
struct MoveToIdentityRequest {
    #[serde(flatten)]
    request: crate::identities::MoveRequest,
    operation_id: String,
}

/// POST /api/identities/{fingerprint}/move — hand a folder or document of the
/// active identity over to another established identity, without selecting it.
async fn move_to_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(body): Json<MoveToIdentityRequest>,
) -> Result<Response, ApiError> {
    match state
        .identities
        .move_to_identity(&fingerprint, &body.operation_id, &body.request)
        .await
    {
        Ok(result) => {
            let status = match result.disposition {
                crate::identities::MoveDisposition::Moved => StatusCode::CREATED,
                crate::identities::MoveDisposition::Existing => StatusCode::OK,
            };
            Ok((status, Json(result)).into_response())
        }
        Err(error) => move_error_response(error),
    }
}

/// GET /api/identities/moves/{operation_id}/progress — how many documents of
/// a running move have moved (issue #1562, REQ-PAP-392). 404 before the move
/// is admitted and after it ends; the move's own answer is the outcome.
async fn identity_move_progress(
    State(state): State<AppState>,
    Path(operation_id): Path<String>,
) -> Response {
    match state.identities.move_progress(&operation_id) {
        Some(progress) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({ "done": progress.done, "total": progress.total })),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// POST /api/identities/{fingerprint}/backup — per-profile encrypted export
/// through the REQ-PAP-071 boundary, with the digest the retirement gate
/// later expects to have seen verified.
async fn backup_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
) -> Result<Response, ApiError> {
    let backup = state.identities.backup(&fingerprint)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "backup": backup.export.backup,
            "recovery_code": backup.export.recovery_code,
            "fingerprint": backup.export.fingerprint,
            "digest": backup.digest,
        })),
    )
        .into_response())
}

/// POST /api/identities/{fingerprint}/backup/verify — prove a saved backup
/// really decrypts with its code and restores exactly this fingerprint.
async fn verify_identity_backup(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityBackupVerifyRequest>,
) -> Result<Response, ApiError> {
    let digest = state.identities.verify_backup(
        &fingerprint,
        request.backup.as_bytes(),
        &request.recovery_code,
    )?;
    Ok(Json(json!({ "verified": true, "digest": digest })).into_response())
}

/// POST /api/identities/restore — restore one profile from its encrypted
/// backup into this collection, without selecting it.
async fn restore_identity_profile(
    State(state): State<AppState>,
    Json(request): Json<IdentityRestoreRequest>,
) -> Result<Response, ApiError> {
    let record = state
        .identities
        .restore(
            request.backup.as_bytes(),
            &request.recovery_code,
            request.name.as_deref().unwrap_or(""),
        )
        .await?;
    Ok(Json(json!(record)).into_response())
}

/// POST /api/identities/{fingerprint}/retire — staged, recoverability-gated
/// removal from the collection (DET-PAP-060). Requires exact `UNDERSTOOD`
/// plus either a freshly verified backup digest or the exact separate
/// continuity-loss acknowledgement.
async fn retire_identity(
    State(state): State<AppState>,
    Path(fingerprint): Path<String>,
    Json(request): Json<IdentityRetireRequest>,
) -> Result<Response, ApiError> {
    let evidence = if let Some(digest) = request.verified_backup_digest {
        crate::identities::RetireEvidence::VerifiedBackup { digest }
    } else {
        crate::identities::RetireEvidence::LoseContinuity {
            acknowledgement: request.acknowledgement.unwrap_or_default(),
        }
    };
    let cleanup_state = state.clone();
    let profiles = state
        .identity_runtime()
        .profile_dir
        .parent()
        .expect("identity profile has a profiles parent")
        .to_path_buf();
    let held_cleanup = Arc::new(Mutex::new(None));
    let cleanup_slot = held_cleanup.clone();
    state
        .identities
        .retire_with_preflight(
            &fingerprint,
            &request.confirmation,
            evidence,
            move |validated_fingerprint| {
                let cleanup_state = cleanup_state.clone();
                let profile = profiles.join(validated_fingerprint);
                async move {
                    let guard = crate::provider_runtime::prepare_cleanup(
                        &cleanup_state.provider_host(),
                        &crate::provider_runtime::ContextAction::RetireProfile(profile),
                        None,
                    )
                    .await
                    .map_err(crate::identities::IdentitiesError::Conflict)?;
                    *cleanup_slot.lock().expect("cleanup guard lock") = Some(guard);
                    Ok(())
                }
            },
        )
        .await?;
    Ok(Json(json!({ "retired": fingerprint })).into_response())
}
