//! REQ-PAP-338 / SYS-PAP-193: authenticated graph projection, never a capability grant.
use crate::api::{ApiError, AppState};
use crate::http::document_scope::DocumentState;
use crate::local_sources::reference_graph::reference_content_hash;
use crate::local_sources::LocalSourceStore;
use crate::store::{DocumentStore, StoreError};
use axum::{extract::Query, routing::get, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Deserialize)]
struct GraphQuery {
    root: Option<String>,
    expand: Option<String>,
    visible: Option<String>,
}

async fn graph(
    DocumentState(state): DocumentState,
    Query(query): Query<GraphQuery>,
) -> Result<Json<Value>, ApiError> {
    let root = query
        .root
        .ok_or_else(|| ApiError::BadRequest("reference graph requires the open document".into()))?;
    let ctx = state.identity_runtime();
    if let Some(target) = query.expand.as_deref() {
        let visible = query
            .visible
            .as_deref()
            .unwrap_or("")
            .split(',')
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect();
        return Ok(Json(project_reference_incoming(
            &ctx.store,
            &ctx.sources,
            &root,
            target,
            &visible,
        )?));
    }
    Ok(Json(project_reference_graph(
        &ctx.store,
        &ctx.sources,
        &root,
    )?))
}

/// The open document, the documents and context it reaches, and the documents
/// that reference that closure. Packages outside that neighborhood are not read.
pub(crate) fn project_reference_graph(
    store: &DocumentStore,
    sources: &LocalSourceStore,
    root: &str,
) -> Result<Value, ApiError> {
    DocumentStore::check_id(root).map_err(ApiError::from)?;
    let mut nodes = BTreeMap::new();
    let mut edges = Vec::new();
    let mut outgoing = BTreeSet::new();
    let mut queue = VecDeque::from([root.to_string()]);
    while let Some(id) = queue.pop_front() {
        if !outgoing.insert(id.clone()) {
            continue;
        }
        if !include_document(
            store,
            sources,
            &id,
            id == root,
            true,
            &mut GraphParts {
                nodes: &mut nodes,
                edges: &mut edges,
                queue: &mut queue,
            },
        )? {
            outgoing.remove(&id);
        }
    }
    // Incoming documents stay out of the first picture. The page asks for
    // that slice when the reader presses +. Reading the owner list here only
    // decides whether that button is available.
    let present = nodes.keys().cloned().collect();
    annotate_incoming_flags(store, sources, &mut nodes, &present)?;
    Ok(json!({"edges": edges, "nodes": nodes.into_values().collect::<Vec<_>>()}))
}

/// Direct referrers of one displayed document. Their other references are not
/// followed, and a catalogue that does not actually point here is ignored.
pub(crate) fn project_reference_incoming(
    store: &DocumentStore,
    sources: &LocalSourceStore,
    root: &str,
    target: &str,
    visible: &BTreeSet<String>,
) -> Result<Value, ApiError> {
    DocumentStore::check_id(root).map_err(ApiError::from)?;
    DocumentStore::check_id(target).map_err(ApiError::from)?;
    if !visible.contains(target) {
        return Err(ApiError::BadRequest(
            "incoming expansion requires the displayed document".into(),
        ));
    }
    let mut owners = sources
        .incoming_owners(target)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let portable_owners = store.portable_incoming(target)?;
    owners.extend(portable_owners.iter().cloned());
    let mut nodes = BTreeMap::new();
    let mut edges = Vec::new();
    for id in visible {
        nodes.insert(id.clone(), Value::Null);
    }
    for owner in &owners {
        if visible.contains(owner) {
            continue;
        }
        let catalogue = sources
            .list(owner)
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
        let links = catalogue.sources.iter().any(|source| {
            source
                .referenced_document()
                .is_some_and(|id| visible.contains(id))
        });
        let portable_links = if portable_owners.contains(owner) {
            store
                .received_references(owner)?
                .map(|manifest| {
                    manifest
                        .references
                        .iter()
                        .map(|r| store.resolve_reference(r))
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?
                .is_some_and(|resolved| {
                    resolved
                        .iter()
                        .any(|r| r.local_id.as_ref().is_some_and(|id| visible.contains(id)))
                })
        } else {
            false
        };
        if !links && !portable_links {
            continue;
        }
        let mut ignored = VecDeque::new();
        include_document(
            store,
            sources,
            owner,
            false,
            false,
            &mut GraphParts {
                nodes: &mut nodes,
                edges: &mut edges,
                queue: &mut ignored,
            },
        )?;
    }
    nodes.retain(|_, node| !node.is_null());
    edges.retain(|edge| {
        let source = edge["source"].as_str().unwrap_or("");
        let destination = edge["target"].as_str().unwrap_or("");
        nodes.contains_key(source)
            && (visible.contains(destination) || nodes.contains_key(destination))
    });
    let shown = visible
        .iter()
        .cloned()
        .chain(nodes.keys().cloned())
        .collect::<BTreeSet<_>>();
    annotate_incoming_flags(store, sources, &mut nodes, &shown)?;
    Ok(json!({
        "edges": edges,
        "nodes": nodes.into_values().collect::<Vec<_>>(),
        "updated": [{"id": target, "can_expand_incoming": false}]
    }))
}

fn annotate_incoming_flags(
    store: &DocumentStore,
    sources: &LocalSourceStore,
    nodes: &mut BTreeMap<String, Value>,
    present: &BTreeSet<String>,
) -> Result<(), ApiError> {
    for (id, node) in nodes.iter_mut() {
        if node.is_null() || node["kind"] != "document" {
            continue;
        }
        let mut owners = sources
            .incoming_owners(id)
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
        if node["available"] == true {
            owners.extend(store.portable_incoming(id)?);
        }
        node["can_expand_incoming"] = json!(owners.iter().any(|owner| !present.contains(owner)));
    }
    Ok(())
}

struct GraphParts<'a> {
    nodes: &'a mut BTreeMap<String, Value>,
    edges: &'a mut Vec<Value>,
    queue: &'a mut VecDeque<String>,
}

/// Returns whether this document owns edges that belong in the graph.
fn include_document(
    store: &DocumentStore,
    sources: &LocalSourceStore,
    id: &str,
    is_root: bool,
    include_context: bool,
    graph: &mut GraphParts<'_>,
) -> Result<bool, ApiError> {
    let meta = match store.read_meta(id) {
        Ok(meta) => meta,
        Err(StoreError::NotFound) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if meta.archived && !is_root {
        return Ok(false);
    }
    // One metadata read above. The standalone file is read once for the preview
    // and the content hash; do not read it again through `standalone_html`.
    let standalone = std::fs::read_to_string(store.html_path(id)).map_err(StoreError::Io)?;
    let body = crate::document_store::render::extract_body(&standalone)?.to_string();
    let html = if meta.immutable {
        std::fs::read_to_string(store.received_path(id)).unwrap_or(standalone)
    } else {
        standalone
    };
    let version_state = sources.reference_version_state(&meta)?;
    graph.nodes.insert(
        id.to_string(),
        json!({"id": id, "kind": "document", "title": meta.title, "detail": meta.design, "design": meta.design, "html": html,
            "content_hash": reference_content_hash(&meta, &body), "version_state": version_state, "available": true}),
    );
    if meta.immutable {
        let manifest = store.received_references(id)?;
        graph.nodes.get_mut(id).expect("inserted node")["reference_evidence"] =
            json!(if manifest.is_some() {
                "portable"
            } else {
                "absent"
            });
        if let Some(manifest) = manifest {
            for reference in manifest.references {
                let resolved = store.resolve_reference(&reference)?;
                let target = resolved.local_id.clone().unwrap_or_else(|| reference.key());
                if !include_context && !graph.nodes.contains_key(&target) && target != id {
                    continue;
                }
                graph.nodes.entry(target.clone()).or_insert_with(|| json!({"id":target,"kind":"document","title":reference.title,"detail":"Unavailable","design":null,"html":null,"content_hash":null,"version_state":null,"available":false}));
                if include_context {
                    if let Some(local) = &resolved.local_id {
                        graph.queue.push_back(local.clone());
                    }
                }
                graph.edges.push(json!({"source":id,"target":target,"owner_document_id":id,"source_id":reference.id,"usage":reference.usage,
                    "accessed_hash":reference.access.as_ref().map(|a| &a.content_hash),"accessed_version_state":reference.access.as_ref().map(|a| &a.version_state),
                    "document_available":resolved.document_available,"exact_version_available":resolved.exact_version_available,
                    "resolution":resolved.resolution,"freshness":resolved.freshness,"reference_document_id":reference.document_id,
                    "reference_author":reference.author,"publication_hash":reference.access.as_ref().and_then(|a| a.publication_hash.as_ref())}));
            }
        }
        return Ok(true);
    }
    let mut catalogue = sources.list(id)?;
    for source in &mut catalogue.sources {
        // Stored availability is not authoritative. A folder that has gone
        // must show as unavailable (REQ-PAP-338).
        source.refresh_availability();
    }
    let access = sources.reference_access_versions(id)?;
    for source in catalogue.sources {
        let referenced = source.referenced_document().map(str::to_string);
        if !include_context && referenced.is_none() {
            continue;
        }
        let target = if let Some(target) = referenced {
            if !include_context && !graph.nodes.contains_key(&target) && target != id {
                // An incoming-only document keeps the edges into the closure.
                // Its other references are not part of this neighborhood.
                continue;
            }
            if !graph.nodes.contains_key(&target) {
                graph.nodes.insert(target.clone(), json!({"id": target, "kind": "document", "title": source.name, "detail": "Unavailable", "design": null, "html": null, "content_hash": null, "version_state": null, "available": false}));
            }
            if include_context {
                graph.queue.push_back(target.clone());
            }
            target
        } else if let Some(folder_id) = source.referenced_library_folder().map(str::to_string) {
            let target = format!("context-library-folder-{folder_id}");
            let (title, detail, available) = sources.library_folder_projection(&source);
            graph.nodes.entry(target.clone()).or_insert_with(|| {
                json!({
                    "id": target,
                    "kind": "library_folder",
                    "folder_id": folder_id,
                    "title": title,
                    "detail": detail,
                    "design": null,
                    "html": null,
                    "content_hash": null,
                    "version_state": null,
                    "available": available
                })
            });
            target
        } else {
            let target = if source.is_folder() {
                format!(
                    "context-folder-{}",
                    crate::ledger::content_hash(source.path.as_bytes())
                )
            } else {
                format!("context-{id}-{}", source.id)
            };
            graph.nodes.entry(target.clone()).or_insert_with(|| json!({"id": target, "kind": if source.is_folder() { "directory" } else { source.kind.as_str() }, "title": source.name, "detail": source.path, "design": null, "html": null, "content_hash": null, "version_state": null, "available": source.available.unwrap_or(true)}));
            target
        };
        let evidence = access
            .get(&source.id)
            .filter(|evidence| source.referenced_document() == Some(evidence.document_id.as_str()));
        graph.edges.push(json!({"source": id, "target": target, "owner_document_id": id, "source_id": source.id, "usage": if source.in_context { "used" } else { "parked" },
            "accessed_hash": evidence.map(|item| &item.content_hash), "accessed_version_state": evidence.map(|item| &item.version_state)}));
    }
    Ok(true)
}

pub(crate) fn authenticated_router() -> Router<AppState> {
    Router::new().route("/reference-graph", get(graph))
}

#[cfg(test)]
mod tests {
    use super::{project_reference_graph, project_reference_incoming};
    use crate::document_store::repository::take_search_work;
    use crate::local_sources::reference_graph::{take_incoming_io, take_incoming_scans};
    use crate::local_sources::LocalSourceStore;
    use crate::store::DocumentStore;
    use std::collections::BTreeSet;

    #[test]
    fn ut_pap_628_reference_graph_reads_only_the_rooted_neighborhood() {
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-628
        // COUNTEREXAMPLE: opening one document's reference graph lists the library or reads every other package.
        let root_dir = tempfile::tempdir().unwrap();
        let documents = root_dir.path().join("documents");
        let store = DocumentStore::new(documents.clone(), "ab".repeat(32)).unwrap();
        let sources = LocalSourceStore::new(documents.clone());
        let origin = store.create("Origin", "plain", "").unwrap();
        let cited = store.create("Cited", "plain", "").unwrap();
        let referrer = store.create("Referrer", "plain", "").unwrap();
        sources.reference_document(&origin.id, &cited.id).unwrap();
        sources
            .reference_document(&referrer.id, &origin.id)
            .unwrap();
        let missing = root_dir.path().join("missing-folder");
        std::fs::create_dir(&missing).unwrap();
        sources.add(&origin.id, &missing).unwrap();
        std::fs::remove_dir_all(&missing).unwrap();
        for n in 1..=10_000 {
            let id = format!("01234567-{n:032x}");
            let dir = root_dir.path().join("documents").join(&id);
            std::fs::create_dir_all(&dir).unwrap();
            let meta = serde_json::json!({
                "id": id, "node": "ab".repeat(32), "title": format!("Unrelated {n}"),
                "design": "plain", "created": "2020-01-01T00:00:00Z", "modified": "2020-01-01T00:00:00Z"
            });
            std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
            std::fs::write(
                dir.join("document.html"),
                "<html><body><p>unrelated</p></body></html>",
            )
            .unwrap();
        }
        let incoming_dir = root_dir.path().join("reference-incoming");
        std::fs::create_dir_all(&incoming_dir).unwrap();
        for n in 1..=10_000 {
            std::fs::write(
                incoming_dir.join(format!("ffffeeee{n:024x}.json")),
                r#"{"schema":1,"owners":["ffffeeee000000000000000000000000"]}"#,
            )
            .unwrap();
        }
        take_search_work();
        take_incoming_io();
        let graph = project_reference_graph(&store, &sources, &origin.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        let ids = graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(ids.contains(&origin.id));
        assert!(ids.contains(&cited.id));
        assert!(
            !ids.contains(&referrer.id),
            "a referrer waits for the incoming request"
        );
        assert!(ids.iter().all(|id| !id.starts_with("01234567-")));
        let origin_node = graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == origin.id)
            .unwrap();
        assert_eq!(origin_node["can_expand_incoming"], true);
        let folder = graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["kind"] == "directory")
            .unwrap();
        assert_eq!(folder["available"], false);
        assert_eq!(
            take_search_work(),
            [0, 2, 0],
            "10,000 unrelated documents: opening reads the origin and what it cites, not its referrer"
        );
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-628
        // COUNTEREXAMPLE: asking who references one document reads the library or follows that referrer's other documents.
        let visible = node_ids(&graph).into_iter().collect::<BTreeSet<_>>();
        take_search_work();
        let incoming =
            project_reference_incoming(&store, &sources, &origin.id, &origin.id, &visible)
                .unwrap_or_else(|_| panic!("incoming slice failed"));
        let incoming_ids = node_ids(&incoming);
        assert_eq!(incoming_ids, vec![referrer.id.clone()]);
        assert!(incoming["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|edge| edge["target"] == origin.id));
        assert_eq!(incoming["updated"][0]["can_expand_incoming"], false);
        assert_eq!(
            take_search_work(),
            [0, 1, 0],
            "the incoming slice reads the referrer and not the unrelated packages"
        );
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-628
        // COUNTEREXAMPLE: opening one document's graph reads every incoming record in the library.
        assert_eq!(
            take_incoming_io(),
            (3, 0),
            "opening reads the two shown documents' incoming lists, the slice reads the new referrer, and 10,000 other records stay unread"
        );
        let extra = store.create("Extra", "plain", "").unwrap();
        take_incoming_io();
        sources.reference_document(&extra.id, &origin.id).unwrap();
        assert_eq!(
            take_incoming_io(),
            (1, 1),
            "attaching one reference rewrites only that target"
        );
        let source_id = sources.list(&extra.id).unwrap().sources[0].id.clone();
        take_incoming_io();
        sources.remove(&extra.id, &source_id).unwrap();
        assert_eq!(
            take_incoming_io(),
            (1, 1),
            "removing one reference rewrites only that target"
        );

        let decoy = store.create("Decoy", "plain", "").unwrap();
        let grandchild = store.create("Grandchild", "plain", "").unwrap();
        let grandchild_dir = documents.join(&grandchild.id);
        std::fs::write(
            grandchild_dir.join("sources.json"),
            serde_json::json!({
                "generation": 1,
                "sources": [{
                    "id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "name": "Decoy",
                    "path": format!("document://library/{}", decoy.id),
                    "kind": "document",
                    "in_context": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        let origin_incoming = sources.incoming_record_path(&origin.id).unwrap();
        let mut owners: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&origin_incoming).unwrap()).unwrap();
        owners["owners"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!(decoy.id));
        std::fs::write(&origin_incoming, owners.to_string()).unwrap();
        let decoy_incoming = sources.incoming_record_path(&decoy.id).unwrap();
        std::fs::write(
            &decoy_incoming,
            serde_json::json!({"schema": 1, "owners": [grandchild.id]}).to_string(),
        )
        .unwrap();
        take_search_work();
        let stale = project_reference_graph(&store, &sources, &origin.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        let stale_ids = node_ids(&stale);
        assert!(!stale_ids.contains(&decoy.id));
        assert!(!stale_ids.contains(&grandchild.id));
        assert_eq!(
            take_search_work(),
            [0, 2, 0],
            "opening does not read a stale referrer or the documents beyond it"
        );
        take_search_work();
        let stale_visible = node_ids(&stale).into_iter().collect::<BTreeSet<_>>();
        let stale_incoming =
            project_reference_incoming(&store, &sources, &origin.id, &origin.id, &stale_visible)
                .unwrap_or_else(|_| panic!("stale incoming slice failed"));
        assert!(!node_ids(&stale_incoming).contains(&decoy.id));
        assert!(!node_ids(&stale_incoming).contains(&grandchild.id));
        assert_eq!(
            take_search_work(),
            [0, 1, 0],
            "a stale incoming record is checked once and its other referrers stay unread"
        );

        std::fs::remove_dir_all(&incoming_dir).unwrap();
        let older = store.create("Older referrer", "plain", "").unwrap();
        std::fs::write(
            documents.join(&older.id).join("sources.json"),
            serde_json::json!({
                "generation": 1,
                "sources": [{
                    "id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "name": "Origin",
                    "path": format!("document://library/{}", origin.id),
                    "kind": "document",
                    "in_context": true
                }]
            })
            .to_string(),
        )
        .unwrap();
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-628
        // COUNTEREXAMPLE: a reference saved only in an older catalogue stays
        // invisible, or every later graph open reads the library's catalogues again.
        take_search_work();
        take_incoming_scans();
        let healed = project_reference_graph(&store, &sources, &origin.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        let healed_ids = node_ids(&healed);
        assert!(!healed_ids.contains(&older.id));
        assert_eq!(
            take_incoming_scans(),
            1,
            "missing incoming records are rebuilt once"
        );
        assert_eq!(
            take_search_work(),
            [0, 2, 0],
            "rebuilding the index does not read referrer packages"
        );
        take_search_work();
        take_incoming_scans();
        let healed_visible = healed_ids.into_iter().collect::<BTreeSet<_>>();
        let healed_incoming =
            project_reference_incoming(&store, &sources, &origin.id, &origin.id, &healed_visible)
                .unwrap_or_else(|_| panic!("healed incoming slice failed"));
        let healed_incoming_ids = node_ids(&healed_incoming);
        assert!(healed_incoming_ids.contains(&referrer.id));
        assert!(healed_incoming_ids.contains(&older.id));
        assert_eq!(
            take_incoming_scans(),
            0,
            "the incoming request does not rebuild again"
        );
        take_search_work();
        take_incoming_scans();
        let again = project_reference_graph(&store, &sources, &origin.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        assert!(!node_ids(&again).contains(&older.id));
        assert_eq!(take_incoming_scans(), 0, "the next open does not rebuild");
        assert_eq!(take_search_work(), [0, 2, 0]);
    }

    fn node_ids(graph: &serde_json::Value) -> Vec<String> {
        graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn ut_pap_1226_reference_graph_projects_library_folders() {
        // CONFORMANCE: REQ-PAP-338 / UT-PAP-1226
        // COUNTEREXAMPLE: a library_folder node exposes folder://library/ in detail, duplicates across owners, omits folder_id/live name/ancestor path, or marks a deleted folder available.
        let root_dir = tempfile::tempdir().unwrap();
        let documents = root_dir.path().join("documents");
        let store = DocumentStore::new(documents.clone(), "ab".repeat(32)).unwrap();
        let folders =
            std::sync::Arc::new(crate::library_folders::FolderIndex::new(root_dir.path()).unwrap());
        let sources = LocalSourceStore::new(documents).with_folders(folders.clone());

        let wisconsin = folders.create(None, "Wisconsin AI").unwrap();
        let subproject = folders.create(Some(&wisconsin.id), "Subproject").unwrap();
        let temporary = folders.create(None, "Temporary folder").unwrap();

        let owner = store.create("Owner", "plain", "").unwrap();
        let co_owner = store.create("Co-owner", "plain", "").unwrap();
        sources.reference_document(&owner.id, &co_owner.id).unwrap();
        sources
            .reference_library_folder(&owner.id, &wisconsin.id)
            .unwrap();
        sources
            .reference_library_folder(&owner.id, &subproject.id)
            .unwrap();
        sources
            .reference_library_folder(&owner.id, &temporary.id)
            .unwrap();
        sources
            .reference_library_folder(&co_owner.id, &wisconsin.id)
            .unwrap();

        let graph = project_reference_graph(&store, &sources, &owner.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        let serialized = graph.to_string();
        assert!(
            !serialized.contains("folder://library/"),
            "graph must not expose internal folder://library/ URI: {serialized}"
        );

        let nodes = graph["nodes"].as_array().unwrap();
        let wisconsin_nodes: Vec<_> = nodes
            .iter()
            .filter(|n| n["folder_id"] == wisconsin.id)
            .collect();
        assert_eq!(
            wisconsin_nodes.len(),
            1,
            "shared library folder deduplicates"
        );
        let wisconsin_node = wisconsin_nodes[0];
        assert_eq!(
            wisconsin_node["id"],
            format!("context-library-folder-{}", wisconsin.id)
        );
        assert_eq!(wisconsin_node["kind"], "library_folder");
        assert_eq!(wisconsin_node["title"], "Wisconsin AI");
        assert_eq!(wisconsin_node["detail"], serde_json::Value::Null);
        assert_eq!(wisconsin_node["available"], true);
        for field in ["design", "html", "content_hash", "version_state"] {
            assert!(wisconsin_node[field].is_null(), "{field} must be null");
        }

        let sub_node = nodes
            .iter()
            .find(|n| n["folder_id"] == subproject.id)
            .unwrap();
        assert_eq!(sub_node["kind"], "library_folder");
        assert_eq!(sub_node["title"], "Subproject");
        assert_eq!(sub_node["detail"], "Wisconsin AI");
        assert_eq!(sub_node["available"], true);

        let edges = graph["edges"].as_array().unwrap();
        let wisconsin_edges: Vec<_> = edges
            .iter()
            .filter(|e| e["target"] == wisconsin_node["id"])
            .collect();
        assert_eq!(wisconsin_edges.len(), 2);
        for edge in wisconsin_edges {
            assert!(edge["accessed_hash"].is_null());
            assert!(edge["accessed_version_state"].is_null());
        }

        // Rename parent folder -> live title and nested ancestor path update.
        folders
            .rename(&wisconsin.id, "Wisconsin AI Renamed")
            .unwrap();
        // Delete empty folder -> unavailable with stored fallback title and null detail.
        folders.remove_empty(&temporary.id, |_| Ok(false)).unwrap();

        let updated = project_reference_graph(&store, &sources, &owner.id)
            .unwrap_or_else(|_| panic!("reference graph failed"));
        let updated_nodes = updated["nodes"].as_array().unwrap();
        let renamed_node = updated_nodes
            .iter()
            .find(|n| n["folder_id"] == wisconsin.id)
            .unwrap();
        assert_eq!(renamed_node["title"], "Wisconsin AI Renamed");
        assert_eq!(renamed_node["available"], true);
        let updated_sub = updated_nodes
            .iter()
            .find(|n| n["folder_id"] == subproject.id)
            .unwrap();
        assert_eq!(updated_sub["detail"], "Wisconsin AI Renamed");
        let deleted_node = updated_nodes
            .iter()
            .find(|n| n["folder_id"] == temporary.id)
            .unwrap();
        assert_eq!(deleted_node["title"], "Temporary folder");
        assert_eq!(deleted_node["detail"], serde_json::Value::Null);
        assert_eq!(deleted_node["available"], false);
    }
}

#[cfg(test)]
mod portable_tests {
    use super::*;
    use crate::portable_references::{tests::signed, Manifest, Reference};
    #[test]
    fn ut_pap_632_portable_graph_preserves_self_and_cycle_edges() {
        // CONFORMANCE: REQ-PAP-349 / UT-PAP-632
        // COUNTEREXAMPLE: received cycles recursively embed or traverse forever, self-links vanish, or graph projection grants chat-source access.
        let author = tempfile::tempdir().unwrap();
        let identity = crate::ledger::identity::NodeIdentity::load_or_generate(
            &author.path().join("node.key"),
        )
        .unwrap();
        let edge = |id: &str, target: &str| Reference {
            id: id.into(),
            document_id: target.into(),
            author: identity.fingerprint(),
            title: target.into(),
            usage: "parked".into(),
            access: None,
        };
        let (a, _) = signed(
            author.path(),
            "source-a",
            "<p>A</p>",
            Some(&Manifest {
                schema: 1,
                references: vec![edge("self", "source-a"), edge("a-b", "source-b")],
            }),
        );
        let (b, _) = signed(
            author.path(),
            "source-b",
            "<p>B</p>",
            Some(&Manifest {
                schema: 1,
                references: vec![edge("b-c", "source-c")],
            }),
        );
        let (c, _) = signed(
            author.path(),
            "source-c",
            "<p>C</p>",
            Some(&Manifest {
                schema: 1,
                references: vec![edge("c-a", "source-a")],
            }),
        );
        let root = tempfile::tempdir().unwrap();
        let docs = root.path().join("documents");
        let store = DocumentStore::new(docs.clone(), "fe".repeat(32)).unwrap();
        let sources = LocalSourceStore::new(docs);
        let a_id = store.import_received(a.as_bytes(), "plain", "").unwrap().id;
        let missing = project_reference_graph(&store, &sources, &a_id)
            .unwrap_or_else(|_| panic!("portable graph failed"));
        assert_eq!(missing["edges"].as_array().unwrap().len(), 2);
        assert_eq!(missing["nodes"].as_array().unwrap().len(), 2);
        let b_id = store.import_received(b.as_bytes(), "plain", "").unwrap().id;
        let c_id = store.import_received(c.as_bytes(), "plain", "").unwrap().id;
        let graph = project_reference_graph(&store, &sources, &a_id)
            .unwrap_or_else(|_| panic!("portable graph failed"));
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 3);
        assert_eq!(graph["edges"].as_array().unwrap().len(), 4);
        let edges = graph["edges"].as_array().unwrap();
        for (from, to) in [
            (&a_id, &a_id),
            (&a_id, &b_id),
            (&b_id, &c_id),
            (&c_id, &a_id),
        ] {
            let e = edges
                .iter()
                .find(|e| e["source"] == *from && e["target"] == *to)
                .unwrap();
            assert_eq!(e["owner_document_id"], *from);
            assert_eq!(e["usage"], "parked");
            assert_eq!(e["document_available"], true);
            assert_eq!(e["exact_version_available"], serde_json::Value::Null);
            assert_eq!(e["resolution"], "unknown");
            assert_eq!(e["freshness"], "unknown");
            assert_eq!(e["reference_author"], identity.fingerprint());
            assert_eq!(e["accessed_hash"], serde_json::Value::Null);
            assert_eq!(e["accessed_version_state"], serde_json::Value::Null);
            assert_eq!(e["publication_hash"], serde_json::Value::Null);
        }
        for id in [&a_id, &b_id, &c_id] {
            assert!(sources.list(id).unwrap().sources.is_empty());
            assert!(sources.reference_access_versions(id).unwrap().is_empty());
        }
    }
}
