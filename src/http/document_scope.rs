//! Bind document-addressed HTTP work once, before any asynchronous operation.
use crate::api::{ApiError, AppState};
use axum::extract::{FromRequestParts, MatchedPath, Path};
use axum::http::request::Parts;
use std::collections::HashMap;

pub struct DocumentState(pub AppState);

impl FromRequestParts<AppState> for DocumentState {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let mut bound = state.clone();
        let document_route = parts.extensions.get::<MatchedPath>().is_some_and(|path| {
            path.as_str()
                .split('/')
                .collect::<Vec<_>>()
                .windows(2)
                .any(|pair| pair == ["documents", "{id}"])
        });
        if document_route {
            let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
                .await
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            let id = params
                .get("id")
                .ok_or_else(|| ApiError::BadRequest("missing document id".into()))?;
            // REQ-PAP-034: only the document DELETE itself may proceed when the
            // package directory is already gone. Every other document route
            // still refuses a missing package before the handler runs.
            let delete_document = parts.method == axum::http::Method::DELETE
                && parts.extensions.get::<MatchedPath>().is_some_and(|path| {
                    path.as_str()
                        .trim_end_matches('/')
                        .ends_with("/documents/{id}")
                });
            let owner = if delete_document {
                state.identities.document_delete_owner(id).await
            } else {
                state.identities.document_owner(id).await
            };
            bound.document_owner = Some(owner.map_err(|error| {
                // Preserve the established document API's error contract.
                match error {
                    crate::identities::IdentitiesError::Invalid(_) => {
                        ApiError::Store(crate::store::StoreError::InvalidId)
                    }
                    crate::identities::IdentitiesError::NotFound(_) => {
                        ApiError::Store(crate::store::StoreError::NotFound)
                    }
                    other => ApiError::from(other),
                }
            })?);
        }
        if parts
            .extensions
            .get::<MatchedPath>()
            .is_some_and(|path| path.as_str().contains("/design-workspaces/{workspace_id}/"))
        {
            let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
                .await
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            let id = params
                .get("workspace_id")
                .ok_or_else(|| ApiError::BadRequest("missing workspace id".into()))?;
            let runtime = state.identities.current();
            runtime
                .style_workspaces
                .content_view(id)
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            runtime
                .style_workspaces
                .admit_sources(id)
                .map_err(|error| ApiError::BadRequest(error.to_string()))?;
            bound.conversation_identity = Some(runtime);
        }
        // REQ-PAP-317: one immutable owner catalogue for this operation and its workers.
        if parts.extensions.get::<MatchedPath>().is_some_and(|path| {
            path.as_str()
                .contains("/library/workspaces/{workspace_id}/")
        }) {
            let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
                .await
                .map_err(|e| ApiError::BadRequest(e.to_string()))?;
            let id = params
                .get("workspace_id")
                .ok_or_else(|| ApiError::BadRequest("Missing library owner".into()))?;
            let runtime = state.identities.current();
            runtime.library_conversation.view(id)?;
            runtime.library_conversation.admit_sources(id)?;
            bound.conversation_identity = Some(runtime);
        }
        bound.designs = bound
            .identity_runtime()
            .style_workspaces
            .published_catalogue_snapshot(&state.designs)
            .map_err(|error| {
                ApiError::Design(crate::designs::DesignError::Load(error.to_string()))
            })?;
        Ok(Self(bound))
    }
}

impl AppState {
    /// Keep signing/transport confirmations explicit; never substitute the selected key.
    pub(crate) async fn sensitive_identity(
        &self,
    ) -> Result<crate::identities::SensitiveIdentity, ApiError> {
        let context = self.identities.sensitive().await;
        if self
            .document_owner
            .as_ref()
            .is_some_and(|owner| owner.runtime.fingerprint != context.fingerprint)
        {
            return Err(ApiError::BadRequest(
                "select this document's identity before signing or sending it".into(),
            ));
        }
        Ok(context)
    }
}
