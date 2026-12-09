// The app's Store routes (issue #1697, REQ-PAP-415..418, SYS-PAP-236,
// DET-PAP-422) on the authenticated local API. The Store client keeps the
// device token in the secret store; no response here contains a token, and a
// stored document reaches the browser only as the owner's sandboxed preview.
// Included into src/api.rs like the Vault's routes.

pub(crate) fn store_routes() -> Router<AppState> {
    Router::new()
        .route("/store", get(store_status))
        .route("/store/connect", post(store_connect))
        .route("/store/disconnect", post(store_disconnect))
        .route("/store/catalogue", get(store_catalogue))
        .route("/store/items/{id}", get(store_item))
        .route("/store/items/{id}/definition", get(store_item_definition))
        .route("/store/items/{id}/picture", get(store_picture))
        .route("/store/items/{id}/get", post(store_get))
        .route("/store/items/{id}/take-down", post(store_take_down))
        .route("/store/items/{id}/kind", post(store_set_kind))
        .route("/store/documents/{id}/versions", get(store_versions))
        .route(
            "/store/documents/{id}/card-sentence",
            post(store_card_sentence),
        )
        .route("/store/skills/eligible", get(store_skills_eligible))
        .route("/store/offer", post(store_offer))
        .route("/store/offer-skill", post(store_offer_skill))
        .route("/store/offer/progress", get(store_offer_progress))
        .route("/store/mine", get(store_mine))
        .route("/store/mine/{id}", delete(store_withdraw))
        .route("/store/review", get(store_review))
        .route("/store/review/{id}/preview", get(store_review_preview))
        .route("/store/review/{id}/open", post(store_review_open))
        .route("/store/review/{id}/comments", get(store_review_comments))
        .route("/store/review/{id}/return", post(store_review_return))
        .route("/store/review/{id}", post(store_decide))
}

/// The label a computer gives itself when it connects, as the Vault's does.
const STORE_DEVICE_LABEL: &str = "Papyrus";

/// Identities the Store refused at connect in this run: their page shows the
/// invitation text until Try again succeeds (REQ-PAP-415).
static STORE_NOT_INVITED: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// The offer being sent now: whose, how much of how much (REQ-PAP-416).
type OfferProgress = (String, Arc<std::sync::atomic::AtomicU64>, u64);
static STORE_OFFER_PROGRESS: std::sync::LazyLock<Mutex<Option<OfferProgress>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

fn store_client() -> Result<crate::store_client::StoreClient, Box<Response>> {
    crate::store_client::shared().ok_or_else(|| {
        Box::new(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": "unavailable", "message": "The Papyrus Store is not available in this run."})),
            )
                .into_response(),
        )
    })
}

fn store_fingerprint(state: &AppState) -> String {
    state.identities.current().identity.fingerprint()
}

/// A Store refusal as the local API answers it: the Store's code and message.
fn store_refusal(error: crate::store_client::StoreError) -> Response {
    let status = match error.code.as_str() {
        "vault_not_open" | "not_publisher" | "not_owner" => StatusCode::FORBIDDEN,
        "not_found" => StatusCode::NOT_FOUND,
        "unauthorized" | "not_connected" => StatusCode::UNAUTHORIZED,
        "not_verified" | "signed_by_another" | "store_changed" => StatusCode::UNPROCESSABLE_ENTITY,
        "plugin_name_conflict" => StatusCode::CONFLICT,
        "too_large" => StatusCode::PAYLOAD_TOO_LARGE,
        "network"
        | "storage_busy"
        | "storage_unavailable"
        | "too_many_requests"
        | "picture_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        "secret_store" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    };
    (
        status,
        Json(json!({"error": error.code, "message": error.message})),
    )
        .into_response()
}

fn refuse(code: &str, message: &str) -> Response {
    store_refusal(crate::store_client::StoreError {
        code: code.into(),
        message: message.into(),
        retry_after: None,
    })
}

macro_rules! store_try {
    ($value:expr) => {
        match $value {
            Ok(value) => value,
            Err(error) => return store_refusal(error),
        }
    };
}
macro_rules! with_client {
    () => {
        match store_client() {
            Ok(client) => client,
            Err(response) => return *response,
        }
    };
}

// ---- connection (REQ-PAP-415) -------------------------------------------------

async fn store_status_value(
    client: &crate::store_client::StoreClient,
    fingerprint: &str,
) -> serde_json::Value {
    let token = match client.device_token(fingerprint) {
        Ok(token) => token,
        Err(message) => {
            return json!({"state": "unreachable", "fingerprint": fingerprint, "error": {"error": "secret_store", "message": message}});
        }
    };
    if token.is_none() {
        let invited = !STORE_NOT_INVITED
            .lock()
            .map(|set| set.contains(fingerprint))
            .unwrap_or(false);
        return json!({"state": if invited { "not_connected" } else { "not_invited" }, "fingerprint": fingerprint});
    }
    match client.me(fingerprint).await {
        Ok(role) => {
            let review_count = if role.owner {
                client
                    .review_queue(fingerprint)
                    .await
                    .ok()
                    .and_then(|queue| queue["items"].as_array().map(Vec::len))
            } else {
                None
            };
            json!({"state": "connected", "fingerprint": fingerprint, "publisher": role.publisher, "owner": role.owner, "review_count": review_count})
        }
        Err(error) if error.code == "unauthorized" => {
            json!({"state": "not_connected", "fingerprint": fingerprint})
        }
        Err(error) => {
            json!({"state": "unreachable", "fingerprint": fingerprint, "error": {"error": error.code, "message": error.message}})
        }
    }
}

async fn store_status(State(state): State<AppState>) -> Response {
    let client = with_client!();
    Json(store_status_value(&client, &store_fingerprint(&state)).await).into_response()
}

async fn store_connect(State(state): State<AppState>) -> Response {
    let client = with_client!();
    let identity = state.identities.current().identity.clone();
    let fingerprint = identity.fingerprint();
    match client.connect(&identity, STORE_DEVICE_LABEL).await {
        Ok(()) => {
            if let Ok(mut set) = STORE_NOT_INVITED.lock() {
                set.remove(&fingerprint);
            }
        }
        Err(error) if error.code == "vault_not_open" => {
            if let Ok(mut set) = STORE_NOT_INVITED.lock() {
                set.insert(fingerprint.clone());
            }
        }
        Err(error) => return store_refusal(error),
    }
    Json(store_status_value(&client, &fingerprint).await).into_response()
}

async fn store_disconnect(State(state): State<AppState>) -> Response {
    let client = with_client!();
    let fingerprint = store_fingerprint(&state);
    store_try!(client.disconnect(&fingerprint).await);
    Json(store_status_value(&client, &fingerprint).await).into_response()
}

// ---- catalogue and Get (REQ-PAP-418) -----------------------------------------------

#[derive(Deserialize)]
struct StoreCatalogueQuery {
    kind: Option<String>,
    q: Option<String>,
    cursor: Option<String>,
}

async fn store_catalogue(Query(query): Query<StoreCatalogueQuery>) -> Response {
    let client = with_client!();
    Json(store_try!(
        client
            .catalogue(
                query.kind.as_deref(),
                query.q.as_deref(),
                query.cursor.as_deref()
            )
            .await
    ))
    .into_response()
}

/// The received original of this exact signed version, if the library holds one.
fn store_in_library(
    ctx: &crate::identities::IdentityRuntime,
    item: &crate::store_client::StoreItem,
) -> Result<Option<String>, ApiError> {
    Ok(ctx.store.list()?.into_iter().find_map(|meta| {
        let root = &meta.pedigree.as_ref()?.root;
        (meta.immutable
            && root.content_hash == item.content_hash
            && root.node == item.author_fingerprint)
            .then(|| meta.id.clone())
    }))
}

async fn store_item(DocumentState(state): DocumentState, Path(id): Path<String>) -> Response {
    let client = with_client!();
    let item = store_try!(client.item(&id).await);
    if item.kind == "skills" {
        use crate::plugins::service::StoreSkillInstallState;
        let plugin_name = item.plugin_name.as_deref().unwrap_or_default();
        let install_state = if plugin_name.is_empty() {
            Ok(StoreSkillInstallState::NotInstalled)
        } else {
            state.plugins.store_skill_install_state(
                plugin_name,
                &item.author_fingerprint,
                &item.content_hash,
            )
        };
        return match install_state {
            Ok(StoreSkillInstallState::InstalledSame { installation_id }) => Json(json!({
                "item": item,
                "in_library": null,
                "installed_plugin_id": installation_id,
                "installed_exact": true,
                "update_available": false,
                "plugin_conflict": false,
            }))
            .into_response(),
            Ok(StoreSkillInstallState::InstalledOlder {
                installation_id,
                installed_version,
            }) => Json(json!({
                "item": item,
                "in_library": null,
                "installed_plugin_id": installation_id,
                "installed_exact": false,
                "update_available": item.version_index > installed_version,
                "plugin_conflict": false,
            }))
            .into_response(),
            Ok(StoreSkillInstallState::NameConflict { installation_id }) => Json(json!({
                "item": item,
                "in_library": null,
                "installed_plugin_id": installation_id,
                "installed_exact": false,
                "update_available": false,
                "plugin_conflict": true,
            }))
            .into_response(),
            Ok(StoreSkillInstallState::NotInstalled) => Json(json!({
                "item": item,
                "in_library": null,
                "installed_plugin_id": null,
                "installed_exact": false,
                "update_available": false,
                "plugin_conflict": false,
            }))
            .into_response(),
            Err(error) => refuse("bad_request", &error.to_string()),
        };
    }
    let ctx = state.identity_runtime();
    match store_in_library(&ctx, &item) {
        Ok(in_library) => Json(json!({"item": item, "in_library": in_library})).into_response(),
        Err(error) => error.into_response(),
    }
}

#[derive(Deserialize)]
struct StorePictureQuery {
    scope: Option<String>,
}

async fn store_picture(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<StorePictureQuery>,
) -> Response {
    let client = with_client!();
    if query.scope.as_deref() == Some("public") {
        let bytes = store_try!(client.picture(&id).await);
        return (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=60"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
            ],
            bytes,
        )
            .into_response();
    }
    // A connected identity sees its own offers' and, as owner, waiting ones; if
    // the token is stale/unauthorized or the private route says not_found, fall
    // back to the public listed picture (issue #1852).
    let fingerprint = store_fingerprint(&state);
    let bytes = if matches!(client.device_token(&fingerprint), Ok(Some(_))) {
        match client.picture_for(&fingerprint, &id).await {
            Ok(bytes) => bytes,
            Err(error) if error.code == "unauthorized" || error.code == "not_found" => {
                store_try!(client.picture(&id).await)
            }
            Err(error) => return store_refusal(error),
        }
    } else {
        store_try!(client.picture(&id).await)
    };
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        ],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
struct StoreGetBody {
    folder_id: Option<String>,
}

/// Download and verify a listed `skills` package against its Store listing metadata.
#[allow(clippy::result_large_err)]
async fn fetch_verified_store_skill(
    client: &crate::store_client::StoreClient,
    state: &AppState,
    item: &crate::store_client::StoreItem,
) -> Result<crate::plugins::store_package::SkillPackageVerification, Response> {
    use crate::plugins::store_package::{verify_signed_skill_package, SkillPackageVerdict};
    let identity = state.identities.current().identity.clone();
    let artifact = client
        .get(&identity, &item.item_id)
        .await
        .map_err(store_refusal)?;
    let verified = verify_signed_skill_package(&artifact);
    if verified.verdict != SkillPackageVerdict::Verified {
        return Err(refuse(
            "not_verified",
            "The skill package could not be checked: its signature does not verify.",
        ));
    }
    if verified.content_hash != item.content_hash
        || verified.author != item.author_fingerprint
        || item
            .plugin_name
            .as_deref()
            .is_some_and(|name| name != verified.plugin_name)
    {
        return Err(refuse(
            "store_changed",
            "The skill package the Store sent is not the one it lists.",
        ));
    }
    Ok(verified)
}

async fn store_item_definition(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Response {
    use crate::plugins::store_package::extract_skill_definition;
    let client = with_client!();
    let item = store_try!(client.item(&id).await);
    if item.kind != "skills" {
        return refuse(
            "bad_request",
            "Only skills have a readable definition preview.",
        );
    }
    let verified = match fetch_verified_store_skill(&client, &state, &item).await {
        Ok(verified) => verified,
        Err(response) => return response,
    };
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(extract_skill_definition(&verified)),
    )
        .into_response()
}

async fn store_get(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(body): Json<StoreGetBody>,
) -> Response {
    let client = with_client!();
    let item = store_try!(client.item(&id).await);
    if item.kind == "skills" {
        use crate::plugins::service::PluginServiceError;
        let verified = match fetch_verified_store_skill(&client, &state, &item).await {
            Ok(verified) => verified,
            Err(response) => return response,
        };
        return match state
            .plugins
            .install_or_update_store_skill(&verified, &item.item_id)
            .await
        {
            Ok(detail) => {
                let skills: Vec<String> = detail
                    .skills
                    .iter()
                    .filter(|skill| skill.effective_enabled)
                    .filter_map(|skill| skill.name.clone())
                    .collect();
                Json(json!({
                    "installation_id": detail.summary.installation_id,
                    "plugin_name": detail.summary.name,
                    "skills": skills,
                }))
                .into_response()
            }
            Err(PluginServiceError::InvalidState(code)) if code == "plugin_name_conflict" => {
                refuse(
                    "plugin_name_conflict",
                    "Another plugin with this name is already installed. Remove it in Settings › Plugins first.",
                )
            }
            Err(error) => refuse("bad_request", &error.to_string()),
        };
    }
    let ctx = state.identity_runtime();
    if let Some(folder_id) = body.folder_id.as_deref() {
        match ctx.folders.folder(folder_id) {
            Ok(Some(_)) => {}
            Ok(None) => return ApiError::Folders(FolderError::NotFound).into_response(),
            Err(error) => return ApiError::Folders(error).into_response(),
        }
    }
    let identity = state.identities.current().identity.clone();
    let artifact = store_try!(client.get(&identity, &id).await);
    // Papyrus's own check, then the listing's: the bytes must be what was listed.
    let presented = crate::ledger::proof::verify_presented(&artifact);
    let Some(entry) = presented
        .entry
        .as_ref()
        .filter(|_| presented.verdict == crate::ledger::proof::Verdict::Verified)
    else {
        return refuse(
            "not_verified",
            "The document could not be checked: its signature does not verify.",
        );
    };
    if entry.content_hash != item.content_hash || entry.author != item.author_fingerprint {
        return refuse(
            "store_changed",
            "The document the Store sent is not the one it lists.",
        );
    }
    let meta = match import_received_into(&state, &ctx, &artifact, body.folder_id.as_deref()) {
        Ok(meta) => meta,
        Err(error) => return error.into_response(),
    };
    // Its signer becomes an author Papyrus knows (SREQ-PAP-029).
    let peer = match peer_for_author(&ctx, &entry.author) {
        Ok(peer) => peer,
        Err(error) => return error.into_response(),
    };
    if let Err(error) =
        ctx.authors
            .remember_disambiguated(&artifact, &item.author_name, peer.as_ref())
    {
        return ApiError::from(error).into_response();
    }
    Json(json!({"document_id": meta.id})).into_response()
}

// ---- Offer in the Store (REQ-PAP-416) ----------------------------------------------

/// The document's own published signed versions, newest first.
async fn store_versions(DocumentState(state): DocumentState, Path(id): Path<String>) -> Response {
    let ctx = state.identity_runtime();
    let versions = (|| -> Result<Vec<serde_json::Value>, ApiError> {
        if ctx.store.read_meta(&id)?.immutable {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in ctx
            .ledger
            .read_all()
            .map_err(ApiError::Ledger)?
            .into_iter()
            .rev()
        {
            if entry.document_id != id {
                continue;
            }
            let Ok(artifact) = ctx.store.read_published(&id, entry.index) else {
                continue;
            };
            let version = ctx
                .ledger
                .version_for_entry(&entry)
                .map_err(ApiError::Ledger)?;
            out.push(json!({"index": entry.index, "version": version, "signed": entry.timestamp, "size_bytes": artifact.len()}));
        }
        Ok(out)
    })();
    match versions {
        Ok(versions) => Json(json!({"versions": versions})).into_response(),
        Err(error) => error.into_response(),
    }
}

/// REQ-PAP-416 / DET-PAP-422 (issue #1746): one suggested card sentence from
/// the document's current Library summary, by the Library's summary model.
/// It only fills the dialog's field: nothing is stored or sent to the Store.
async fn store_card_sentence(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Response {
    use crate::library_preparation::CardSentenceError;
    let ctx = state.identity_runtime();
    if let Err(error) = ctx.store.read_meta(&id) {
        return ApiError::from(error).into_response();
    }
    match ctx
        .library_preparation
        .card_sentence(&state.models, &id)
        .await
    {
        Ok(sentence) => Json(json!({"sentence": sentence})).into_response(),
        Err(CardSentenceError::ModelFailed(message)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": "model_failed", "message": message})),
        )
            .into_response(),
        Err(error) => (StatusCode::CONFLICT, Json(json!({"error": error.code()}))).into_response(),
    }
}

fn store_author_name(state: &AppState, fingerprint: &str) -> String {
    state
        .identities
        .list()
        .into_iter()
        .find(|profile| profile.fingerprint == fingerprint)
        .map(|profile| profile.display_name)
        .filter(|name| !name.trim().is_empty())
        // An unnamed identity is named by its short fingerprint, as Papyrus shows it.
        .unwrap_or_else(|| {
            format!(
                "{}…{}",
                &fingerprint[..8],
                &fingerprint[fingerprint.len() - 8..]
            )
        })
}

async fn store_skills_eligible(State(state): State<AppState>) -> Response {
    match state.plugins.offer_eligible_skill_plugins() {
        Ok(plugins) => Json(json!({ "plugins": plugins })).into_response(),
        Err(error) => refuse("bad_request", &error.to_string()),
    }
}

#[derive(Deserialize)]
struct StoreOfferSkillBody {
    installation_id: String,
    title: String,
    version_index: u64,
    summary: String,
    description: String,
    rights: bool,
}

async fn store_offer_skill(
    State(state): State<AppState>,
    Json(body): Json<StoreOfferSkillBody>,
) -> Response {
    use crate::plugins::store_package::{
        build_signed_skill_package, render_skill_card_html, verify_signed_skill_package,
        SkillPackageVerdict,
    };
    let client = with_client!();
    if !body.rights || body.version_index == 0 {
        return refuse(
            "bad_request",
            "Check the required fields and rights declaration.",
        );
    }
    let snapshot = match state.plugins.plugin_snapshot_path(&body.installation_id) {
        Ok(path) => path,
        Err(error) => return refuse("bad_request", &error.to_string()),
    };
    let eligible = match state.plugins.offer_eligible_skill_plugins() {
        Ok(list) => list,
        Err(error) => return refuse("bad_request", &error.to_string()),
    };
    if !eligible
        .iter()
        .any(|plugin| plugin.installation_id == body.installation_id)
    {
        return refuse(
            "bad_request",
            "Only passive skill plugins without MCP servers or scripts can be offered.",
        );
    }
    let identity = state.identities.current().identity.clone();
    let fingerprint = identity.fingerprint();
    let timestamp = crate::store::now_rfc3339();
    let pkg_bytes = match build_signed_skill_package(
        &snapshot,
        &identity,
        body.version_index,
        &body.title,
        &timestamp,
    ) {
        Ok(bytes) => bytes,
        Err(message) => return refuse("bad_request", &message),
    };
    let verified = verify_signed_skill_package(&pkg_bytes);
    if verified.verdict != SkillPackageVerdict::Verified {
        return refuse("not_verified", "The skill package could not be signed.");
    }
    let author_name = store_author_name(&state, &fingerprint);
    let card_html = render_skill_card_html(
        &verified.title,
        &author_name,
        body.version_index,
        body.summary.trim(),
        &verified.skills,
    );
    let picture = match crate::library_thumbnails::render_picture(&card_html).await {
        Ok(picture) => picture,
        Err(message) => {
            return refuse(
                "picture_unavailable",
                &format!("Papyrus could not draw the card picture: {message}"),
            );
        }
    };
    let meta = json!({
        "kind": "skills",
        "summary": body.summary,
        "description": body.description,
        "author_name": author_name,
        "rights": body.rights,
    });
    let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Ok(mut progress) = STORE_OFFER_PROGRESS.lock() {
        *progress = Some((fingerprint.clone(), sent.clone(), pkg_bytes.len() as u64));
    }
    let result = client
        .offer(&fingerprint, pkg_bytes, picture, &meta, sent)
        .await;
    if let Ok(mut progress) = STORE_OFFER_PROGRESS.lock() {
        *progress = None;
    }
    Json(store_try!(result)).into_response()
}

#[derive(Deserialize)]
struct StoreOfferBody {
    document_id: String,
    index: u64,
    kind: String,
    summary: String,
    description: String,
    rights: bool,
}

async fn store_offer(
    DocumentState(state): DocumentState,
    Json(body): Json<StoreOfferBody>,
) -> Response {
    let client = with_client!();
    let ctx = state.identity_runtime();
    let fingerprint = store_fingerprint(&state);
    // The exact published version chosen, verified as this identity's.
    let artifact = match (|| -> Result<String, ApiError> {
        if ctx.store.read_meta(&body.document_id)?.immutable {
            return Err(ApiError::BadRequest(
                "a received document cannot be offered".into(),
            ));
        }
        let entry = ctx
            .ledger
            .entry_at(body.index)
            .map_err(ApiError::Ledger)?
            .filter(|entry| entry.document_id == body.document_id)
            .ok_or_else(|| ApiError::BadRequest("not_published".into()))?;
        let artifact = ctx.store.read_published(&body.document_id, body.index)?;
        let presented = crate::ledger::proof::verify_presented(artifact.as_bytes());
        if presented.verdict != crate::ledger::proof::Verdict::Verified
            || presented.entry.as_ref() != Some(&entry)
        {
            return Err(ApiError::BadRequest(
                "the selected publication could not be verified".into(),
            ));
        }
        Ok(artifact)
    })() {
        Ok(artifact) => artifact,
        Err(ApiError::BadRequest(message)) if message == "not_published" => {
            return refuse(
                "not_published",
                "Only a version you have published can be offered.",
            );
        }
        Err(error) => return error.into_response(),
    };
    let canonical = match crate::ledger::proof::strip(&artifact) {
        Ok(Some((canonical, _))) => canonical,
        _ => return refuse("not_verified", "The published version could not be read."),
    };
    let picture = match crate::library_thumbnails::render_picture(&canonical).await {
        Ok(picture) => picture,
        Err(message) => {
            return refuse(
                "picture_unavailable",
                &format!("Papyrus could not draw the card picture: {message}"),
            );
        }
    };
    let author_name = store_author_name(&state, &fingerprint);
    let meta = json!({
        "kind": body.kind, "summary": body.summary, "description": body.description,
        "author_name": author_name, "rights": body.rights,
    });
    let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Ok(mut progress) = STORE_OFFER_PROGRESS.lock() {
        *progress = Some((fingerprint.clone(), sent.clone(), artifact.len() as u64));
    }
    let result = client
        .offer(&fingerprint, artifact.into_bytes(), picture, &meta, sent)
        .await;
    if let Ok(mut progress) = STORE_OFFER_PROGRESS.lock() {
        *progress = None;
    }
    Json(store_try!(result)).into_response()
}

async fn store_offer_progress(State(state): State<AppState>) -> Response {
    let fingerprint = store_fingerprint(&state);
    let progress = STORE_OFFER_PROGRESS.lock().ok().and_then(|progress| {
        progress.as_ref().filter(|(owner, _, _)| *owner == fingerprint).map(|(_, sent, total)| {
            json!({"done": sent.load(std::sync::atomic::Ordering::Relaxed).min(*total), "total": total})
        })
    });
    Json(json!({"progress": progress})).into_response()
}

/// Your documents (REQ-PAP-416). Issue #1748: a review that came with a
/// decline is brought in first, as a received review from the owner the Store
/// names as the decider; the owner's Papyrus wrote its fingerprint as the
/// envelope's endpoint, because no connection carried it. Each row says
/// whether its review arrived, and why not.
async fn store_mine(State(state): State<AppState>) -> Response {
    let client = with_client!();
    let fingerprint = store_fingerprint(&state);
    let mut value = store_try!(client.mine(&fingerprint).await);
    let ctx = state.identity_runtime();
    if let Some(items) = value
        .get_mut("items")
        .and_then(|items| items.as_array_mut())
    {
        for item in items.iter_mut() {
            if item["has_review"] != json!(true) {
                continue;
            }
            let Some(item_id) = item["item_id"].as_str().map(str::to_string) else {
                continue;
            };
            let outcome = async {
                let answer = client
                    .mine_review(&fingerprint, &item_id)
                    .await
                    .map_err(|error| error.message)?;
                let sender = answer["decided_by"]
                    .as_str()
                    .ok_or("the Store did not say who reviewed it")?
                    .to_string();
                let bytes =
                    serde_json::to_vec(&answer["review"]).map_err(|error| error.to_string())?;
                let accepted = ctx
                    .reviews
                    .accept_store_received(&bytes, &sender, &fingerprint)
                    .map_err(|error| error.to_string())?;
                Ok::<bool, String>(accepted)
            }
            .await;
            match outcome {
                Ok(true) => item["review"] = json!("received"),
                Ok(false) => item["review"] = json!("dismissed"),
                Err(error) => item["review_error"] = json!(error),
            }
        }
    }
    Json(value).into_response()
}

async fn store_withdraw(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let client = with_client!();
    Json(store_try!(
        client.withdraw(&store_fingerprint(&state), &id).await
    ))
    .into_response()
}

// ---- the owner's review (REQ-PAP-417) -----------------------------------------------

async fn store_review(State(state): State<AppState>) -> Response {
    let client = with_client!();
    Json(store_try!(
        client.review_queue(&store_fingerprint(&state)).await
    ))
    .into_response()
}

const REVIEW_PREVIEW_CSP: &str = "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; form-action 'none'";

fn has_http_equiv_attr(tag: &str) -> bool {
    let inner = &tag[5..tag.len().saturating_sub(1)];
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if inner[name_start..i].eq_ignore_ascii_case("http-equiv") {
            return true;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
        }
    }
    false
}

fn strip_preview_navigation_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut cursor = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let after_lt = &html[i + 1..];
            let tag_kind = if after_lt
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("meta"))
                && after_lt
                    .as_bytes()
                    .get(4)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
            {
                Some((false, i + 5))
            } else if after_lt
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("base"))
                && after_lt
                    .as_bytes()
                    .get(4)
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
            {
                Some((true, i + 5))
            } else {
                None
            };
            if let Some((always_strip, mut j)) = tag_kind {
                let mut quote: Option<u8> = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        break;
                    }
                    j += 1;
                }
                if j >= bytes.len() {
                    out.push_str(&html[cursor..i]);
                    cursor = bytes.len();
                    break;
                }
                let tag = &html[i..=j];
                if always_strip || has_http_equiv_attr(tag) {
                    out.push_str(&html[cursor..i]);
                    cursor = j + 1;
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    if cursor < html.len() {
        out.push_str(&html[cursor..]);
    }
    out
}

pub(crate) fn render_review_preview(bytes: &[u8]) -> Response {
    if bytes
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|b| *b == b'{')
    {
        let verified = crate::plugins::store_package::verify_signed_skill_package(bytes);
        if verified.verdict != crate::plugins::store_package::SkillPackageVerdict::Verified {
            return refuse(
                "not_verified",
                "The skill package could not be checked: its signature does not verify.",
            );
        }
        let html = crate::plugins::store_package::render_skill_review_html(&verified);
        return (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (header::CONTENT_SECURITY_POLICY, REVIEW_PREVIEW_CSP),
            ],
            html,
        )
            .into_response();
    }
    let presented = crate::ledger::proof::verify_presented(bytes);
    if presented.verdict != crate::ledger::proof::Verdict::Verified {
        return refuse(
            "not_verified",
            "The document could not be checked: its signature does not verify.",
        );
    }
    let Ok(html) = std::str::from_utf8(bytes) else {
        return refuse(
            "not_verified",
            "The document could not be checked: its signature does not verify.",
        );
    };
    let sanitized = strip_preview_navigation_tags(html);
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, REVIEW_PREVIEW_CSP),
        ],
        sanitized,
    )
        .into_response()
}

/// The waiting document as the owner sees it: in a frame where nothing runs
/// and nothing is loaded from the network.
async fn store_review_preview(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let client = with_client!();
    let bytes = store_try!(
        client
            .review_artifact(&store_fingerprint(&state), &id)
            .await
    );
    render_review_preview(&bytes)
}

#[derive(Deserialize)]
struct StoreDecisionBody {
    decision: String,
    reason: Option<String>,
}

// ---- Open in full and return with comments (issue #1748, REQ-PAP-417) ----------

/// The waiting offer `id` in the owner's queue.
// The refusal is the HTTP response itself; boxing it would add an allocation to every refusal.
#[allow(clippy::result_large_err)]
async fn store_queue_row(
    client: &crate::store_client::StoreClient,
    fingerprint: &str,
    id: &str,
) -> Result<serde_json::Value, Response> {
    let queue = client
        .review_queue(fingerprint)
        .await
        .map_err(store_refusal)?;
    queue["items"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["item_id"] == json!(id))
                .cloned()
        })
        .ok_or_else(|| refuse("not_waiting", "This offer is no longer waiting for review."))
}

/// The owner's received copy of the offer's exact signed version, if any.
fn store_review_copy(
    ctx: &crate::identities::IdentityRuntime,
    row: &serde_json::Value,
) -> Result<Option<DocumentMeta>, ApiError> {
    let (Some(hash), Some(author)) = (row["content_hash"].as_str(), row["fingerprint"].as_str())
    else {
        return Ok(None);
    };
    Ok(ctx.store.list()?.into_iter().find(|meta| {
        meta.immutable
            && meta.pedigree.as_ref().is_some_and(|pedigree| {
                pedigree.root.content_hash == hash && pedigree.root.node == author
            })
    }))
}

/// Open: the offered version as a received original in the top folder, the
/// same read-only, signature-checked copy Get makes. A second Open returns it.
async fn store_review_open(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Response {
    let client = with_client!();
    let fingerprint = store_fingerprint(&state);
    let row = match store_queue_row(&client, &fingerprint, &id).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    if row["kind"] == "skills" {
        return refuse(
            "bad_request",
            "Skill packages are inspected in the review preview rather than opened as documents.",
        );
    }
    let artifact = store_try!(client.review_artifact(&fingerprint, &id).await);
    let presented = crate::ledger::proof::verify_presented(&artifact);
    let Some(entry) = presented
        .entry
        .as_ref()
        .filter(|_| presented.verdict == crate::ledger::proof::Verdict::Verified)
    else {
        return refuse(
            "not_verified",
            "The document could not be checked: its signature does not verify.",
        );
    };
    if Some(entry.content_hash.as_str()) != row["content_hash"].as_str()
        || Some(entry.author.as_str()) != row["fingerprint"].as_str()
    {
        return refuse(
            "store_changed",
            "The document the Store sent is not the one it lists.",
        );
    }
    let ctx = state.identity_runtime();
    let meta = match import_received_into(&state, &ctx, &artifact, None) {
        Ok(meta) => meta,
        Err(error) => return error.into_response(),
    };
    let peer = match peer_for_author(&ctx, &entry.author) {
        Ok(peer) => peer,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = ctx.authors.remember_disambiguated(
        &artifact,
        row["author_name"].as_str().unwrap_or_default(),
        peer.as_ref(),
    ) {
        return ApiError::from(error).into_response();
    }
    Json(json!({"document_id": meta.id})).into_response()
}

/// How many unsent review comments the owner's copy holds.
async fn store_review_comments(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Response {
    let client = with_client!();
    let row = match store_queue_row(&client, &store_fingerprint(&state), &id).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    if row["kind"] == "skills" {
        return Json(json!({"document_id": null, "count": 0})).into_response();
    }
    let ctx = state.identity_runtime();
    let counted = (|| -> Result<serde_json::Value, ApiError> {
        let Some(meta) = store_review_copy(&ctx, &row)? else {
            return Ok(json!({"document_id": null, "count": 0}));
        };
        let source = source_from_meta(&meta)?;
        let count = ctx
            .reviews
            .list_local(&source)?
            .iter()
            .filter(|comment| {
                matches!(
                    comment.state,
                    ReviewDeliveryState::Private | ReviewDeliveryState::Failed
                )
            })
            .count();
        Ok(json!({"document_id": meta.id, "count": count}))
    })();
    match counted {
        Ok(value) => Json(value).into_response(),
        Err(error) => error.into_response(),
    }
}

/// Return with comments: decline with the reason, and send the copy's comments
/// to the publisher through the Store as the owner's signed review.
async fn store_review_return(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<StoreReasonBody>,
) -> Response {
    let client = with_client!();
    let ctx = match state.sensitive_identity().await {
        Ok(ctx) => ctx,
        Err(error) => return error.into_response(),
    };
    let fingerprint = ctx.identity.fingerprint();
    let row = match store_queue_row(&client, &fingerprint, &id).await {
        Ok(row) => row,
        Err(response) => return response,
    };
    if row["kind"] == "skills" {
        return refuse(
            "bad_request",
            "Skill packages are inspected in the review preview rather than opened as documents.",
        );
    }
    let prepared = (|| -> Result<Option<(crate::reviews::ReviewSource, Vec<String>, SignedReviewEnvelope)>, ApiError> {
        let Some(meta) = store_review_copy(&ctx, &row)? else { return Ok(None) };
        let source = source_from_meta(&meta)?;
        let selected = ctx.reviews.claim_all_for_sending(&source)?;
        if selected.is_empty() {
            return Ok(None);
        }
        let ids = selected.iter().map(|comment| comment.id.clone()).collect::<Vec<_>>();
        let payload = new_envelope_payload(source.clone(), source.author.clone(), fingerprint.clone(), fingerprint.clone(), &selected)?;
        let envelope = SignedReviewEnvelope::sign(payload, &ctx.identity)?;
        Ok(Some((source, ids, envelope)))
    })();
    let (source, ids, envelope) = match prepared {
        Ok(Some(prepared)) => prepared,
        Ok(None) => return (StatusCode::CONFLICT, Json(json!({"error": "no_comments", "message": "Open the document and comment on it first."}))).into_response(),
        Err(error) => return error.into_response(),
    };
    let review = match serde_json::to_value(&envelope) {
        Ok(value) => value,
        Err(error) => return ApiError::BadRequest(error.to_string()).into_response(),
    };
    match client
        .decide(
            &fingerprint,
            &id,
            "decline",
            Some(&body.reason),
            Some(&review),
        )
        .await
    {
        Ok(answer) => {
            let envelope_id = envelope.payload.envelope_id.clone();
            if let Err(error) = ctx.reviews.set_state(
                &source,
                &ids,
                ReviewDeliveryState::Delivered,
                Some(&envelope_id),
            ) {
                return ApiError::from(error).into_response();
            }
            Json(json!({"item": answer["item"], "envelope_id": envelope_id})).into_response()
        }
        Err(error) => {
            if let Err(state_error) =
                ctx.reviews
                    .set_state(&source, &ids, ReviewDeliveryState::Failed, None)
            {
                return ApiError::from(state_error).into_response();
            }
            store_refusal(error)
        }
    }
}

async fn store_decide(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<StoreDecisionBody>,
) -> Response {
    let client = with_client!();
    Json(store_try!(
        client
            .decide(
                &store_fingerprint(&state),
                &id,
                &body.decision,
                body.reason.as_deref(),
                None
            )
            .await
    ))
    .into_response()
}

#[derive(Deserialize)]
struct StoreReasonBody {
    reason: String,
}

#[derive(Deserialize)]
struct StoreKindBody {
    kind: String,
}

/// REQ-PAP-417 / DET-PAP-422 (issue #1749): move a waiting or listed offer to
/// another kind; the Store decides who may and answers `{item}`.
async fn store_set_kind(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<StoreKindBody>,
) -> Response {
    let client = with_client!();
    Json(store_try!(
        client
            .set_kind(&store_fingerprint(&state), &id, &body.kind)
            .await
    ))
    .into_response()
}

async fn store_take_down(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<StoreReasonBody>,
) -> Response {
    let client = with_client!();
    Json(store_try!(
        client
            .take_down(&store_fingerprint(&state), &id, &body.reason)
            .await
    ))
    .into_response()
}

#[cfg(test)]
mod store_preview_tests {
    use super::*;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn ut_pap_1040_review_preview_verifies_and_strips_meta_refresh() {
        // CONFORMANCE: REQ-PAP-417 / UT-PAP-1040
        // COUNTEREXAMPLE: store_review_preview serves an unverified artifact or retains
        // <meta http-equiv="refresh"> / <base> navigation tags in preview HTML.
        let unverified = render_review_preview(
            b"<html><head><meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\"></head><body><p>Unsigned</p></body></html>",
        );
        assert_eq!(unverified.status(), StatusCode::UNPROCESSABLE_ENTITY);

        let dir = tempfile::tempdir().unwrap();
        let identity =
            crate::ledger::identity::NodeIdentity::load_or_generate(&dir.path().join("node.key"))
                .unwrap();
        let html = r#"<!doctype html><html><head><title>PreviewDoc</title><meta http-equiv="refresh" content="0;url='https://evil.example/?x=1>2'"><meta charset="utf-8"><base href="https://evil.example/"></head><body data-papyrus-body><div data-papyrus-share-banner>Drafted with Papyrus</div><p>Verified content</p></body></html>"#;
        let ledger = crate::ledger::Ledger::new(dir.path().join("ledger.jsonl"));
        let entry = ledger
            .record(
                &identity,
                "doc-preview",
                html.as_bytes(),
                "2026-12-05T12:00:00Z".into(),
            )
            .unwrap();
        let artifact = crate::ledger::proof::embed(html, &entry)
            .unwrap()
            .into_bytes();

        let resp = render_review_preview(&artifact);
        assert_eq!(resp.status(), StatusCode::OK);
        let csp = resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            csp.contains("base-uri 'none'"),
            "CSP must lock base-uri: {csp}"
        );
        assert!(
            csp.contains("form-action 'none'"),
            "CSP must lock form-action: {csp}"
        );
        let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            !text.to_ascii_lowercase().contains("http-equiv"),
            "meta http-equiv must be stripped from preview: {text}"
        );
        assert!(
            !text.to_ascii_lowercase().contains("<base"),
            "<base> must be stripped from preview: {text}"
        );
        assert!(text.contains("<meta charset=\"utf-8\">"));
        assert!(text.contains("<p>Verified content</p>"));
    }
}
