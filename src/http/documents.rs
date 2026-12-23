use base64::Engine as _;

#[derive(Deserialize)]
struct CreateRequest {
    title: String,
    #[serde(default)]
    folder_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct PlacementQuery {
    folder_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct LibraryQuery {
    folder_id: Option<String>,
    reveal_document_id: Option<String>,
    #[serde(default)]
    archived: bool,
    view: Option<String>,
    after: Option<String>,
    limit: Option<usize>,
}

include!("library_workspace.rs");

use crate::library_search::*;

#[derive(Deserialize)]
struct FolderCreateRequest {
    #[serde(default)]
    parent_id: Option<String>,
    name: String,
}

fn deserialize_parent_patch<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ParentVisitor;
    impl<'de> serde::de::Visitor<'de> for ParentVisitor {
        type Value = Option<Option<String>>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a folder id or null")
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Some(None))
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Some(None))
        }
        fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
            if value.is_empty() {
                Ok(Some(None))
            } else {
                Ok(Some(Some(value.to_string())))
            }
        }
        fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
            if value.is_empty() {
                Ok(Some(None))
            } else {
                Ok(Some(Some(value)))
            }
        }
    }
    deserializer.deserialize_any(ParentVisitor)
}

#[derive(Deserialize)]
struct FolderPatchRequest {
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_parent_patch")]
    parent_id: Option<Option<String>>,
}

#[derive(Deserialize)]
struct FolderAssignmentRequest {
    #[serde(default)]
    folder_id: Option<String>,
}

#[derive(Deserialize)]
struct UpdateRequest {
    title: Option<String>,
    body_html: Option<String>,
}

#[derive(Deserialize)]
struct ImageDropRequest {
    filename: String,
    media_type: String,
    data_base64: String,
    alt: String,
    #[serde(default)]
    anchor_id: Option<String>,
    position: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineEditRequest {
    anchor_id: String,
    operation: crate::inline_edit::Operation,
    #[serde(default)]
    html: InlineEditHtml,
}

#[derive(Default)]
struct InlineEditHtml(Option<String>);

impl<'de> Deserialize<'de> for InlineEditHtml {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Null is an invalid supplied value, distinct from an omitted field.
        String::deserialize(deserializer).map(|html| Self(Some(html)))
    }
}

#[derive(Deserialize)]
struct DesignRequest {
    design: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyToIdentityRequest {
    target_fingerprint: String,
    operation_id: String,
}

#[derive(Deserialize)]
struct EmailRequest {
    /// Prepare the attachment without launching the mail client (REQ-PAP-045).
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize)]
struct UploadConsentRequest {
    decision: UploadConsentDecision,
}

#[derive(Deserialize)]
struct WebsiteConsentRequest {
    decision: crate::website_browser::WebsiteConsentDecision,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IllustrationConsentRequest {
    decision: crate::illustrations::consent::IllustrationConsentDecision,
}

#[derive(Deserialize)]
struct WebsiteHostRegistration {
    protocol_version: u32,
}

async fn register_website_browser_host(
    DocumentState(state): DocumentState,
    Path(host_id): Path<String>,
    Json(request): Json<WebsiteHostRegistration>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .identity_runtime()
        .sources
        .website_browser()
        .register_host(&host_id, request.protocol_version)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok" }))
}

async fn list_upload_access(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<Vec<crate::model_uploads::UploadDisclosure>>, ApiError> {
    let ctx = state.identity_runtime();
    Ok(Json(ctx.sources.uploads().disclosures(&id)?))
}

async fn decide_upload_consent(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<UploadConsentRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.sources
        .uploads()
        .decide(&id, &request_id, request.decision)?;
    Ok(Json(json!({ "ok": true })))
}

/// REQ-PAP-272 / DET-PAP-262: one document/model-destination approval, never
/// one prompt per website. The pending id is single-use and document-bound.
async fn decide_website_consent(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<WebsiteConsentRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .identity_runtime()
        .sources
        .website_browser()
        .decide_consent(&id, &request_id, request.decision)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn revoke_website_consent(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .identity_runtime()
        .sources
        .website_browser()
        .revoke_document(&id)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

async fn decide_illustration_consent(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<IllustrationConsentRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    state
        .identity_runtime()
        .sources
        .illustrations()
        .decide_consent(&id, &request_id, request.decision)
        .map_err(ApiError::BadRequest)?;
    Ok(Json(json!({ "ok": true })))
}

/// Resolve the native host's bounded multipart reply. The final URL is DNS
/// checked again here, after redirects, before any pixels become model input.
async fn resolve_website_browser_result(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut values = HashMap::<String, String>::new();
    let mut capture = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| ApiError::BadRequest(error.to_string()))?
    {
        let name = field.name().unwrap_or_default().to_string();
        if name == "capture" {
            let bytes = field
                .bytes()
                .await
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            if bytes.len() > crate::website_browser::MAX_CAPTURE_BYTES {
                return Err(ApiError::BadRequest("website capture exceeds 4 MiB".into()));
            }
            capture = Some(bytes.to_vec());
        } else {
            let text = field
                .text()
                .await
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            if text.len() > 2048 {
                return Err(ApiError::BadRequest(
                    "website result field is too large".into(),
                ));
            }
            values.insert(name, text);
        }
    }
    if values.remove("request_id").as_deref() != Some(request_id.as_str()) {
        return Err(ApiError::BadRequest(
            "website result request_id does not match".into(),
        ));
    }
    if let Some(error) = values.remove("error") {
        state
            .identity_runtime()
            .sources
            .website_browser()
            .fail(&id, &request_id, error)
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
        return Ok(Json(json!({ "ok": true })));
    }
    let raw_url = values
        .remove("final_url")
        .ok_or_else(|| ApiError::BadRequest("final_url is required".into()))?;
    let final_url = crate::website_browser::resolve_public_url(&raw_url)
        .await
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let number = |name: &str, values: &HashMap<String, String>| {
        values
            .get(name)
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| ApiError::BadRequest(format!("{name} is required")))
    };
    let result = state
        .identity_runtime()
        .sources
        .website_browser()
        .resolve(
            &id,
            &request_id,
            final_url,
            values.remove("title").unwrap_or_default(),
            number("viewport_width", &values)?,
            number("viewport_height", &values)?,
            number("document_height", &values)?,
            number("scroll_y", &values)?,
            capture.ok_or_else(|| ApiError::BadRequest("capture is required".into()))?,
        )
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(
        json!({ "ok": true, "capture_id": result.metadata.capture_id }),
    ))
}

async fn read_website_capture(
    DocumentState(state): DocumentState,
    Path((id, capture_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let capture = state
        .identity_runtime()
        .sources
        .website_browser()
        .capture(&id, &capture_id)
        .ok_or_else(|| ApiError::BadRequest("website capture not found".into()))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox",
            ),
        ],
        capture.bytes.as_ref().clone(),
    )
        .into_response())
}

/// What the browser POSTs back for a pending inspection: either the frame's
/// measurements or the reason it could not measure.
#[derive(serde::Deserialize)]
struct CanvasInspectResponse {
    #[serde(default)]
    report: Option<crate::canvas_inspect::InspectReport>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(serde::Deserialize)]
struct DocumentScreenshotHostRegistration {
    protocol_version: u32,
}

/// DET-PAP-453: register a native editor host capable of capturing `#canvas`.
async fn register_document_screenshot_host(
    DocumentState(state): DocumentState,
    Path(host_id): Path<String>,
    Json(request): Json<DocumentScreenshotHostRegistration>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if request.protocol_version != crate::document_screenshot::PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(
            "unsupported document screenshot protocol version".into(),
        ));
    }
    state
        .document_screenshot
        .register_host(&host_id)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(serde::Deserialize)]
struct CanvasScreenshotResponse {
    #[serde(default)]
    protocol_version: Option<u32>,
    #[serde(default)]
    data_base64: Option<String>,
    #[serde(default)]
    viewport: Option<crate::canvas_inspect::Rect>,
    #[serde(default)]
    document_height: Option<f64>,
    #[serde(default)]
    clamped: bool,
    #[serde(default)]
    moved: bool,
    #[serde(default)]
    error: Option<String>,
}

/// DET-PAP-453: validate and resolve one pending live canvas screenshot.
async fn resolve_document_screenshot(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<CanvasScreenshotResponse>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use crate::document_screenshot::{
        validate_screenshot_png, validate_viewport, ScreenshotCapture, ScreenshotError,
        PROTOCOL_VERSION,
    };
    use base64::Engine;

    if let Some(error) = request.error.as_deref() {
        let outcome = match error {
            "canvas_painting" => Err(ScreenshotError::CanvasPainting),
            "canvas_unavailable" => Err(ScreenshotError::CanvasUnavailable),
            "host_unavailable" => Err(ScreenshotError::HostUnavailable),
            other if other.starts_with("unknown_id:") => Err(ScreenshotError::UnknownId(
                other.trim_start_matches("unknown_id:").to_string(),
            )),
            other => Err(ScreenshotError::InvalidPayload(other.to_string())),
        };
        state
            .document_screenshot
            .resolve(&id, &request_id, outcome)
            .map_err(|_| {
                ApiError::BadRequest(
                    "no screenshot is waiting for that request id on this document".into(),
                )
            })?;
        return Ok(Json(json!({ "ok": true })));
    }

    if request.protocol_version != Some(PROTOCOL_VERSION) {
        return Err(ApiError::BadRequest(
            "unsupported document screenshot protocol version".into(),
        ));
    }
    let Some(data_base64) = request.data_base64.as_deref() else {
        return Err(ApiError::BadRequest(
            "missing screenshot data_base64 payload".into(),
        ));
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64)
        .map_err(|err| ApiError::BadRequest(format!("invalid screenshot base64: {err}")))?;
    let (width, height) =
        validate_screenshot_png(&bytes).map_err(|err| ApiError::BadRequest(err.to_string()))?;
    let viewport = request.viewport.unwrap_or(crate::canvas_inspect::Rect {
        x: 0.0,
        y: 0.0,
        width: width as f64,
        height: height as f64,
    });
    let document_height = request.document_height.unwrap_or(viewport.height);
    validate_viewport(&viewport, document_height)
        .map_err(|err| ApiError::BadRequest(err.to_string()))?;

    let capture = ScreenshotCapture {
        width,
        height,
        bytes: std::sync::Arc::new(bytes),
        viewport,
        document_height,
        clamped: request.clamped,
        moved: request.moved,
    };
    state
        .document_screenshot
        .resolve(&id, &request_id, Ok(capture))
        .map_err(|_| {
            ApiError::BadRequest(
                "no screenshot is waiting for that request id on this document".into(),
            )
        })?;
    Ok(Json(json!({ "ok": true })))
}

/// DET-PAP-072: resolve one pending inspection. The document is checked inside
/// the store, so a reply cannot be redirected at another document's turn, and an
/// unknown or already-resolved id is refused rather than silently accepted.
async fn resolve_canvas_inspection(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    Json(request): Json<CanvasInspectResponse>,
) -> Result<Json<serde_json::Value>, ApiError> {
    use crate::canvas_inspect::InspectError;
    let outcome = match (request.report, request.error.as_deref()) {
        (Some(report), _) => Ok(report),
        (None, Some("canvas_painting")) => Err(InspectError::CanvasPainting),
        (None, Some("canvas_unavailable")) => Err(InspectError::CanvasUnavailable),
        (None, Some("timed_out")) => Err(InspectError::TimedOut),
        (None, Some(other)) if other.starts_with("unknown_id:") => Err(InspectError::UnknownId(
            other.trim_start_matches("unknown_id:").to_string(),
        )),
        // A reply that is neither a measurement nor a known condition must not
        // be reported to the model as if the canvas had answered.
        (None, _) => Err(InspectError::CanvasUnavailable),
    };
    state
        .canvas_inspect
        .resolve(&id, &request_id, outcome)
        .map_err(|_| {
            ApiError::BadRequest(
                "no inspection is waiting for that request id on this document".into(),
            )
        })?;
    Ok(Json(json!({ "ok": true })))
}

/// REQ-PAP-045/046: prepare the shareable copy and hand it to the local mail
/// client. Papyrus composes; the user addresses and sends. `dry_run` prepares
/// the attachment without launching the client (tests, future export).
async fn email_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(req): Json<EmailRequest>,
) -> Result<Response, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    let doc = ctx.store.read(&id)?; // validates the id; gives the title

    // REQ-PAP-045 / DET-PAP-026: Email never lets an unverifiable rendering
    // leave Papyrus. Reuse the exact intact frozen bytes when they describe the
    // current document; otherwise publication is the deliberate consequence of
    // Email and creates the next immutable version before Mail opens.
    let DeliveryPublication {
        entry,
        artifact: attachment,
        published,
        export,
    } = current_publication_for_delivery(&state, &ctx, &id)?;
    let version = delivery_version(&ctx, &entry)?;

    let slug = crate::store::slug_from_title(&doc.meta.title);
    let file = crate::store::write_mail_attachment(
        &format!("papyrus-{id}-{slug}.html"),
        attachment.as_bytes(),
    )
    .map_err(|e| ApiError::Store(StoreError::Io(e)))?;
    let file_str = file.display().to_string();

    if req.dry_run {
        return Ok(Json(
            json!({ "ok": true, "dry_run": true, "signed": true, "published": published, "index": entry.index, "version": version, "file": file_str, "export": export.to_json() }),
        )
        .into_response());
    }
    match crate::share::open_in_mail(&file, &doc.meta.title).await {
        Ok(crate::share::Opened::Mail(name)) => {
            // REQ-PAP-118: an email record asserts preparation only, and only
            // once the signed artifact actually reached the mail client.
            let recording_error = ctx
                .shares
                .record_email(&id, version, entry.index)
                .err()
                .map(|error| error.to_string());
            let mut response = json!({ "ok": true, "opened": name, "signed": true, "published": published, "index": entry.index, "version": version, "file": file_str, "recorded": recording_error.is_none(), "export": export.to_json() });
            if let Some(error) = recording_error {
                response["recording_error"] = json!(error);
            }
            Ok(Json(response).into_response())
        }
        // Unsupported platform is informational, not a failure — the file is ready.
        Err(e @ crate::share::ShareError::Unsupported(_)) => Ok(Json(
            json!({ "ok": false, "message": e.to_string(), "signed": true, "published": published, "index": entry.index, "version": version, "file": file_str, "export": export.to_json() }),
        )
        .into_response()),
        Err(e) => Ok((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "email_launch_failed", "message": e.to_string() })),
        )
            .into_response()),
    }
}

/// REQ-PAP-473: compile the current working document into email-safe inline-CSS
/// HTML and a plain-text fallback for clipboard copy without publishing.
async fn format_document_for_email(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let doc = ctx.store.read(&id)?;
    let design_css = state.designs.css(&doc.meta.design).unwrap_or("");
    let compiled =
        crate::email_format::compile_for_email(&doc.meta.title, &doc.body_html, design_css, false);
    Ok(Json(json!({
        "ok": true,
        "subject": compiled.subject,
        "html": compiled.html,
        "text": compiled.text,
        "inline_image_count": compiled.inline_images.len(),
        "warnings": compiled.warnings,
    })))
}

/// REQ-PAP-473 / REQ-PAP-045: publish or reuse the frozen signed document,
/// compile the current working document into a full-width platform-neutral
/// RFC 5322 + MIME `.eml` draft with the signed HTML attached (`multipart/mixed`),
/// write it to a private temp file, and open it with the OS handler unless
/// `dry_run` is set.
async fn email_document_draft(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let req: EmailRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        EmailRequest { dry_run: false }
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| ApiError::BadRequest(format!("invalid email draft request: {err}")))?
    };
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    let doc = ctx.store.read(&id)?;

    // REQ-PAP-045 / REQ-PAP-473: never let an unverifiable document leave
    // Papyrus as an email attachment. Reuse the exact frozen signed bytes when
    // current; otherwise publish the next immutable version first.
    let DeliveryPublication {
        entry,
        artifact: signed_html,
        published,
        export,
    } = current_publication_for_delivery(&state, &ctx, &id)?;
    let version = delivery_version(&ctx, &entry)?;

    let design_css = state.designs.css(&doc.meta.design).unwrap_or("");
    let compiled =
        crate::email_format::compile_for_email(&doc.meta.title, &doc.body_html, design_css, true);
    let slug = crate::store::slug_from_title(&doc.meta.title);
    let attachment_filename = format!("papyrus-{id}-{slug}.html");
    let eml = crate::email_format::assemble_eml_with_attachment(
        &compiled,
        Some(crate::email_format::EmailAttachment {
            filename: &attachment_filename,
            mime_type: "text/html; charset=utf-8",
            bytes: signed_html.as_bytes(),
        }),
    );
    let file =
        crate::store::write_mail_attachment(&format!("papyrus-{id}-{slug}.eml"), eml.as_bytes())
            .map_err(|e| ApiError::Store(StoreError::Io(e)))?;
    let file_str = file.display().to_string();

    if req.dry_run {
        return Ok(Json(json!({
            "ok": true,
            "dry_run": true,
            "signed": true,
            "published": published,
            "index": entry.index,
            "version": version,
            "attachment_filename": attachment_filename,
            "file": file_str,
            "subject": compiled.subject,
            "inline_image_count": compiled.inline_images.len(),
            "warnings": compiled.warnings,
            "export": export.to_json(),
        }))
        .into_response());
    }

    match crate::share::open_eml_draft(&file).await {
        Ok(crate::share::Opened::Mail(name)) => {
            // REQ-PAP-118: record preparation once the signed artifact reached the mail client.
            let recording_error = ctx
                .shares
                .record_email(&id, version, entry.index)
                .err()
                .map(|error| error.to_string());
            let mut response = json!({
                "ok": true,
                "opened": name,
                "signed": true,
                "published": published,
                "index": entry.index,
                "version": version,
                "attachment_filename": attachment_filename,
                "file": file_str,
                "subject": compiled.subject,
                "inline_image_count": compiled.inline_images.len(),
                "warnings": compiled.warnings,
                "recorded": recording_error.is_none(),
                "export": export.to_json(),
            });
            if let Some(error) = recording_error {
                response["recording_error"] = json!(error);
            }
            Ok(Json(response).into_response())
        }
        Err(e @ crate::share::ShareError::Unsupported(_)) => Ok(Json(json!({
            "ok": false,
            "message": e.to_string(),
            "signed": true,
            "published": published,
            "index": entry.index,
            "version": version,
            "attachment_filename": attachment_filename,
            "file": file_str,
            "subject": compiled.subject,
            "inline_image_count": compiled.inline_images.len(),
            "warnings": compiled.warnings,
            "export": export.to_json(),
        }))
        .into_response()),
        Err(e) => Ok((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": "email_launch_failed", "message": e.to_string() })),
        )
            .into_response()),
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DownloadVersionRequest {
    publication_index: Option<u64>,
    version: Option<u64>,
}

fn parse_download_version(bytes: &[u8]) -> Result<Option<(u64, u64)>, ApiError> {
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    let req: DownloadVersionRequest = serde_json::from_slice(bytes)
        .map_err(|err| ApiError::BadRequest(format!("invalid download request: {err}")))?;
    match (req.publication_index, req.version) {
        (Some(index), Some(version)) => Ok(Some((index, version))),
        (None, None) => Ok(None),
        _ => Err(ApiError::BadRequest(
            "publication_index and version must be supplied together".into(),
        )),
    }
}

/// REQ-PAP-094: cancellation happens before publication and is a normal local
/// outcome rather than a failed signing attempt.
async fn choose_download_destination(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    let exact = parse_download_version(&body)?;
    if let Some((index, version)) = exact {
        exact_publication_for_delivery(&ctx, &document.meta.id, index, version)?;
    }
    let directory = tokio::task::spawn_blocking(choose_download_directory)
        .await
        .map_err(|error| SourceError::Picker(format!("folder chooser stopped: {error}")))??;
    let Some(directory) = directory else {
        return Ok(Json(json!({ "cancelled": true })));
    };
    let prompt = ctx.sources.begin_download_destination_for_publication(
        &document.meta.id,
        &directory,
        exact,
    )?;
    Ok(Json(json!({
        "cancelled": false,
        "request_id": prompt.request_id,
        "name": prompt.name,
        "path": prompt.path,
    })))
}

async fn confirm_download_destination(
    DocumentState(state): DocumentState,
    Path((id, request_id)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Identity-sensitive: hold the operation gate so a profile switch
    // cannot interleave with signing or authenticated transport (DD-053).
    let ctx = state.sensitive_identity().await?;
    let document = ctx.store.read(&id)?;
    let requested = parse_download_version(&body)?;
    let (directory, pending_exact) = ctx
        .sources
        .take_download_destination_with_publication(&document.meta.id, &request_id)?;
    let exact = match (requested, pending_exact) {
        (Some(a), Some(b)) if a != b => {
            return Err(ApiError::BadRequest(
                "download version does not match destination selection".into(),
            ));
        }
        (Some(a), _) => Some(a),
        (None, b) => b,
    };
    let is_historical_exact = exact.is_some();
    let DeliveryPublication {
        entry,
        artifact,
        published,
        export,
    } = match exact {
        Some((index, version)) => {
            exact_publication_for_delivery(&ctx, &document.meta.id, index, version)?
        }
        None => current_publication_for_delivery(&state, &ctx, &document.meta.id)?,
    };
    let version = delivery_version(&ctx, &entry)?;
    let title = document.meta.title.clone();
    let artifact_hash = crate::ledger::content_hash(artifact.as_bytes());
    let bytes = artifact.into_bytes();
    let destination = directory.display().to_string();
    let saved = tokio::task::spawn_blocking(move || {
        crate::store::write_download_artifact(&directory, &title, &bytes)
    })
    .await
    .map_err(|error| {
        ApiError::BadRequest(format!(
            "signed version {} was prepared, but the save task stopped: {error}",
            version
        ))
    })?
    .map_err(|error| {
        ApiError::BadRequest(format!(
            "signed version {} was prepared, but could not be saved: {error}",
            version
        ))
    })?;
    // REQ-PAP-118: record only after the final file was atomically promoted.
    let recording_error = ctx
        .shares
        .record_download(&document.meta.id, version, entry.index, &destination)
        .err()
        .map(|error| error.to_string());
    let name = saved
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("document.html")
        .to_string();
    let mut response = json!({
        "ok": true,
        "signed": true,
        "published": published,
        "index": entry.index,
        "version": version,
        "file": saved.display().to_string(),
        "name": name,
        "recorded": recording_error.is_none(),
        "export": export.to_json(),
    });
    if let Some(error) = recording_error {
        response["recording_error"] = json!(error);
    }
    // REQ-PAP-126: offer to keep this folder up to date — once per document and
    // folder, and never for a folder this document already answered for. The
    // offer carries what Papyrus just wrote, so arming needs no path from the
    // browser (REQ-PAP-125).
    let answered = ctx
        .exports
        .for_document(&document.meta.id)
        .map_err(ApiError::P2p)?
        .is_some_and(|record| record.directory == destination);
    if !answered && !document.meta.immutable && !is_historical_exact {
        match ctx.sources.begin_export_offer(
            &document.meta.id,
            saved.parent().unwrap_or(std::path::Path::new("")),
            &name,
            &artifact_hash,
            version,
        ) {
            Ok(offer) => {
                response["offer"] = json!({
                    "offer_id": offer.offer_id,
                    "directory": offer.directory,
                    "file": offer.file,
                });
            }
            // The save itself succeeded; not being able to offer is not a
            // failed download and is never reported as one.
            Err(error) => response["offer_error"] = json!(error.to_string()),
        }
    }
    Ok(Json(response))
}

#[derive(Deserialize)]
struct ExportOfferAnswer {
    offer_id: String,
}

fn export_json(record: Option<crate::exports::ExportRecord>) -> serde_json::Value {
    let Some(record) = record.filter(|record| record.state == crate::exports::ExportState::Active)
    else {
        return serde_json::Value::Null;
    };
    let mut value = json!({
        "directory": record.directory,
        "file": record.file,
        "version": record.version,
        "at": record.at,
    });
    if let Some(failure) = record.failure {
        value["failure"] = json!({ "at": failure.at, "reason": failure.reason });
    }
    value
}

/// GET /api/documents/{id}/exports — the arrangement the header badge shows.
async fn read_export(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let record = ctx.exports.for_document(&id).map_err(ApiError::P2p)?;
    Ok(Json(export_json(record)))
}

/// POST /api/documents/{id}/exports/arm — keep this folder up to date.
///
/// The destination comes from the completed download the offer refers to, never
/// from the request: a client-supplied path would turn the browser into an
/// arbitrary filesystem write target (DD-073).
async fn arm_export(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(answer): Json<ExportOfferAnswer>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    if document.meta.immutable {
        return Err(ApiError::Store(StoreError::Immutable(id)));
    }
    let offer = ctx.sources.take_export_offer(&id, &answer.offer_id)?;
    ctx.exports
        .arm(
            &id,
            &offer.directory,
            &offer.file,
            &offer.hash,
            offer.version,
        )
        .map_err(ApiError::P2p)?;
    let record = ctx.exports.for_document(&id).map_err(ApiError::P2p)?;
    Ok(Json(export_json(record)))
}

/// POST /api/documents/{id}/exports/decline — do not ask about this folder again.
async fn decline_export(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(answer): Json<ExportOfferAnswer>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let offer = ctx.sources.take_export_offer(&id, &answer.offer_id)?;
    ctx.exports
        .decline(&id, &offer.directory)
        .map_err(ApiError::P2p)?;
    Ok(Json(json!({ "declined": true })))
}

/// DELETE /api/documents/{id}/exports — stop maintaining the folder. The file
/// already there stays where it is: Papyrus never removes it (REQ-PAP-125).
async fn stop_export(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    ctx.exports.stop(&id).map_err(ApiError::P2p)?;
    Ok(Json(json!({ "stopped": true })))
}

#[derive(Clone, Serialize)]
struct DocumentListItem {
    #[serde(flatten)]
    meta: DocumentMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    author_label: Option<String>,
}

#[derive(Serialize)]
struct DocumentRead {
    #[serde(flatten)]
    document: crate::store::Document,
    #[serde(skip_serializing_if = "Option::is_none")]
    author_label: Option<String>,
}

fn peer_label_map(
    ctx: &crate::identities::IdentityRuntime,
) -> std::collections::BTreeMap<String, String> {
    ctx.p2p
        .as_ref()
        .and_then(|p2p| p2p.store().list_peers().ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|peer| {
            let label = peer.label.trim().to_string();
            (!label.is_empty()).then_some((peer.identity, label))
        })
        .collect()
}

fn document_author_label(
    ctx: &crate::identities::IdentityRuntime,
    meta: &DocumentMeta,
    peer_labels: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    if !meta.immutable {
        return None;
    }
    ctx.authors
        .get(&meta.node)
        .ok()
        .flatten()
        .map(|author| author.label)
        .filter(|label| !label.trim().is_empty())
        .or_else(|| peer_labels.get(&meta.node).cloned())
}

fn document_list_items(
    ctx: &crate::identities::IdentityRuntime,
) -> Result<Vec<DocumentListItem>, ApiError> {
    let peer_labels = peer_label_map(ctx);
    let mut documents = Vec::new();
    for meta in ctx.store.list()? {
        let author_label = document_author_label(ctx, &meta, &peer_labels);
        documents.push(DocumentListItem { meta, author_label });
    }
    Ok(documents)
}

include!("library_window.rs");

#[derive(Serialize)]
struct FolderListItem {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct LibraryFolderListItem {
    id: String,
    name: String,
    document_count: usize,
    is_empty: bool,
}

impl From<FolderRecord> for FolderListItem {
    fn from(folder: FolderRecord) -> Self {
        Self {
            id: folder.id,
            name: folder.name,
        }
    }
}

#[derive(Serialize)]
struct LibraryLocation {
    current: Option<FolderListItem>,
    ancestors: Vec<FolderListItem>,
    folders: Vec<LibraryFolderListItem>,
    documents: Vec<DocumentListItem>,
}

/// REQ-PAP-187 / DET-PAP-168: one direct-child location, never a flattened
/// descendant list.
#[derive(Serialize)]
struct LibraryTreeFolder {
    id: String,
    name: String,
    count: usize,
    folders: Vec<LibraryTreeFolder>,
    documents: Vec<DocumentListItem>,
}

#[derive(Serialize)]
struct LibraryTree {
    folders: Vec<LibraryTreeFolder>,
    documents: Vec<DocumentListItem>,
}

fn library_tree_projection(
    ctx: &crate::identities::IdentityRuntime,
    archived: bool,
) -> Result<LibraryTree, ApiError> {
    let all_documents = document_list_items(ctx)?;
    let assigned = ctx
        .folders
        .folders_for(all_documents.iter().map(|d| d.meta.id.as_str()))?;
    fn build(
        ctx: &crate::identities::IdentityRuntime,
        parent: Option<&str>,
        all: &[DocumentListItem],
        assigned: &std::collections::HashMap<String, Option<String>>,
        archived: bool,
    ) -> Result<Vec<LibraryTreeFolder>, ApiError> {
        ctx.folders
            .children(parent)?
            .into_iter()
            .map(|folder| {
                let members: Vec<_> = all
                    .iter()
                    .filter(|d| assigned[&d.meta.id].as_deref() == Some(&folder.id))
                    .cloned()
                    .collect();
                Ok(LibraryTreeFolder {
                    id: folder.id.clone(),
                    name: folder.name,
                    count: members.len(),
                    folders: build(ctx, Some(&folder.id), all, assigned, archived)?,
                    documents: members
                        .into_iter()
                        .filter(|d| archived || !d.meta.archived)
                        .collect(),
                })
            })
            .collect()
    }
    let documents = all_documents
        .iter()
        .filter(|d| assigned[&d.meta.id].is_none() && (archived || !d.meta.archived))
        .cloned()
        .collect();
    Ok(LibraryTree {
        folders: build(ctx, None, &all_documents, &assigned, archived)?,
        documents,
    })
}

async fn library_location(
    DocumentState(state): DocumentState,
    Query(query): Query<LibraryQuery>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    if query.view.as_deref() == Some("window") {
        return library_window_response(ctx, query).await;
    }
    if query.view.as_deref() == Some("tree") {
        return Ok(Json(library_tree_projection(&ctx, query.archived)?).into_response());
    }
    let path = ctx
        .folders
        .ancestors_including(query.folder_id.as_deref())?;
    let current = path.last().cloned().map(Into::into);
    let ancestors = if path.is_empty() {
        Vec::new()
    } else {
        path[..path.len() - 1]
            .iter()
            .cloned()
            .map(Into::into)
            .collect()
    };
    let all_documents = document_list_items(&ctx)?;
    let assigned = ctx
        .folders
        .folders_for(all_documents.iter().map(|d| d.meta.id.as_str()))?;
    let folders = ctx
        .folders
        .children(query.folder_id.as_deref())?
        .into_iter()
        .map(|folder| {
            let document_count = all_documents
                .iter()
                .filter(|d| assigned[&d.meta.id].as_deref() == Some(&folder.id))
                .count();
            let is_empty = document_count == 0 && !ctx.folders.has_children(&folder.id)?;
            Ok(LibraryFolderListItem {
                id: folder.id,
                name: folder.name,
                document_count,
                is_empty,
            })
        })
        .collect::<Result<Vec<_>, FolderError>>()?;
    let documents = all_documents
        .into_iter()
        .filter(|d| {
            (query.archived || !d.meta.archived)
                && assigned[&d.meta.id].as_deref() == query.folder_id.as_deref()
        })
        .collect();
    Ok(Json(LibraryLocation {
        current,
        ancestors,
        folders,
        documents,
    })
    .into_response())
}

#[derive(Deserialize)]
struct MentionQuery {
    #[serde(default)]
    q: String,
    #[serde(default = "default_mention_limit")]
    limit: usize,
    #[serde(default)]
    offset: usize,
}

fn default_mention_limit() -> usize {
    9
}

/// DET-PAP-135: bounded title offer. This is not `GET /documents`.
async fn mention_offer(
    DocumentState(state): DocumentState,
    Query(query): Query<MentionQuery>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    tokio::task::spawn_blocking(move || {
        let offer = ctx
            .document_search
            .mention_offer_from(&query.q, query.limit, query.offset)
            .map_err(ApiError::BadRequest)?;
        // Issue #1434 / REQ-PAP-153: the matching library folders ride on the
        // first page only; the browser merges them into the document rows.
        let folders = if query.offset == 0 {
            mention_folders(&ctx.folders, &query.q)?
        } else {
            Vec::new()
        };
        let labels = peer_label_map(&ctx);
        let documents = offer
            .documents
            .into_iter()
            .map(|meta| DocumentListItem {
                author_label: document_author_label(&ctx, &meta, &labels),
                meta,
            })
            .collect::<Vec<_>>();
        Ok::<_, ApiError>(
            Json(serde_json::json!({
                "ready": offer.ready,
                "documents": documents,
                "folders": folders,
                "has_more": offer.has_more,
                "next_offset": offer.next_offset,
            }))
            .into_response(),
        )
    })
    .await
    .map_err(|e| ApiError::BadRequest(e.to_string()))?
}

/// Every library folder whose name contains the typed text, compared the way
/// the document offer compares titles, with the names of its ancestors.
fn mention_folders(
    index: &crate::library_folders::FolderIndex,
    raw_query: &str,
) -> Result<Vec<serde_json::Value>, ApiError> {
    use unicode_normalization::UnicodeNormalization;
    let lower = |value: &str| value.nfc().collect::<String>().to_lowercase();
    let wanted = lower(raw_query.trim());
    let failed =
        |error: crate::library_folders::FolderError| ApiError::BadRequest(error.to_string());
    let mut found = Vec::new();
    for folder in index.folders().map_err(failed)? {
        if !lower(&folder.name).contains(&wanted) {
            continue;
        }
        let path = index
            .ancestors_including(folder.parent_id.as_deref())
            .map_err(failed)?
            .into_iter()
            .map(|ancestor| ancestor.name)
            .collect::<Vec<_>>()
            .join("/");
        found.push(serde_json::json!({ "id": folder.id, "name": folder.name, "path": path }));
    }
    Ok(found)
}

#[derive(Deserialize)]
struct ResolveMentionsBody {
    text: String,
}

/// DET-PAP-135: pasted `@Title` recognition. Not a library listing.
async fn resolve_mentions(
    DocumentState(state): DocumentState,
    Json(body): Json<ResolveMentionsBody>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    tokio::task::spawn_blocking(move || {
        let resolved = ctx
            .document_search
            .resolve_pasted_mentions(&body.text)
            .map_err(ApiError::BadRequest)?;
        Ok::<_, ApiError>(Json(resolved).into_response())
    })
    .await
    .map_err(|e| ApiError::BadRequest(e.to_string()))?
}

async fn search_library(
    DocumentState(state): DocumentState,
    Query(query): Query<SearchQuery>,
) -> Result<Response, ApiError> {
    crate::library_search::search(&state.identities, &state.identity_runtime(), query)
        .await
        .map(|response| Json(response).into_response())
        .map_err(ApiError::BadRequest)
}

async fn rebuild_library_search(
    DocumentState(state): DocumentState,
    Query(query): Query<SearchRebuildQuery>,
) -> Result<Response, ApiError> {
    if !matches!(query.scope.as_str(), "active" | "all") {
        return Err(ApiError::BadRequest(
            "search scope must be active or all".into(),
        ));
    }
    if query.scope == "active" {
        state.identity_runtime().document_search.retry();
    } else {
        for (_, service) in state
            .identities
            .search_targets()
            .map_err(|error| ApiError::BadRequest(error.to_string()))?
        {
            service.retry();
        }
    }
    Ok(StatusCode::ACCEPTED.into_response())
}

async fn list_library_folders(DocumentState(state): DocumentState) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    Ok(Json(ctx.folders.destination_tree()?).into_response())
}

async fn create_library_folder(
    DocumentState(state): DocumentState,
    Json(request): Json<FolderCreateRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let folder = ctx
        .folders
        .create(request.parent_id.as_deref(), &request.name)?;
    Ok((StatusCode::CREATED, Json(folder)).into_response())
}

async fn rename_library_folder(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<FolderPatchRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    if request.name.is_none() && request.parent_id.is_none() {
        return Err(ApiError::Folders(FolderError::Corrupt(
            "folder patch requires name or parent_id".into(),
        )));
    }
    // One index edit. A name that is saved before a failing reparent cannot
    // be repaired by repeating the same request.
    let folder = ctx.folders.patch(
        &id,
        request.name.as_deref(),
        request.parent_id.as_ref().map(|parent| parent.as_deref()),
    )?;
    ctx.document_search.schedule_folder_refresh();
    Ok(Json(folder).into_response())
}

async fn delete_library_folder(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.folders
        .remove_empty(&id, |document| match ctx.store.read_meta(document) {
            Ok(_) => Ok(true),
            Err(crate::store::StoreError::NotFound) => Ok(false),
            Err(e) => Err(FolderError::Io(std::io::Error::other(e.to_string()))),
        })?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn assign_document_folder(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(request): Json<FolderAssignmentRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read_meta(&id)?;
    ctx.folders.assign(&id, request.folder_id.as_deref())?;
    ctx.document_search.schedule_upsert(id.clone());
    Ok(Json(json!({ "document_id": id, "folder_id": request.folder_id })).into_response())
}

/// Placement is part of acknowledging the new package. A failed assignment
/// removes that package so a later create cannot find an unassigned copy.
pub(crate) fn place_created(
    store: &crate::store::DocumentStore,
    folders: &crate::library_folders::FolderIndex,
    id: &str,
    folder_id: Option<&str>,
) -> Result<(), ApiError> {
    let Some(folder_id) = folder_id else {
        return Ok(());
    };
    if let Err(error) = folders.assign(id, Some(folder_id)) {
        // Already in the requested folder is the placement this request wanted.
        if matches!(error, FolderError::NoOp) {
            return Ok(());
        }
        if let Err(rollback) = store.abandon_create(id) {
            return Err(ApiError::Store(StoreError::Corrupt(format!(
                "placement failed ({error}) and the unacknowledged document could not be removed ({rollback})"
            ))));
        }
        return Err(ApiError::Folders(error));
    }
    Ok(())
}

async fn create_document(
    DocumentState(state): DocumentState,
    Json(req): Json<CreateRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let design = ctx
        .style_workspaces
        .default_design_key(&state.designs)
        .map_err(|error| ApiError::Design(crate::designs::DesignError::Load(error.to_string())))?;
    let css = state.designs.css(&design)?;
    if let Some(folder_id) = req.folder_id.as_deref() {
        if ctx.folders.folder(folder_id)?.is_none() {
            return Err(ApiError::Folders(FolderError::NotFound));
        }
    }
    let meta = ctx.store.create(&req.title, &design, css)?;
    place_created(&ctx.store, &ctx.folders, &meta.id, req.folder_id.as_deref())?;
    ctx.document_search.schedule_upsert(meta.id.clone());
    Ok((StatusCode::CREATED, Json(meta)).into_response())
}

/// REQ-PAP-077 / DET-PAP-047: exact verified bytes become an immutable
/// library package; provenance is derived server-side, never browser supplied.
async fn import_received_document(
    DocumentState(state): DocumentState,
    Query(placement): Query<PlacementQuery>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let meta = import_received_into(&state, &ctx, &body, placement.folder_id.as_deref())?;
    Ok(Json(meta).into_response())
}

/// Import a verified received artifact as an immutable received original,
/// optionally into a Library folder (REQ-PAP-077, REQ-PAP-400). Shared by the
/// drop import and the Store's Get (issue #1697, DET-PAP-422).
fn import_received_into(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    body: &[u8],
    folder_id: Option<&str>,
) -> Result<DocumentMeta, ApiError> {
    let presented = crate::ledger::proof::verify_presented(body);
    if presented.verdict != crate::ledger::proof::Verdict::Verified {
        return Err(ApiError::BadRequest(format!(
            "cannot import received document: {}",
            presented.detail
        )));
    }
    let design = state.designs.default_design();
    let css = state.designs.css(design)?;
    if let Some(folder_id) = folder_id {
        if ctx.folders.folder(folder_id)?.is_none() {
            return Err(ApiError::Folders(FolderError::NotFound));
        }
    }
    let meta = ctx.store.import_received(body, design, css)?;
    if let Some(folder_id) = folder_id {
        let current = match ctx.folders.folder_for(&meta.id) {
            Ok(folder) => folder,
            Err(error) => {
                if let Err(rollback) = ctx.store.abandon_create(&meta.id) {
                    return Err(ApiError::Store(StoreError::Corrupt(format!(
                        "placement failed ({error}) and the unacknowledged document could not be removed ({rollback})"
                    ))));
                }
                return Err(ApiError::Folders(error));
            }
        };
        if current.as_deref() != Some(folder_id) {
            place_created(&ctx.store, &ctx.folders, &meta.id, Some(folder_id))?;
        }
    }
    ctx.document_search.schedule_upsert(meta.id.clone());
    Ok(meta)
}

/// Issue #1424 / DET-PAP-047: what a copy may keep of the original's folders
/// and files on disk, and the catalogue the author was asked about.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloneRequest {
    disk_sources: DiskSources,
    #[serde(default)]
    sources_generation: Option<u64>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DiskSources {
    Allow,
    Omit,
}

async fn clone_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Query(placement): Query<PlacementQuery>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    // An absent body is every caller that predates the question: it keeps
    // references and stored files and never carries access to the disk.
    let request = if body.is_empty() {
        None
    } else {
        Some(
            serde_json::from_slice::<CloneRequest>(&body)
                .map_err(|error| ApiError::BadRequest(format!("invalid clone request: {error}")))?,
        )
    };
    let carry_disk = request
        .as_ref()
        .is_some_and(|request| request.disk_sources == DiskSources::Allow);
    let expected = request
        .as_ref()
        .and_then(|request| request.sources_generation);
    let source = ctx.store.read(&id)?;
    let css = state.designs.css(&source.meta.design)?;
    if let Some(folder_id) = placement.folder_id.as_deref() {
        if ctx.folders.folder(folder_id)?.is_none() {
            return Err(ApiError::Folders(FolderError::NotFound));
        }
    }
    if expected.is_some_and(|expected| {
        ctx.sources
            .list(&id)
            .map_or(true, |sources| sources.generation != expected)
    }) {
        return Err(SourceError::SourcesChanged.into());
    }
    let meta = ctx.store.clone_document(&id, css)?;
    if let Err(error) = ctx
        .sources
        .copy_chat_sources(&id, &meta.id, carry_disk, expected)
    {
        // The copy and its sources appear together or not at all.
        let _ = ctx.store.set_archived(&meta.id, true, None);
        let _ = ctx.store.delete(&meta.id);
        return Err(error.into());
    }
    place_created(
        &ctx.store,
        &ctx.folders,
        &meta.id,
        placement.folder_id.as_deref(),
    )?;
    ctx.document_search.schedule_upsert(meta.id.clone());
    Ok((StatusCode::CREATED, Json(meta)).into_response())
}

/// REQ-PAP-288 / DET-PAP-283: create an isolated copy beneath another
/// established identity without selecting it. The registry holds the identity
/// gate and owns destination journaling/promotion; this adapter owns only the
/// authenticated wire contract and exact source-version precondition.
async fn copy_document_to_identity(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(request): Json<CopyToIdentityRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let source = ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let css = state.designs.css(&source.meta.design)?;
    let result = state
        .identities
        .copy_document(
            &id,
            &request.target_fingerprint,
            &request.operation_id,
            &expected,
            css,
        )
        .await
        .map_err(ApiError::from)?;
    let status = match result.disposition {
        crate::identities::CopyDisposition::Created => StatusCode::CREATED,
        crate::identities::CopyDisposition::Existing => StatusCode::OK,
    };
    Ok((status, Json(result)).into_response())
}

/// DET-PAP-068: the expected version token a mutating request must carry.
///
/// Absent is 428 rather than an unconditional write: a client that forgets the
/// header must fail loudly, not silently regain the lost-update bug this guard
/// exists to close. Malformed is 412 — it cannot match, so it is a refusal.
fn required_expectation(
    headers: &HeaderMap,
    store: &DocumentStore,
    id: &str,
) -> Result<VersionToken, ApiError> {
    let raw = headers
        .get(header::IF_MATCH)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            ApiError::PreconditionRequired(
                "this request must carry the document's version in If-Match".to_string(),
            )
        })?;
    match VersionToken::decode(raw) {
        Some(token) => Ok(token),
        // Cannot match anything, so report it as the refusal it is — and
        // still hand back the current token so the client can recover.
        None => Err(ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(store.version_token(id)?),
        })),
    }
}

fn catalog_css_resolver(state: &AppState) -> impl FnMut(&str) -> Result<String, StoreError> + '_ {
    |design| {
        state
            .designs
            .css(design)
            .map(str::to_owned)
            .map_err(|error| StoreError::Corrupt(error.to_string()))
    }
}

/// DET-PAP-006: delivery bytes are the current body plus the catalogue CSS
/// for the stored design name, written back when they differ from disk.
fn standalone_for_delivery(
    state: &AppState,
    store: &DocumentStore,
    id: &str,
) -> Result<String, ApiError> {
    let doc = store.read(id)?;
    let css = state.designs.css(&doc.meta.design)?;
    Ok(store.standalone_with_design_css(id, css)?)
}

/// DET-PAP-178: explicit publication remains backward compatible while the
/// Modified-pill path can bind signing to the revision its dialog displayed.
fn optional_expectation(
    headers: &HeaderMap,
    store: &DocumentStore,
    id: &str,
) -> Result<Option<VersionToken>, ApiError> {
    let Some(raw) = headers.get(header::IF_MATCH) else {
        return Ok(None);
    };
    match raw.to_str().ok().and_then(VersionToken::decode) {
        Some(token) => Ok(Some(token)),
        None => Err(ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(store.version_token(id)?),
        })),
    }
}

/// Attach the document's current token so every response a client receives
/// leaves it able to make the next conditional write (REQ-PAP-097).
fn with_etag(body: Response, token: &VersionToken) -> Response {
    let mut response = body;
    if let Ok(value) = token.encode().parse() {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

async fn read_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let _action_guard = ctx.reviews.action_guard()?;
    recover_review_journal_guarded(ctx.as_ref())?;
    ctx.store.recover_history(&id)?;
    let doc = ctx.store.read(&id)?;
    let token = VersionToken::derive(&doc.meta, &doc.body_html);
    let author_label = document_author_label(&ctx, &doc.meta, &peer_label_map(&ctx));
    Ok(with_etag(
        Json(DocumentRead {
            document: doc,
            author_label,
        })
        .into_response(),
        &token,
    ))
}

async fn update_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<UpdateRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    // Identity and existence first: a document that cannot be addressed has
    // no version to demand, so 400/404 must win over 428.
    let current = ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    if let Some(body_html) = req.body_html.as_deref() {
        if state
            .helpers
            .write_overlaps_holds(&id, &current.body_html, body_html)
        {
            return Err(ApiError::BadRequest(
                "that passage is being written by a helper".into(),
            ));
        }
    }
    let meta = ctx.store.update_with_css_resolver(
        &id,
        req.title.as_deref(),
        req.body_html.as_deref(),
        Some(&expected),
        crate::store::HistoryKind::Direct,
        catalog_css_resolver(&state),
    )?;
    ctx.document_search.schedule_upsert(id.clone());
    let event_body = if let Some(body_html) = req.body_html.as_deref() {
        state.helpers.sync_body(&id, body_html);
        crate::provider_runtime::document_changed(
            state.provider_host(),
            ctx.clone(),
            &id,
            body_html,
        );
        Some(body_html.to_string())
    } else {
        ctx.store.read(&id).ok().map(|d| d.body_html)
    };
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        event_body.as_deref(),
        Some(meta.modified.clone()),
    );
    let token = ctx.store.version_token(&id)?;
    Ok(with_etag(Json(meta).into_response(), &token))
}

async fn insert_dropped_image(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ImageDropRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let current = ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(req.data_base64.as_bytes())
        .map_err(|_| ApiError::ImageDrop(crate::image_drop::DropError::Unreadable))?;
    let body = crate::image_drop::apply(
        &current.body_html,
        &req.filename,
        &req.media_type,
        &bytes,
        &req.alt,
        req.anchor_id.as_deref(),
        &req.position,
    )
    .map_err(ApiError::ImageDrop)?;
    ctx.store.update_with_css_resolver(
        &id,
        None,
        Some(&body),
        Some(&expected),
        crate::store::HistoryKind::Image,
        catalog_css_resolver(&state),
    )?;
    ctx.document_search.schedule_upsert(id.clone());
    crate::provider_runtime::document_changed(state.provider_host(), ctx.clone(), &id, &body);
    let document = ctx.store.read(&id)?;
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(&document.body_html),
        Some(document.meta.modified.clone()),
    );
    let token = VersionToken::derive(&document.meta, &document.body_html);
    Ok(with_etag(Json(document).into_response(), &token))
}

/// REQ-PAP-361 / DET-PAP-354: only the selected authored passage crosses
/// the browser boundary; all other source remains authoritative in the store.
async fn apply_inline_edit(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<InlineEditRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let current = ctx.store.read(&id)?;
    ctx.store.ensure_editable(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let body = crate::inline_edit::apply(
        &current.body_html,
        &req.anchor_id,
        req.operation,
        req.html.0.as_deref(),
    )
    .map_err(ApiError::BadRequest)?;
    if state
        .helpers
        .write_overlaps_holds(&id, &current.body_html, &body)
    {
        return Err(ApiError::BadRequest(
            "that passage is being written by a helper".into(),
        ));
    }
    ctx.store.update_with_css_resolver(
        &id,
        None,
        Some(&body),
        Some(&expected),
        crate::store::HistoryKind::Direct,
        catalog_css_resolver(&state),
    )?;
    ctx.document_search.schedule_upsert(id.clone());
    let document = ctx.store.read(&id)?;
    state.helpers.sync_body(&id, &document.body_html);
    crate::provider_runtime::document_changed(
        state.provider_host(),
        ctx.clone(),
        &id,
        &document.body_html,
    );
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(&document.body_html),
        Some(document.meta.modified.clone()),
    );
    let token = VersionToken::derive(&document.meta, &document.body_html);
    Ok(with_etag(Json(document).into_response(), &token))
}

/// REQ-PAP-386 / DET-PAP-387 / DD-188 (issue #1515): the toolbar's Open and
/// Lock write the marks themselves, deterministically, as one history step,
/// with no model. The only route besides the conversation tool that changes
/// a document's protection marks.
async fn apply_reader_access(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ReaderAccessRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let current = ctx.store.read(&id)?;
    ctx.store.ensure_editable(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let token = VersionToken::derive(&current.meta, &current.body_html);
    if expected != token {
        return Err(ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(token),
        }));
    }
    if !crate::tools::valid_anchor(&req.anchor_id) {
        return Err(ApiError::BadRequest(
            "opening or locking a part needs its durable anchor".into(),
        ));
    }
    let key = crate::reader_access::PartKey::Anchor(req.anchor_id.clone());
    let body = match crate::reader_access::set_part_access(&current.body_html, &key, req.open, None)
    {
        Ok(Some(body)) => body,
        Ok(None) => return Ok(with_etag(Json(current).into_response(), &token)),
        Err(error) => return Err(ApiError::BadRequest(error.to_string())),
    };
    ctx.store.update_with_css_resolver(
        &id,
        None,
        Some(&body),
        Some(&expected),
        crate::store::HistoryKind::Direct,
        catalog_css_resolver(&state),
    )?;
    ctx.document_search.schedule_upsert(id.clone());
    let document = ctx.store.read(&id)?;
    state.helpers.sync_body(&id, &document.body_html);
    crate::provider_runtime::document_changed(
        state.provider_host(),
        ctx.clone(),
        &id,
        &document.body_html,
    );
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(&document.body_html),
        Some(document.meta.modified.clone()),
    );
    let token = VersionToken::derive(&document.meta, &document.body_html);
    Ok(with_etag(Json(document).into_response(), &token))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParallelPassagesQuery {
    anchor_id: String,
}

/// REQ-PAP-362 / DET-PAP-355: local discovery never starts a conversation.
async fn read_parallel_passages(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Query(query): Query<ParallelPassagesQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = ctx.store.read(&id)?;
    ctx.store.ensure_editable(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let current = VersionToken::derive(&document.meta, &document.body_html);
    if expected != current {
        return Err(ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(current),
        }));
    }
    if !crate::tools::valid_anchor(&query.anchor_id) {
        return Err(ApiError::BadRequest(
            "parallel discovery requires a durable passage anchor".into(),
        ));
    }
    let response = crate::parallel_passages::offer(
        &document.body_html,
        &query.anchor_id,
        &ctx.fingerprint,
        &id,
        &expected.encode(),
    );
    Ok(with_etag(Json(response).into_response(), &expected))
}

async fn read_document_usage(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<crate::document_store::usage::DocumentUsage>, ApiError> {
    let ctx = state.identity_runtime();
    Ok(Json(ctx.store.read_usage(&id)?))
}

async fn read_usage_overview(
    DocumentState(state): DocumentState,
) -> Result<Json<crate::document_store::usage::UsageOverview>, ApiError> {
    let ctx = state.identity_runtime();
    let name = state
        .identities
        .list()
        .into_iter()
        .find(|profile| profile.fingerprint == ctx.fingerprint)
        .map(|profile| profile.display_name)
        .unwrap_or_default();
    Ok(Json(ctx.store.usage_overview(&name, &ctx.fingerprint)?))
}

pub(crate) fn document_content_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/documents/{id}/parallel-passages",
            get(read_parallel_passages),
        )
        .route(
            "/design-workspaces/{workspace_id}/model-upload-access",
            get(list_upload_access),
        )
        .route(
            "/design-workspaces/{workspace_id}/model-upload-consents/{request_id}",
            post(decide_upload_consent),
        )
        .route(
            "/design-workspaces/{workspace_id}/website-browser-consents/{request_id}",
            post(decide_website_consent),
        )
        .route(
            "/design-workspaces/{workspace_id}/illustration-consent/{request_id}",
            post(decide_illustration_consent),
        )
        .route(
            "/library/workspaces/{workspace_id}/model-upload-access",
            get(list_upload_access),
        )
        .route(
            "/library/workspaces/{workspace_id}/model-upload-consents/{request_id}",
            post(decide_upload_consent),
        )
        .route(
            "/library/workspaces/{workspace_id}/website-browser-consents/{request_id}",
            post(decide_website_consent),
        )
        .route(
            "/library/workspaces/{workspace_id}/illustration-consent/{request_id}",
            post(decide_illustration_consent),
        )
        .route("/usage", get(read_usage_overview))
        .route("/documents/{id}/usage", get(read_document_usage))
        .route("/documents/{id}/image-drops", post(insert_dropped_image))
        .route("/documents/{id}/inline-edits", post(apply_inline_edit))
        .route("/documents/{id}/reader-access", post(apply_reader_access))
        .route("/documents/{id}/history", get(document_history))
        .route("/documents/{id}/history/undo", post(undo_document))
        .route("/documents/{id}/history/redo", post(redo_document))
        .route(
            "/documents/{id}/website-browser-consents/{request_id}",
            post(decide_website_consent),
        )
        .route(
            "/documents/{id}/illustration-consent/{request_id}",
            post(decide_illustration_consent),
        )
        .route(
            "/documents/{id}/website-browser-consents",
            delete(revoke_website_consent),
        )
        .route(
            "/website-browser-hosts/{host_id}",
            post(register_website_browser_host),
        )
        .route(
            "/documents/{id}/website-browser-results/{request_id}",
            post(resolve_website_browser_result),
        )
        .route(
            "/documents/{id}/website-captures/{capture_id}",
            get(read_website_capture),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateRequest {
    operations: Vec<crate::document_state::StateOperation>,
}

/// DET-PAP-379 (issues #1484, #1515): a recipient's write is either state
/// operations or text for open text blocks, never both.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReaderEntriesRequest {
    #[serde(default)]
    operations: Option<Vec<crate::document_state::StateOperation>>,
    #[serde(default)]
    text: Option<std::collections::BTreeMap<String, Option<String>>>,
}

/// DET-PAP-387 (issue #1515): the toolbar's direct Open / Lock.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReaderAccessRequest {
    anchor_id: String,
    open: bool,
}

#[derive(serde::Serialize)]
struct StateResponse {
    meta: crate::store::DocumentMeta,
    state: serde_json::Value,
}

/// DET-PAP-161: `POST /api/documents/{id}/state` — persist the document's
/// declared state, and nothing else.
///
/// Deliberately its own route rather than a field on `update_document`: the
/// ordinary update takes `body_html`, so one route serving both would let a
/// caller send state and body together, which is exactly the mixture DD-129
/// exists to prevent. A route that can only ever rewrite one element is a
/// narrower thing to reason about than a general update that promises to
/// behave — and this one is reachable from a document's own scripts.
async fn write_document_state(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Result<Json<StateRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    // Existence before version, as `update_document` does: a document that
    // cannot be addressed has no version to demand.
    ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let Json(req) = request.map_err(|error| ApiError::BadRequest(error.body_text()))?;
    if req.operations.is_empty() {
        return Err(ApiError::BadRequest(
            "state update must contain at least one operation".to_string(),
        ));
    }
    for operation in &req.operations {
        operation.validate().map_err(ApiError::BadRequest)?;
    }
    let (meta, authoritative, body) = ctx.store.update_state(
        &id,
        &req.operations,
        &expected,
        catalog_css_resolver(&state),
    )?;
    ctx.document_search.schedule_upsert(id.clone());
    crate::provider_runtime::document_changed(state.provider_host(), ctx.clone(), &id, &body);
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::StateChanged,
        Some(&body),
        Some(meta.modified.clone()),
    );
    let token = ctx.store.version_token(&id)?;
    Ok(with_etag(
        Json(StateResponse {
            meta,
            state: authoritative,
        })
        .into_response(),
        &token,
    ))
}

/// DET-PAP-161 (issue #378): `DELETE /api/documents/{id}/state` — the
/// author's explicit act that empties the entered values, undoable.
async fn clear_document_state(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let (meta, body) = ctx
        .store
        .clear_state(&id, &expected, catalog_css_resolver(&state))?;
    ctx.document_search.schedule_upsert(id.clone());
    crate::provider_runtime::document_changed(state.provider_host(), ctx.clone(), &id, &body);
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::StateChanged,
        Some(&body),
        Some(meta.modified.clone()),
    );
    let token = ctx.store.version_token(&id)?;
    Ok(with_etag(
        Json(StateResponse {
            meta,
            state: serde_json::json!({}),
        })
        .into_response(),
        &token,
    ))
}

fn emit_document_event(
    identities: &crate::identities::IdentityRegistry,
    runtime: &crate::identities::IdentityRuntime,
    id: &str,
    source: &str,
    kind: crate::document_events::DocumentEventKind,
    body_html: Option<&str>,
    modified: Option<String>,
) {
    let sha256 = body_html.map(|b| crate::document_events::sha256_hex(b.as_bytes()));
    identities.publish_document_event(&runtime.fingerprint, source, id, kind, sha256, modified);
}

/// DET-PAP-445 (issue #1739): opaque entry token for the open editor to detect
/// entries saved from a paired phone. Strictly scoped to the selected identity.
async fn read_document_entry_token(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identities.current();
    ctx.store.read(&id)?;
    Ok(Json(json!({
        "token": state.identities.entry_token(&ctx.fingerprint, &id),
    }))
    .into_response())
}

/// DET-PAP-472 (issue #1740): bounded live conversation status & token for the
/// open desktop editor to mirror companion turns without switching identities.
async fn read_document_conversation_live(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identities.current();
    let doc = ctx.store.read(&id)?;
    let history_count = ctx
        .store
        .read_chat(&id)
        .map(|turns| turns.len())
        .unwrap_or(0);
    let live = state
        .identities
        .live_conversations
        .snapshot(&ctx.fingerprint, &id);
    let model_choice = document_writing_choice(&state, &id).ok().flatten();
    Ok(Json(json!({
        "token": state.identities.live_conversations.token(&ctx.fingerprint, &id),
        "live": live,
        "history_count": history_count,
        "document_modified": doc.meta.modified,
        "model_choice": model_choice,
    }))
    .into_response())
}

/// Issue #1959: desktop NDJSON push stream (`GET /api/documents/{id}/events`)
/// so the open editor receives document, state, and conversation updates with
/// zero idle polling.
async fn read_document_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    if !crate::store::valid_id(&id) {
        return Err(ApiError::BadRequest("invalid document id".into()));
    }
    let ctx = state.identities.current();
    let mut rx = state.identities.document_events.subscribe();
    let doc = ctx.store.read(&id)?;
    let fingerprint = ctx.fingerprint.clone();
    let doc_id = id.clone();
    let model_choice = document_writing_choice(&state, &id).ok().flatten();
    let ready = json!({
        "type": "ready",
        "document_id": doc_id,
        "sha256": crate::document_events::sha256_hex(doc.body_html.as_bytes()),
        "modified": doc.meta.modified,
        "entry_token": state.identities.entry_token(&fingerprint, &id),
        "conversation_token": state.identities.live_conversations.token(&fingerprint, &id),
        "model_choice": model_choice,
    });
    let stream = async_stream::stream! {
        yield Ok::<String, std::convert::Infallible>(format!("{ready}\n"));
        let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(25));
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        loop {
            tokio::select! {
                received = rx.recv() => {
                    match received {
                        Ok(event) if event.identity == fingerprint && event.document_id == doc_id => {
                            let line = json!({
                                "type": "event",
                                "kind": event.kind.as_wire(),
                                "source": event.source,
                                "sha256": event.sha256,
                                "modified": event.modified,
                                "entry_token": event.entry_token,
                                "conversation_token": event.conversation_token,
                            });
                            yield Ok(format!("{line}\n"));
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            yield Ok("{\"type\":\"resync\"}\n".to_string());
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = keepalive.tick() => {
                    yield Ok("{\"type\":\"ping\"}\n".to_string());
                }
            }
        }
    };
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

/// REQ-PAP-382 / DET-PAP-379 (issue #1484): which reader entries belong to a
/// received document. Entries follow the author's document across signed
/// versions, so they are keyed by its origin, not by this package's id.
fn reader_entry_key(document: &crate::store::Document) -> crate::reader_entries::EntryKey {
    crate::reader_entries::entry_key_for_document(document)
}

fn reader_entry_refusal(status: StatusCode, code: &str, message: String) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message })),
    )
        .into_response()
}

fn reader_entry_error(error: crate::reader_entries::ReaderEntryError) -> Response {
    use crate::reader_entries::ReaderEntryError;
    match error {
        ReaderEntryError::Invalid(message) => {
            reader_entry_refusal(StatusCode::BAD_REQUEST, "invalid_state", message)
        }
        ReaderEntryError::Corrupt(_) | ReaderEntryError::Io(_) => reader_entry_refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            "reader_entries_corrupt",
            error.to_string(),
        ),
    }
}

/// Reader entries exist only for received documents: an author's own
/// document keeps its state in its own bytes (REQ-PAP-175/176).
fn received_document(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Result<Result<crate::store::Document, Response>, ApiError> {
    let document = ctx.store.read(id)?;
    if !document.meta.immutable {
        return Ok(Err(reader_entry_refusal(
            StatusCode::CONFLICT,
            "not_received",
            "only a received document keeps reader entries".into(),
        )));
    }
    Ok(Ok(document))
}

/// DET-PAP-379: `GET /api/documents/{id}/reader-entries`.
async fn read_reader_entries(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = match received_document(&ctx, &id)? {
        Ok(document) => document,
        Err(refusal) => return Ok(refusal),
    };
    Ok(
        match ctx
            .reader_entries
            .view(&reader_entry_key(&document), &document.body_html)
        {
            Ok(view) => Json(serde_json::json!({
                "state": view.state,
                "text": view.text,
                "entries": view.entries,
            }))
            .into_response(),
            Err(error) => reader_entry_error(error),
        },
    )
}

/// DET-PAP-379: `POST /api/documents/{id}/reader-entries` — a received
/// document's state write, or the recipient's text for open text blocks
/// (issue #1515). Every branch answers; none writes the document.
async fn write_reader_entries(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    request: Result<Json<ReaderEntriesRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = match received_document(&ctx, &id)? {
        Ok(document) => document,
        Err(refusal) => return Ok(refusal),
    };
    let Json(req) = request.map_err(|error| ApiError::BadRequest(error.body_text()))?;
    let key = reader_entry_key(&document);
    let outcome = match (req.operations, req.text) {
        (Some(operations), None) => {
            ctx.reader_entries
                .write(&key, &document.body_html, &operations)
        }
        (None, Some(text)) => ctx
            .reader_entries
            .write_text(&key, &document.body_html, &text),
        _ => {
            return Ok(reader_entry_refusal(
                StatusCode::BAD_REQUEST,
                "invalid_state",
                "send either operations or text".into(),
            ))
        }
    };
    Ok(match outcome {
        Ok(crate::reader_entries::WriteOutcome::Saved {
            state: saved_state,
            text,
        }) => {
            emit_document_event(
                &state.identities,
                &ctx,
                &id,
                "inbox",
                crate::document_events::DocumentEventKind::StateChanged,
                None,
                None,
            );
            Json(serde_json::json!({ "saved": true, "state": saved_state, "text": text }))
                .into_response()
        }
        Ok(crate::reader_entries::WriteOutcome::Refused(reason)) => {
            Json(serde_json::json!({ "saved": false, "reason": reason })).into_response()
        }
        Err(error) => reader_entry_error(error),
    })
}

/// DET-PAP-379: `DELETE /api/documents/{id}/reader-entries` — Clear my entries.
async fn clear_reader_entries(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let document = match received_document(&ctx, &id)? {
        Ok(document) => document,
        Err(refusal) => return Ok(refusal),
    };
    Ok(
        match ctx
            .reader_entries
            .clear(&reader_entry_key(&document), &document.body_html)
        {
            Ok(cleared_state) => {
                emit_document_event(
                    &state.identities,
                    &ctx,
                    &id,
                    "inbox",
                    crate::document_events::DocumentEventKind::StateChanged,
                    None,
                    None,
                );
                Json(serde_json::json!({ "state": cleared_state, "text": {} })).into_response()
            }
            Err(error) => reader_entry_error(error),
        },
    )
}

async fn document_history(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let envelope = ctx.store.history_envelope(&id)?;
    let token = VersionToken::derive(&envelope.document.meta, &envelope.document.body_html);
    Ok(with_etag(Json(envelope).into_response(), &token))
}

async fn move_document_history(
    state: AppState,
    id: String,
    headers: HeaderMap,
    direction: crate::document_store::history::HistoryDirection,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let envelope = ctx
        .store
        .move_history(&id, direction, &expected, |design| {
            state
                .designs
                .css(design)
                .map(str::to_owned)
                .map_err(|error| StoreError::Corrupt(error.to_string()))
        })?;
    ctx.document_search.schedule_upsert(id.clone());
    crate::provider_runtime::document_changed(
        state.provider_host(),
        ctx.clone(),
        &id,
        &envelope.document.body_html,
    );
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(&envelope.document.body_html),
        Some(envelope.document.meta.modified.clone()),
    );
    let token = VersionToken::derive(&envelope.document.meta, &envelope.document.body_html);
    Ok(with_etag(Json(envelope).into_response(), &token))
}

async fn undo_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    move_document_history(
        state,
        id,
        headers,
        crate::document_store::history::HistoryDirection::Undo,
    )
    .await
}

async fn redo_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    move_document_history(
        state,
        id,
        headers,
        crate::document_store::history::HistoryDirection::Redo,
    )
    .await
}

#[derive(Deserialize)]
struct ArchiveRequest {
    archived: bool,
}

/// REQ-PAP-034: archive or unarchive; deletion requires the archived state.
async fn archive_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ArchiveRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let meta = ctx.store.set_archived(&id, req.archived, Some(&expected))?;
    ctx.document_search.schedule_upsert(id.clone());
    let token = ctx.store.version_token(&id)?;
    Ok(with_etag(Json(json!(meta)).into_response(), &token))
}

async fn finish_document_cleanup(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Result<(), ApiError> {
    let key = crate::llm::ConversationKey {
        profile_dir: ctx.profile_dir.clone(),
        document_id: id.to_string(),
    };
    let mut cleanup = crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::DeleteDocument(key),
        None,
    )
    .await
    .map_err(ApiError::BadRequest)?;
    ctx.sources
        .website_browser()
        .revoke_document(id)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    cleanup.after_delete().map_err(ApiError::BadRequest)?;
    cleanup.finish().map_err(ApiError::BadRequest)?;
    Ok(())
}

fn purge_document_histories(
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
) -> Result<(), ApiError> {
    // History goes only after the package is gone. A failure before that
    // leaves the document and its share history together, so a retry does
    // not have to restore an intermediate state. A purge failure after the
    // package is gone stays an error; the repeated delete finishes it.
    ctx.exports.purge_document(id).map_err(ApiError::P2p)?;
    ctx.shares.purge_document(id).map_err(ApiError::P2p)?;
    crate::shield::store::purge_document(&ctx.profile_dir, id).map_err(ApiError::BadRequest)?;
    Ok(())
}

async fn delete_document(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    delete_document_owned(&state, &ctx, &id, None).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// REQ-PAP-356 / DET-PAP-349: UI and conversation share the complete lifecycle owner.
pub(crate) async fn delete_document_owned(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    expected: Option<&VersionToken>,
) -> Result<(), StoreError> {
    delete_document_cleanup(state, ctx, id, expected)
        .await
        .map_err(|e| match e {
            ApiError::Store(e) => e,
            ApiError::BadRequest(message) => StoreError::InvalidState(message),
            _ => StoreError::InvalidState("Document lifecycle cleanup failed".into()),
        })
}
async fn delete_document_cleanup(
    state: &AppState,
    ctx: &crate::identities::IdentityRuntime,
    id: &str,
    expected: Option<&VersionToken>,
) -> Result<(), ApiError> {
    if let Some(expected) = expected {
        let current = ctx.store.version_token(id)?;
        if current != *expected {
            return Err(StoreError::VersionMismatch {
                current: Box::new(current),
            }
            .into());
        }
    }
    match ctx.store.read_meta(id) {
        Ok(meta) => {
            if meta.waiting_drop.is_some() {
                return Err(StoreError::WaitingForDrop(id.to_string()).into());
            }
            // Cleanup is attempted before the archive gate. An unresolved
            // cleanup is that failure; the archive conflict is the answer
            // only once cleanup can finish. REQ-PAP-034 / REQ-PAP-275.
            finish_document_cleanup(state, ctx, id).await?;
            // The package goes after provider cleanup. A failure above leaves
            // it, and its share history, in place so the same delete can be
            // repeated. History is removed only once the package is gone.
            ctx.store.delete_expected(id, expected)?;
            ctx.folders.remove_document(id)?;
            purge_document_histories(ctx, id)?;
            ctx.document_search.schedule_delete(id.to_string());
        }
        Err(StoreError::NotFound) => {
            // The package is already gone. Finish provider, share, export,
            // and folder cleanup that an earlier attempt did not reach, then
            // report the already-absent success.
            finish_document_cleanup(state, ctx, id).await?;
            // REQ-PAP-034 / IT-PAP-113: a previous attempt may have atomically
            // removed the source but failed while cleaning its reserved path.
            ctx.store.finish_delete(id)?;
            ctx.folders.remove_document(id)?;
            purge_document_histories(ctx, id)?;
            ctx.document_search.schedule_delete(id.to_string());
        }
        Err(error) => return Err(error.into()),
    }
    emit_document_event(
        &state.identities,
        ctx,
        id,
        "local",
        crate::document_events::DocumentEventKind::Deleted,
        None,
        None,
    );
    Ok(())
}

async fn apply_design(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<DesignRequest>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let doc = ctx.store.read(&id)?;
    let expected = required_expectation(&headers, &ctx.store, &id)?;
    let css = state.designs.css(&req.design)?;
    let meta = ctx
        .store
        .apply_design(&id, &req.design, css, Some(&expected))?;
    emit_document_event(
        &state.identities,
        &ctx,
        &id,
        "local",
        crate::document_events::DocumentEventKind::DocumentChanged,
        Some(&doc.body_html),
        Some(meta.modified.clone()),
    );
    let token = ctx.store.version_token(&id)?;
    Ok(with_etag(Json(meta).into_response(), &token))
}

async fn chat_history(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    // 404 for a non-existent document (rather than an empty list).
    ctx.store.read(&id)?;
    Ok(Json(ctx.store.read_chat(&id)?).into_response())
}
/// DET-PAP-271: restart resumes queued cleanup, never active conversation deletion.
pub async fn resume_provider_cleanup(state: &AppState) -> Result<(), ApiError> {
    crate::provider_runtime::prepare_cleanup(
        &state.provider_host(),
        &crate::provider_runtime::ContextAction::Resume,
        None,
    )
    .await
    .map(|_| ())
    .map_err(ApiError::BadRequest)
}

// Route composition only: preserve the same authenticated library/search handlers.
fn library_search_routes(state: &AppState) -> Router<AppState> {
    crate::http::library_preparation::routes(state)
        .merge(crate::http::ambient::routes())
        .merge(crate::http::library_conversation::routes())
        .route(
            "/settings/tools",
            get(get_tool_settings).put(put_tool_settings),
        )
        .route(
            "/preferences",
            get(get_ui_preferences).put(put_ui_preference),
        )
        .route("/web-fonts/font", get(web_font))
        .route("/library", get(library_location))
        .route("/library/workspace", get(library_workspace))
        .route("/documents/{id}/library-card", get(library_card))
        .route("/documents/{id}/thumbnail/{key}", get(library_thumbnail))
        .route(
            "/documents/{id}/thumbnail/retry",
            post(retry_library_thumbnail),
        )
        .route("/library/folder-summaries", get(library_folder_summaries))
        .route("/documents/{id}/library-preview", get(library_preview))
        .route("/library/mentions", get(mention_offer))
        .route("/library/mentions/resolve", post(resolve_mentions))
        .route("/library/search", get(search_library))
        .route("/library/search/rebuild", post(rebuild_library_search))
}

#[cfg(test)]
mod search_projection_tests {
    use super::*;
    use crate::search::{ExclusionCounts, SearchHealth, SearchStatus};

    #[test]
    fn ut_pap_534_query_timeout_preserves_independent_index_health() {
        // CONFORMANCE: REQ-PAP-304 / UT-PAP-534
        // COUNTEREXAMPLE: a timed-out query rewrites a healthy or partial index as failed, offers index repair, or drops its safe coverage counts.
        for status in [
            SearchStatus {
                health: SearchHealth::Ready,
                generation: 7,
                phase: None,
                processed_documents: 18,
                total_documents: Some(18),
                excluded_documents: 0,
                exclusion_reasons: ExclusionCounts::default(),
                retryable: false,
                failure_category: None,
            },
            SearchStatus {
                health: SearchHealth::Partial,
                generation: 8,
                phase: None,
                processed_documents: 20,
                total_documents: Some(20),
                excluded_documents: 2,
                exclusion_reasons: ExclusionCounts {
                    unreadable: 1,
                    too_large: 1,
                    ..ExclusionCounts::default()
                },
                retryable: false,
                failure_category: None,
            },
        ] {
            let expected = status.clone();
            let (projected, outcome, category, results) =
                query_failure_projection(status, SearchQueryOutcome::TimedOut, "timed_out");
            assert_eq!(projected, expected, "captured index status");
            assert_eq!(outcome, SearchQueryOutcome::TimedOut, "query outcome");
            assert_eq!(category, Some("timed_out"), "safe category");
            assert!(results.is_empty(), "late results");
            let (content_complete, results_complete) =
                search_identity_completeness(&projected, &outcome);
            assert_eq!(
                content_complete,
                matches!(projected.health, SearchHealth::Ready),
                "coverage completeness"
            );
            assert!(!results_complete, "timed-out result completeness");
        }
    }
}

async fn get_tool_settings(
    State(state): State<AppState>,
) -> Result<Json<crate::tool_controls::ToolSettings>, ApiError> {
    state
        .identities
        .tool_settings
        .get()
        .map(Json)
        .map_err(ApiError::BadRequest)
}
// REQ-PAP-116 / DET-PAP-356 (issue #1063): preferences that survive a port change.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct UiPreference {
    key: String,
    value: Option<String>,
}
async fn get_ui_preferences(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let values = state
        .identities
        .ui_preferences
        .all()
        .map_err(ApiError::BadRequest)?;
    Ok(Json(serde_json::json!({ "values": values })))
}
async fn put_ui_preference(
    State(state): State<AppState>,
    Json(preference): Json<UiPreference>,
) -> Result<Json<UiPreference>, ApiError> {
    let store = &state.identities.ui_preferences;
    if preference.key == crate::llm::endpoints::PREFERENCE_KEY {
        let next = crate::llm::endpoints::parse(preference.value.as_deref())
            .map_err(ApiError::BadRequest)?;
        let prev = crate::llm::endpoints::selected_map(store);
        let mut providers = std::collections::BTreeSet::new();
        providers.extend(prev.keys().cloned());
        providers.extend(next.keys().cloned());
        let changed: Vec<String> = providers
            .into_iter()
            .filter(|provider| prev.get(provider) != next.get(provider))
            .collect();
        let mut guards = Vec::with_capacity(changed.len());
        let host = state.provider_host();
        for provider in &changed {
            let guard = crate::provider_runtime::prepare_cleanup(
                &host,
                &crate::provider_runtime::ContextAction::EndpointChange,
                Some(provider),
            )
            .await
            .map_err(ApiError::BadRequest)?;
            guards.push(guard);
        }
        store
            .set(&preference.key, preference.value.clone())
            .map_err(ApiError::BadRequest)?;
        state
            .models
            .set_provider_endpoints(next)
            .map_err(ApiError::BadRequest)?;
        for mut guard in guards {
            guard.finish().map_err(ApiError::BadRequest)?;
        }
        return Ok(Json(preference));
    }
    if preference.key == crate::openai_oauth::PREFERENCE_AUTH_MODE {
        let next = crate::openai_oauth::OpenAiAuthMode::parse(preference.value.as_deref())
            .map_err(ApiError::BadRequest)?;
        let mut guard = crate::provider_runtime::prepare_cleanup(
            &state.provider_host(),
            &crate::provider_runtime::ContextAction::EndpointChange,
            Some("openai"),
        )
        .await
        .map_err(ApiError::BadRequest)?;
        store
            .set(&preference.key, preference.value.clone())
            .map_err(ApiError::BadRequest)?;
        state
            .models
            .set_openai_auth_mode(next)
            .map_err(ApiError::BadRequest)?;
        guard.finish().map_err(ApiError::BadRequest)?;
        return Ok(Json(preference));
    }
    store
        .set(&preference.key, preference.value.clone())
        .map_err(ApiError::BadRequest)?;
    // REQ-PAP-389 / DET-PAP-384 item 5: a forgotten source loses its fonts.
    if preference.key == crate::web_fonts::PREFERENCE_KEY {
        crate::web_fonts::WebFontService::production(store.directory())
            .prune(&crate::web_fonts::preference(store));
    }
    Ok(Json(preference))
}

#[derive(serde::Deserialize)]
struct WebFontQuery {
    url: String,
}

/// REQ-PAP-389 / DET-PAP-384 item 6: a permitted web font, from the cache or
/// fetched once. Never names the address or the response in its answer.
async fn web_font(
    State(state): State<AppState>,
    Query(query): Query<WebFontQuery>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let store = &state.identities.ui_preferences;
    let preference = crate::web_fonts::preference(store);
    let service = crate::web_fonts::WebFontService::production(store.directory());
    match service.get(&preference, &query.url).await {
        Ok(font) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({
                "media_type": font.media_type,
                "data": base64::engine::general_purpose::STANDARD.encode(&font.bytes),
            })),
        )
            .into_response(),
        Err(crate::web_fonts::FontError::NotPermitted) => (
            axum::http::StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "web_font_not_permitted",
                "message": "Fonts from this source are not allowed.",
            })),
        )
            .into_response(),
        Err(crate::web_fonts::FontError::Unavailable) => (
            axum::http::StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({
                "error": "web_font_unavailable",
                "message": "This font could not be loaded.",
            })),
        )
            .into_response(),
    }
}
async fn put_tool_settings(
    State(state): State<AppState>,
    Json(settings): Json<crate::tool_controls::ToolSettings>,
) -> Result<Json<crate::tool_controls::ToolSettings>, ApiError> {
    state
        .identities
        .tool_settings
        .put(settings)
        .map(Json)
        .map_err(ApiError::BadRequest)
}
