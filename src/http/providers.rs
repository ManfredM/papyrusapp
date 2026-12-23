//! Provider and model catalogue HTTP translation (issue #418).

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, AppState};

pub(crate) fn composer_thinking(provider: &str) -> Option<serde_json::Value> {
    // REQ-PAP-404 / DET-PAP-408: the one vocabulary.
    crate::llm::thinking::vocabulary(provider).map(|v| v.projection(None))
}

pub(crate) fn composer_family(provider: &str, local: Option<bool>) -> &'static str {
    match provider {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "xai" => "xai",
        "gemini" => "gemini",
        "moonshot" => "moonshot",
        "deepseek" => "deepseek",
        _ if local == Some(true) => "local",
        _ => "hosted",
    }
}

/// DET-PAP-070 / DET-PAP-015: coerce a per-turn thinking_level onto the
/// selected provider's advertised vocabulary. `None` leaves yaml/provider
/// defaults in place.
pub(crate) fn resolve_composer_thinking(provider: &str, requested: Option<&str>) -> Option<String> {
    let spec = composer_thinking(provider)?;
    let default = spec.get("default")?.as_str()?.to_string();
    let levels = spec.get("levels")?.as_array()?;
    match requested {
        Some(level) if levels.iter().any(|value| value.as_str() == Some(level)) => {
            Some(level.to_string())
        }
        Some(_) => Some(default),
        None => None,
    }
}

/// REQ-PAP-345 / DET-PAP-340: validate against the actual local adapter,
/// preserving its configured default when the request has no override.
pub(crate) fn resolve_client_thinking(
    client: &dyn crate::llm::LlmClient,
    provider: &str,
    requested: Option<&str>,
) -> Result<Option<String>, String> {
    client
        .validate_thinking_override(requested)
        .map_err(|error| error.to_string())?;
    if let Some(spec) = client.local_thinking() {
        if let Some(level) = requested {
            if !spec["levels"]
                .as_array()
                .is_some_and(|levels| levels.iter().any(|v| v.as_str() == Some(level)))
            {
                return Err(format!(
                    "Unsupported local thinking level '{level}'; choose one of the levels this model offers."
                ));
            }
        }
        return Ok(requested.map(str::to_owned));
    }
    Ok(resolve_composer_thinking(provider, requested))
}

#[derive(Deserialize)]
struct ModelsQuery {
    function: Option<String>,
    legacy: Option<u8>,
}

/// REQ-PAP-040 / REQ-PAP-428 / DET-PAP-435: the function-aware model listing
/// (`GET /api/models?function=<f>`), preserving `?legacy=1` for one release.
async fn list_models(State(state): State<AppState>, Query(query): Query<ModelsQuery>) -> Response {
    crate::api::sync_active_borrowed_leases(&state);
    if query.legacy != Some(1) {
        let function = match query.function.as_deref() {
            Some(raw) => match crate::model_selection::Function::parse(raw) {
                Ok(function) => function,
                Err(message) => {
                    return ApiError::BadRequest(message).into_response();
                }
            },
            None => crate::model_selection::Function::Writing,
        };
        return Json(crate::model_selection::listing(
            &state.models,
            &state.identities.ui_preferences,
            function,
        ))
        .into_response();
    }
    let entries = state.models.snapshot();
    let catalogue_loading = state.models.start_due_refresh(&entries);
    let hidden = crate::model_selection::hidden_providers(&state.identities.ui_preferences);
    let mut list = Vec::with_capacity(entries.len());
    for (i, model) in entries.iter().enumerate() {
        let mut available = model.client.is_some();
        let mut unavailable_reason = model.unavailable_reason.clone();
        let routed_capabilities = match model
            .client
            .as_ref()
            .and_then(|_| state.models.routed_capabilities(&model.id))
        {
            Some(routed) => match routed {
                Ok(Some(capabilities)) if capabilities.models.is_empty() => {
                    available = false;
                    unavailable_reason = Some(
                        "No policy-approved routed model is available to this credential".into(),
                    );
                    Some(capabilities)
                }
                Ok(Some(capabilities)) if !capabilities.automatic => {
                    available = false;
                    unavailable_reason = Some("No current eligible model is available for this provider. Refresh models in Settings.".into());
                    Some(capabilities)
                }
                Ok(capabilities) => capabilities,
                Err(error) => {
                    available = false;
                    unavailable_reason = Some(error);
                    None
                }
            },
            None => None,
        };
        // REQ-PAP-101: origin and locality come from the provider that
        // actually selects the client, so the picker cannot present a
        // hosted destination as local. An unmapped provider yields no
        // origin rather than a plausible wrong one.
        let origin = crate::config::serving_origin(&model.provider);
        let local = origin.map(|value| value.local);
        let discovered = state.models.is_discovered(model);
        let levels = crate::function_model::levels_for_entry(&state.models, &entries, model);
        let thinking = if state.models.hosted_automatic(model) {
            None
        } else if model.client.is_none() {
            composer_thinking(&model.provider)
        } else if levels.is_empty() {
            None
        } else {
            model
                .client
                .as_ref()
                .and_then(|client| client.local_thinking())
                .or_else(|| composer_thinking(&model.provider))
        };
        let openai_plan_usage = model.provider == "openai" && state.models.openai_uses_plan_usage();
        let origin_display = origin.map(|value| {
            if openai_plan_usage {
                format!("{} (ChatGPT account)", value.display)
            } else {
                crate::llm::endpoints::origin_display(
                    &model.provider,
                    value.display,
                    &state.identities.ui_preferences,
                )
            }
        });
        let endpoint_region = if openai_plan_usage {
            Some("global")
        } else {
            crate::llm::endpoints::selected_option(
                &state.identities.ui_preferences,
                &model.provider,
            )
            .map(|opt| opt.id)
        };
        let mut value = json!({
            "id": model.id,
            "provider": model.provider,
            "catalogue_error": if hidden.contains(&model.provider) {
                None
            } else if model.provider == "ollama-cloud" {
                state.models.cloud_error()
            } else {
                state.models.hosted_entry_error(&model.id, &model.provider)
            },
            "label": model.label,
            "default": i == 0,
            "available": available,
            "unavailable_reason": unavailable_reason,
            "origin": origin_display,
            "endpoint_region": endpoint_region,
            "regional_locked": openai_plan_usage,
            "local": local,
            "blurb": model.blurb,
            "web_search": crate::llm::web_search::enabled(&state.identities.ui_preferences, &model.provider),
            "automatic": state.models.hosted_automatic(model),
            "discovered": discovered,
            "family": composer_family(&model.provider, local),
            "thinking": thinking,
            "routed_capabilities": routed_capabilities,
            "catalogue_loading": catalogue_loading,
            "file_upload": model.file_upload.as_ref().map(|capability| json!({
                "mime_types": capability.mime_types,
            })),
        });
        if let Some(offered) = state.models.hosted_offered(model) {
            value["offered"] = json!(offered);
        }
        if model.provider == "ollama-cloud" && !state.models.ollama_cloud_configured() {
            value["offered"] = json!(false);
            value["catalogue_error"] = json!(null);
        }
        if model.provider == "ollama-cloud" {
            value["model_card_url"] = json!(state.models.cloud_model_card(model));
        }
        if matches!(model.provider.as_str(), "mistralrs" | "prism") {
            value["local_enabled"] = json!(state.models.local_enabled(&model.id));
        }
        // Preparation detail is only meaningful for models Papyrus itself
        // downloads and loads; it must not overwrite `local` above, which
        // covers every locally served model including local Ollama.
        let preparation = state.models.preparation_for(&model.id);
        if let (Some(model), Some(preparation)) = (value.as_object_mut(), preparation.as_object()) {
            model.extend(
                preparation
                    .iter()
                    .filter(|(key, _)| key.as_str() != "local")
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
        }
        list.push(value);
    }
    // Issue #996: a model file still being checked keeps the browser re-reading too.
    if list.iter().any(|model| model["verifying"] == true) {
        for model in &mut list {
            model["catalogue_loading"] = json!(true);
        }
    }
    Json(json!(list)).into_response()
}

// REQ-PAP-354 / DET-PAP-347: force independent catalogues without cross-provider failure;
// skip unselected (hidden) cloud providers and unconfigured Ollama Cloud.
async fn refresh_catalogues(State(state): State<AppState>) -> Response {
    let hidden = crate::model_selection::hidden_providers(&state.identities.ui_preferences);
    state
        .models
        .refresh_selected_catalogues(&hidden, true)
        .await;
    state.models.refresh_routed().await;
    let errors: Vec<_> = crate::model_registry::hosted_catalogue::PROVIDERS
        .iter()
        .filter(|p| !hidden.contains(**p))
        .filter_map(|p| state.models.hosted_error(p))
        .chain(
            (!hidden.contains("ollama-cloud") && state.models.ollama_cloud_configured())
                .then(|| state.models.cloud_error())
                .flatten(),
        )
        .collect();
    Json(json!({ "error": if errors.is_empty() { None } else { Some(errors.join("\n")) } }))
        .into_response()
}

async fn refresh_cloud(State(state): State<AppState>) -> Response {
    state.models.refresh_ollama_cloud(true).await;
    Json(json!({ "error": state.models.cloud_error() })).into_response()
}

/// REQ-PAP-063: start a native GGUF download after the author approves.
async fn prepare_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match state.models.start_native_prepare(&id) {
        Ok(outcome) => Ok(Json(json!({ "outcome": outcome })).into_response()),
        Err(error) => Err(ApiError::BadRequest(error)),
    }
}

// REQ-PAP-353 / DET-PAP-346: native-model authorization, separate from visibility.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalModelRequest {
    enabled: bool,
}
async fn set_local_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<LocalModelRequest>,
) -> Result<Response, ApiError> {
    state
        .models
        .set_local_enabled(&id, request.enabled)
        .map_err(ApiError::BadRequest)?;
    Ok(Json(json!({ "enabled": request.enabled })).into_response())
}

/// Provider-key metadata only. Secret values never cross the HTTP boundary.
async fn list_provider_keys(State(state): State<AppState>) -> Response {
    let keys = crate::secrets::PROVIDER_KEYS
        .iter()
        .map(|(provider, account)| {
            let (source, has_api_key, removable) = crate::secrets::credential_metadata(account);
            let mut row = json!({
                "provider": provider,
                "credential_name": account,
                "configured": has_api_key,
                "source": source,
                "removable": removable,
                "mutable": crate::secrets::credentials_mutable(),
            });
            if *provider == "openai" {
                let oauth_status = state.models.openai_oauth().status();
                let oauth_connected = state.models.openai_oauth().is_connected();
                let pref = state.models.openai_auth_mode_preference();
                let active_mode = state.models.active_openai_auth_mode();
                row["has_api_key"] = json!(has_api_key);
                row["configured"] = json!(has_api_key || oauth_connected);
                row["auth_mode"] = json!(active_mode.as_str());
                row["auth_mode_preference"] = json!(pref.map(|m| m.as_str()));
                row["chatgpt_oauth"] = json!(oauth_status);
                row["regional_locked"] = json!(state.models.openai_uses_plan_usage());
            }
            row
        })
        .collect::<Vec<_>>();
    Json(json!(keys)).into_response()
}

async fn openai_oauth_status(State(state): State<AppState>) -> Response {
    Json(state.models.openai_oauth().status()).into_response()
}

async fn openai_oauth_start(State(state): State<AppState>) -> Result<Response, ApiError> {
    if !crate::secrets::test_overrides_permitted() {
        crate::secrets::require_mutable_credentials().map_err(ApiError::BadRequest)?;
    }
    let models = state.models.clone();
    let identities = state.identities.clone();
    let on_connected: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
        let _ = identities.ui_preferences.set(
            crate::openai_oauth::PREFERENCE_AUTH_MODE,
            Some(
                crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth
                    .as_str()
                    .to_owned(),
            ),
        );
        let _ =
            models.set_openai_auth_mode(Some(crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth));
    });
    let status = state
        .models
        .openai_oauth()
        .start_sign_in(on_connected)
        .await
        .map_err(ApiError::BadRequest)?;
    #[cfg(debug_assertions)]
    if crate::secrets::test_overrides_permitted() {
        let mut body = serde_json::to_value(&status).unwrap_or_else(|_| json!({}));
        if let Some(url) = state.models.openai_oauth().debug_pending_authorize_url() {
            body["debug_authorize_url"] = json!(url);
        }
        return Ok(Json(body).into_response());
    }
    Ok(Json(status).into_response())
}

async fn openai_oauth_cancel(State(state): State<AppState>) -> Response {
    Json(state.models.openai_oauth().cancel_sign_in()).into_response()
}

async fn openai_oauth_disconnect(State(state): State<AppState>) -> Result<Response, ApiError> {
    if !crate::secrets::test_overrides_permitted() {
        crate::secrets::require_mutable_credentials().map_err(ApiError::BadRequest)?;
    }
    let mut guard = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::Credential(
            crate::provider_runtime::CredentialMutation::Remove,
        ),
        Some("openai"),
    )
    .await
    .map_err(ApiError::BadRequest)?;
    let remote_revoked = state
        .models
        .openai_oauth()
        .disconnect()
        .await
        .map_err(ApiError::BadRequest)?;
    let _ = state
        .identities
        .ui_preferences
        .set(crate::openai_oauth::PREFERENCE_AUTH_MODE, None);
    let _ = state.models.set_openai_auth_mode(None);
    guard.finish().map_err(ApiError::BadRequest)?;
    Ok(Json(json!({
        "disconnected": true,
        "remote_revoked": remote_revoked,
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderKeyRequest {
    value: String,
}

async fn save_provider_key(
    State(state): State<AppState>,
    Path(provider): Path<String>,
    Json(request): Json<ProviderKeyRequest>,
) -> Result<Response, ApiError> {
    crate::secrets::require_mutable_credentials().map_err(ApiError::BadRequest)?;
    let _cleanup = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::Credential(
            crate::provider_runtime::CredentialMutation::Save,
        ),
        Some(&provider),
    )
    .await
    .map_err(ApiError::BadRequest)?;
    crate::provider_runtime::policy(&provider)
        .save_credential(&state.models, &provider, &request.value)
        .map_err(ApiError::BadRequest)?;
    Ok(Json(json!({ "configured": true, "active": true })).into_response())
}

async fn remove_provider_key(
    State(state): State<AppState>,
    Path(provider): Path<String>,
) -> Result<Response, ApiError> {
    crate::secrets::require_mutable_credentials().map_err(ApiError::BadRequest)?;
    let _cleanup = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::Credential(
            crate::provider_runtime::CredentialMutation::Remove,
        ),
        Some(&provider),
    )
    .await
    .map_err(ApiError::BadRequest)?;
    state
        .models
        .remove_provider_key(&provider)
        .map_err(ApiError::BadRequest)?;
    crate::api::revoke_lent_keys_matching(&state, Some(&provider), None).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Authenticated provider credential routes are grouped with the catalogue
/// translation while the root router owns only security-layer composition.
pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new()
        .route("/models", get(list_models))
        .route("/models/{id}/prepare", post(prepare_model))
        .route("/models/{id}/enabled", post(set_local_model))
        .route("/models/ollama-cloud/refresh", post(refresh_cloud))
        .route("/models/refresh", post(refresh_catalogues))
        .route("/provider-keys", get(list_provider_keys))
        .route(
            "/provider-keys/{provider}",
            post(save_provider_key).delete(remove_provider_key),
        )
        .route("/openai/oauth/status", get(openai_oauth_status))
        .route("/openai/oauth/start", post(openai_oauth_start))
        .route("/openai/oauth/cancel", post(openai_oauth_cancel))
        .route("/openai/oauth/disconnect", post(openai_oauth_disconnect))
}

#[cfg(test)]
mod tests {
    use super::{composer_family, resolve_composer_thinking, ProviderKeyRequest};

    #[test]
    fn it_pap_168_anthropic_provider_request_is_key_only() {
        // CONFORMANCE: REQ-PAP-262 / IT-PAP-168
        // COUNTEREXAMPLE: the provider-key API still accepts a workspace_id
        // property and therefore preserves a second Anthropic setting.
        let request: ProviderKeyRequest = serde_json::from_value(serde_json::json!({
            "value": "sk-ant-workspace-scoped"
        }))
        .expect("the single API-key property is accepted");
        assert_eq!(request.value, "sk-ant-workspace-scoped");
        assert!(
            serde_json::from_value::<ProviderKeyRequest>(serde_json::json!({
                "value": "sk-ant-workspace-scoped",
                "workspace_id": "wrkspc_forbidden"
            }))
            .is_err()
        );
    }

    #[test]
    fn ut_pap_342_resolve_composer_thinking() {
        // CONFORMANCE: REQ-PAP-195 / UT-PAP-342
        // CONFORMANCE: REQ-PAP-101 / UT-PAP-342
        // COUNTEREXAMPLE: Grok `none` is forwarded so the adapter sends an
        // illegal effort, or Ollama still receives a thinking_level.
        assert_eq!(
            resolve_composer_thinking("openai", Some("low")).as_deref(),
            Some("low")
        );
        assert_eq!(
            resolve_composer_thinking("xai", Some("medium")).as_deref(),
            Some("medium")
        );
        assert_eq!(
            resolve_composer_thinking("gemini", Some("high")).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_composer_thinking("moonshot", Some("low")).as_deref(),
            Some("low")
        );
        assert_eq!(
            resolve_composer_thinking("xai", Some("none")).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_composer_thinking("gemini", Some("minimal")).as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_composer_thinking("moonshot", Some("medium")).as_deref(),
            Some("max")
        );
        assert_eq!(
            resolve_composer_thinking("deepseek", Some("none")).as_deref(),
            Some("none")
        );
        assert_eq!(
            resolve_composer_thinking("deepseek", Some("medium")).as_deref(),
            Some("max")
        );
        assert_eq!(
            resolve_composer_thinking("openai", Some("ultra")).as_deref(),
            Some("medium")
        );
        assert_eq!(resolve_composer_thinking("ollama", Some("high")), None);
        assert_eq!(
            resolve_composer_thinking("ollama-cloud", Some("high")),
            None
        );
        assert_eq!(resolve_composer_thinking("mistralrs", Some("high")), None);
        assert_eq!(resolve_composer_thinking("xai", None), None);
        assert_eq!(resolve_composer_thinking("gemini", None), None);
        assert_eq!(composer_family("openai", Some(false)), "openai");
        assert_eq!(composer_family("xai", Some(false)), "xai");
        assert_eq!(composer_family("gemini", Some(false)), "gemini");
        assert_eq!(composer_family("moonshot", Some(false)), "moonshot");
        assert_eq!(composer_family("deepseek", Some(false)), "deepseek");
        assert_eq!(composer_family("ollama", Some(true)), "local");
        assert_eq!(composer_family("mistralrs", Some(true)), "local");
        assert_eq!(composer_family("ollama-cloud", Some(false)), "hosted");
    }
}

#[cfg(test)]
mod local_thinking_tests {
    use super::*;
    use crate::config::{NativeLlmConfig, NativeQuantization};
    use crate::llm::{LlamaCppClient, LlmClient};

    /// CONFORMANCE: REQ-PAP-345 / IT-PAP-254
    /// COUNTEREXAMPLE: legacy provider naming strips a real llama.cpp dial,
    /// a stale Max selection starts inference, or Ollama advertises budgets.
    #[test]
    fn it_pap_254_actual_local_adapter_admission() {
        let config = NativeLlmConfig {
            revision: None,
            uqff: None,
            quantization: NativeQuantization::None,
            force_cpu: true,
            max_tokens: 777,
        };
        let client = LlamaCppClient::new("ggml-org/gemma-4-31B-it-GGUF".into(), config)
            .with_thinking_level(Some("low".into()));
        assert_eq!(
            client.local_thinking(),
            Some(
                json!({"levels":["none","low","medium","high"],"default":"low","kind":"token_budget"})
            )
        );
        assert_eq!(
            resolve_client_thinking(&client, "mistralrs", None),
            Ok(None)
        );
        for level in ["none", "low", "medium", "high"] {
            assert_eq!(
                resolve_client_thinking(&client, "mistralrs", Some(level)),
                Ok(Some(level.into()))
            );
            assert_eq!(
                client
                    .with_thinking_override(Some(level))
                    .unwrap()
                    .local_thinking()
                    .unwrap()["default"],
                level
            );
        }
        for invalid in ["", "max", "xhigh", "LOW"] {
            assert!(resolve_client_thinking(&client, "mistralrs", Some(invalid))
                .unwrap_err()
                .contains("Unsupported local thinking"));
        }
        let ollama =
            crate::llm::ollama::OllamaClient::new("http://localhost:11434".into(), "local".into());
        assert!(ollama.local_thinking().is_none());
        assert_eq!(
            resolve_client_thinking(&ollama, "ollama", Some("high")),
            Ok(None)
        );
    }
}
