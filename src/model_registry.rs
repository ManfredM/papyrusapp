//! Runtime model registry, independent of HTTP (REQ-PAP-273).
mod background_refresh;
mod cloud_catalogue;
pub(crate) mod hosted_catalogue;
mod local_selection;
use crate::llm::LlmClient;
use serde_json::json;
use std::sync::Arc;

/// One selectable model in the runtime registry (REQ-PAP-040).
#[derive(Clone)]
pub struct ModelEntry {
    pub id: String,
    pub label: String,
    pub client: Option<Arc<dyn LlmClient>>,
    pub unavailable_reason: Option<String>,
    pub tool_loop: crate::config::ToolLoopConfig,
    pub file_upload: Option<crate::config::FileUploadCapability>,
    /// Provider string, kept so the catalogue can state where the model is
    /// served from without re-reading configuration (REQ-PAP-101).
    pub provider: String,
    /// Whether this model can ground answers in provider web search.
    pub web_search: bool,
    /// Optional operator-declared description (REQ-PAP-101).
    pub blurb: Option<String>,
}

/// Mutable model availability with immutable, key-free refresh metadata
/// (REQ-PAP-064). Registry locks are held only while cloning/replacing entries,
/// never during provider work.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PreparePhase {
    Idle,
    Running,
    Failed(String),
}

#[derive(Clone, Debug)]
struct PrepareSnapshot {
    model: Option<String>,
    phase: PreparePhase,
    done_bytes: u64,
    total_bytes: u64,
    baseline_bytes: u64,
    started: Option<std::time::Instant>,
}

impl PrepareSnapshot {
    fn idle() -> Self {
        Self {
            model: None,
            phase: PreparePhase::Idle,
            done_bytes: 0,
            total_bytes: 0,
            baseline_bytes: 0,
            started: None,
        }
    }
}

#[derive(Clone)]
struct PrepareGate {
    snapshot: std::sync::Arc<std::sync::Mutex<PrepareSnapshot>>,
}

impl PrepareGate {
    fn new() -> Self {
        Self {
            snapshot: std::sync::Arc::new(std::sync::Mutex::new(PrepareSnapshot::idle())),
        }
    }
}

pub struct ModelRegistry {
    entries: std::sync::RwLock<Vec<ModelEntry>>,
    configs: Vec<Option<crate::config::LlmConfig>>,
    mutation: std::sync::Mutex<()>,
    prepare: PrepareGate,
    cloud: std::sync::RwLock<cloud_catalogue::CloudCatalogue>,
    cloud_refresh: tokio::sync::Mutex<()>,
    hosted:
        std::sync::RwLock<std::collections::BTreeMap<String, hosted_catalogue::HostedCatalogue>>,
    hosted_refresh: std::collections::BTreeMap<String, tokio::sync::Mutex<()>>,
    local_selection: std::sync::RwLock<local_selection::LocalSelection>,
    borrowed: std::sync::RwLock<Vec<ModelEntry>>,
    /// REQ-PAP-379 / DET-PAP-377: set when this build offers the privacy
    /// shield; `None` (embedded tests) means no conversation is shielded.
    privacy_shield_dir: Option<std::path::PathBuf>,
    background: background_refresh::BackgroundRefresh,
    /// REQ-PAP-465 (issue #2335): per-provider selected non-global region IDs.
    provider_endpoints: std::sync::RwLock<std::collections::BTreeMap<String, String>>,
    /// REQ-PAP-474 (issue #2433): OpenAI ChatGPT Plan Usage OAuth session manager.
    openai_oauth: Arc<crate::openai_oauth::OpenAiOAuthManager>,
    /// REQ-PAP-474 (issue #2433): explicit OpenAI auth-mode preference (`None` = auto).
    openai_auth_mode: std::sync::RwLock<Option<crate::openai_oauth::OpenAiAuthMode>>,
    #[cfg(test)]
    hub_cache: Option<std::path::PathBuf>,
}

impl ModelRegistry {
    /// REQ-PAP-379: this build offers the privacy shield.
    pub fn with_privacy_shield(mut self, data_dir: std::path::PathBuf) -> Self {
        self.privacy_shield_dir = Some(data_dir);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_hub_cache(mut self, hub: std::path::PathBuf) -> Self {
        self.hub_cache = Some(hub);
        self
    }

    pub fn privacy_shield_dir(&self) -> Option<&std::path::Path> {
        self.privacy_shield_dir.as_deref()
    }

    /// A fixed registry for deterministic tests or embeddings that do not
    /// support live provider-key mutation.
    pub fn fixed(entries: Vec<ModelEntry>) -> Self {
        let configs = vec![None; entries.len()];
        Self {
            entries: std::sync::RwLock::new(entries),
            configs,
            mutation: std::sync::Mutex::new(()),
            prepare: PrepareGate::new(),
            cloud: std::sync::RwLock::new(cloud_catalogue::CloudCatalogue::default()),
            cloud_refresh: tokio::sync::Mutex::new(()),
            hosted: std::sync::RwLock::new(
                hosted_catalogue::PROVIDERS
                    .into_iter()
                    .map(|p| (p.into(), Default::default()))
                    .collect(),
            ),
            hosted_refresh: hosted_catalogue::PROVIDERS
                .into_iter()
                .map(|p| (p.into(), tokio::sync::Mutex::new(())))
                .collect(),
            local_selection: std::sync::RwLock::new(local_selection::LocalSelection::default()),
            borrowed: std::sync::RwLock::new(Vec::new()),
            privacy_shield_dir: None,
            background: Default::default(),
            provider_endpoints: std::sync::RwLock::new(std::collections::BTreeMap::new()),
            openai_oauth: crate::openai_oauth::OpenAiOAuthManager::production(),
            openai_auth_mode: std::sync::RwLock::new(None),
            #[cfg(test)]
            hub_cache: None,
        }
    }

    /// A runtime registry whose aligned configurations can rebuild affected
    /// cloud clients. Secret values are stripped before the configs are kept.
    pub fn configured(
        entries: Vec<ModelEntry>,
        mut configs: Vec<crate::config::LlmConfig>,
    ) -> Self {
        assert_eq!(entries.len(), configs.len());
        for config in &mut configs {
            config.api_key = None;
        }
        let configs: Vec<_> = configs.into_iter().map(Some).collect();
        let hosted = hosted_catalogue::initial_states(&configs);
        Self {
            entries: std::sync::RwLock::new(entries),
            configs,
            mutation: std::sync::Mutex::new(()),
            prepare: PrepareGate::new(),
            cloud: std::sync::RwLock::new(cloud_catalogue::CloudCatalogue::default()),
            cloud_refresh: tokio::sync::Mutex::new(()),
            hosted: std::sync::RwLock::new(hosted),
            hosted_refresh: hosted_catalogue::PROVIDERS
                .into_iter()
                .map(|p| (p.into(), tokio::sync::Mutex::new(())))
                .collect(),
            local_selection: std::sync::RwLock::new(local_selection::LocalSelection::default()),
            borrowed: std::sync::RwLock::new(Vec::new()),
            privacy_shield_dir: None,
            background: Default::default(),
            provider_endpoints: std::sync::RwLock::new(std::collections::BTreeMap::new()),
            openai_oauth: crate::openai_oauth::OpenAiOAuthManager::production(),
            openai_auth_mode: std::sync::RwLock::new(None),
            #[cfg(test)]
            hub_cache: None,
        }
    }

    /// REQ-PAP-427 / DET-PAP-433 (issues #1787, #1866): configured rows are
    /// `provider/model` too, so whether an entry was discovered is a fact of
    /// the registry, not of its id. A fixed registry, which has no
    /// configuration, keeps the `provider/` prefix rule.
    pub(crate) fn is_discovered(&self, entry: &ModelEntry) -> bool {
        let entries = self.entries.read().expect("model registry lock poisoned");
        match entries.iter().position(|e| e.id == entry.id) {
            Some(index) => {
                self.configs.get(index).is_some_and(Option::is_none)
                    && entry.id.starts_with(&format!("{}/", entry.provider))
            }
            None => true,
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<ModelEntry> {
        let mut entries = self
            .entries
            .read()
            .expect("model registry lock poisoned")
            .clone();
        self.project_cloud(&mut entries);
        self.project_local(&mut entries);
        self.project_hosted(&mut entries);
        entries.extend(
            self.borrowed
                .read()
                .expect("borrowed model lock poisoned")
                .iter()
                .cloned(),
        );
        entries
    }

    /// DET-PAP-487 / REQ-PAP-463: publish accepted peer-lent models for the
    /// active identity under the `"lent"` online provider group without ever
    /// leaking across identities.
    pub fn sync_borrowed_leases(
        &self,
        leases: &[crate::key_leases::BorrowedKeyLease],
        identity: Arc<crate::ledger::identity::NodeIdentity>,
        key_leases: Arc<crate::key_leases::KeyLeaseStore>,
        test_key: Option<String>,
    ) {
        let now = crate::key_leases::now_ms();
        let active_fp = identity.fingerprint();
        let mut next = Vec::new();
        for lease in leases {
            if !lease.disclosure_acknowledged
                || !lease.borrower_fingerprint.eq_ignore_ascii_case(&active_fp)
            {
                continue;
            }
            let remaining = lease.turns_remaining();
            let usable = lease.is_usable(now);
            let reason = if usable {
                None
            } else if lease.status == crate::key_leases::KeyLeaseStatus::Revoked {
                Some("Revoked by owner.".to_string())
            } else if lease.status == crate::key_leases::KeyLeaseStatus::Expired
                || now >= lease.expires_ms
            {
                Some("This lent key has expired.".to_string())
            } else {
                Some("Turn allowance reached.".to_string())
            };
            let status_note = reason.as_deref().unwrap_or("Active peer loan");
            for model in &lease.allowed_models {
                let client: Option<Arc<dyn LlmClient>> = if usable {
                    Some(Arc::new(crate::llm::leased::LeasedLlmClient::new(
                        lease.lease_id.clone(),
                        lease.store_origin.clone(),
                        test_key.clone(),
                        lease.provider.clone(),
                        model.clone(),
                        lease.lender_name.clone(),
                        lease.allow_file_uploads,
                        Arc::clone(&identity),
                        Arc::clone(&key_leases),
                    )))
                } else {
                    None
                };
                next.push(ModelEntry {
                    id: format!("lent/{}:{model}", lease.lease_id),
                    label: format!(
                        "{model} · Lent by {} ({remaining}/{} turns)",
                        lease.lender_name, lease.max_turns
                    ),
                    client,
                    unavailable_reason: reason.clone(),
                    tool_loop: crate::config::ToolLoopConfig {
                        max_iterations: 60,
                        max_identical_calls: 4,
                        max_stale_reads: 8,
                        max_no_progress_writes: 5,
                        max_request_chars: 0,
                    },
                    file_upload: None,
                    provider: "lent".to_string(),
                    web_search: lease.allow_web_search,
                    blurb: Some(
                        match crate::key_leases::endpoint_region_label(
                            &lease.provider,
                            &lease.endpoint,
                            lease.inference_geo.as_deref(),
                        ) {
                            Some(region) => format!(
                                "Via {} ({} · {}) · {}",
                                lease.provider, lease.endpoint_host, region, status_note
                            ),
                            None => format!(
                                "Via {} ({}) · {}",
                                lease.provider, lease.endpoint_host, status_note
                            ),
                        },
                    ),
                });
            }
        }
        *self.borrowed.write().expect("borrowed model lock poisoned") = next;
    }

    /// Look up preparation readiness by entry id (safe after catalogue splicing).
    pub(crate) fn preparation_for(&self, id: &str) -> serde_json::Value {
        let base_index = self
            .entries
            .read()
            .expect("model registry lock poisoned")
            .iter()
            .position(|entry| entry.id == id);
        match base_index {
            Some(index) => self.preparation(index),
            None => json!({ "local": false, "ready": true }),
        }
    }

    /// REQ-PAP-354: refuse a configured Gemini row below Gemini 4 even if its
    /// direct client was constructed before catalogue discovery.
    pub(crate) fn configured_gemini_floor_error(&self, id: &str) -> Option<&'static str> {
        let index = self
            .entries
            .read()
            .expect("model registry lock poisoned")
            .iter()
            .position(|entry| entry.id == id)?;
        let config = self.configs.get(index).and_then(Option::as_ref)?;
        if config.provider != "gemini"
            || matches!(
                config.model.as_str(),
                "gemini-auto-router" | "gemini-catalogue"
            )
            || crate::config::gemini_authoring_family(&config.model).is_some()
        {
            return None;
        }
        Some("Gemini authoring models require Gemini 4 or newer.")
    }

    /// REQ-PAP-063: readiness is filesystem state, so derive it for each
    /// `/models` response instead of caching a browser-era answer.
    pub(crate) fn preparation(&self, index: usize) -> serde_json::Value {
        let Some(config) = self.configs.get(index).and_then(Option::as_ref) else {
            return json!({ "local": false, "ready": true });
        };
        if !matches!(config.provider.as_str(), "mistralrs" | "prism") {
            return json!({ "local": false, "ready": true });
        }
        if config.provider == "prism"
            || crate::native_engine::selected() == crate::native_engine::NativeEngineKind::LlamaCpp
        {
            #[cfg(test)]
            let hub = self.hub_cache.clone();
            #[cfg(not(test))]
            let hub: Option<std::path::PathBuf> = None;
            let mut payload =
                self.with_prepare_fields(&config.model, gguf_preparation_in(&config.model, hub));
            // Issue #996: a file still being checked is reported as being prepared.
            if payload["verifying"] == true {
                payload["preparing"] = json!(true);
            }
            return payload;
        }
        let native = config.native.as_ref();
        let model_path = std::path::PathBuf::from(&config.model);
        let (cache_path, ready) = if model_path.exists() {
            (model_path, true)
        } else {
            let hub = std::env::var_os("HUGGINGFACE_HUB_CACHE")
                .map(std::path::PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HF_HOME")
                        .map(|home| std::path::PathBuf::from(home).join("hub"))
                })
                .or_else(|| {
                    std::env::var_os("HOME")
                        .map(|home| std::path::PathBuf::from(home).join(".cache/huggingface/hub"))
                })
                .unwrap_or_else(|| std::path::PathBuf::from("~/.cache/huggingface/hub"));
            let repo = hub.join(format!("models--{}", config.model.replace('/', "--")));
            let snapshot = native
                .and_then(|options| options.revision.as_deref())
                .map(|revision| repo.join("snapshots").join(revision));
            let ready = snapshot.as_ref().is_some_and(|path| {
                if let Some(uqff) = native.and_then(|options| options.uqff.as_deref()) {
                    path.join(uqff).is_file()
                } else {
                    path.is_dir()
                }
            });
            (snapshot.unwrap_or(repo), ready)
        };
        let known_gemma = config.model == "mistralrs-community/gemma-4-31B-it-UQFF";
        self.with_prepare_fields(&config.model, json!({
            "local": true,
            "ready": ready,
            "cache_path": cache_path.display().to_string(),
            "download_bytes": known_gemma.then_some(20_u64 * 1024 * 1024 * 1024),
            // Issue #345: measured, not aspirational — the loaded model keeps
            // about 32 GB in use and each reply briefly needs a few more.
            "hardware_guidance": known_gemma.then_some("Allow roughly 40 GB of available unified memory; 64 GB or more is recommended."),
        }))
    }

    fn with_prepare_fields(
        &self,
        model: &str,
        mut payload: serde_json::Value,
    ) -> serde_json::Value {
        let mut snap = self.prepare.snapshot.lock().expect("prepare lock").clone();
        if snap.model.as_deref() != Some(model) {
            snap = PrepareSnapshot::idle();
        }
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                "preparing".into(),
                json!(matches!(snap.phase, PreparePhase::Running)),
            );
            if snap.total_bytes > 0 {
                object.insert("downloaded_bytes".into(), json!(snap.done_bytes));
            }
            if let (PreparePhase::Running, Some(started)) = (&snap.phase, snap.started) {
                if let Some(seconds) = crate::llm::gguf_acquire::remaining_seconds(
                    snap.done_bytes,
                    snap.total_bytes,
                    started.elapsed(),
                    snap.baseline_bytes,
                ) {
                    object.insert("remaining_seconds".into(), json!(seconds));
                }
            }
            if let PreparePhase::Failed(fact) = snap.phase {
                object.insert("prepare_fact".into(), json!(fact));
            }
        }
        payload
    }

    /// REQ-PAP-063: start the llama.cpp GGUF fetch after explicit approval.
    pub(crate) fn start_native_prepare(&self, id: &str) -> Result<&'static str, String> {
        if !self.local_enabled(id) {
            return Err("This local model is disabled in Settings.".into());
        }
        let entries = self.entries.read().expect("model registry lock poisoned");
        let Some((index, entry)) = entries.iter().enumerate().find(|(_, entry)| entry.id == id)
        else {
            return Err("unknown model".into());
        };
        if !matches!(entry.provider.as_str(), "mistralrs" | "prism") {
            return Err("only a local Papyrus model can be prepared here".into());
        }
        let is_prism = entry.provider == "prism";
        let model = self
            .configs
            .get(index)
            .and_then(Option::as_ref)
            .map(|config| config.model.clone())
            .ok_or_else(|| "unknown model".to_string())?;
        drop(entries);
        if !is_prism
            && crate::native_engine::selected() != crate::native_engine::NativeEngineKind::LlamaCpp
        {
            return Ok("deferred");
        }
        let pin = crate::llm::gguf_pin::GgufPin::for_model(&model)?;
        if pin
            .resident_snapshot(&crate::speech::hub_cache_dir())
            .is_some()
        {
            return Ok("ready");
        }
        let hub = crate::speech::hub_cache_dir();
        let snapshot = pin.snapshot_dir(&hub);
        let counted = crate::llm::gguf_acquire::counted_bytes(&pin, &snapshot);
        {
            let mut snap = self.prepare.snapshot.lock().expect("prepare lock");
            if matches!(snap.phase, PreparePhase::Running) {
                return Ok("running");
            }
            *snap = PrepareSnapshot {
                model: Some(model.clone()),
                phase: PreparePhase::Running,
                done_bytes: counted,
                total_bytes: pin.total_bytes,
                baseline_bytes: counted,
                started: Some(std::time::Instant::now()),
            };
        }
        let gate = self.prepare.clone();
        let reporter = {
            let gate = gate.clone();
            std::sync::Arc::new(move |done: u64, total: u64| {
                if let Ok(mut snap) = gate.snapshot.lock() {
                    snap.done_bytes = done;
                    snap.total_bytes = total;
                }
            }) as crate::llm::gguf_acquire::ProgressFn
        };
        tokio::spawn(async move {
            let outcome =
                crate::llm::gguf_acquire::ensure_resident_with(&pin, Some(reporter)).await;
            let mut snap = gate.snapshot.lock().expect("prepare lock");
            match outcome {
                Ok(()) => {
                    snap.phase = PreparePhase::Idle;
                    snap.done_bytes = snap.total_bytes;
                }
                Err(error) => snap.phase = PreparePhase::Failed(error.to_string()),
            }
        });
        Ok("started")
    }
}

/// DET-PAP-216 / REQ-PAP-233: llama.cpp readiness is that model's GGUF pin,
/// never the UQFF Gemma snapshot. `download_bytes` is the pin total.
/// Issue #996 / REQ-PAP-354: the model list never computes a model file's
/// digest itself. The first check of a file (minutes of reading for a large
/// model) runs once on its own thread; until it ends the model reads as being
/// prepared, and later lists answer from the verified result.
fn verify_in_background(pin: crate::llm::gguf_pin::GgufPin, hub: std::path::PathBuf) {
    static RUNNING: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,
    > = std::sync::OnceLock::new();
    let running = RUNNING.get_or_init(Default::default);
    let snapshot = pin.snapshot_dir(&hub);
    if !running
        .lock()
        .expect("verification lock")
        .insert(snapshot.clone())
    {
        return;
    }
    std::thread::spawn(move || {
        pin.resident_snapshot(&hub);
        running.lock().expect("verification lock").remove(&snapshot);
    });
}

fn gguf_preparation_in(model: &str, hub_override: Option<std::path::PathBuf>) -> serde_json::Value {
    match crate::llm::gguf_pin::GgufPin::for_model(model) {
        Ok(pin) => {
            let hub = hub_override.unwrap_or_else(crate::speech::hub_cache_dir);
            let snapshot = pin.snapshot_dir(&hub);
            let known = pin.resident_known(&hub);
            if known.is_none() {
                verify_in_background(pin.clone(), hub.clone());
            }
            json!({
                "local": true,
                "ready": known == Some(true),
                "verifying": known.is_none(),
                "cache_path": snapshot.display().to_string(),
                "download_bytes": pin.total_bytes,
                "hardware_guidance": pin.hardware_guidance(),
            })
        }
        Err(fact) => json!({
            "local": true,
            "ready": false,
            "cache_path": fact,
            "download_bytes": 0,
            "hardware_guidance": serde_json::Value::Null,
        }),
    }
}

impl ModelRegistry {
    #[cfg(test)]
    pub(crate) fn select(&self, id: Option<&str>) -> ModelEntry {
        let entries = self.snapshot();
        if let Some(requested) = id {
            if let Some(entry) = entries.iter().find(|entry| entry.id == requested) {
                return entry.clone();
            }
            // REQ-PAP-353: an explicit retired/unknown selection never routes elsewhere.
            let mut missing = entries[0].clone();
            missing.id = requested.into();
            missing.client = None;
            missing.unavailable_reason =
                Some("Selected model is no longer available; choose another model.".into());
            return missing;
        }
        entries
            .iter()
            .find(|entry| entry.client.is_some())
            .unwrap_or(&entries[0])
            .clone()
    }

    pub(crate) fn save_provider_key(&self, provider: &str, value: &str) -> Result<(), String> {
        let _mutation = self
            .mutation
            .lock()
            .expect("provider mutation lock poisoned");
        crate::secrets::set(provider, value)?;
        self.refresh_provider(provider)
    }

    pub(crate) fn save_anthropic_key(&self, api_key: &str) -> Result<(), String> {
        let _mutation = self
            .mutation
            .lock()
            .expect("provider mutation lock poisoned");
        let previous = crate::secrets::anthropic_configuration();
        // REQ-PAP-262: replacing the sole Anthropic credential also retires any
        // workspace binding saved by an earlier build. The transaction restores
        // both values if registry reconstruction fails.
        crate::secrets::set_anthropic_configuration(Some(api_key), Some(""))?;
        if let Err(error) = self.refresh_provider("anthropic") {
            let _ = match previous.api_key.as_deref() {
                Some(value) => crate::secrets::set_named("PAPYRUS_ANTHROPIC_API_KEY", value),
                None => crate::secrets::delete_named("PAPYRUS_ANTHROPIC_API_KEY"),
            };
            let _ = match previous.workspace_id.as_deref() {
                Some(value) => {
                    crate::secrets::set_named(crate::secrets::ANTHROPIC_WORKSPACE_ACCOUNT, value)
                }
                None => crate::secrets::delete_named(crate::secrets::ANTHROPIC_WORKSPACE_ACCOUNT),
            };
            let _ = self.refresh_provider("anthropic");
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn remove_provider_key(&self, provider: &str) -> Result<(), String> {
        let _mutation = self
            .mutation
            .lock()
            .expect("provider mutation lock poisoned");
        let previous_anthropic =
            (provider == "anthropic").then(crate::secrets::anthropic_configuration);
        if provider == "anthropic" {
            crate::secrets::delete_anthropic_configuration()?;
        } else {
            crate::secrets::delete(provider)?;
        }
        if let Err(error) = self.refresh_provider(provider) {
            if let Some(previous) = previous_anthropic {
                let _ = crate::secrets::set_anthropic_configuration(
                    previous.api_key.as_deref(),
                    previous.workspace_id.as_deref(),
                );
                let _ = self.refresh_provider(provider);
            }
            return Err(error);
        }
        Ok(())
    }

    fn refresh_provider_rows(
        &self,
        provider: &str,
        eligible: impl Fn(&crate::config::LlmConfig) -> bool,
        key_for: impl Fn(&crate::config::LlmConfig) -> Option<String>,
    ) -> Result<(), String> {
        let mut replacements = Vec::new();
        let account = crate::secrets::account(provider);
        for (index, config) in self.configs.iter().enumerate() {
            let Some(config) = config
                .as_ref()
                .filter(|config| config.provider == provider && eligible(config))
            else {
                continue;
            };
            let mut resolved = self.effective_config(config);
            resolved.api_key = key_for(&resolved);
            let openai_oauth_active = provider == "openai"
                && Self::endpoint_eligible_row(provider, config)
                && self.active_openai_auth_mode()
                    == crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth;
            let (client, unavailable_reason) = if matches!(
                resolved.model.as_str(),
                "gemini-catalogue" | "xai-catalogue"
            ) {
                (
                    None,
                    Some("Provider catalogue declaration; choose a discovered model.".into()),
                )
            } else if openai_oauth_active {
                if self.openai_oauth.is_connected() {
                    let web_search = crate::llm::web_search::supported("openai");
                    (
                        Some(Arc::new(
                            crate::llm::openai::OpenAiAutoClient::with_oauth(
                                resolved.url.clone(),
                                self.openai_oauth.clone(),
                                web_search,
                            )
                            .with_fixed_model(&resolved.model),
                        ) as Arc<dyn LlmClient>),
                        None,
                    )
                } else {
                    (
                        None,
                        Some(
                            "ChatGPT sign-in required. Open Settings → Accounts and API keys."
                                .into(),
                        ),
                    )
                }
            } else if resolved.api_key.is_some() {
                // REQ-PAP-354: a retained/ineligible row (such as a concrete
                // Gemini < 4 declaration) stays visibly unavailable instead of
                // blocking credential saves for the provider.
                match crate::llm::client_from_config(&resolved) {
                    Ok(client) => (Some(client), None),
                    Err(error) => (None, Some(error)),
                }
            } else {
                let key_name = resolved
                    .api_key_env
                    .as_deref()
                    .or(account)
                    .ok_or_else(|| "cloud key name is unavailable".to_string())?;
                (None, Some(format!("API key missing: {key_name}")))
            };
            replacements.push((index, client, unavailable_reason));
        }

        let mut entries = self.entries.write().expect("model registry lock poisoned");
        for (index, client, unavailable_reason) in replacements {
            entries[index].client = client;
            entries[index].unavailable_reason = unavailable_reason;
        }
        drop(entries);
        self.invalidate_hosted(provider);
        if provider == "ollama-cloud" {
            *self.cloud.write().expect("cloud catalogue lock") =
                cloud_catalogue::CloudCatalogue::default();
        }
        Ok(())
    }

    fn refresh_provider(&self, provider: &str) -> Result<(), String> {
        let account =
            crate::secrets::account(provider).ok_or_else(|| "unknown provider key".to_string())?;
        self.refresh_provider_with_key(provider, crate::secrets::get(account))
    }

    pub(crate) fn refresh_provider_with_key(
        &self,
        provider: &str,
        key: Option<String>,
    ) -> Result<(), String> {
        // Issue #995: the provider's own key reaches only the rows that read
        // that account; a row declaring its own key variable keeps its own.
        let account = crate::secrets::account(provider);
        self.refresh_provider_rows(
            provider,
            |config| {
                account.is_none()
                    || config.api_key_env.is_none()
                    || config.api_key_env.as_deref() == account
            },
            |_| key.clone(),
        )
    }

    fn endpoint_eligible_row(provider: &str, config: &crate::config::LlmConfig) -> bool {
        let account = crate::secrets::account(provider);
        account.is_none()
            || config.api_key_env.is_none()
            || config.api_key_env.as_deref() == account
            || (crate::secrets::test_overrides_permitted()
                && config
                    .api_key_env
                    .as_deref()
                    .is_some_and(crate::secrets::synthetic_test_account))
    }

    fn refresh_provider_endpoints(&self, provider: &str) -> Result<(), String> {
        let account = crate::secrets::account(provider);
        self.refresh_provider_rows(
            provider,
            |config| Self::endpoint_eligible_row(provider, config),
            |resolved| match resolved.api_key_env.as_deref().or(account) {
                Some(name) => crate::secrets::get(name),
                None => resolved.api_key.clone(),
            },
        )
    }

    /// REQ-PAP-474 (issue #2433): OpenAI ChatGPT Plan Usage OAuth manager handle.
    pub fn openai_oauth(&self) -> &Arc<crate::openai_oauth::OpenAiOAuthManager> {
        &self.openai_oauth
    }

    pub fn with_openai_oauth(
        mut self,
        oauth: Arc<crate::openai_oauth::OpenAiOAuthManager>,
    ) -> Self {
        self.openai_oauth = oauth;
        self
    }

    pub fn openai_auth_mode_preference(&self) -> Option<crate::openai_oauth::OpenAiAuthMode> {
        *self
            .openai_auth_mode
            .read()
            .expect("openai auth mode lock poisoned")
    }

    pub fn active_openai_auth_mode(&self) -> crate::openai_oauth::OpenAiAuthMode {
        let pref = self.openai_auth_mode_preference();
        let has_key = crate::secrets::get("PAPYRUS_OPENAI_API_KEY").is_some();
        let has_oauth = self.openai_oauth.is_connected();
        crate::openai_oauth::OpenAiAuthMode::resolve(pref, has_key, has_oauth)
    }

    pub(crate) fn openai_uses_plan_usage(&self) -> bool {
        self.active_openai_auth_mode() == crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth
            && self.openai_oauth.is_connected()
    }

    pub(crate) fn set_openai_auth_mode(
        &self,
        mode: Option<crate::openai_oauth::OpenAiAuthMode>,
    ) -> Result<(), String> {
        let _mutation = self
            .mutation
            .lock()
            .expect("provider mutation lock poisoned");
        *self
            .openai_auth_mode
            .write()
            .expect("openai auth mode lock poisoned") = mode;
        self.refresh_provider_endpoints("openai")
    }

    /// REQ-PAP-465 (issue #2335): initialize per-provider endpoints from
    /// saved UI preferences at startup and rebuild affected clients.
    pub fn with_provider_endpoints(self, identities: &crate::identities::IdentityRegistry) -> Self {
        let map = crate::llm::endpoints::selected_map(&identities.ui_preferences);
        let auth_mode = crate::openai_oauth::selected_auth_mode(&identities.ui_preferences);
        let mut providers: std::collections::BTreeSet<String> = map.keys().cloned().collect();
        *self
            .provider_endpoints
            .write()
            .expect("provider endpoints lock poisoned") = map;
        *self
            .openai_auth_mode
            .write()
            .expect("openai auth mode lock poisoned") = auth_mode;
        if auth_mode.is_some() || self.openai_oauth.is_connected() {
            providers.insert("openai".to_owned());
        }
        for provider in providers {
            let _ = self.refresh_provider_endpoints(&provider);
        }
        self
    }

    /// REQ-PAP-465 (issue #2335): apply the active provider endpoint choice
    /// onto a standard-account row's config without mutating custom-account rows
    /// or non-official deployment/loopback URLs.
    /// REQ-PAP-474 (issue #2433): under `chatgpt_oauth`, lock official OpenAI
    /// URLs to `https://api.openai.com` without mutating the saved region preference.
    pub(crate) fn effective_config(
        &self,
        config: &crate::config::LlmConfig,
    ) -> crate::config::LlmConfig {
        let mut resolved = config.clone();
        if Self::endpoint_eligible_row(&config.provider, config) {
            if config.provider == "openai" && self.openai_uses_plan_usage() {
                if crate::llm::endpoints::is_official_url("openai", &resolved.url) {
                    resolved.url = crate::openai_oauth::GLOBAL_API_ORIGIN.to_owned();
                }
                resolved.inference_geo = None;
            } else {
                let region = self
                    .provider_endpoints
                    .read()
                    .expect("provider endpoints lock poisoned")
                    .get(&config.provider)
                    .cloned();
                crate::llm::endpoints::apply_to_config(&mut resolved, region.as_deref());
            }
        } else {
            resolved.inference_geo = None;
        }
        resolved
    }

    /// REQ-PAP-465 (issue #2335): apply a validated provider-endpoint map,
    /// rebuilding affected clients and invalidating hosted catalogues.
    pub(crate) fn set_provider_endpoints(
        &self,
        next: std::collections::BTreeMap<String, String>,
    ) -> Result<Vec<String>, String> {
        let _mutation = self
            .mutation
            .lock()
            .expect("provider mutation lock poisoned");
        let changed: Vec<String> = {
            let mut guard = self
                .provider_endpoints
                .write()
                .expect("provider endpoints lock poisoned");
            let mut keys = std::collections::BTreeSet::new();
            keys.extend(guard.keys().cloned());
            keys.extend(next.keys().cloned());
            let diff: Vec<String> = keys
                .into_iter()
                .filter(|k| guard.get(k) != next.get(k))
                .collect();
            *guard = next;
            diff
        };
        for provider in &changed {
            self.refresh_provider_endpoints(provider)?;
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod prism_preparation_tests {
    use super::*;
    /// CONFORMANCE: REQ-PAP-342 / UT-PAP-618
    /// COUNTEREXAMPLE: Bonsai progress/ETA/failure leaks into a different selected model's preparation notice.
    #[test]
    fn ut_pap_618_preparation_projection_is_model_scoped() {
        let registry = ModelRegistry::fixed(vec![]);
        *registry.prepare.snapshot.lock().unwrap() = PrepareSnapshot {
            model: Some("bonsai".into()),
            phase: PreparePhase::Running,
            done_bytes: 100,
            total_bytes: 1000,
            baseline_bytes: 0,
            started: Some(std::time::Instant::now() - std::time::Duration::from_secs(10)),
        };
        let base = json!({"local":true,"ready":false});
        assert_eq!(
            registry.with_prepare_fields("qwen", base.clone()),
            json!({"local":true,"ready":false,"preparing":false})
        );
        let own = registry.with_prepare_fields("bonsai", base.clone());
        assert_eq!(
            own,
            json!({"local":true,"ready":false,"preparing":true,"downloaded_bytes":100,"remaining_seconds":91})
        );
        registry.prepare.snapshot.lock().unwrap().phase =
            PreparePhase::Failed("network failure".into());
        assert_eq!(
            registry.with_prepare_fields("qwen", base.clone()),
            json!({"local":true,"ready":false,"preparing":false})
        );
        assert_eq!(
            registry.with_prepare_fields("bonsai", base),
            json!({"local":true,"ready":false,"preparing":false,"downloaded_bytes":100,"prepare_fact":"network failure"})
        );
    }
}
