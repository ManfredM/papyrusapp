//! Shared library search projection for HTTP and conversation tools. REQ-PAP-335.
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    pub(crate) q: String,
    #[serde(default = "active_scope")]
    pub(crate) scope: String,
    #[serde(default)]
    pub(crate) archived: bool,
    #[serde(default = "default_search_limit")]
    pub(crate) limit: usize,
}

#[derive(Deserialize)]
pub(crate) struct SearchRebuildQuery {
    #[serde(default = "active_scope")]
    pub(crate) scope: String,
}

pub(crate) fn active_scope() -> String {
    "active".to_string()
}

pub(crate) fn default_search_limit() -> usize {
    20
}

#[derive(Serialize)]
pub(crate) struct SearchResponse {
    pub(crate) query: String,
    pub(crate) scope: String,
    pub(crate) include_archived: bool,
    pub(crate) content_complete: bool,
    pub(crate) results_complete: bool,
    pub(crate) has_more: bool,
    pub(crate) identities: Vec<SearchIdentityStatus>,
    // Compatibility projections retained for older clients during the forward API change.
    pub(crate) rebuilding_identities: Vec<String>,
    pub(crate) failed_identities: Vec<String>,
    pub(crate) results: Vec<crate::search::SearchResult>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SearchQueryOutcome {
    Complete,
    #[cfg(test)]
    TimedOut,
    Failed,
}

#[derive(Serialize)]
pub(crate) struct SearchIdentityStatus {
    pub(crate) identity_ref: String,
    pub(crate) identity_label: String,
    #[serde(flatten)]
    pub(crate) status: crate::search::SearchStatus,
    pub(crate) query_outcome: SearchQueryOutcome,
    pub(crate) query_error_category: Option<&'static str>,
}

pub(crate) fn query_failure_projection(
    status: crate::search::SearchStatus,
    outcome: SearchQueryOutcome,
    category: &'static str,
) -> (
    crate::search::SearchStatus,
    SearchQueryOutcome,
    Option<&'static str>,
    Vec<crate::search::SearchResult>,
) {
    (status, outcome, Some(category), Vec::new())
}

pub(crate) fn search_identity_completeness(
    status: &crate::search::SearchStatus,
    outcome: &SearchQueryOutcome,
) -> (bool, bool) {
    let content_complete = matches!(status.health, crate::search::SearchHealth::Ready);
    (
        content_complete,
        content_complete && matches!(outcome, SearchQueryOutcome::Complete),
    )
}

fn search_error(message: String) -> String {
    message
}

pub(crate) async fn search(
    identities: &crate::identities::IdentityRegistry,
    owner: &Arc<crate::identities::IdentityRuntime>,
    query: SearchQuery,
) -> Result<SearchResponse, String> {
    if query.q.chars().count() > 256 {
        return Err(search_error("search is limited to 256 characters".into()));
    }
    if !matches!(query.scope.as_str(), "active" | "all") {
        return Err(search_error("search scope must be active or all".into()));
    }
    if !(1..=50).contains(&query.limit) {
        return Err(search_error("search limit must be between 1 and 50".into()));
    }
    let targets = if query.scope == "active" {
        let runtime = owner.clone();
        let view = identities
            .list()
            .into_iter()
            .find(|view| view.fingerprint == runtime.fingerprint)
            .ok_or_else(|| search_error("active identity is unavailable".into()))?;
        vec![(view, runtime.document_search.clone())]
    } else {
        identities
            .search_targets()
            .map_err(|error| search_error(error.to_string()))?
    };
    let archived = query.archived;
    let limit = query.limit;
    let jobs = targets.into_iter().map(|(profile, service)| {
        let query_text = query.q.clone();
        let identity_label = profile.display_name;
        async move {
            let identity_ref = profile.fingerprint;
            let status = service.status();
            let search_identity_label = identity_label.clone();
            let budget = crate::search::QueryBudget::interactive();
            let _cancel_on_drop = crate::search::CancelQuery(budget.clone());
            let task = tokio::task::spawn_blocking(move || {
                service.search_with_budget(
                    &query_text,
                    archived,
                    limit,
                    &search_identity_label,
                    &budget,
                )
            });
            (identity_ref, identity_label, status, task.await)
        }
    });
    let mut results = Vec::new();
    let mut rebuilding = Vec::new();
    let mut failed = Vec::new();
    let mut identities = Vec::new();
    let mut complete = true;
    let mut results_complete = true;
    let mut has_more = false;
    for (identity_ref, identity_label, captured_status, outcome) in
        futures::future::join_all(jobs).await
    {
        let (status, query_outcome, query_error_category, response_results) = match outcome {
            Ok(Ok(response)) => {
                has_more |= response.has_more;
                (
                    response.status,
                    SearchQueryOutcome::Complete,
                    None,
                    response.results,
                )
            }
            Ok(Err(_)) => query_failure_projection(
                captured_status,
                SearchQueryOutcome::Failed,
                "query_failed",
            ),
            Err(_) => query_failure_projection(
                captured_status,
                SearchQueryOutcome::Failed,
                "worker_failed",
            ),
        };
        let (identity_content_complete, identity_results_complete) =
            search_identity_completeness(&status, &query_outcome);
        if !identity_content_complete {
            complete = false;
            if matches!(status.health, crate::search::SearchHealth::Failed) {
                failed.push(identity_ref.clone());
            } else if matches!(
                status.health,
                crate::search::SearchHealth::Dirty | crate::search::SearchHealth::Rebuilding
            ) {
                rebuilding.push(identity_ref.clone());
            }
        }
        if !identity_results_complete {
            results_complete = false;
        }
        results.extend(response_results);
        identities.push(SearchIdentityStatus {
            identity_ref,
            identity_label,
            status,
            query_outcome,
            query_error_category,
        });
    }
    identities.sort_by(|a, b| a.identity_ref.cmp(&b.identity_ref));
    results.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.modified_at.cmp(&a.modified_at))
            .then(a.identity_ref.cmp(&b.identity_ref))
            .then(a.document_id.cmp(&b.document_id))
    });
    has_more |= results.len() > query.limit;
    results.truncate(query.limit);
    Ok(SearchResponse {
        query: query.q,
        scope: query.scope,
        include_archived: query.archived,
        content_complete: complete,
        results_complete,
        has_more,
        identities,
        rebuilding_identities: rebuilding,
        failed_identities: failed,
        results,
    })
}
