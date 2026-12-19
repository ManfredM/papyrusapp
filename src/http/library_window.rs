// DET-PAP-341: compatibility full-list endpoint plus explicit metadata-only ids.
#[derive(Deserialize, Default)]
struct DocumentListQuery {
    ids: Option<String>,
}
async fn list_documents(
    DocumentState(state): DocumentState,
    Query(query): Query<DocumentListQuery>,
) -> Result<Response, ApiError> {
    let ctx = state.identity_runtime();
    let Some(ids) = query.ids else {
        return Ok(Json(document_list_items(&ctx)?).into_response());
    };
    let ids = ids
        .split(',')
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    if ids.len() > 100 {
        return Err(ApiError::BadRequest(
            "at most 100 document ids per request".into(),
        ));
    }
    let labels = peer_label_map(&ctx);
    let mut items = Vec::new();
    for id in ids {
        crate::store::DocumentStore::check_id(id)?;
        match ctx.store.read_meta_published(id) {
            Ok(meta) => items.push(DocumentListItem {
                author_label: document_author_label(&ctx, &meta, &labels),
                meta,
            }),
            Err(crate::store::StoreError::NotFound) => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Json(items).into_response())
}

async fn library_window_response(
    ctx: std::sync::Arc<crate::identities::IdentityRuntime>,
    query: LibraryQuery,
) -> Result<Response, ApiError> {
    tokio::task::spawn_blocking(move || {
        let reveal = match (
            query.folder_id.as_deref().filter(|id| !id.is_empty()),
            query.reveal_document_id.as_deref().filter(|id| !id.is_empty()),
        ) {
            (None, Some(document_id)) => {
                crate::store::DocumentStore::check_id(document_id)?;
                match ctx.store.read_meta_published(document_id) {
                    Ok(_) => {
                        let folder_id = ctx.folders.folder_for(document_id)?;
                        let ancestors = ctx
                            .folders
                            .ancestors_including(folder_id.as_deref())?
                            .into_iter()
                            .map(|folder| folder.id)
                            .collect::<Vec<_>>();
                        Some((ancestors, folder_id.unwrap_or_default()))
                    }
                    Err(crate::store::StoreError::NotFound) => None,
                    Err(error) => return Err(error.into()),
                }
            }
            _ => None,
        };
        let folder = query.folder_id.as_deref().filter(|id| !id.is_empty());
        let limit = query.limit.unwrap_or(50);
        let reveal_row = query
            .reveal_document_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .filter(|_| folder.is_some());
        let window = if let Some(document_id) = reveal_row {
            match ctx
                .document_search
                .window_containing(folder, query.archived, document_id, limit)
                .map_err(ApiError::BadRequest)?
            {
                Some(window) => window,
                None => ctx
                    .document_search
                    .window(
                        folder,
                        query.archived,
                        query.after.as_deref().filter(|cursor| !cursor.is_empty()),
                        limit,
                    )
                    .map_err(ApiError::BadRequest)?,
            }
        } else {
            ctx.document_search
                .window(
                    folder,
                    query.archived,
                    query.after.as_deref().filter(|cursor| !cursor.is_empty()),
                    limit,
                )
                .map_err(ApiError::BadRequest)?
        };
        let labels = peer_label_map(&ctx);
        let documents = window.documents.into_iter().map(|meta| DocumentListItem { author_label: document_author_label(&ctx, &meta, &labels), meta }).collect::<Vec<_>>();
        let mut body = serde_json::json!({"documents": documents, "folders":window.folders, "next_cursor":window.next_cursor, "ready":window.ready});
        if let Some((ancestors, folder_id)) = reveal {
            body["reveal_ancestors"] = serde_json::json!(ancestors);
            body["reveal_folder_id"] = serde_json::json!(folder_id);
        }
        Ok(Json(body).into_response())
    }).await.map_err(|e| ApiError::BadRequest(e.to_string()))?
}
