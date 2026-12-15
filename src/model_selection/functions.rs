//! DET-PAP-435: Function table and the function-aware model listing.
use super::providers::provider_group;
use crate::model_registry::{ModelEntry, ModelRegistry};
use crate::ui_preferences::UiPreferenceStore;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Function {
    Writing,
    LibraryPreparation,
    AmbientFeedback,
    AmbientRevision,
}

impl Function {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "writing" => Ok(Self::Writing),
            "library_preparation" => Ok(Self::LibraryPreparation),
            "ambient_feedback" => Ok(Self::AmbientFeedback),
            "ambient_revision" => Ok(Self::AmbientRevision),
            _ => Err("unknown function".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Writing => "writing",
            Self::LibraryPreparation => "library_preparation",
            Self::AmbientFeedback => "ambient_feedback",
            Self::AmbientRevision => "ambient_revision",
        }
    }

    /// Owner decision 1 (2026-11-25): only writing may choose an automatic router.
    pub fn accepts_auto(self) -> bool {
        matches!(self, Self::Writing)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModelListing {
    pub function: &'static str,
    pub catalogue_loading: bool,
    pub providers: Vec<ProviderGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderGroup {
    pub provider: String,
    pub name: String,
    pub runs: &'static str,
    pub models: Vec<ListingRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub files: bool,
    pub web_search: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ThinkingSpec {
    pub levels: Vec<String>,
    pub default: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RouteOption {
    pub mode: String,
    pub label: String,
    pub efforts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    Ready,
    Download,
    NeedsKey,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StatusDetail {
    None,
    Download { bytes: u64 },
    NeedsKey { provider: String },
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListingRow {
    #[serde(rename = "ref")]
    pub reference: String,
    pub provider: String,
    pub label: String,
    pub description: Option<String>,
    pub automatic: bool,
    pub capabilities: Capabilities,
    pub thinking: Option<ThinkingSpec>,
    pub routes: Option<Vec<RouteOption>>,
    pub status: RowStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<serde_json::Value>,
}

pub(crate) fn hidden_providers(prefs: &UiPreferenceStore) -> HashSet<String> {
    let raw = prefs
        .all()
        .ok()
        .and_then(|map| map.get("papyrus-hidden-model-providers").cloned());
    let Some(text) = raw else {
        return HashSet::new();
    };
    serde_json::from_str::<Vec<String>>(&text)
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            if matches!(p.as_str(), "mistralrs" | "prism" | "local") {
                "papyrus".into()
            } else {
                p
            }
        })
        .collect()
}

fn cloud_selection(prefs: &UiPreferenceStore) -> Option<HashSet<String>> {
    let raw = prefs
        .all()
        .ok()
        .and_then(|map| map.get("papyrus-ollama-cloud-models").cloned())?;
    serde_json::from_str::<Vec<String>>(&raw)
        .ok()
        .map(|items| items.into_iter().collect())
}

fn is_catalogue_placeholder(models: &ModelRegistry, entry: &ModelEntry) -> bool {
    entry.id == format!("{}/catalogue", entry.provider)
        || (models.hosted_offered(entry) == Some(false)
            && entry
                .unavailable_reason
                .as_deref()
                .is_some_and(|r| r.contains("catalogue declaration")))
}

fn is_missing_key_reason(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| {
        let lower = r.to_ascii_lowercase();
        lower.contains("api key missing") || lower.contains("key missing")
    })
}

fn thinking_spec(
    models: &ModelRegistry,
    entries: &[ModelEntry],
    entry: &ModelEntry,
    automatic: bool,
) -> Option<ThinkingSpec> {
    if automatic {
        return None;
    }
    let levels = crate::function_model::levels_for_entry(models, entries, entry);
    let default = crate::function_model::default_level_for_entry(models, entries, entry, &levels)?;
    Some(ThinkingSpec { levels, default })
}

pub(crate) fn listing(
    models: &Arc<ModelRegistry>,
    prefs: &UiPreferenceStore,
    function: Function,
) -> ModelListing {
    let entries = models.snapshot();
    let catalogue_loading = models.start_due_refresh(&entries);
    let hidden = hidden_providers(prefs);
    let cloud = cloud_selection(prefs);

    let mut groups: Vec<ProviderGroup> = Vec::new();
    let mut group_indices: HashMap<String, usize> = HashMap::new();

    for entry in &entries {
        let group_info = provider_group(&entry.provider);
        if hidden.contains(group_info.id.as_ref()) || hidden.contains(&entry.provider) {
            continue;
        }
        if matches!(entry.provider.as_str(), "mistralrs" | "prism")
            && !models.local_enabled(&entry.id)
        {
            continue;
        }
        if entry.provider == "ollama-cloud" {
            if !models.ollama_cloud_configured() {
                continue;
            }
            let discovered = models.is_discovered(entry);
            let included = match &cloud {
                None => !discovered,
                Some(selected) => selected.contains(&entry.id),
            };
            if !included {
                continue;
            }
        }
        if is_catalogue_placeholder(models, entry) {
            continue;
        }

        let automatic = models.hosted_automatic(entry);
        if automatic && !function.accepts_auto() {
            continue;
        }
        let missing_key =
            entry.client.is_none() && is_missing_key_reason(entry.unavailable_reason.as_deref());
        let has_auto_sibling = entries
            .iter()
            .any(|e| e.provider == entry.provider && models.hosted_automatic(e));
        // REQ-PAP-354 (issue #1637): below-floor Gemini entries never enter any
        // function's pickable menu (including library preparation and ambient).
        if models.is_below_gemini_floor(entry) {
            continue;
        }
        if function.accepts_auto()
            && models.hosted_offered(entry) == Some(false)
            && (!missing_key || has_auto_sibling)
        {
            continue;
        }

        let mut available = entry.client.is_some();
        let mut reason = entry.unavailable_reason.clone();
        let mut routes = None;

        if automatic {
            if let Some(routed) = entry
                .client
                .as_ref()
                .and_then(|_| models.routed_capabilities(&entry.id))
            {
                match routed {
                    Ok(Some(capabilities)) if capabilities.models.is_empty() => {
                        available = false;
                        reason = Some(
                            "No policy-approved routed model is available to this credential"
                                .into(),
                        );
                    }
                    Ok(Some(capabilities)) if !capabilities.automatic => {
                        available = false;
                        reason = Some(
                            "No current eligible model is available for this provider. Refresh models in Settings."
                                .into(),
                        );
                    }
                    Ok(Some(capabilities)) => {
                        routes = Some(
                            capabilities
                                .models
                                .into_iter()
                                .map(|route| {
                                    let physical_id = format!("{}/{}", entry.provider, route.model);
                                    let label = entries
                                        .iter()
                                        .find(|e| {
                                            e.provider == entry.provider && e.id == physical_id
                                        })
                                        .map(|e| e.label.clone())
                                        .unwrap_or_else(|| route.model.clone());
                                    let default = crate::function_model::default_effort_for_route(
                                        &entry.provider,
                                        &route.efforts,
                                    );
                                    RouteOption {
                                        mode: route.mode,
                                        label,
                                        efforts: route.efforts,
                                        default,
                                    }
                                })
                                .collect(),
                        );
                    }
                    Ok(None) => {}
                    Err(err) => {
                        available = false;
                        reason = Some(err);
                    }
                }
            }
        }

        let (status, status_detail) = if matches!(entry.provider.as_str(), "mistralrs" | "prism") {
            let prep = models.preparation_for(&entry.id);
            if !available {
                (
                    RowStatus::Unavailable,
                    Some(serde_json::json!({
                        "reason": reason.unwrap_or_else(|| "Model is unavailable".into())
                    })),
                )
            } else if prep["local"] == true && prep["ready"] == false {
                let bytes = prep["download_bytes"].as_u64().unwrap_or(0);
                (
                    RowStatus::Download,
                    Some(serde_json::json!({ "bytes": bytes })),
                )
            } else {
                (RowStatus::Ready, None)
            }
        } else if available {
            (RowStatus::Ready, None)
        } else if is_missing_key_reason(reason.as_deref()) {
            (
                RowStatus::NeedsKey,
                Some(serde_json::json!({ "provider": entry.provider })),
            )
        } else {
            (
                RowStatus::Unavailable,
                Some(serde_json::json!({
                    "reason": reason.unwrap_or_else(|| "Model is unavailable".into())
                })),
            )
        };

        let web_search = if entry.provider == "lent" {
            entry.web_search
        } else {
            crate::llm::web_search::enabled(prefs, &entry.provider)
        };
        let row = ListingRow {
            reference: entry.id.clone(),
            provider: entry.provider.clone(),
            label: entry.label.clone(),
            description: if entry.provider == "ollama-cloud" {
                None
            } else {
                entry.blurb.clone()
            },
            automatic,
            capabilities: Capabilities {
                files: entry.file_upload.is_some(),
                web_search,
            },
            thinking: thinking_spec(models, &entries, entry, automatic),
            routes,
            status,
            status_detail,
        };

        let group_idx = if let Some(&idx) = group_indices.get(group_info.id.as_ref()) {
            idx
        } else {
            let idx = groups.len();
            group_indices.insert(group_info.id.to_string(), idx);
            groups.push(ProviderGroup {
                provider: group_info.id.to_string(),
                name: group_info.name.to_string(),
                runs: group_info.runs,
                models: Vec::new(),
            });
            idx
        };
        groups[group_idx].models.push(row);
    }

    ModelListing {
        function: function.as_str(),
        catalogue_loading,
        providers: groups,
    }
}
