//! Issue #996 / REQ-PAP-354 / DET-PAP-347: the model list never waits on a
//! provider. Catalogue refreshes and routed-capability reads run in one
//! background pass; the list reports what that pass last stored.
use super::ModelRegistry;
use crate::llm::RoutedProviderCapabilities;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const PASS_INTERVAL: Duration = Duration::from_secs(300);

type Routed = Result<Option<RoutedProviderCapabilities>, String>;

#[derive(Default)]
pub(super) struct BackgroundRefresh {
    running: AtomicBool,
    generation: AtomicU64,
    completed: Mutex<Option<(Instant, u64)>>,
    routed: RwLock<HashMap<String, Routed>>,
}

impl BackgroundRefresh {
    /// A credential change makes the next list request start a new pass.
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

/// Clears the running flag when the pass ends, even when it panics.
struct Running<'a>(&'a AtomicBool);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl ModelRegistry {
    /// Start a background pass when one is due and return whether one runs.
    /// Never waits on a provider.
    pub(crate) fn start_due_refresh(self: &Arc<Self>, entries: &[super::ModelEntry]) -> bool {
        let background = &self.background;
        if self.refresh_due(entries) && !background.running.swap(true, Ordering::SeqCst) {
            let registry = Arc::clone(self);
            tokio::spawn(async move {
                let _running = Running(&registry.background.running);
                let generation = registry.background.generation.load(Ordering::SeqCst);
                registry.refresh_catalogues(false).await;
                registry.refresh_routed().await;
                *registry
                    .background
                    .completed
                    .lock()
                    .expect("background refresh lock") = Some((Instant::now(), generation));
            });
        }
        background.running.load(Ordering::SeqCst)
    }

    fn refresh_due(&self, entries: &[super::ModelEntry]) -> bool {
        let background = &self.background;
        let stale = match *background
            .completed
            .lock()
            .expect("background refresh lock")
        {
            Some((at, generation)) => {
                at.elapsed() >= PASS_INTERVAL
                    || generation != background.generation.load(Ordering::SeqCst)
            }
            None => true,
        };
        stale || {
            let routed = background.routed.read().expect("routed capabilities lock");
            entries
                .iter()
                .any(|entry| entry.client.is_some() && !routed.contains_key(&entry.id))
        }
    }

    /// Read every current client's routed capabilities at once and keep the
    /// results for the ids still listed.
    pub(crate) async fn refresh_routed(&self) {
        let entries = self.snapshot();
        let results = futures::future::join_all(entries.iter().filter_map(|entry| {
            let client = entry.client.clone()?;
            let id = entry.id.clone();
            Some(async move {
                let routed = client
                    .routed_capabilities()
                    .await
                    .map_err(|error| error.to_string());
                (id, routed)
            })
        }))
        .await;
        *self
            .background
            .routed
            .write()
            .expect("routed capabilities lock") = results.into_iter().collect();
    }

    /// The routed capabilities the last pass stored for this entry, if any.
    pub(crate) fn routed_capabilities(&self, id: &str) -> Option<Routed> {
        self.background
            .routed
            .read()
            .expect("routed capabilities lock")
            .get(id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LlmConfig;
    use crate::model_registry::ModelEntry;

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-787
    // COUNTEREXAMPLE: `start_due_refresh` awaits the catalogue, two passes
    // overlap, or a completed pass is started again on every call.
    #[tokio::test]
    async fn ut_pap_787_background_pass_never_holds_the_list() {
        let _env = crate::model_registry::cloud_catalogue::integration_tests::ENV
            .lock()
            .await;
        let prior_guard = std::env::var("PAPYRUS_SYSTEM_TEST_SECRET_READER").ok();
        std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", "1");
        std::env::set_var("PAPYRUS_TEST_996_KEY", "synthetic-996");
        let requests = Arc::new(Mutex::new(0usize));
        let release = Arc::new(tokio::sync::Notify::new());
        let router = axum::Router::new().fallback({
            let (requests, release) = (requests.clone(), release.clone());
            move || {
                let (requests, release) = (requests.clone(), release.clone());
                async move {
                    *requests.lock().unwrap() += 1;
                    release.notified().await;
                    axum::Json(serde_json::json!({"models": [{
                        "id": "grok-6.0", "input_modalities": ["text"],
                        "output_modalities": ["text"], "max_prompt_length": 1000, "created": 1
                    }]}))
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = LlmConfig {
            provider: "xai".into(),
            model: "grok-5.0".into(),
            url: base,
            inference_geo: None,
            api_key_env: Some("PAPYRUS_TEST_996_KEY".into()),
            api_key: None,
            web_search: false,
            context_window: None,
            thinking_level: None,
            chaining: false,
            file_upload: None,
            native: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 60,
                max_identical_calls: 4,
                max_stale_reads: 8,
                max_no_progress_writes: 5,
                max_request_chars: 0,
            },
        };
        let entry = ModelEntry {
            id: "grok".into(),
            label: "Grok".into(),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            tool_loop: config.tool_loop,
            file_upload: None,
            provider: "xai".into(),
            web_search: false,
            blurb: None,
        };
        let registry = Arc::new(ModelRegistry::configured(vec![entry], vec![config]));

        let started = Instant::now();
        assert!(registry.start_due_refresh(&registry.snapshot()));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(registry.start_due_refresh(&registry.snapshot()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while *requests.lock().unwrap() == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(*requests.lock().unwrap(), 1, "one pass, one request");
        let held = registry.snapshot();
        assert!(held[0].client.is_none());
        assert!(held[0]
            .unavailable_reason
            .as_deref()
            .unwrap()
            .contains("catalogue has not loaded"));

        release.notify_waiters();
        tokio::time::timeout(Duration::from_secs(5), async {
            while registry.start_due_refresh(&registry.snapshot()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let settled = registry.snapshot();
        assert!(settled.iter().any(|e| e.id == "xai/grok-6.0"));
        for entry in settled.iter().filter(|e| e.client.is_some()) {
            assert!(
                registry.routed_capabilities(&entry.id).is_some(),
                "{}",
                entry.id
            );
        }
        assert!(!registry.start_due_refresh(&settled));
        assert_eq!(
            *requests.lock().unwrap(),
            1,
            "a completed pass is not repeated"
        );

        registry.invalidate_hosted("xai");
        assert!(registry.start_due_refresh(&registry.snapshot()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while *requests.lock().unwrap() < 2 {
                release.notify_waiters();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        std::env::remove_var("PAPYRUS_TEST_996_KEY");
        match prior_guard {
            Some(value) => std::env::set_var("PAPYRUS_SYSTEM_TEST_SECRET_READER", value),
            None => std::env::remove_var("PAPYRUS_SYSTEM_TEST_SECRET_READER"),
        }
    }
}
