// Authenticated HTTP endpoints for custom color schemes and workspace
// background images (REQ-PAP-472 / SYS-PAP-269 / DET-PAP-496, issue #2381).

use crate::custom_themes::{
    generate_background_with_backend, generate_palette_with_client, BackgroundSource,
    CreateThemeInput, CustomThemeError, ThemeTokens, UpdateThemeInput, MAX_BACKGROUND_BYTES,
};
use crate::illustrations::consent::is_local_writing_provider;
use crate::illustrations::gemini::GeminiIllustrationBackend;
use crate::illustrations::local::LocalFluxIllustrationBackend;
use crate::illustrations::IllustrationBackend;
use crate::tool_controls::IllustrationProvider;

fn custom_theme_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/appearance/custom-themes",
            get(list_custom_themes).post(create_custom_theme),
        )
        .route(
            "/appearance/custom-themes/active",
            put(set_active_custom_theme),
        )
        .route(
            "/appearance/custom-themes/generate",
            post(generate_custom_theme),
        )
        .route(
            "/appearance/custom-themes/repair",
            post(repair_custom_theme_palette),
        )
        .route(
            "/appearance/custom-themes/generate-background",
            post(generate_custom_theme_background),
        )
        .route(
            "/appearance/custom-themes/upload-background",
            post(upload_custom_theme_background)
                .layer(DefaultBodyLimit::max(MAX_BACKGROUND_BYTES + 65_536)),
        )
        .route(
            "/appearance/custom-themes/staging/{token}",
            get(read_staged_custom_theme_background),
        )
        .route(
            "/appearance/custom-themes/{id}",
            put(update_custom_theme).delete(delete_custom_theme),
        )
        .route(
            "/appearance/custom-themes/{id}/background",
            get(read_custom_theme_background),
        )
        .route(
            "/appearance/workspace-background",
            get(read_workspace_background)
                .put(set_workspace_background)
                .delete(delete_workspace_background),
        )
}

fn custom_theme_error_response(error: CustomThemeError) -> Response {
    let status = match &error {
        CustomThemeError::InvalidInput(_) | CustomThemeError::LimitReached(_) => {
            StatusCode::BAD_REQUEST
        }
        CustomThemeError::NotFound(_) => StatusCode::NOT_FOUND,
        CustomThemeError::GenerationFailed(_) => StatusCode::BAD_GATEWAY,
        CustomThemeError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": error.to_string() }))).into_response()
}

fn default_writing_choice_or_first(
    state: &AppState,
) -> Option<(crate::model_selection::ModelChoice, String, String)> {
    if let Some(choice) = identity_default_writing_choice(state) {
        if let Ok(prepared) = crate::model_selection::resolve::prepare_choice(
            &state.models,
            crate::model_selection::Function::Writing,
            &choice,
        ) {
            return Some((
                choice,
                prepared.entry.provider,
                prepared.entry.label,
            ));
        }
    }
    let entries = state.models.snapshot();
    let fallback = entries.into_iter().find(|entry| entry.client.is_some())?;
    let model_ref = crate::model_selection::ModelRef::parse(&fallback.id).ok()?;
    Some((
        crate::model_selection::ModelChoice::with_model(model_ref),
        fallback.provider,
        fallback.label,
    ))
}

async fn resolve_writing_client(
    state: &AppState,
) -> Result<(Arc<dyn LlmClient>, String, String), Box<Response>> {
    if let Some(choice) = identity_default_writing_choice(state) {
        state
            .models
            .ensure_catalogue(Some(&choice.model.to_string()))
            .await;
        match crate::model_selection::resolve::resolve(
            &state.models,
            crate::model_selection::Function::Writing,
            &choice,
            "Generate a custom color scheme for Papyrus.",
            &[],
        )
        .await
        {
            Ok(resolved) => {
                let mut client = resolved.client;
                if let Some(without) = client.without_web_search() {
                    client = without;
                }
                return Ok((client, resolved.entry.provider, resolved.entry.label));
            }
            Err(refusal) => {
                return Err(Box::new(
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": refusal.reason })),
                    )
                        .into_response(),
                ));
            }
        }
    }

    let entries = state.models.snapshot();
    let Some(entry) = entries.into_iter().find(|e| e.client.is_some()) else {
        return Err(Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "No writing AI model is configured. Add a provider key or choose a default model in Settings."
                })),
            )
                .into_response(),
        ));
    };
    let model_ref = crate::model_selection::ModelRef::parse(&entry.id).map_err(|err| {
        Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": err.to_string() })),
            )
                .into_response(),
        )
    })?;
    let choice = crate::model_selection::ModelChoice::with_model(model_ref);
    let resolved = crate::model_selection::resolve::resolve(
        &state.models,
        crate::model_selection::Function::Writing,
        &choice,
        "Generate a custom color scheme for Papyrus.",
        &[],
    )
    .await
    .map_err(|refusal| {
        Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": refusal.reason })),
            )
                .into_response(),
        )
    })?;
    let mut client = resolved.client;
    if let Some(without) = client.without_web_search() {
        client = without;
    }
    Ok((client, resolved.entry.provider, resolved.entry.label))
}

fn appearance_capabilities(state: &AppState) -> serde_json::Value {
    let writing = default_writing_choice_or_first(state);
    let (ai_available, ai_model_label, writing_provider) = match writing {
        Some((_, provider, label)) => (true, Some(label), Some(provider)),
        None => (false, None, None),
    };
    let local_writing_model = writing_provider
        .as_deref()
        .is_some_and(is_local_writing_provider);

    let tool_settings = state.identities.tool_settings.get().ok();
    let gemini_key = state.models.has_gemini_key();
    let effective_provider = tool_settings
        .as_ref()
        .and_then(|s| s.illustrations.effective_provider(gemini_key));
    #[cfg(test)]
    let has_test_override = state.identities.custom_themes.illustration_override().is_some();
    #[cfg(not(test))]
    let has_test_override = false;

    let illustration_available = match effective_provider {
        Some(IllustrationProvider::Gemini) => gemini_key || has_test_override,
        Some(IllustrationProvider::Local) => {
            LocalFluxIllustrationBackend::from_env(None).is_ok() || has_test_override
        }
        None => false,
    };

    json!({
        "ai_available": ai_available,
        "ai_model_label": ai_model_label,
        "local_writing_model": local_writing_model,
        "illustration_provider": effective_provider.map(|p| p.as_str()),
        "illustration_available": illustration_available,
    })
}

async fn list_custom_themes(State(state): State<AppState>) -> Response {
    let snap = match state.identities.custom_themes.snapshot() {
        Ok(snap) => snap,
        Err(err) => return custom_theme_error_response(err),
    };
    Json(json!({
        "active_theme_id": snap.active_theme_id,
        "themes": snap.themes,
        "workspace_background": snap.workspace_background,
        "workspace_background_prompt": snap.workspace_background_prompt,
        "capabilities": appearance_capabilities(&state),
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerateCustomThemeRequest {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    base_theme_id: Option<String>,
    #[serde(default)]
    base_draft: Option<crate::custom_themes::CustomThemeDraft>,
    #[serde(default)]
    refinement: Option<String>,
}

async fn generate_custom_theme(
    State(state): State<AppState>,
    Json(req): Json<GenerateCustomThemeRequest>,
) -> Response {
    let base = if let Some(ref base_id) = req.base_theme_id {
        match state.identities.custom_themes.snapshot() {
            Ok(snap) => snap.themes.into_iter().find(|t| &t.id == base_id).map(|t| {
                crate::custom_themes::CustomThemeDraft {
                    name: t.name,
                    description: t.description,
                    prompt: t.prompt,
                    background_prompt: t.background_prompt,
                    light: t.light,
                    dark: t.dark,
                }
            }),
            Err(err) => return custom_theme_error_response(err),
        }
    } else {
        req.base_draft
    };
    let (client, _provider, label) = match resolve_writing_client(&state).await {
        Ok(resolved) => resolved,
        Err(resp) => return *resp,
    };
    match generate_palette_with_client(
        client.as_ref(),
        &req.prompt,
        base.as_ref(),
        req.refinement.as_deref(),
    )
    .await
    {
        Ok(draft) => Json(json!({
            "draft": draft,
            "model": label,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepairPaletteRequest {
    light: ThemeTokens,
    dark: ThemeTokens,
}

async fn repair_custom_theme_palette(Json(req): Json<RepairPaletteRequest>) -> Response {
    let light = match crate::custom_themes::repair_theme_tokens(&req.light, false) {
        Ok(tokens) => tokens,
        Err(err) => return custom_theme_error_response(err),
    };
    let dark = match crate::custom_themes::repair_theme_tokens(&req.dark, true) {
        Ok(tokens) => tokens,
        Err(err) => return custom_theme_error_response(err),
    };
    Json(json!({
        "light": light,
        "dark": dark,
        "issues": [],
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerateBackgroundRequest {
    prompt: String,
    #[serde(default)]
    consent_approved: bool,
}

async fn generate_custom_theme_background(
    State(state): State<AppState>,
    Json(req): Json<GenerateBackgroundRequest>,
) -> Response {
    let trimmed = req.prompt.trim();
    if trimmed.is_empty() {
        return custom_theme_error_response(CustomThemeError::InvalidInput(
            "Enter a background image description first".into(),
        ));
    }
    let tool_settings = match state.identities.tool_settings.get() {
        Ok(settings) => settings,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err })),
            )
                .into_response();
        }
    };
    let gemini_key = state.models.has_gemini_key();
    let Some(effective_provider) = tool_settings.illustrations.effective_provider(gemini_key)
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Background image generation is unavailable. Turn on Illustrations in Settings -> Tools or add a Google Gemini API key."
            })),
        )
            .into_response();
    };

    let writing_provider = default_writing_choice_or_first(&state).map(|(_, p, _)| p);
    let writing_is_local = writing_provider
        .as_deref()
        .is_some_and(is_local_writing_provider);

    if writing_is_local && effective_provider == IllustrationProvider::Gemini && !req.consent_approved
    {
        let preview: String = trimmed.chars().take(180).collect();
        let prompt_preview = if trimmed.chars().count() > 180 {
            format!("{preview}…")
        } else {
            preview
        };
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "consent_required": true,
                "provider": "gemini",
                "prompt_preview": prompt_preview,
                "error": "Your writing model runs locally. Confirm before sending this background prompt to Google Gemini.",
            })),
        )
            .into_response();
    }

    #[cfg(test)]
    let override_backend = state.identities.custom_themes.illustration_override();
    #[cfg(not(test))]
    let override_backend: Option<Arc<dyn IllustrationBackend>> = None;

    let (backend, source): (Arc<dyn IllustrationBackend>, BackgroundSource) =
        if let Some(mock) = override_backend {
            let src = match effective_provider {
                IllustrationProvider::Gemini => BackgroundSource::AiGemini,
                IllustrationProvider::Local => BackgroundSource::AiLocal,
            };
            (mock, src)
        } else if effective_provider == IllustrationProvider::Local {
            match LocalFluxIllustrationBackend::from_env(None) {
                Ok(local) => (Arc::new(local), BackgroundSource::AiLocal),
                Err(err) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": err.to_string() })),
                    )
                        .into_response();
                }
            }
        } else {
            match state.models.resolve_gemini_image_target().await {
                Ok((base_url, api_key, model_id)) => (
                    Arc::new(GeminiIllustrationBackend::new(base_url, api_key, model_id)),
                    BackgroundSource::AiGemini,
                ),
                Err(err) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": err.to_string() })),
                    )
                        .into_response();
                }
            }
        };

    let result = match generate_background_with_backend(backend.as_ref(), trimmed).await {
        Ok(res) => res,
        Err(err) => return custom_theme_error_response(err),
    };

    match state.identities.custom_themes.stage_background(
        &result.bytes,
        source,
        Some(result.model_id.clone()),
    ) {
        Ok(staged) => Json(json!({
            "background_token": staged.token,
            "media_type": staged.media_type,
            "byte_len": staged.byte_len,
            "source": staged.source.as_str(),
            "model_id": staged.model_id,
            "preview_url": format!("/api/appearance/custom-themes/staging/{}", staged.token),
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

async fn upload_custom_theme_background(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Response {
    let mut file_bytes: Option<Vec<u8>> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        if field.name() == Some("file") {
            match field.bytes().await {
                Ok(bytes) => {
                    if bytes.len() > MAX_BACKGROUND_BYTES {
                        return custom_theme_error_response(CustomThemeError::InvalidInput(
                            format!(
                                "Background image exceeds the {} MiB limit",
                                MAX_BACKGROUND_BYTES / (1024 * 1024)
                            ),
                        ));
                    }
                    file_bytes = Some(bytes.to_vec());
                    break;
                }
                Err(err) => {
                    return custom_theme_error_response(CustomThemeError::InvalidInput(
                        err.to_string(),
                    ));
                }
            }
        }
    }
    let Some(bytes) = file_bytes else {
        return custom_theme_error_response(CustomThemeError::InvalidInput(
            "Choose an image file to upload".into(),
        ));
    };
    match state
        .identities
        .custom_themes
        .stage_background(&bytes, BackgroundSource::Upload, None)
    {
        Ok(staged) => Json(json!({
            "background_token": staged.token,
            "media_type": staged.media_type,
            "byte_len": staged.byte_len,
            "source": staged.source.as_str(),
            "preview_url": format!("/api/appearance/custom-themes/staging/{}", staged.token),
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateCustomThemeRequest {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    background_prompt: String,
    light: ThemeTokens,
    dark: ThemeTokens,
    #[serde(default)]
    background_token: Option<String>,
    #[serde(default = "default_true")]
    activate: bool,
    #[serde(default)]
    preserve_manual_colors: bool,
}

fn default_true() -> bool {
    true
}

async fn create_custom_theme(
    State(state): State<AppState>,
    Json(req): Json<CreateCustomThemeRequest>,
) -> Response {
    match state.identities.custom_themes.create(CreateThemeInput {
        name: req.name,
        description: req.description,
        prompt: req.prompt,
        background_prompt: req.background_prompt,
        light: req.light,
        dark: req.dark,
        background_token: req.background_token,
        activate: req.activate,
        preserve_manual_colors: req.preserve_manual_colors,
    }) {
        Ok((theme, snap)) => (
            StatusCode::CREATED,
            Json(json!({
                "theme": theme,
                "active_theme_id": snap.active_theme_id,
                "themes": snap.themes,
                "workspace_background": snap.workspace_background,
                "workspace_background_prompt": snap.workspace_background_prompt,
            })),
        )
            .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateCustomThemeRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    background_prompt: Option<String>,
    #[serde(default)]
    light: Option<ThemeTokens>,
    #[serde(default)]
    dark: Option<ThemeTokens>,
    #[serde(default)]
    background_token: Option<String>,
    #[serde(default)]
    remove_background: bool,
    #[serde(default)]
    preserve_manual_colors: bool,
}

async fn update_custom_theme(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateCustomThemeRequest>,
) -> Response {
    match state.identities.custom_themes.update(
        &id,
        UpdateThemeInput {
            name: req.name,
            description: req.description,
            prompt: req.prompt,
            background_prompt: req.background_prompt,
            light: req.light,
            dark: req.dark,
            background_token: req.background_token,
            remove_background: req.remove_background,
            preserve_manual_colors: req.preserve_manual_colors,
        },
    ) {
        Ok((theme, snap)) => Json(json!({
            "theme": theme,
            "active_theme_id": snap.active_theme_id,
            "themes": snap.themes,
            "workspace_background": snap.workspace_background,
            "workspace_background_prompt": snap.workspace_background_prompt,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

async fn delete_custom_theme(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.identities.custom_themes.delete(&id) {
        Ok(snap) => Json(json!({
            "active_theme_id": snap.active_theme_id,
            "themes": snap.themes,
            "workspace_background": snap.workspace_background,
            "workspace_background_prompt": snap.workspace_background_prompt,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetActiveCustomThemeRequest {
    theme_id: Option<String>,
}

async fn set_active_custom_theme(
    State(state): State<AppState>,
    Json(req): Json<SetActiveCustomThemeRequest>,
) -> Response {
    match state.identities.custom_themes.set_active(req.theme_id) {
        Ok(snap) => Json(json!({
            "active_theme_id": snap.active_theme_id,
            "themes": snap.themes,
            "workspace_background": snap.workspace_background,
            "workspace_background_prompt": snap.workspace_background_prompt,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetWorkspaceBackgroundRequest {
    background_token: String,
    #[serde(default)]
    prompt: Option<String>,
}

async fn set_workspace_background(
    State(state): State<AppState>,
    Json(req): Json<SetWorkspaceBackgroundRequest>,
) -> Response {
    match state
        .identities
        .custom_themes
        .set_workspace_background(&req.background_token, req.prompt)
    {
        Ok(snap) => Json(json!({
            "active_theme_id": snap.active_theme_id,
            "themes": snap.themes,
            "workspace_background": snap.workspace_background,
            "workspace_background_prompt": snap.workspace_background_prompt,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

async fn delete_workspace_background(State(state): State<AppState>) -> Response {
    match state.identities.custom_themes.remove_workspace_background() {
        Ok(snap) => Json(json!({
            "active_theme_id": snap.active_theme_id,
            "themes": snap.themes,
            "workspace_background": snap.workspace_background,
            "workspace_background_prompt": snap.workspace_background_prompt,
        }))
        .into_response(),
        Err(err) => custom_theme_error_response(err),
    }
}

async fn read_workspace_background(State(state): State<AppState>) -> Response {
    match state.identities.custom_themes.read_workspace_background() {
        Ok((bytes, media_type)) => image_response(bytes, media_type, "private, no-store"),
        Err(err) => custom_theme_error_response(err),
    }
}

fn image_response(bytes: Vec<u8>, media_type: String, cache_control: &'static str) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, media_type),
            (
                header::HeaderName::from_static("x-content-type-options"),
                "nosniff".to_owned(),
            ),
            (header::CACHE_CONTROL, cache_control.to_owned()),
        ],
        bytes,
    )
        .into_response()
}

async fn read_custom_theme_background(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Response {
    match state.identities.custom_themes.read_background(&id) {
        Ok((bytes, media_type)) => image_response(bytes, media_type, "private, max-age=3600"),
        Err(err) => custom_theme_error_response(err),
    }
}

async fn read_staged_custom_theme_background(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Response {
    match state.identities.custom_themes.read_staged_background(&token) {
        Ok((bytes, media_type)) => image_response(bytes, media_type, "private, no-store"),
        Err(err) => custom_theme_error_response(err),
    }
}
