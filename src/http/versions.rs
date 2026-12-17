// HTTP routes for document version timelines, verified historical snapshots,
// and offline visual/structured diffs (REQ-PAP-467, DET-PAP-491).

#[derive(Deserialize)]
struct DiffQuery {
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct DiffRequest {
    from: String,
    to: String,
    #[serde(default)]
    current_rendered_html: Option<String>,
}

const MAX_RENDERED_DIFF_HTML_BYTES: usize = 4 * 1024 * 1024;

async fn list_document_versions(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Json<crate::document_versions::VersionTimeline>, ApiError> {
    let ctx = state.identity_runtime();
    let timeline = crate::document_versions::timeline_for_document(&ctx, &id)?;
    Ok(Json(timeline))
}

async fn read_document_version(
    DocumentState(state): DocumentState,
    Path((id, version)): Path<(String, u64)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let ctx = state.identity_runtime();
    let loaded = crate::document_versions::load_version(
        &ctx,
        &id,
        crate::document_versions::VersionSelector::Version(version),
    )?;
    let summary = loaded.summary.ok_or_else(|| {
        ApiError::Version(crate::document_versions::VersionError::NotFound(format!(
            "Version {version} metadata missing"
        )))
    })?;
    Ok(Json(json!({
        "version": summary.version,
        "index": summary.index,
        "timestamp": summary.timestamp,
        "author": summary.author,
        "author_label": summary.author_label,
        "own_node": summary.own_node,
        "content_hash": summary.content_hash,
        "proof_schema": summary.proof_schema,
        "proof_algorithm": summary.proof_algorithm,
        "proof_strength": summary.proof_strength,
        "pq_fingerprint": summary.pq_fingerprint,
        "shares": summary.shares,
        "package_id": summary.package_id,
        "handover_boundary": summary.handover_boundary,
        "title": loaded.title,
        "design": loaded.design,
        "html": loaded.standalone_html,
    })))
}

async fn diff_document_versions(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<crate::document_diff::StructuredDiff>, ApiError> {
    let ctx = state.identity_runtime();
    let from = crate::document_versions::VersionSelector::parse(&query.from)?;
    let to = crate::document_versions::VersionSelector::parse(&query.to)?;
    let diff = crate::document_versions::diff_versions(&ctx, &id, from, to)?;
    Ok(Json(diff))
}

async fn diff_document_versions_post(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
    Json(body): Json<DiffRequest>,
) -> Result<Json<crate::document_diff::StructuredDiff>, ApiError> {
    if let Some(rendered) = &body.current_rendered_html {
        if rendered.len() > MAX_RENDERED_DIFF_HTML_BYTES {
            return Err(ApiError::BadRequest(
                "Rendered document snapshot exceeds size limit".into(),
            ));
        }
    }
    let ctx = state.identity_runtime();
    let from = crate::document_versions::VersionSelector::parse(&body.from)?;
    let to = crate::document_versions::VersionSelector::parse(&body.to)?;
    let diff = crate::document_versions::diff_versions_with_rendered_current(
        &ctx,
        &id,
        from,
        to,
        body.current_rendered_html.as_deref(),
    )?;
    Ok(Json(diff))
}
