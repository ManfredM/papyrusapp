//! Authenticated Agent Plugin lifecycle API (DET-PAP-197).

use std::path::PathBuf;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use zeroize::Zeroize;

use crate::api::{ApiError, AppState};

#[derive(Debug, Deserialize)]
struct CollectionQuery {
    cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EnabledRequest {
    revision: u64,
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct ShieldExclusionRequest {
    revision: u64,
    excluded: bool,
}

#[derive(Debug, Deserialize)]
struct SkillGatedRequest {
    revision: u64,
    skill_gated: bool,
}

#[derive(Debug, Deserialize)]
struct CredentialRequest {
    value: String,
}

#[derive(Debug, Deserialize)]
struct ReplacementRequest {
    revision: u64,
}

impl Drop for CredentialRequest {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

#[derive(Debug, Deserialize)]
struct RemovalRequest {
    revision: u64,
    plugin_name: String,
    retain_data: bool,
    retain_credentials: bool,
}

async fn list_plugins(
    State(state): State<AppState>,
    Query(query): Query<CollectionQuery>,
) -> Result<Response, ApiError> {
    Ok(Json(state.plugins.collection(query.cursor.as_deref()).await?).into_response())
}

async fn list_authoring_skills(State(state): State<AppState>) -> Response {
    let skills = state
        .plugins
        .authoring_snapshot()
        .skills
        .iter()
        .map(|skill| {
            serde_json::json!({
                "name": skill.name,
                "description": skill.description,
                "owner": skill.owner,
            })
        })
        .collect::<Vec<_>>();
    Json(skills).into_response()
}

async fn read_plugin(
    State(state): State<AppState>,
    Path(installation_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(state.plugins.detail(&installation_id).await?).into_response())
}

async fn select_review(State(state): State<AppState>) -> Result<Response, ApiError> {
    let directory = tokio::task::spawn_blocking(choose_plugin_directory)
        .await
        .map_err(|error| ApiError::BadRequest(format!("plugin chooser failed: {error}")))?
        .map_err(ApiError::BadRequest)?;
    let directory = match selected_plugin_directory(directory) {
        Ok(directory) => directory,
        Err(status) => return Ok(status.into_response()),
    };
    Ok((
        StatusCode::CREATED,
        Json(state.plugins.review_directory(&directory)?),
    )
        .into_response())
}

async fn select_replacement_review(
    State(state): State<AppState>,
    Path(installation_id): Path<String>,
) -> Result<Response, ApiError> {
    let directory = tokio::task::spawn_blocking(choose_plugin_directory)
        .await
        .map_err(|error| ApiError::BadRequest(format!("plugin chooser failed: {error}")))?
        .map_err(ApiError::BadRequest)?;
    let directory = match selected_plugin_directory(directory) {
        Ok(directory) => directory,
        Err(status) => return Ok(status.into_response()),
    };
    Ok((
        StatusCode::CREATED,
        Json(
            state
                .plugins
                .review_replacement_directory(&installation_id, &directory)?,
        ),
    )
        .into_response())
}

async fn read_review(
    State(state): State<AppState>,
    Path(review_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(state.plugins.review(&review_id)?).into_response())
}

async fn cancel_review(
    State(state): State<AppState>,
    Path(review_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok(Json(state.plugins.cancel_review(&review_id)?).into_response())
}

async fn install_review(
    State(state): State<AppState>,
    Path(review_id): Path<String>,
) -> Result<Response, ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(state.plugins.install_disabled(&review_id).await?),
    )
        .into_response())
}

async fn replace_review(
    State(state): State<AppState>,
    Path(review_id): Path<String>,
    Json(request): Json<ReplacementRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .confirm_replacement(&review_id, request.revision)
            .await?,
    )
    .into_response())
}

async fn set_review_credential(
    State(state): State<AppState>,
    Path((review_id, server_id, credential_id)): Path<(String, String, String)>,
    Json(request): Json<CredentialRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(state.plugins.set_review_credential(
        &review_id,
        &server_id,
        &credential_id,
        request.value.as_bytes(),
    )?)
    .into_response())
}

async fn set_plugin_enabled(
    State(state): State<AppState>,
    Path(installation_id): Path<String>,
    Json(request): Json<EnabledRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_plugin_enabled(&installation_id, request.revision, request.enabled)
            .await?,
    )
    .into_response())
}

async fn set_skill_enabled(
    State(state): State<AppState>,
    Path((installation_id, skill_id)): Path<(String, String)>,
    Json(request): Json<EnabledRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_skill_enabled(
                &installation_id,
                &skill_id,
                request.revision,
                request.enabled,
            )
            .await?,
    )
    .into_response())
}

async fn set_server_enabled(
    State(state): State<AppState>,
    Path((installation_id, server_id)): Path<(String, String)>,
    Json(request): Json<EnabledRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_server_enabled(
                &installation_id,
                &server_id,
                request.revision,
                request.enabled,
            )
            .await?,
    )
    .into_response())
}

async fn set_server_shield_exclusion(
    State(state): State<AppState>,
    Path((installation_id, server_id)): Path<(String, String)>,
    Json(request): Json<ShieldExclusionRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_server_shield_exclusion(
                &installation_id,
                &server_id,
                request.revision,
                request.excluded,
            )
            .await?,
    )
    .into_response())
}

async fn set_server_skill_gated(
    State(state): State<AppState>,
    Path((installation_id, server_id)): Path<(String, String)>,
    Json(request): Json<SkillGatedRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_server_skill_gated(
                &installation_id,
                &server_id,
                request.revision,
                request.skill_gated,
            )
            .await?,
    )
    .into_response())
}

async fn probe_server(
    State(state): State<AppState>,
    Path((installation_id, server_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .probe_server(&installation_id, &server_id)
            .await?,
    )
    .into_response())
}

async fn set_credential(
    State(state): State<AppState>,
    Path((installation_id, server_id, credential_id)): Path<(String, String, String)>,
    Json(request): Json<CredentialRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .set_credential(
                &installation_id,
                &server_id,
                &credential_id,
                request.value.as_bytes(),
            )
            .await?,
    )
    .into_response())
}

async fn delete_credential(
    State(state): State<AppState>,
    Path((installation_id, server_id, credential_id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .delete_credential(&installation_id, &server_id, &credential_id)
            .await?,
    )
    .into_response())
}

async fn remove_plugin(
    State(state): State<AppState>,
    Path(installation_id): Path<String>,
    Json(request): Json<RemovalRequest>,
) -> Result<Response, ApiError> {
    let detail = state.plugins.detail(&installation_id).await?;
    if request.plugin_name != detail.summary.name {
        return Err(ApiError::BadRequest(
            "typed plugin name does not match this installation".into(),
        ));
    }
    Ok(Json(
        state
            .plugins
            .remove(
                &installation_id,
                request.revision,
                request.retain_data,
                request.retain_credentials,
            )
            .await?,
    )
    .into_response())
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .route("/plugin-authoring/skills", get(list_authoring_skills))
        .route("/plugins", get(list_plugins))
        .route("/plugins/{installation_id}", get(read_plugin))
        .route(
            "/plugins/{installation_id}/enabled",
            put(set_plugin_enabled),
        )
        .route(
            "/plugins/{installation_id}/replacement-reviews",
            post(select_replacement_review),
        )
        .route(
            "/plugins/{installation_id}/skills/{skill_id}/enabled",
            put(set_skill_enabled),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/enabled",
            put(set_server_enabled),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/privacy-shield-exclusion",
            put(set_server_shield_exclusion),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/skill-gated",
            put(set_server_skill_gated),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/probe",
            post(probe_server),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/authorize",
            post(authorize_server),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/disconnect",
            post(disconnect_server),
        )
        .route(
            "/plugins/{installation_id}/servers/{server_id}/credentials/{credential_id}",
            put(set_credential).delete(delete_credential),
        )
        .route("/plugins/{installation_id}/remove", post(remove_plugin))
        .route("/plugin-reviews", post(select_review))
        .route(
            "/plugin-reviews/{review_id}",
            get(read_review).delete(cancel_review),
        )
        .route("/plugin-reviews/{review_id}/install", post(install_review))
        .route("/plugin-reviews/{review_id}/replace", post(replace_review))
        .route(
            "/plugin-reviews/{review_id}/servers/{server_id}/credentials/{credential_id}",
            put(set_review_credential),
        )
}

use crate::native_paths::choose_plugin_directory;

async fn authorize_server(
    State(state): State<AppState>,
    Path((installation, server)): Path<(String, String)>,
    Json(request): Json<ReplacementRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .authorize_server(&installation, &server, request.revision)
            .await?,
    )
    .into_response())
}

async fn disconnect_server(
    State(state): State<AppState>,
    Path((installation, server)): Path<(String, String)>,
    Json(request): Json<ReplacementRequest>,
) -> Result<Response, ApiError> {
    Ok(Json(
        state
            .plugins
            .disconnect_server(&installation, &server, request.revision)
            .await?,
    )
    .into_response())
}

fn selected_plugin_directory(directory: Option<PathBuf>) -> Result<PathBuf, StatusCode> {
    directory.ok_or(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{selected_plugin_directory, SkillGatedRequest};
    use axum::http::StatusCode;
    use std::path::Path;

    #[test]
    fn plugin_directory_output_distinguishes_cancellation_from_failure() {
        // CONFORMANCE: REQ-PAP-212 / UT-PAP-246
        // COUNTEREXAMPLE: a typed cancelled selection creates a partial review
        // instead of returning the existing empty success response.
        assert_eq!(
            selected_plugin_directory(Some(Path::new("/tmp/selected").to_path_buf())).unwrap(),
            Path::new("/tmp/selected")
        );
        assert_eq!(selected_plugin_directory(None), Err(StatusCode::NO_CONTENT));
    }

    #[test]
    fn skill_gated_request_deserializes_expected_payload() {
        // CONFORMANCE: REQ-PAP-224 / UT-PAP-247
        // COUNTEREXAMPLE: HTTP request DTO field diverges from frontend JSON body.
        let parsed: SkillGatedRequest =
            serde_json::from_str(r#"{"revision": 3, "skill_gated": true}"#).unwrap();
        assert_eq!(parsed.revision, 3);
        assert!(parsed.skill_gated);
    }
}
