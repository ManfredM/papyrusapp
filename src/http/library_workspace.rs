// REQ-PAP-359 / DET-PAP-352: a metadata-only identity hierarchy.
#[derive(Deserialize)]
struct LibraryWorkspaceQuery {
    #[serde(default = "active_scope")]
    scope: String,
    #[serde(default)]
    archived: bool,
}

#[derive(Serialize)]
struct WorkspaceFolder {
    id: String,
    name: String,
    count: usize,
    direct_count: usize,
    is_empty: bool,
    folders: Vec<WorkspaceFolder>,
    documents: Vec<crate::store::DocumentMeta>,
    summary: Option<serde_json::Value>,
    direct_summary: Option<serde_json::Value>,
}

fn workspace_folder_projection(
    folders: &crate::library_folders::FolderIndex,
    all: &[crate::store::DocumentMeta],
    assigned: &HashMap<String, Option<String>>,
    parent: Option<&str>,
    archived: bool,
    summaries: Option<&std::collections::BTreeMap<(Option<String>, bool), serde_json::Value>>,
) -> Result<Vec<WorkspaceFolder>, ApiError> {
    folders
        .children(parent)?
        .into_iter()
        .map(|folder| {
            let members: Vec<_> = all
                .iter()
                .filter(|meta| assigned[&meta.id].as_deref() == Some(&folder.id))
                .collect();
            let children =
                workspace_folder_projection(folders, all, assigned, Some(&folder.id), archived, summaries)?;
            let documents: Vec<_> = members
                .iter()
                .filter(|meta| archived || !meta.archived)
                .map(|meta| (*meta).clone())
                .collect();
            let direct_count = documents.len();
            Ok(WorkspaceFolder {
                summary: summaries.and_then(|rows| rows.get(&(Some(folder.id.clone()), false)).cloned()),
                direct_summary: summaries.and_then(|rows| rows.get(&(Some(folder.id.clone()), true)).cloned()),
                id: folder.id,
                name: folder.name,
                count: direct_count + children.iter().map(|child| child.count).sum::<usize>(),
                direct_count,
                is_empty: members.is_empty() && children.is_empty(),
                folders: children,
                documents,
            })
        })
        .collect()
}

async fn library_workspace(
    DocumentState(state): DocumentState,
    Query(query): Query<LibraryWorkspaceQuery>,
) -> Result<Response, ApiError> {
    if !matches!(query.scope.as_str(), "active" | "all") {
        return Err(ApiError::BadRequest(
            "workspace scope must be active or all".into(),
        ));
    }
    let owner = state.identity_runtime();
    let targets = state
        .identities
        .library_metadata_targets(&owner, query.scope == "all")?;
    tokio::task::spawn_blocking(move || {
        let mut libraries = Vec::new();
        for (profile, store, folders, preparation) in targets {
            let summaries = preparation.folder_summary_scopes().ok();
            let all = store.list()?;
            let assigned = folders.folders_for(all.iter().map(|meta| meta.id.as_str()))?;
            let children =
                workspace_folder_projection(&folders, &all, &assigned, None, query.archived, summaries.as_ref())?;
            let documents: Vec<_> = all
                .into_iter()
                .filter(|meta| assigned[&meta.id].is_none() && (query.archived || !meta.archived))
                .collect();
            let direct_count = documents.len();
            let count = direct_count + children.iter().map(|child| child.count).sum::<usize>();
            libraries.push(json!({
                "fingerprint":profile.fingerprint, "display_name":profile.display_name,
                "active":profile.active, "count":count, "direct_count":direct_count,
                "folders":children, "documents":documents,
                "summary":summaries.as_ref().and_then(|rows| rows.get(&(None, false))),
                "direct_summary":summaries.as_ref().and_then(|rows| rows.get(&(None, true)))
            }));
        }
        Ok::<_, ApiError>(
            Json(json!({
                "active_identity":owner.fingerprint,"scope":query.scope,
                "include_archived":query.archived,"identities":libraries
            }))
            .into_response(),
        )
    })
    .await
    .map_err(|error| ApiError::BadRequest(error.to_string()))?
}

// REQ-PAP-358 / DET-PAP-351: cache reads never admit provider work.
async fn library_folder_summaries(DocumentState(state): DocumentState, Query(query): Query<LibraryWorkspaceQuery>) -> Result<Response, ApiError> {
    if !matches!(query.scope.as_str(), "active" | "all") {return Err(ApiError::BadRequest("workspace scope must be active or all".into()));}
    let owner=state.identity_runtime();
    let targets=state.identities.library_metadata_targets(&owner,query.scope=="all")?;
    tokio::task::spawn_blocking(move|| {
        let mut identities=Vec::new();
        for (profile,_,_,preparation) in targets {
            let summaries=preparation.folder_summary_scopes().map_err(ApiError::BadRequest)?;
            identities.push(json!({"fingerprint":profile.fingerprint,"summaries":summaries.into_values().collect::<Vec<_>>() }));
        }
        Ok::<_,ApiError>(Json(json!({"active_identity":owner.fingerprint,"scope":query.scope,"identities":identities})).into_response())
    }).await.map_err(|e|ApiError::BadRequest(e.to_string()))?
}

// REQ-PAP-360 / DET-PAP-353: no HTML or CSS enters card metadata.
// Issue #1735 (REQ-PAP-360): the card also answers the document's version
// state, with the projection the reference graph uses, so a signed document's
// card never reads "Initial version".
async fn library_card(DocumentState(state):DocumentState,Path(id):Path<String>)->Result<Response,ApiError>{
    let owner=state.identity_runtime();
    tokio::task::spawn_blocking(move||{
        let meta=owner.store.read_meta(&id)?;
        let version_state=owner.sources.reference_version_state(&meta)?;
        Ok::<_,ApiError>(Json(json!({"document_id":id,"identity_ref":owner.fingerprint,"thumbnail":owner.library_thumbnails.metadata(&meta),"summary":owner.library_preparation.summary_metadata(&meta),"version_state":version_state})).into_response())
    }).await.map_err(|error|ApiError::BadRequest(error.to_string()))?
}
async fn library_thumbnail(DocumentState(state):DocumentState,Path((id,key)):Path<(String,String)>)->Result<Response,ApiError>{
    let bytes=state.identity_runtime().library_thumbnails.image(&id,&key)?;
    Ok(([(axum::http::header::CONTENT_TYPE,"image/png".to_string()),(axum::http::header::CACHE_CONTROL,"private, max-age=31536000, immutable".to_string()),(axum::http::header::ETAG,format!("\"{key}\"")),(axum::http::header::X_CONTENT_TYPE_OPTIONS,"nosniff".to_string())],bytes).into_response())
}
async fn retry_library_thumbnail(DocumentState(state):DocumentState,Path(id):Path<String>)->Result<Response,ApiError>{
    if state.identity_runtime().fingerprint != state.identities.current().fingerprint { return Err(ApiError::BadRequest("Thumbnail retry belongs to the active identity".into())); }
    Ok(Json(state.identity_runtime().library_thumbnails.retry(&id).map_err(ApiError::BadRequest)?).into_response())
}

async fn library_preview(
    DocumentState(state): DocumentState,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    // The extractor binds the document's owner before any read. CSS cannot
    // accidentally come from the currently selected identity.
    let owner = state.identity_runtime();
    tokio::task::spawn_blocking(move || {
        let document = owner.store.read(&id)?;
        let css = if document.meta.immutable || crate::store::is_self_styled(&document.body_html) {
            None
        } else {
            Some(state.designs.css(&document.meta.design)?.to_string())
        };
        let summary = owner.library_preparation.summary(&id)?;
        Ok::<_, ApiError>(
            Json(json!({
                "document_id":id,"identity_ref":owner.fingerprint,
                "html":document.body_html,"css":css,"summary":summary
            }))
            .into_response(),
        )
    })
    .await
    .map_err(|error| ApiError::BadRequest(error.to_string()))?
}

#[cfg(test)]
mod workspace_projection_tests {
    use super::*;
    #[test]
    fn ut_pap_658_recursive_counts_and_archives_are_metadata_only() {
        // CONFORMANCE: REQ-PAP-359 / UT-PAP-658
        // COUNTEREXAMPLE: descendant totals are direct-only or double counted,
        // an archive-only folder is deletable, or projection requires HTML.
        let dir = tempfile::tempdir().unwrap();
        let folders = crate::library_folders::FolderIndex::new(dir.path()).unwrap();
        let store =
            crate::store::DocumentStore::new(dir.path().join("documents"), "owner".into()).unwrap();
        let parent = folders.create(None, "Parent").unwrap();
        let child = folders.create(Some(&parent.id), "Child").unwrap();
        let empty = folders.create(None, "Empty").unwrap();
        let archive_only = folders.create(None, "Archived").unwrap();
        let active = store.create("Same title", "plain", "").unwrap();
        let archived = store.create("Same title", "plain", "").unwrap();
        folders.assign(&active.id, Some(&child.id)).unwrap();
        folders
            .assign(&archived.id, Some(&archive_only.id))
            .unwrap();
        store.set_archived(&archived.id, true, None).unwrap();
        let all = store.list().unwrap();
        for meta in &all {
            std::fs::remove_file(
                dir.path()
                    .join("documents")
                    .join(&meta.id)
                    .join("document.html"),
            )
            .unwrap();
        }
        let assigned = folders
            .folders_for(all.iter().map(|meta| meta.id.as_str()))
            .unwrap();
        for include_archived in [false, true] {
            let rows =
                workspace_folder_projection(&folders, &all, &assigned, None, include_archived, None)
                    .ok()
                    .expect("valid metadata projection");
            assert_eq!(rows.len(), 3);
            let row = |id: &str| rows.iter().find(|row| row.id == id).unwrap();
            let p = row(&parent.id);
            assert_eq!(
                (
                    p.name.as_str(),
                    p.count,
                    p.direct_count,
                    p.is_empty,
                    p.documents.len(),
                    p.folders.len()
                ),
                ("Parent", 1, 0, false, 0, 1)
            );
            let c = &p.folders[0];
            assert_eq!(
                (
                    c.id.as_str(),
                    c.name.as_str(),
                    c.count,
                    c.direct_count,
                    c.is_empty,
                    c.folders.len()
                ),
                (child.id.as_str(), "Child", 1, 1, false, 0)
            );
            assert_eq!(serde_json::to_value(&c.documents).unwrap(), json!([active]));
            let e = row(&empty.id);
            assert_eq!(
                (
                    e.name.as_str(),
                    e.count,
                    e.direct_count,
                    e.is_empty,
                    e.documents.len(),
                    e.folders.len()
                ),
                ("Empty", 0, 0, true, 0, 0)
            );
            let a = row(&archive_only.id);
            assert_eq!(
                (
                    a.name.as_str(),
                    a.count,
                    a.direct_count,
                    a.is_empty,
                    a.folders.len()
                ),
                (
                    "Archived",
                    usize::from(include_archived),
                    usize::from(include_archived),
                    false,
                    0
                )
            );
            assert_eq!(
                serde_json::to_value(&a.documents).unwrap(),
                if include_archived {
                    json!([all.iter().find(|meta| meta.id == archived.id).unwrap()])
                } else {
                    json!([])
                }
            );
            assert!(!serde_json::to_string(&rows).unwrap().contains("body_html"));
        }
    }
}
