//! REQ-PAP-354 / DET-PAP-347: credential-scoped, bounded hosted discovery.
use super::{ModelEntry, ModelRegistry};
use crate::config::LlmConfig;
use serde_json::Value;
#[path = "hosted_latest.rs"]
mod latest;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

#[cfg(test)]
#[path = "hosted_catalogue_tests.rs"]
mod tests;

// REQ-PAP-354 / DET-PAP-347 (#1206): every adapter with a list API discovers;
// the others are named in `config::DISCOVERY_EXEMPT`.
pub(crate) const PROVIDERS: [&str; 6] = [
    "gemini",
    "xai",
    "anthropic",
    "openai",
    "moonshot",
    "deepseek",
];
const MAX_MODELS: usize = 512;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct HostedCatalogue {
    generation: u64,
    attempted: Option<Instant>,
    names: Option<BTreeSet<String>>,
    entries: Vec<ModelEntry>,
    image_model: Option<String>,
    error: Option<String>,
}

#[derive(Debug)]
struct FetchedCatalogue {
    models: BTreeMap<String, Model>,
    image_model: Option<String>,
}

/// Issue #995 / DET-PAP-347: a catalogue answers for the endpoint and account
/// that fetched it. A provider's first configured row is its canonical scope,
/// keyed by the provider name and owning the discovered `provider/name` rows;
/// a later row with its own endpoint or key variable gets a scope of its own
/// that only decides that row's availability. Keys never contain secrets.
fn scope_identity(config: &LlmConfig) -> (String, Option<String>) {
    (
        config.url.trim_end_matches('/').to_owned(),
        config.api_key_env.clone(),
    )
}

/// The catalogue key of every configured row (`None` outside hosted discovery).
pub(super) fn scope_keys(configs: &[Option<LlmConfig>]) -> Vec<Option<String>> {
    configs
        .iter()
        .map(|config| {
            let config = config
                .as_ref()
                .filter(|c| PROVIDERS.contains(&c.provider.as_str()))?;
            let canonical = configs
                .iter()
                .flatten()
                .find(|c| c.provider == config.provider)?;
            Some(if scope_identity(canonical) == scope_identity(config) {
                config.provider.clone()
            } else {
                let (url, account) = scope_identity(config);
                format!(
                    "{}\n{url}\n{}",
                    config.provider,
                    account.unwrap_or_default()
                )
            })
        })
        .collect()
}

/// Every catalogue a registry keeps: one per provider, plus one per distinct
/// non-canonical configured scope.
pub(super) fn initial_states(configs: &[Option<LlmConfig>]) -> BTreeMap<String, HostedCatalogue> {
    PROVIDERS
        .iter()
        .map(|p| (p.to_string(), HostedCatalogue::default()))
        .chain(
            scope_keys(configs)
                .into_iter()
                .flatten()
                .map(|key| (key, HostedCatalogue::default())),
        )
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Model {
    id: String,
    label: String,
    context: Option<u64>,
    created: Option<u64>,
    /// Whether the catalogue lists image input; only xAI, Moonshot and
    /// DeepSeek state it.
    images: bool,
    /// Whether the catalogue lists video input; only Moonshot states it.
    video: bool,
}

fn invalid(provider: &str) -> String {
    format!("{provider} returned an invalid model catalogue. Refresh models to retry.")
}
fn name(value: &Value, provider: &str) -> Result<String, String> {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 256
                && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        })
        .map(str::to_owned)
        .ok_or_else(|| invalid(provider))
}
fn positive(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| *n > 0)
}
/// A string list, `None` when absent; a present non-list or non-string member
/// is an invalid catalogue.
fn strings<'a>(value: &'a Value, provider: &str) -> Result<Option<Vec<&'a str>>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Array(items) => items
            .iter()
            .map(|item| item.as_str().ok_or_else(|| invalid(provider)))
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        _ => Err(invalid(provider)),
    }
}
/// DET-PAP-347 (#1206): `kimi-k3.1-pro-highspeed` → `Kimi K3.1 Pro Highspeed`.
fn moonshot_label(id: &str) -> String {
    id.split('-')
        .map(|word| match word {
            "kimi" => "Kimi".to_owned(),
            _ if word.starts_with('k') => word.to_uppercase(),
            _ => {
                let mut chars = word.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn page(provider: &str, value: &Value) -> Result<(Vec<Model>, Option<String>), String> {
    let openai_models_schema = provider == "openai" && value["models"].is_array();
    let key = if matches!(provider, "gemini" | "xai") || openai_models_schema {
        "models"
    } else {
        "data"
    };
    let data = value[key].as_array().ok_or_else(|| invalid(provider))?;
    if data.len() > MAX_MODELS {
        return Err(invalid(provider));
    }
    let mut models = Vec::new();
    for item in data {
        if openai_models_schema
            && item
                .get("visibility")
                .and_then(Value::as_str)
                .is_some_and(|v| v != "list")
        {
            continue;
        }
        let raw_id_field = if provider == "gemini" {
            &item["name"]
        } else if openai_models_schema && item["slug"].is_string() {
            &item["slug"]
        } else {
            &item["id"]
        };
        let raw = name(raw_id_field, provider)?;
        let id = if provider == "gemini" {
            raw.strip_prefix("models/")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid(provider))?
                .to_owned()
        } else {
            raw
        };
        let label = match provider {
            "moonshot" => moonshot_label(&id),
            _ => item[match provider {
                "gemini" => "displayName",
                "deepseek" => "name",
                _ => "display_name",
            }]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .to_owned(),
        };
        let mut images = true;
        let mut video = true;
        let context = match provider {
            "gemini" => {
                let Some(methods) = strings(&item["supportedGenerationMethods"], provider)? else {
                    continue;
                };
                if !methods.contains(&"generateContent") {
                    continue;
                }
                positive(&item["inputTokenLimit"])
            }
            "xai" => {
                let Some(input) = strings(&item["input_modalities"], provider)? else {
                    continue;
                };
                let Some(output) = strings(&item["output_modalities"], provider)? else {
                    continue;
                };
                if !input.contains(&"text") || !output.contains(&"text") {
                    continue;
                }
                images = input.contains(&"image");
                positive(&item["max_prompt_length"])
            }
            "anthropic" => {
                if item["type"] != "model" {
                    return Err(invalid(provider));
                }
                let (Some(max_out), Some(max_in)) =
                    (item.get("max_tokens"), item.get("max_input_tokens"))
                else {
                    continue;
                };
                if positive(max_out).is_none() || positive(max_in).is_none() {
                    return Err(invalid(provider));
                }
                positive(max_in)
            }
            "openai" => {
                if openai_models_schema {
                    if let Some(modalities) = strings(&item["input_modalities"], provider)? {
                        images = modalities.contains(&"image");
                    }
                    positive(&item["context_window"])
                } else {
                    None
                }
            }
            // REQ-PAP-354 (#1206): admit only records whose own metadata
            // states the adapter's request contract; never infer from a name.
            "moonshot" => {
                let efforts = strings(&item["reasoning"]["effort"]["valid"], provider)?;
                let input = strings(&item["modalities"]["input"], provider)?.unwrap_or_default();
                let output = strings(&item["modalities"]["output"], provider)?;
                if !efforts.is_some_and(|e| ["low", "high", "max"].iter().all(|l| e.contains(l)))
                    || output.is_some_and(|o| !o.contains(&"text"))
                {
                    continue;
                }
                images = input.contains(&"image");
                video = input.contains(&"video");
                positive(&item["context_length"])
            }
            "deepseek" => {
                let input = strings(&item["input_modalities"], provider)?.unwrap_or_default();
                let output = strings(&item["output_modalities"], provider)?.unwrap_or_default();
                let efforts = strings(&item["effort"]["supported_levels"], provider)?;
                if !input.contains(&"text")
                    || !output.contains(&"text")
                    || efforts.is_none_or(|e| e.is_empty())
                {
                    continue;
                }
                images = input.contains(&"image");
                video = false;
                positive(&item["context_window"])
            }
            _ => return Err(invalid(provider)),
        };
        models.push(Model {
            id,
            label,
            context,
            created: positive(&item["created"]),
            images,
            video,
        });
    }
    let cursor = match provider {
        "gemini" => match value.get("nextPageToken") {
            None => None,
            Some(v) => Some(name(v, provider)?),
        },
        "anthropic" => match value["has_more"]
            .as_bool()
            .ok_or_else(|| invalid(provider))?
        {
            true => Some(name(&value["last_id"], provider)?),
            false => None,
        },
        _ => None,
    };
    Ok((models, cursor))
}

async fn fetch(config: &LlmConfig, key: &str) -> Result<FetchedCatalogue, String> {
    fetch_catalogue(config.provider.as_str(), &config.url, key).await
}

async fn fetch_catalogue(
    provider: &str,
    base_url: &str,
    key: &str,
) -> Result<FetchedCatalogue, String> {
    let path = match provider {
        "gemini" => "/v1beta/models",
        "xai" => "/v1/language-models",
        "deepseek" => "/models",
        _ => "/v1/models",
    };
    let client = crate::http_client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| invalid(provider))?;
    let mut cursor = None::<String>;
    let mut cursors = BTreeSet::new();
    let mut models = BTreeMap::new();
    for _ in 0..20 {
        let mut request = client.get(format!("{}{path}", base_url.trim_end_matches('/')));
        request = match provider {
            "gemini" => request.header("x-goog-api-key", key),
            "anthropic" => request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01"),
            _ => request.bearer_auth(key),
        };
        if let Some(cursor) = &cursor {
            request = request.query(&[(
                if provider == "gemini" {
                    "pageToken"
                } else {
                    "after_id"
                },
                cursor,
            )]);
        }
        let response = request.send().await.map_err(|_| format!("{provider} model catalogue is unreachable. Check your connection and refresh models."))?;
        if !response.status().is_success() {
            return Err(format!("{provider} model catalogue request failed ({}). Check your API key and refresh models.", response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BYTES as u64)
        {
            return Err(invalid(provider));
        }
        // Bound chunked bodies too; response.bytes() alone would allocate unbounded data.
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| invalid(provider))? {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err(invalid(provider));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| invalid(provider))?;
        let (items, next) = page(provider, &value)?;
        for item in items {
            models.insert(item.id.clone(), item);
            if models.len() > MAX_MODELS {
                return Err(invalid(provider));
            }
        }
        match next {
            None => {
                // REQ-PAP-439 / REQ-PAP-354: capture the ranked native image
                // model before latest::select filters non-writing families out
                // of the writing-model picker.
                let image_model = if provider == "gemini" {
                    crate::config::select_gemini_image_model(models.keys().map(String::as_str))
                        .map(str::to_owned)
                } else {
                    None
                };
                return Ok(FetchedCatalogue {
                    models: latest::select(provider, models),
                    image_model,
                });
            }
            Some(next) if cursors.insert(next.clone()) => cursor = Some(next),
            _ => return Err(invalid(provider)),
        }
    }
    Err(invalid(provider))
}

impl ModelRegistry {
    /// Tests only: a provider's catalogue as if it had loaded these names.
    #[cfg(test)]
    pub(crate) fn load_catalogue_for_tests(&self, provider: &str, names: &[&str]) {
        let mut catalogues = self.hosted.write().expect("hosted catalogue lock");
        let state = catalogues.entry(provider.into()).or_default();
        state.names = Some(names.iter().map(|n| (*n).to_owned()).collect());
        if provider == "gemini" {
            state.image_model =
                crate::config::select_gemini_image_model(names.iter().copied()).map(str::to_owned);
        }
        state.error = None;
    }
    /// Whether the provider's Auto entry is the only offered choice, so no
    /// configured physical row of that provider is ever offered.
    fn auto_owned(&self, provider: &str) -> bool {
        matches!(provider, "anthropic" | "openai")
            || (provider == "gemini"
                && self
                    .configs
                    .iter()
                    .flatten()
                    .any(|c| c.provider == "gemini" && c.model == "gemini-auto-router"))
    }
    pub(crate) fn hosted_automatic(&self, entry: &ModelEntry) -> bool {
        if !matches!(entry.provider.as_str(), "openai" | "anthropic" | "gemini") {
            return false;
        }
        self.entries
            .read()
            .expect("model entries lock")
            .iter()
            .position(|e| e.id == entry.id)
            .and_then(|index| self.configs.get(index))
            .and_then(Option::as_ref)
            .is_some_and(|c| {
                matches!(
                    c.model.as_str(),
                    "openai-auto-router" | "anthropic-auto-router" | "gemini-auto-router"
                )
            })
    }
    pub(crate) fn configured_thinking_level(&self, entry: &ModelEntry) -> Option<String> {
        self.entries
            .read()
            .expect("model entries lock")
            .iter()
            .position(|e| e.id == entry.id)
            .and_then(|index| self.configs.get(index))
            .and_then(Option::as_ref)
            .and_then(|c| c.thinking_level.clone())
    }
    pub(crate) fn is_below_gemini_floor(&self, entry: &ModelEntry) -> bool {
        if entry.provider != "gemini" {
            return false;
        }
        let configured = self.entries.read().expect("model entries lock");
        let model = configured
            .iter()
            .position(|e| e.id == entry.id)
            .and_then(|index| self.configs.get(index))
            .and_then(Option::as_ref)
            .map(|config| config.model.as_str());
        let eligible = match model {
            Some("gemini-auto-router" | "gemini-catalogue") => true,
            Some(id) => crate::config::gemini_authoring_family(id).is_some(),
            None => entry
                .id
                .strip_prefix("gemini/")
                .is_some_and(|id| crate::config::gemini_authoring_family(id).is_some()),
        };
        !eligible
    }
    pub(crate) fn hosted_offered(&self, entry: &ModelEntry) -> Option<bool> {
        if !PROVIDERS.contains(&entry.provider.as_str()) {
            return None;
        }
        // REQ-PAP-354: cached and configured identities may remain stored,
        // but cannot become offered through a stale catalogue or custom row.
        if self.is_below_gemini_floor(entry) {
            return Some(false);
        }
        let configured = self.entries.read().expect("model entries lock");
        let model = configured
            .iter()
            .position(|e| e.id == entry.id)
            .and_then(|index| self.configs.get(index))
            .and_then(Option::as_ref)
            .map(|config| config.model.as_str());
        let catalogues = self.hosted.read().expect("hosted catalogue lock");
        if matches!(model, Some("gemini-catalogue" | "xai-catalogue")) {
            return Some(false);
        }
        if matches!(
            model,
            Some("openai-auto-router" | "anthropic-auto-router" | "gemini-auto-router")
        ) {
            return Some(true);
        }
        if self.auto_owned(&entry.provider) {
            return Some(false);
        }
        let key = configured
            .iter()
            .position(|e| e.id == entry.id)
            .and_then(|index| scope_keys(&self.configs).get(index).cloned().flatten())
            .unwrap_or_else(|| entry.provider.clone());
        Some(model.is_none_or(|id| {
            catalogues
                .get(&key)
                .and_then(|state| state.names.as_ref())
                .is_some_and(|names| names.contains(id))
        }))
    }
    /// The catalogue error that applies to one listed entry: its own scope's
    /// for a configured row, the provider's canonical one otherwise (#995).
    pub(crate) fn hosted_entry_error(&self, id: &str, provider: &str) -> Option<String> {
        let key = self
            .entries
            .read()
            .expect("model entries lock")
            .iter()
            .position(|e| e.id == id)
            .and_then(|index| scope_keys(&self.configs).get(index).cloned().flatten())
            .unwrap_or_else(|| provider.to_owned());
        self.hosted
            .read()
            .expect("hosted catalogue lock")
            .get(&key)
            .and_then(|s| s.error.clone())
    }

    pub(crate) fn hosted_error(&self, provider: &str) -> Option<String> {
        self.hosted
            .read()
            .expect("hosted catalogue lock")
            .get(provider)
            .and_then(|s| s.error.clone())
    }

    pub(crate) fn gemini_credentials(&self) -> Option<(String, String)> {
        let mut fallback_url = None;
        for config in self.configs.iter().flatten() {
            if config.provider != "gemini" {
                continue;
            }
            let base_url = config.url.trim_end_matches('/').to_owned();
            if fallback_url.is_none() {
                fallback_url = Some(base_url.clone());
            }
            if let Some(key) = config.api_key_env.as_deref().and_then(crate::secrets::get) {
                return Some((base_url, key));
            }
        }
        let key = crate::secrets::get("PAPYRUS_GEMINI_API_KEY")?;
        let base_url =
            fallback_url.unwrap_or_else(|| "https://generativelanguage.googleapis.com".to_owned());
        Some((base_url, key))
    }

    pub(crate) fn has_gemini_key(&self) -> bool {
        self.gemini_credentials().is_some()
    }

    pub(crate) fn cached_gemini_image_model(&self) -> Option<String> {
        let catalogues = self.hosted.read().expect("hosted catalogue lock");
        catalogues
            .get("gemini")
            .and_then(|state| state.image_model.clone())
            .or_else(|| {
                catalogues
                    .iter()
                    .filter(|(key, _)| key.starts_with("gemini\n"))
                    .find_map(|(_, state)| state.image_model.clone())
            })
    }

    pub(crate) async fn resolve_gemini_image_target(
        &self,
    ) -> Result<(String, String, String), String> {
        let (base_url, api_key) = self.gemini_credentials().ok_or_else(|| {
            "Google Gemini API key is not configured. Add it in Settings or switch Illustrations to Local.".to_owned()
        })?;
        if self.cached_gemini_image_model().is_none() {
            self.refresh_hosted("gemini", false).await;
        }
        if self.cached_gemini_image_model().is_none()
            && !self
                .configs
                .iter()
                .flatten()
                .any(|config| config.provider == "gemini")
        {
            match fetch_catalogue("gemini", &base_url, &api_key).await {
                Ok(fetched) => {
                    let mut catalogues = self.hosted.write().expect("hosted catalogue lock");
                    let state = catalogues.entry("gemini".to_owned()).or_default();
                    state.attempted = Some(Instant::now());
                    state.image_model = fetched.image_model;
                    state.error = None;
                }
                Err(error) => {
                    let mut catalogues = self.hosted.write().expect("hosted catalogue lock");
                    let state = catalogues.entry("gemini".to_owned()).or_default();
                    state.attempted = Some(Instant::now());
                    state.error = Some(error);
                }
            }
        }
        let model_id = self.cached_gemini_image_model().ok_or_else(|| {
            self.hosted_error("gemini").unwrap_or_else(|| {
                "No eligible Google Gemini image model was found in the catalogue. Refresh models in Settings.".to_owned()
            })
        })?;
        Ok((base_url, api_key, model_id))
    }

    pub(crate) async fn refresh_hosted(&self, provider: &str, force: bool) {
        let Some(gate) = self.hosted_refresh.get(provider) else {
            return;
        };
        let _refresh = gate.lock().await;
        // Issue #995: each distinct configured endpoint/account is fetched with
        // its own credential, the canonical scope first.
        let keys = scope_keys(&self.configs);
        let mut scopes: Vec<(String, &LlmConfig)> = Vec::new();
        for (config, key) in self.configs.iter().zip(&keys) {
            if let (Some(config), Some(key)) = (config, key) {
                if config.provider == provider && !scopes.iter().any(|(seen, _)| seen == key) {
                    scopes.push((key.clone(), config));
                }
            }
        }
        for (key, template) in scopes {
            self.refresh_scope(provider, &key, template, &keys, force)
                .await;
        }
    }

    async fn refresh_scope(
        &self,
        provider: &str,
        scope: &str,
        template: &LlmConfig,
        keys: &[Option<String>],
        force: bool,
    ) {
        let canonical = scope == provider;
        let generation = {
            let catalogues = self.hosted.read().expect("hosted catalogue lock");
            let Some(state) = catalogues.get(scope) else {
                return;
            };
            if !force
                && state
                    .attempted
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(300))
            {
                return;
            }
            state.generation
        };
        let uses_openai_oauth = provider == "openai" && canonical && self.openai_uses_plan_usage();
        let key = if uses_openai_oauth {
            match self.openai_oauth.access_token().await {
                Ok(tok) => Some(tok.to_string()),
                Err(err) => {
                    let _mutation = self.mutation.lock().expect("provider mutation lock");
                    let mut catalogues = self.hosted.write().expect("hosted catalogue lock");
                    if let Some(state) = catalogues.get_mut(scope) {
                        if state.generation == generation {
                            state.attempted = Some(Instant::now());
                            state.error = Some(err);
                        }
                    }
                    return;
                }
            }
        } else if provider == "openai"
            && canonical
            && self.openai_auth_mode_preference()
                == Some(crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth)
        {
            None
        } else {
            template
                .api_key_env
                .as_deref()
                .and_then(crate::secrets::get)
        };
        let effective_template = self.effective_config(template);
        let outcome = match &key {
            Some(key) => {
                tokio::time::timeout(Duration::from_secs(30), fetch(&effective_template, key))
                    .await
                    .unwrap_or_else(|_| {
                        Err(format!(
                            "{provider} model catalogue timed out. Refresh models to retry."
                        ))
                    })
            }
            None if provider == "openai"
                && canonical
                && self.openai_auth_mode_preference()
                    == Some(crate::openai_oauth::OpenAiAuthMode::ChatGptOAuth) =>
            {
                Err("ChatGPT sign-in required. Open Settings → Accounts and API keys.".into())
            }
            None => Err(format!(
                "{provider} API key missing. Add it in Settings and refresh models."
            )),
        };
        let _mutation = self.mutation.lock().expect("provider mutation lock");
        let mut catalogues = self.hosted.write().expect("hosted catalogue lock");
        let Some(state) = catalogues.get_mut(scope) else {
            return;
        };
        if state.generation != generation {
            return;
        }
        state.attempted = Some(Instant::now());
        match outcome {
            Err(error) => state.error = Some(error),
            Ok(fetched) if !canonical => {
                // A non-canonical scope only answers for its own rows.
                let names: BTreeSet<String> = fetched.models.into_keys().collect();
                let entries = self.entries.read().expect("model entries lock");
                for (index, entry) in entries.iter().enumerate() {
                    if keys.get(index).and_then(Option::as_deref) == Some(scope) {
                        if let Some(client) = &entry.client {
                            client.set_current_model_catalogue(&names);
                        }
                    }
                }
                drop(entries);
                state.names = Some(names);
                state.image_model = fetched.image_model;
                state.error = None;
            }
            Ok(fetched) => {
                let models = fetched.models;
                // REQ-PAP-354 / DET-PAP-347 (#1101): only a configured row
                // that can be offered stands in for its discovered model. A
                // row retained under Auto never is, and must not hide the
                // current row that Auto routes and Summary choices resolve to.
                let configured: BTreeSet<_> = self
                    .configs
                    .iter()
                    .flatten()
                    .filter(|c| c.provider == provider && !self.auto_owned(provider))
                    .map(|c| c.model.clone())
                    .collect();
                state.entries = models
                    .values()
                    .filter(|model| !configured.contains(&model.id))
                    .map(|model| {
                        let mut config = self.effective_config(template);
                        config.model = model.id.clone();
                        config.api_key = key.clone();
                        config.web_search = false;
                        config.chaining = false;
                        config.thinking_level = None;
                        // REQ-PAP-088 / DET-PAP-347 (issue #1195): a discovered
                        // model opens what its provider declaration names,
                        // minus pictures (or, #1206, video) when the catalogue
                        // lists no image (video) input.
                        config.file_upload =
                            template.file_upload.clone().and_then(|mut capability| {
                                if !model.images {
                                    capability
                                        .mime_types
                                        .retain(|mime| !mime.starts_with("image/"));
                                }
                                if !model.video {
                                    capability
                                        .mime_types
                                        .retain(|mime| !mime.starts_with("video/"));
                                }
                                (!capability.mime_types.is_empty()).then_some(capability)
                            });
                        config.context_window = model.context;
                        let result = if uses_openai_oauth {
                            let web_search = crate::llm::web_search::supported(&config.provider);
                            Ok(std::sync::Arc::new(
                                crate::llm::openai::OpenAiAutoClient::with_oauth(
                                    config.url.clone(),
                                    self.openai_oauth.clone(),
                                    web_search,
                                )
                                .with_fixed_model(&config.model),
                            )
                                as std::sync::Arc<dyn crate::llm::LlmClient>)
                        } else {
                            crate::llm::client_from_config(&config)
                        };
                        let (client, unavailable_reason) = match result {
                            Ok(client) => (Some(client), None),
                            Err(error) => (None, Some(error)),
                        };
                        ModelEntry {
                            id: format!("{provider}/{}", model.id),
                            label: model.label.clone(),
                            provider: provider.into(),
                            client,
                            unavailable_reason,
                            tool_loop: config.tool_loop,
                            file_upload: config.file_upload.clone(),
                            web_search: false,
                            blurb: None,
                        }
                    })
                    .collect();
                let names = models.into_keys().collect();
                // Configured rows of another scope keep their own catalogue;
                // discovered rows (past the configured ones) are canonical.
                for (index, entry) in self
                    .entries
                    .read()
                    .expect("model entries lock")
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.provider == provider)
                {
                    let own = keys.get(index).cloned().flatten();
                    if own.is_none() || own.as_deref() == Some(provider) {
                        if let Some(client) = &entry.client {
                            client.set_current_model_catalogue(&names);
                        }
                    }
                }
                state.names = Some(names);
                state.image_model = fetched.image_model;
                state.error = None;
            }
        }
    }

    /// REQ-PAP-354 (#1206): load the catalogue a request's model depends on
    /// before resolving it, so a turn sent before any model listing does not
    /// find its provider "not loaded". Cached like every other refresh.
    pub(crate) async fn ensure_catalogue(&self, id: Option<&str>) {
        let Some(id) = id else {
            return self.refresh_catalogues(false).await;
        };
        let provider = self
            .entries
            .read()
            .expect("model entries lock")
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.provider.clone())
            .or_else(|| id.split_once('/').map(|(provider, _)| provider.to_owned()));
        match provider.as_deref() {
            Some("ollama-cloud") => self.refresh_ollama_cloud(false).await,
            Some(provider) if PROVIDERS.contains(&provider) => {
                self.refresh_hosted(provider, false).await
            }
            _ => {}
        }
    }

    pub(crate) async fn refresh_catalogues(&self, force: bool) {
        futures::join!(
            self.refresh_ollama_cloud(force),
            futures::future::join_all(
                PROVIDERS
                    .iter()
                    .map(|provider| self.refresh_hosted(provider, force))
            )
        );
    }

    pub(crate) async fn refresh_selected_catalogues(
        &self,
        hidden: &std::collections::HashSet<String>,
        force: bool,
    ) {
        let cloud = async {
            if !hidden.contains("ollama-cloud") && self.ollama_cloud_configured() {
                self.refresh_ollama_cloud(force).await;
            }
        };
        let hosted = futures::future::join_all(
            PROVIDERS
                .iter()
                .filter(|provider| !hidden.contains(**provider))
                .map(|provider| self.refresh_hosted(provider, force)),
        );
        futures::join!(cloud, hosted);
    }

    pub(super) fn invalidate_hosted(&self, provider: &str) {
        self.background.invalidate();
        let scoped = format!("{provider}\n");
        for (key, state) in self
            .hosted
            .write()
            .expect("hosted catalogue lock")
            .iter_mut()
        {
            if key == provider || key.starts_with(&scoped) {
                let generation = state.generation.wrapping_add(1);
                *state = HostedCatalogue {
                    generation,
                    ..Default::default()
                };
            }
        }
    }

    pub(super) fn project_hosted(&self, entries: &mut Vec<ModelEntry>) {
        let catalogues = self.hosted.read().expect("hosted catalogue lock");
        let keys = scope_keys(&self.configs);
        for (index, entry) in entries.iter_mut().enumerate() {
            let key = keys.get(index).cloned().flatten();
            let Some(state) = catalogues.get(key.as_deref().unwrap_or(&entry.provider)) else {
                continue;
            };
            let Some(config) = self.configs.get(index).and_then(Option::as_ref) else {
                continue;
            };
            if matches!(config.model.as_str(), "gemini-catalogue" | "xai-catalogue") {
                entry.client = None;
                entry.unavailable_reason =
                    Some("Provider catalogue declaration; choose a discovered model.".into());
                continue;
            }
            // REQ-PAP-354 / IT-PAP-268: preserve configuration positions and
            // history while refusing an excluded concrete client at dispatch.
            if entry.provider == "gemini"
                && config.model != "gemini-auto-router"
                && crate::config::gemini_authoring_family(&config.model).is_none()
            {
                entry.client = None;
                entry.unavailable_reason =
                    Some(crate::config::GEMINI_AUTHORING_MINIMUM_ERROR.into());
                continue;
            }
            // Auto keeps its task policy while current family versions replace retired targets.
            let automatic = matches!(
                config.model.as_str(),
                "openai-auto-router" | "anthropic-auto-router" | "gemini-auto-router"
            );
            if entry.client.is_none() && state.error.is_none() {
                continue;
            }
            let error = state.error.clone().or_else(|| match &state.names {
                Some(_) if automatic && entry.client.as_ref().and_then(|c| c.auto_policy_is_current()) == Some(false) => Some("No current eligible model is available for this provider. Refresh models in Settings.".into()),
                Some(names) if !automatic && !names.contains(&config.model) => Some(format!(
                    "{} model is superseded or no longer listed. Choose a latest model or refresh models.",
                    entry.provider
                )),
                None => Some(format!(
                    "{} model catalogue has not loaded. Refresh models in Settings.",
                    entry.provider
                )),
                _ => None,
            });
            if let Some(error) = error {
                entry.client = None;
                entry.unavailable_reason = Some(error);
            }
        }
        for state in catalogues.values() {
            entries.extend(state.entries.iter().cloned().map(|mut entry| {
                if entry.provider == "gemini"
                    && !entry
                        .id
                        .strip_prefix("gemini/")
                        .is_some_and(|id| crate::config::gemini_authoring_family(id).is_some())
                {
                    entry.client = None;
                    entry.unavailable_reason =
                        Some(crate::config::GEMINI_AUTHORING_MINIMUM_ERROR.into());
                } else if let Some(error) = &state.error {
                    entry.client = None;
                    entry.unavailable_reason = Some(error.clone());
                }
                entry
            }));
        }
    }
}
