//! REQ-PAP-355 / DET-PAP-348: shared revision-bound library summaries.
mod card_sentence;
pub(crate) use card_sentence::CardSentenceError;
mod persistence;
pub(crate) use persistence::invalidate;
mod folders;
#[cfg(test)]
mod model_policy_tests;
#[cfg(test)]
mod tests;
mod worker;

const DOCUMENT_PROMPT_VERSION: u32 = 4;
// REQ-PAP-355 / issue #1006: a document is summarized only after it has been
// quiet this long, so a document that saves every few moments is not sent to
// the model on every save. Unit tests start at zero and set their own.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

use crate::{model_registry::ModelRegistry, store::DocumentStore};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// REQ-PAP-427 / DET-PAP-434: Library preparation stores one `ModelChoice`
/// record (`{ model, thinking? }`) inside `Configuration.model`.
pub(crate) type Model = crate::model_selection::ModelChoice;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Configuration {
    pub enabled: bool,
    pub model: Option<Model>,
    pub paused: bool,
    pub generation: u64,
    #[serde(default = "default_language")]
    pub language: String,
}

// REQ-PAP-355 / issue #1009: a settings change names only the fields it
// changes; the rest are read from the saved configuration under the same lock,
// so two windows changing different settings never undo each other.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfigurationPatch {
    pub enabled: Option<bool>,
    pub paused: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    pub model: Option<Option<Model>>,
    pub language: Option<String>,
    /// Optional thinking-level update applied to the retained `model` choice.
    #[serde(default, deserialize_with = "present_level")]
    pub thinking: Option<Option<String>>,
}

fn present_level<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

// Tells `"model": null` (choose none) apart from an absent `model` (keep it).
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Model>>, D::Error> {
    Option::<Model>::deserialize(d).map(Some)
}

impl ConfigurationPatch {
    fn apply(self, mut current: Configuration) -> Configuration {
        current.enabled = self.enabled.unwrap_or(current.enabled);
        current.paused = self.paused.unwrap_or(current.paused);
        if let Some(model) = self.model {
            current.model = model;
        }
        if let Some(language) = self.language {
            current.language = language;
        }
        if let Some(thinking) = self.thinking {
            if let Some(model) = current.model.as_mut() {
                model.thinking = thinking
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty());
            } else if let Some(level) = thinking {
                // Handled in configure_with by checking stray thinking without model.
                let _ = level;
            }
        }
        current
    }
}

fn default_language() -> String {
    "en".into()
}

// REQ-PAP-355 / DET-PAP-348: normalize only the application's supported tags;
// unknown input must not silently select another language.
fn normalize_language(language: &str) -> Result<String, String> {
    ["en", "es", "fr", "de", "pt-BR", "ja", "zh-Hans", "ko", "ru"]
        .into_iter()
        .find(|tag| tag.eq_ignore_ascii_case(language.trim()))
        .map(str::to_owned)
        .ok_or_else(|| "Choose a supported application language for summaries".into())
}

impl Default for Configuration {
    fn default() -> Self {
        Self {
            enabled: false,
            model: None,
            paused: false,
            generation: 0,
            language: default_language(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Summary {
    pub schema: u32,
    pub identity: String,
    pub document_id: String,
    pub revision: String,
    pub source_modified: String,
    pub provider: String,
    pub model: String,
    pub generation: u64,
    pub prompt_version: u32,
    // Missing legacy provenance is obsolete, never inferred from source text.
    #[serde(default)]
    pub language: String,
    pub summary: String,
    pub completed_at: String,
    pub usage: Option<crate::llm::TokenUsage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    token: String,
    body: bool,
    error: Option<String>,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    prompt_version: u32,
    // In memory only: when the job was last enrolled. A job read back at
    // startup has none and counts as the oldest, already settled.
    #[serde(skip)]
    enrolled: Option<std::time::Instant>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Status {
    pub configuration: Option<Configuration>,
    pub state: String,
    pub sequence: u64,
    pub eligible: Option<usize>,
    pub completed: usize,
    pub queued: usize,
    pub failed: usize,
    pub excluded: usize,
    pub last_error: Option<String>,
    pub last_completion: Option<String>,
    pub folders: folders::Progress,
}

struct State {
    configuration: Result<Configuration, String>,
    sequence: u64,
    discovering: bool,
    running: bool,
    cycle_active: bool,
    eligible: Option<usize>,
    completed_ids: BTreeSet<String>,
    eligible_ids: BTreeSet<String>,
    excluded: usize,
    pending: BTreeMap<String, Pending>,
    last_error: Option<String>,
    last_completion: Option<String>,
    started: bool,
    folders: folders::Progress,
}

#[cfg(test)]
type EnrollmentCheckpoint = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

pub struct LibraryPreparation {
    authority: crate::search::ProfileAuthority,
    profile: PathBuf,
    root: PathBuf,
    identity: String,
    store: Arc<DocumentStore>,
    folders: Arc<crate::library_folders::FolderIndex>,
    state: Mutex<State>,
    wake: tokio::sync::Notify,
    settle: Mutex<std::time::Duration>,
    // REQ-PAP-358 / issue #1008: one writer at a time for folder job files.
    // Taken before `state` wherever both are held.
    folder_jobs: Mutex<()>,
    #[cfg(test)]
    folder_enrollment_checkpoint: Mutex<Option<EnrollmentCheckpoint>>,
}

pub(super) fn is_hosted_model(configuration: Option<&Configuration>) -> bool {
    configuration
        .and_then(|c| c.model.as_ref())
        .is_some_and(|m| crate::shield::store::hosted(&m.model.provider))
}

pub(super) fn is_shielded_choice(choice: Option<crate::shield::store::Choice>) -> bool {
    matches!(
        choice,
        Some(crate::shield::store::Choice::ReplaceAll | crate::shield::store::Choice::KeepNames)
    )
}

impl LibraryPreparation {
    /// Wake preparation and cancel in-flight hosted work if a document's Privacy Shield changed.
    pub(crate) fn on_privacy_shield_changed(&self, id: &str) {
        let Ok(_owned) = self.admit() else { return };
        {
            let mut state = self.state.lock().expect("preparation state");
            let excluded = self
                .shield_excludes(id, state.configuration.as_ref().ok())
                .unwrap_or(true);
            if excluded {
                if state.pending.remove(id).is_some() {
                    if let Err(err) = persistence::remove_pending(&self.root, id) {
                        state.last_error = Some(err);
                    }
                }
                state.completed_ids.remove(id);
                state.eligible_ids.remove(id);
            }
            state.discovering = true;
            state.sequence += 1;
        }
        self.wake.notify_one();
    }
    pub(super) fn shield_excludes(
        &self,
        id: &str,
        configuration: Option<&Configuration>,
    ) -> Result<bool, String> {
        if !is_hosted_model(configuration) {
            return Ok(false);
        }
        crate::shield::store::document_choice(&self.profile, id).map(is_shielded_choice)
    }
    pub(super) fn hosted_shield_choices(
        &self,
        configuration: Option<&Configuration>,
    ) -> Result<Option<BTreeMap<String, crate::shield::store::Choice>>, String> {
        if !is_hosted_model(configuration) {
            return Ok(None);
        }
        crate::shield::store::load_choices(&self.profile).map(Some)
    }
    pub(crate) fn same_epoch(&self, authority: &crate::search::ProfileAuthority) -> bool {
        self.authority.same_epoch(authority)
    }
    fn admit(&self) -> Result<crate::search::SearchFactory, String> {
        self.authority.admit()
    }
    #[cfg(test)]
    pub(crate) fn set_settle(&self, settle: std::time::Duration) {
        *self.settle.lock().unwrap() = settle;
    }
    #[cfg(test)]
    pub(crate) fn test_started(&self) -> bool {
        self.state.lock().unwrap().started
    }
    pub(crate) fn status(&self) -> Status {
        let state = self.state.lock().expect("preparation state");
        let configuration = state.configuration.clone().ok();
        let failed = state
            .pending
            .values()
            .filter(|p| {
                p.error.is_some()
                    && configuration.as_ref().is_none_or(|c| {
                        p.generation == c.generation && p.prompt_version == DOCUMENT_PROMPT_VERSION
                    })
            })
            .count();
        let queued = state.pending.len() - failed;
        let phase = match &state.configuration {
            Err(_) => "failed",
            Ok(c) if c.model.is_none() => "not_configured",
            Ok(c) if !c.enabled => "disabled",
            Ok(c) if c.paused => "paused",
            _ if state.discovering => "discovering",
            _ if state.running || state.cycle_active => "preparing",
            _ if (failed > 0 || state.folders.failed > 0)
                && (!state.completed_ids.is_empty() || state.folders.completed > 0) =>
            {
                "partial"
            }
            _ if failed > 0 || state.folders.failed > 0 => "failed",
            _ if state.last_error.is_some() => "waiting",
            _ if queued > 0 || state.folders.queued > 0 => "preparing",
            _ if state.eligible.is_none() => "discovering",
            _ => "up_to_date",
        };
        Status {
            configuration,
            state: phase.into(),
            sequence: state.sequence,
            eligible: state.eligible,
            completed: state.completed_ids.len(),
            queued,
            failed,
            excluded: state.excluded,
            last_error: state
                .configuration
                .as_ref()
                .err()
                .cloned()
                .or_else(|| state.last_error.clone()),
            last_completion: state.last_completion.clone(),
            folders: state.folders.clone(),
        }
    }

    pub(crate) fn configure(
        &self,
        candidate: Configuration,
        models: &ModelRegistry,
    ) -> Result<(), String> {
        self.configure_with(models, |_| (candidate, false))
    }

    pub(crate) fn update(
        &self,
        patch: ConfigurationPatch,
        models: &ModelRegistry,
    ) -> Result<(), String> {
        let stray_thinking = patch.thinking.as_ref().and_then(|t| t.as_ref()).is_some();
        self.configure_with(models, |current| {
            let next = patch.apply(current);
            let stray = stray_thinking && next.model.is_none();
            (next, stray)
        })
    }

    fn configure_with(
        &self,
        models: &ModelRegistry,
        build: impl FnOnce(Configuration) -> (Configuration, bool),
    ) -> Result<(), String> {
        let _owned = self.admit()?;
        let _jobs = self.folder_jobs.lock().expect("folder jobs");
        let mut state = self.state.lock().expect("preparation state");
        let (mut candidate, stray_thinking) =
            build(state.configuration.clone().unwrap_or_default());
        candidate.language = normalize_language(&candidate.language)?;
        if stray_thinking {
            return Err("thinking: choose a model before its thinking level".into());
        }
        if candidate.enabled && candidate.model.is_none() {
            return Err("Choose a preparation model before enabling summaries".into());
        }
        if let Some(model) = &candidate.model {
            if model.route.is_some() || model.model.is_auto() {
                return Err("Choose a concrete model from the current catalogue".into());
            }
            let saved = state.configuration.as_ref().ok();
            let same_model = saved
                .and_then(|c| c.model.as_ref())
                .is_some_and(|m| m.model == model.model);
            let id = model.model.to_string();
            let entries = models.snapshot();
            let matched = entries
                .iter()
                .find(|e| e.id == id && !models.hosted_automatic(e));
            if !same_model && matched.is_none() {
                return Err("Choose a concrete model from the current catalogue".into());
            }
            // REQ-PAP-404 / DET-PAP-407: only a level the model offers.
            let entry_provider = matched
                .map(|e| e.provider.as_str())
                .unwrap_or(model.model.provider.as_str());
            crate::function_model::validate(
                models,
                "thinking",
                entry_provider,
                &id,
                model.thinking.as_deref(),
                saved.and_then(|c| c.model.as_ref()) == Some(model),
            )?;
        }
        let language_changed = state
            .configuration
            .as_ref()
            .ok()
            .is_none_or(|c| c.language != candidate.language);
        let model_id_or_route_changed = |a: &Option<Model>, b: &Option<Model>| {
            a.as_ref().map(|m| (&m.model, &m.route)) != b.as_ref().map(|m| (&m.model, &m.route))
        };
        let model_changed = state
            .configuration
            .as_ref()
            .ok()
            .is_none_or(|c| model_id_or_route_changed(&c.model, &candidate.model));
        candidate.generation = state.configuration.as_ref().ok().map_or(1, |c| {
            if model_id_or_route_changed(&c.model, &candidate.model)
                || c.language != candidate.language
            {
                c.generation.saturating_add(1)
            } else {
                c.generation
            }
        });
        persistence::write_configuration(&self.profile, &candidate)?;
        state.configuration = Ok(candidate);
        state.last_error = None;
        // REQ-PAP-355 / UT-PAP-653: reconcile derived jobs only after the
        // authoritative policy is saved. A cache failure must not pretend
        // the saved model change was rolled back.
        let retry_completed = if model_changed {
            match folders::retry(&self.root) {
                Ok(()) => true,
                Err(error) => {
                    state.last_error = Some(error);
                    false
                }
            }
        } else {
            false
        };
        // REQ-PAP-355 / UT-PAP-653: model choice governs future work. A
        // language change changes content authority; model choice does not.
        if language_changed {
            state.completed_ids.clear();
            state.folders = Default::default();
            state.eligible = None;
        } else if retry_completed {
            state.folders.retry_failed();
        }
        state.sequence += 1;
        // Discovery is repeated by the existing worker, never by the HTTP caller.
        state.discovering = true;
        self.wake.notify_one();
        Ok(())
    }

    pub(crate) fn retry(&self) -> Result<(), String> {
        let _owned = self.admit()?;
        let _jobs = self.folder_jobs.lock().expect("folder jobs");
        folders::retry(&self.root)?;
        let mut state = self.state.lock().expect("preparation state");
        for (id, pending) in &mut state.pending {
            let mut candidate = pending.clone();
            candidate.error = None;
            persistence::write_pending(&self.root, id, &candidate)?;
            *pending = candidate;
        }
        state.folders.retry_failed();
        state.sequence += 1;
        state.last_error = None;
        self.wake.notify_one();
        Ok(())
    }

    // REQ-PAP-360 / DET-PAP-353: card cache projection never reads a source body.
    pub(crate) fn summary_metadata(&self, meta: &crate::store::DocumentMeta) -> serde_json::Value {
        let state = self.state.lock().expect("preparation state");
        let configuration = state.configuration.as_ref().ok();
        let shield_excluded = self
            .shield_excludes(&meta.id, configuration)
            .unwrap_or(true);
        let eligible = !meta.archived && !shield_excluded;
        let record = persistence::read_summary(&self.root, &meta.id)
            .ok()
            .flatten();
        let current = record.as_ref().is_some_and(|r| {
            r.source_modified == meta.modified
                && self.matches(r, &meta.id, &r.revision, configuration)
                && !state.pending.get(&meta.id).is_some_and(|p| p.body)
        });
        let phase = if !eligible {
            "ineligible"
        } else if current {
            "current"
        } else if state.pending.contains_key(&meta.id) {
            "pending"
        } else if record.is_some() {
            "stale"
        } else {
            "unavailable"
        };
        serde_json::json!({"document_id":meta.id,"revision":record.as_ref().map(|r|r.revision.clone()),"state":phase,"record":if current&&eligible{record}else{None}})
    }

    pub(crate) fn summary(&self, id: &str) -> Result<serde_json::Value, crate::store::StoreError> {
        let document = self.store.read(id)?;
        let revision = crate::store::VersionToken::derive(&document.meta, &document.body_html).body;
        let state = self.state.lock().expect("preparation state");
        let record = persistence::read_summary(&self.root, id).ok().flatten();
        let configuration = state.configuration.as_ref().ok();
        let shield_excluded = self.shield_excludes(id, configuration).unwrap_or(true);
        let current = record
            .as_ref()
            .is_some_and(|r| self.matches(r, id, &revision, configuration))
            && !state.pending.get(id).is_some_and(|pending| pending.body);
        let eligible = !document.meta.archived && !shield_excluded;
        let phase = if !eligible {
            "ineligible"
        } else if current {
            "current"
        } else if state.pending.contains_key(id) {
            "pending"
        } else if record.is_some() {
            "stale"
        } else {
            "unavailable"
        };
        Ok(
            serde_json::json!({"document_id":id,"revision":revision,"state":phase,"record":if eligible && current { record } else { None }}),
        )
    }

    fn matches(
        &self,
        record: &Summary,
        id: &str,
        revision: &str,
        configuration: Option<&Configuration>,
    ) -> bool {
        configuration.is_some_and(|c| {
            record.schema == 2
                && record.prompt_version == DOCUMENT_PROMPT_VERSION
                && record.identity == self.identity
                && record.document_id == id
                && record.revision == revision
                && !record.provider.trim().is_empty()
                && !record.model.trim().is_empty()
                && record.language == c.language
                && !record.summary.trim().is_empty()
        })
    }
}
