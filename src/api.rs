//! HTTP API router and security layering (SYS-PAP-006, DET-PAP-002/003/004/008).
include!("http/state.rs");
include!("http/documents.rs");
include!("http/dictation.rs");
include!("http/identities.rs");
include!("http/companion.rs");
include!("http/deliveries.rs");
include!("http/sharing.rs");
include!("http/versions.rs");
include!("http/storage.rs");
include!("http/vault.rs");
include!("http/store.rs");
include!("http/drops.rs");
include!("http/key_leases.rs");
include!("http/whats_new.rs");
include!("http/custom_themes.rs");
include!("http/authoring.rs");
/// Full router: Host, Origin, then `/api` session-token checks (port-agnostic for unpinned tests).
pub fn router(state: AppState) -> Router {
    router_with_port(state, None)
}

/// Bound-port router (issue #2008): pins Host, Origin, and shell CSP to `bound_port`.
pub fn router_with_port(state: AppState, bound_port: Option<u16>) -> Router {
    let hook_models = state.models.clone();
    let hook_identities = std::sync::Arc::downgrade(&state.identities);
    state
        .identities
        .set_document_changed_hook(Arc::new(move |ctx, id, body| {
            let Some(identities) = hook_identities.upgrade() else {
                return;
            };
            let provider_host = crate::provider_runtime::ProviderHost {
                models: hook_models.clone(),
                identities,
            };
            crate::provider_runtime::document_changed(provider_host, ctx, id, body);
        }));
    register_companion_authoring_host(&state);
    let api = Router::new()
        .merge(companion_routes())
        .route("/dictation", get(dictation_status))
        .route("/dictation/model", put(set_dictation_model))
        .route("/dictation/ticket", post(mint_dictation_ticket))
        .merge(library_search_routes(&state))
        .route(
            "/library/folders",
            get(list_library_folders).post(create_library_folder),
        )
        .route(
            "/library/folders/{id}",
            axum::routing::patch(rename_library_folder).delete(delete_library_folder),
        )
        .route("/documents", get(list_documents).post(create_document))
        .route("/documents/import-received", post(import_received_document))
        .route(
            "/documents/{id}",
            get(read_document)
                .put(update_document)
                .delete(delete_document),
        )
        .route(
            "/documents/{id}/state",
            post(write_document_state).delete(clear_document_state),
        )
        .route(
            "/documents/{id}/entry-token",
            get(read_document_entry_token),
        )
        .route(
            "/documents/{id}/conversation-live",
            get(read_document_conversation_live),
        )
        .route("/documents/{id}/events", get(read_document_events))
        .route(
            "/documents/{id}/reader-entries",
            get(read_reader_entries)
                .post(write_reader_entries)
                .delete(clear_reader_entries),
        )
        .merge(document_content_routes())
        .merge(crate::http::provider_context::routes())
        .route("/documents/{id}/folder", put(assign_document_folder))
        .route("/documents/{id}/design", post(apply_design))
        .route("/documents/{id}/clone", post(clone_document))
        .route(
            "/documents/{id}/copy-to-identity",
            post(copy_document_to_identity),
        )
        .route("/documents/{id}/email", post(email_document))
        .route(
            "/documents/{id}/email-format",
            post(format_document_for_email),
        )
        .route("/documents/{id}/email-draft", post(email_document_draft))
        .route(
            "/documents/{id}/downloads/choose",
            post(choose_download_destination),
        )
        .route(
            "/documents/{id}/downloads/{request_id}",
            post(confirm_download_destination),
        )
        .route(
            "/documents/{id}/exports",
            get(read_export).delete(stop_export),
        )
        .route("/documents/{id}/exports/arm", post(arm_export))
        .route("/documents/{id}/exports/decline", post(decline_export))
        .route("/documents/{id}/archive", post(archive_document))
        .route(
            "/documents/{id}/chat",
            post(chat_document).get(chat_history),
        )
        .merge(authoring_continuation_routes())
        .route(
            "/documents/{id}/model-upload-access",
            get(list_upload_access),
        )
        .route(
            "/documents/{id}/model-upload-consents/{request_id}",
            post(decide_upload_consent),
        )
        .route(
            "/documents/{id}/canvas-inspections/{request_id}",
            post(resolve_canvas_inspection),
        )
        .route(
            "/document-screenshot-hosts/{host_id}",
            post(register_document_screenshot_host),
        )
        .route(
            "/documents/{id}/canvas-screenshots/{request_id}",
            post(resolve_document_screenshot),
        )
        .route("/documents/{id}/publish", post(publish_document))
        .route("/documents/{id}/versions", get(list_document_versions))
        .route(
            "/documents/{id}/versions/diff",
            get(diff_document_versions).post(diff_document_versions_post),
        )
        .route(
            "/documents/{id}/versions/{version}",
            get(read_document_version),
        )
        .route("/documents/{id}/send", post(send_document_to_peer))
        .route("/documents/{id}/shares", get(document_shares))
        .route("/shares", get(shares_overview))
        .route(
            "/documents/{id}/reviews",
            get(list_document_reviews).post(create_document_review),
        )
        .route(
            "/documents/{id}/reviews/{comment_id}",
            put(update_document_review).delete(delete_document_review),
        )
        .route(
            "/documents/{id}/reviews/share",
            post(share_document_reviews),
        )
        .route("/documents/{id}/verify", get(verify_document_route))
        .route("/verify", post(verify_presented_route))
        .route("/authors/remember", post(remember_author))
        .route("/capabilities", get(capabilities_info))
        .route("/node", get(node_info))
        .merge(storage_routes())
        .merge(vault_routes())
        .merge(store_routes())
        .merge(drop_routes())
        .merge(key_lease_routes())
        .merge(first_open_guide_routes())
        .merge(whats_new_routes())
        .merge(custom_theme_routes())
        .route("/identity/attestation", get(identity_key_attestation))
        .route("/identity/backup", post(export_identity_backup))
        .route("/identities", get(list_identities).post(create_identity))
        .route(
            "/identities/{fingerprint}/retired",
            delete(delete_retired_identity),
        )
        .route("/identities/restore", post(restore_identity_profile))
        .route("/identities/arrivals", get(identity_arrivals))
        .route("/identities/{fingerprint}", put(rename_identity))
        .route(
            "/identities/{fingerprint}/documents",
            get(identity_documents),
        )
        .route("/identities/{fingerprint}/people", get(identity_people))
        .route(
            "/identities/{fingerprint}/peers/{identity}",
            put(rename_identity_peer).delete(forget_identity_peer),
        )
        .route(
            "/identities/{fingerprint}/connections/{identity}/reception",
            put(set_identity_connection_reception),
        )
        .route(
            "/identities/{fingerprint}/blocklist",
            post(block_identity_for_profile),
        )
        .route(
            "/identities/{fingerprint}/blocklist/{identity}",
            axum::routing::delete(unblock_identity_for_profile),
        )
        .route(
            "/identities/{fingerprint}/invitations/{invitation_id}",
            delete(withdraw_identity_invitation),
        )
        .route("/identities/{fingerprint}/select", post(select_identity))
        .route(
            "/identities/{fingerprint}/move-preview",
            post(preview_identity_move),
        )
        .route("/identities/{fingerprint}/move", post(move_to_identity))
        .route(
            "/identities/moves/{operation_id}/progress",
            get(identity_move_progress),
        )
        .route(
            "/identities/{fingerprint}/folders",
            get(identity_move_destinations),
        )
        .route(
            "/identities/{fingerprint}/reception",
            put(set_identity_reception),
        )
        .route("/identities/{fingerprint}/backup", post(backup_identity))
        .route(
            "/identities/{fingerprint}/backup/verify",
            post(verify_identity_backup),
        )
        .route("/identities/{fingerprint}/retire", post(retire_identity))
        .route(
            "/identities/{fingerprint}/requests",
            put(set_identity_accept_requests),
        )
        .route(
            "/identities/{fingerprint}/default-style",
            get(get_identity_default_style).put(set_identity_default_style),
        )
        .route("/connections", get(list_connections))
        .route("/connections/{identity}", delete(disconnect_connection))
        .route(
            "/connections/{identity}/reception",
            put(set_connection_reception),
        )
        .route("/connections/redeem", post(redeem_invitation))
        .route("/connections/request", post(request_connection))
        .route(
            "/invitations",
            get(list_invitations).post(create_invitation),
        )
        .route("/invitations/{invitation_id}", delete(withdraw_invitation))
        .route("/requests", get(list_connection_requests))
        .route("/requests/{identity}/approve", post(approve_request))
        .route("/requests/{identity}/decline", post(decline_request))
        .route("/peers", get(list_peers))
        .route("/peers/{identity}", put(rename_peer).delete(forget_peer))
        .route("/peers/{identity}/shares", get(peer_shares))
        .route("/peers/import", post(import_peer))
        .route("/blocklist", get(list_blocklist).post(block_identity))
        .route(
            "/blocklist/{identity}",
            axum::routing::delete(unblock_identity),
        )
        .merge(incoming_delivery_routes())
        .route(
            "/reviews/{envelope_id}/comments/{comment_id}/decision",
            put(set_received_review_decision),
        )
        .route(
            "/reviews/actions/{token}/apply",
            post(apply_received_review_proposal),
        )
        .route(
            "/reviews/{envelope_id}/clone",
            post(clone_received_review_source),
        )
        .merge(crate::http::providers::authenticated_router())
        .merge(crate::http::privacy_shield::authenticated_router())
        .merge(crate::http::plugins::authenticated_router())
        .merge(crate::http::designs::authenticated_router())
        .merge(crate::http::sources::authenticated_router())
        .layer(middleware::from_fn_with_state(
            state.protected_library.clone(),
            publish_mutation,
        ))
        .layer(middleware::from_fn_with_state(
            state.token.clone(),
            require_token,
        ));
    Router::new()
        .merge(crate::http::assets::router_with_port(bound_port))
        .route("/dictation/stream", get(dictation_stream))
        .route("/health", get(health))
        .nest("/api", api)
        // DET-PAP-008 / REQ-PAP-006 (issue #337): the document ceiling, chosen
        // once and for a reason. Without this layer axum's 2 MB extractor default
        // governed every `Json` route including `update_document`, in a
        // product whose REQ-PAP-134 requires every image to be embedded — so
        // saving stopped at 2 MB and Papyrus's own 1.67 MB guide was within
        // 20% of being unsavable. Bound to what a peer already accepts, so
        // there is one number rather than two that can drift apart.
        // Extractors only: `ingest_managed_source` takes `Body` and streams, so
        // attachment ingestion is deliberately untouched here (#126 item 1).
        .layer(DefaultBodyLimit::max(MAX_DOCUMENT_BYTES))
        .layer(middleware::from_fn_with_state(
            bound_port,
            require_local_origin_for_port,
        ))
        .layer(middleware::from_fn_with_state(
            bound_port,
            require_local_host_for_port,
        ))
        .with_state(state)
}
#[cfg(test)]
include!("http/tests.rs");
