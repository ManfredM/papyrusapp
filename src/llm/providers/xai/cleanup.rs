//! Durable xAI cleanup; no provider identifier is discarded on failure (DET-PAP-271).

#[cfg(test)]
use super::context::Context;
use super::{LlmError, XaiClient};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::OnceLock, time::Duration};

/// Turns take a read lease; credential mutation holds the write lease through
/// cleanup and secret mutation. A key cannot change beneath an in-flight turn.
pub fn lifecycle() -> &'static std::sync::Arc<tokio::sync::RwLock<()>> {
    static LOCK: OnceLock<std::sync::Arc<tokio::sync::RwLock<()>>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Arc::new(tokio::sync::RwLock::new(())))
}

pub fn account_fingerprint(key: &str) -> String {
    Sha256::digest(key.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn pending() -> LlmError {
    LlmError::Unavailable("Grok remote cleanup remains unresolved; the credential and cleanup record were kept. Retry after checking the connection and original credential.".into())
}

async fn delete_object(client: &XaiClient, kind: &str, id: &str) -> Result<(), LlmError> {
    if id.is_empty() || id.len() > 512 {
        return Err(pending());
    }
    let mut url = reqwest::Url::parse(&client.base_url).map_err(|_| pending())?;
    url.path_segments_mut()
        .map_err(|_| pending())?
        .pop_if_empty()
        .extend(["v1", kind, id]);
    // reqwest percent-encodes the identifier as one path segment; never splice
    // a persisted/untrusted ID into an endpoint or leak it in a diagnostic.
    let result = client
        .http
        .delete(url)
        .bearer_auth(&client.api_key)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| pending())?;
    if result.status().is_success() || matches!(result.status().as_u16(), 404 | 410) {
        Ok(())
    } else {
        Err(pending())
    }
}

pub async fn release(client: &XaiClient, path: &Path) -> Result<(), LlmError> {
    release_mode(client, path, true).await
}

pub async fn resume(client: &XaiClient, path: &Path) -> Result<(), LlmError> {
    release_mode(client, path, false).await
}

async fn release_mode(client: &XaiClient, path: &Path, invalidate: bool) -> Result<(), LlmError> {
    // No state means no remote ownership. A malformed existing record is an
    // error, never interpreted as an empty journal.
    let journal = super::journal::Journal::new(path);
    let Some(state) = journal.read()? else {
        return Ok(());
    };
    let endpoint = client.base_url.trim_end_matches('/');
    let account = account_fingerprint(&client.api_key);
    let matches = |scope: &super::context::Scope| {
        scope.endpoint.trim_end_matches('/') == endpoint && scope.account == account
    };
    if !matches(&state.scope) || state.cleanup.iter().any(|entry| !matches(&entry.scope)) {
        return Err(pending());
    }
    if invalidate
        && (state.active
            || !state.responses.is_empty()
            || !state.files.is_empty()
            || state.in_flight
            || state.uncertain)
    {
        journal.invalidate()?; // Queue ownership before the first DELETE.
    }
    // Bound an entire pass as well as every operation. A timeout drops this
    // future with the last acknowledged progress still durable on disk.
    match tokio::time::timeout(Duration::from_secs(30), drain(client, &journal)).await {
        Ok(result) => result,
        Err(_) => Err(pending()),
    }
}

async fn drain(client: &XaiClient, journal: &super::journal::Journal) -> Result<(), LlmError> {
    loop {
        let state = journal.read()?.ok_or_else(pending)?;
        if state.cleanup.is_empty() {
            return Ok(());
        }
        let response_entry = state
            .cleanup
            .iter()
            .position(|entry| !entry.responses.is_empty());
        let file = response_entry.is_none();
        if file && state.cleanup.iter().any(|entry| entry.uncertain) {
            return Err(pending());
        }
        let index = response_entry
            .or_else(|| {
                state
                    .cleanup
                    .iter()
                    .position(|entry| !entry.files.is_empty())
            })
            .unwrap_or(0);
        let entry = &state.cleanup[index];
        let ids = if file { &entry.files } else { &entry.responses };
        let Some(id) = ids.first().cloned() else {
            journal.update(|state| {
                state.cleanup.remove(index);
                Ok(())
            })?;
            continue;
        };
        let mut deleted = false;
        for _ in 0..3 {
            journal.update(|state| {
                let entry = state.cleanup.get_mut(index).ok_or_else(pending)?;
                entry.attempts = entry.attempts.saturating_add(1);
                entry.last_outcome = Some("pending".into());
                Ok(())
            })?;
            if delete_object(client, if file { "files" } else { "responses" }, &id)
                .await
                .is_ok()
            {
                deleted = true;
                break;
            }
        }
        journal.update(|state| {
            let entry = state.cleanup.get_mut(index).ok_or_else(pending)?;
            entry.last_outcome = Some(if deleted { "deleted" } else { "failed" }.into());
            if deleted {
                let ids = if file {
                    &mut entry.files
                } else {
                    &mut entry.responses
                };
                if ids.first() != Some(&id) {
                    return Err(pending());
                }
                ids.remove(0);
            }
            Ok(())
        })?;
        if !deleted {
            return Err(pending());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::context::Scope;
    use super::*;
    use axum::{
        extract::{OriginalUri, State},
        http::StatusCode,
        routing::delete,
        Router,
    };
    use std::sync::{
        atomic::{AtomicU16, Ordering},
        Arc, Mutex,
    };

    #[tokio::test]
    async fn ut_pap_477_cleanup_is_durable_ordered_bounded_and_account_scoped() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-477
        // COUNTEREXAMPLE: a failed DELETE forgets ownership, deletes referenced
        // files early, retries forever, or sends a credential to another scope.
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let status = Arc::new(AtomicU16::new(503));
        type CleanupState = (Arc<Mutex<Vec<String>>>, Arc<AtomicU16>);
        async fn remove(
            State((seen, status)): State<CleanupState>,
            OriginalUri(uri): OriginalUri,
        ) -> StatusCode {
            seen.lock().unwrap().push(uri.path().to_string());
            StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap()
        }
        let app = Router::new()
            .route("/v1/{kind}/{id}", delete(remove))
            .with_state((seen.clone(), status.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = XaiClient::new(
            url.clone(),
            "fixture".into(),
            "synthetic-secret".into(),
            false,
        );
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("context.json");
        let mut state = Context::new(Scope {
            endpoint: url.clone(),
            account: account_fingerprint("synthetic-secret"),
            model: "fixture".into(),
        })
        .unwrap();
        state.responses = vec!["response-1".into(), "response-2".into()];
        state.head = Some("response-2".into());
        state.files = vec!["file-1".into()];
        state.save(&path).unwrap();
        let error = release(&client, &path).await.unwrap_err().to_string();
        assert!(!error.contains("synthetic-secret"));
        assert!(!error.contains("response-1"));
        assert_eq!(*seen.lock().unwrap(), ["/v1/responses/response-1"; 3]);
        let pending = Context::load(&path).unwrap().unwrap();
        assert!(!pending.active);
        assert_eq!(pending.head, None);
        assert_eq!(pending.cleanup[0].responses, ["response-1", "response-2"]);
        assert_eq!(pending.cleanup[0].files, ["file-1"]);
        assert_eq!(pending.cleanup[0].attempts, 3);
        assert_eq!(pending.cleanup[0].last_outcome.as_deref(), Some("failed"));
        let wrong = XaiClient::new(url.clone(), "fixture".into(), "different-key".into(), false);
        assert!(release(&wrong, &path).await.is_err());
        assert_eq!(
            seen.lock().unwrap().len(),
            3,
            "no request with a mismatched key"
        );
        assert_eq!(Context::load(&path).unwrap().unwrap(), pending);
        let other_endpoint = XaiClient::new(
            format!("{url}/different-owner"),
            "fixture".into(),
            "synthetic-secret".into(),
            false,
        );
        assert!(release(&other_endpoint, &path).await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(Context::load(&path).unwrap().unwrap(), pending);
        status.store(404, Ordering::SeqCst);
        // Recreate the client to exercise restart from durable ownership only.
        let restarted = XaiClient::new(
            url.clone(),
            "another-compatible-model".into(),
            "synthetic-secret".into(),
            false,
        );
        release(&restarted, &path).await.unwrap();
        assert_eq!(
            &seen.lock().unwrap()[3..],
            [
                "/v1/responses/response-1",
                "/v1/responses/response-2",
                "/v1/files/file-1"
            ]
        );
        assert!(Context::load(&path).unwrap().unwrap().cleanup.is_empty());
        state.in_flight = true;
        state.save(&path).unwrap();
        status.store(410, Ordering::SeqCst);
        assert!(release(&client, &path).await.is_err());
        let uncertain = Context::load(&path).unwrap().unwrap();
        assert!(uncertain.cleanup[0].uncertain);
        assert!(uncertain.cleanup[0].responses.is_empty());
        assert_eq!(
            uncertain.cleanup[0].files,
            ["file-1"],
            "unknown response ownership retains referents"
        );
        let before = seen.lock().unwrap().len();
        assert!(release(&client, &path).await.is_err());
        assert_eq!(
            seen.lock().unwrap().len(),
            before,
            "uncertainty alone does not manufacture deletion requests"
        );
        assert!(
            release(&client, root.path()).await.is_err(),
            "corrupt/unreadable state never means empty"
        );
        release(&client, &root.path().join("missing.json"))
            .await
            .unwrap();
        server.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ut_pap_477_timeout_and_post_delete_write_failure_preserve_recovery() {
        // CONFORMANCE: REQ-PAP-275 / UT-PAP-477
        // COUNTEREXAMPLE: hanging DELETE runs indefinitely, or a remote success
        // followed by a failed local save forgets the ID and deletes its file.
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("journal");
        crate::library_fs::create_dir(&directory).unwrap();
        let path = directory.join("context.json");
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        // 0: no reply; 1: remote success but acknowledgement cannot be saved;
        // 2: provider already deleted the response, so restart receives 404.
        let mode = Arc::new(AtomicU16::new(0));
        type Data = (Arc<Mutex<Vec<String>>>, Arc<AtomicU16>, std::path::PathBuf);
        async fn remove(
            State((seen, mode, directory)): State<Data>,
            OriginalUri(uri): OriginalUri,
        ) -> StatusCode {
            seen.lock().unwrap().push(uri.path().into());
            match mode.load(Ordering::SeqCst) {
                0 => std::future::pending().await,
                1 => {
                    crate::library_fs::set_permissions(
                        directory,
                        crate::library_fs::Permissions::from_mode(0o500),
                    )
                    .unwrap();
                    StatusCode::NO_CONTENT
                }
                _ => StatusCode::NOT_FOUND,
            }
        }
        let app = Router::new()
            .route("/v1/{kind}/{id}", delete(remove))
            .with_state((seen.clone(), mode.clone(), directory.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = XaiClient::new(
            endpoint.clone(),
            "fixture".into(),
            "synthetic".into(),
            false,
        );
        let mut state = Context::new(Scope {
            endpoint,
            account: account_fingerprint("synthetic"),
            model: "fixture".into(),
        })
        .unwrap();
        state.responses = vec!["response".into()];
        state.files = vec!["file".into()];
        state.save(&path).unwrap();
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(35), release(&client, &path)).await;
        assert!(result
            .expect("cleanup must terminate within its pass bound")
            .is_err());
        assert!(
            started.elapsed() >= Duration::from_secs(29),
            "real request/pass timers exercised"
        );
        assert!(started.elapsed() < Duration::from_secs(35));
        assert_eq!(*seen.lock().unwrap(), ["/v1/responses/response"; 3]);
        let timed_out = Context::load(&path).unwrap().unwrap();
        assert!(!timed_out.active);
        assert_eq!(timed_out.cleanup[0].responses, ["response"]);
        assert_eq!(timed_out.cleanup[0].files, ["file"]);
        assert_eq!(timed_out.cleanup[0].attempts, 3);
        mode.store(1, Ordering::SeqCst);
        let result = resume(&client, &path).await;
        // Restore even before assertions so a failed assertion cannot leave
        // the disposable fixture inaccessible to TempDir cleanup.
        crate::library_fs::set_permissions(
            &directory,
            crate::library_fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        assert!(
            result.is_err(),
            "remote success alone cannot acknowledge local cleanup"
        );
        let failed_save = Context::load(&path).unwrap().unwrap();
        assert_eq!(failed_save.cleanup[0].responses, ["response"]);
        assert_eq!(failed_save.cleanup[0].files, ["file"]);
        assert_eq!(failed_save.cleanup[0].attempts, 4);
        assert_eq!(
            failed_save.cleanup[0].last_outcome.as_deref(),
            Some("pending")
        );
        assert_eq!(seen.lock().unwrap().len(), 4);
        mode.store(2, Ordering::SeqCst);
        resume(&client, &path).await.unwrap();
        assert_eq!(
            &seen.lock().unwrap()[4..],
            ["/v1/responses/response", "/v1/files/file"]
        );
        let recovered = Context::load(&path).unwrap().unwrap();
        assert!(recovered.cleanup.is_empty());
        assert!(recovered.responses.is_empty());
        assert!(recovered.files.is_empty());
        server.abort();
    }
}
