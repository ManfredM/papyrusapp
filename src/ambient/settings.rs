//! REQ-PAP-364 / DET-PAP-358 / REQ-PAP-427 / DET-PAP-434: the ambient
//! listening feedback model and revision model live per identity in
//! `<profile>/ambient-settings.json`, while timing/microphone/instructions live
//! in `ui-preferences.json`.
use crate::model_registry::ModelRegistry;
use crate::model_selection::ModelChoice;
use crate::ui_preferences::UiPreferenceStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

const IDENTITY_FILE: &str = "ambient-settings.json";
pub(crate) const MODEL_KEY: &str = "ambient.feedback_model";
pub(crate) const TIMING_KEY: &str = "ambient.feedback_timing";
/// Issue #1098 / DET-PAP-358: the speaker-labels default for new sessions.
pub(crate) const DIARIZATION_KEY: &str = "ambient.diarization";
/// Issue #1369: the microphone's automatic gain and noise suppression.
pub(crate) const AUTO_GAIN_KEY: &str = "ambient.auto_gain";
pub(crate) const NOISE_SUPPRESSION_KEY: &str = "ambient.noise_suppression";
/// Issue #1106 / DET-PAP-358: what feedback to offer, for new sessions.
pub(crate) const INSTRUCTIONS_KEY: &str = "ambient.feedback_instructions";
pub(crate) const INSTRUCTIONS_CHARS: usize = 1000;
/// Issue #1114 / DET-PAP-358: background revision of the transcript.
pub(crate) const REVISION_ENABLED_KEY: &str = "ambient.revision_enabled";
pub(crate) const REVISION_MODEL_KEY: &str = "ambient.revision_model";
/// Papyrus's own guidance, used until the author writes their own.
pub(crate) const DEFAULT_INSTRUCTIONS: &str = "Offer brief, useful feedback: for example a question worth asking next, \
a point that needs clarifying, or something to check. Use a few short sentences in the language of the conversation.";
pub(crate) const SILENCE_SECONDS: std::ops::RangeInclusive<u32> = 2..=30;
pub(crate) const INTERVAL_SECONDS: std::ops::RangeInclusive<u32> = 60..=300;

/// REQ-PAP-427 / DET-PAP-434: the model and its thinking level.
pub(crate) type FeedbackModel = ModelChoice;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityAmbientModels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<FeedbackModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision_model: Option<FeedbackModel>,
}

fn read_identity_models(profile_dir: &Path) -> Result<IdentityAmbientModels, String> {
    let path = profile_dir.join(IDENTITY_FILE);
    match crate::library_fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("{IDENTITY_FILE} is invalid: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(IdentityAmbientModels::default()),
        Err(e) => Err(format!("Cannot read {IDENTITY_FILE}: {e}")),
    }
}

fn write_identity_models(profile_dir: &Path, models: &IdentityAmbientModels) -> Result<(), String> {
    let path = profile_dir.join(IDENTITY_FILE);
    let bytes = serde_json::to_vec(models).map_err(|e| e.to_string())?;
    crate::identities::atomic_write_owner_only(&path, &bytes).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TimingMode {
    Silence,
    Interval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FeedbackTiming {
    pub(crate) mode: TimingMode,
    pub(crate) silence_seconds: u32,
    pub(crate) interval_seconds: u32,
}

impl Default for FeedbackTiming {
    fn default() -> Self {
        Self {
            mode: TimingMode::Silence,
            silence_seconds: 3,
            interval_seconds: 120,
        }
    }
}

impl FeedbackTiming {
    fn validate(self) -> Result<Self, String> {
        if !SILENCE_SECONDS.contains(&self.silence_seconds) {
            return Err(format!(
                "{TIMING_KEY}.silence_seconds must be a whole number of seconds from {} to {}",
                SILENCE_SECONDS.start(),
                SILENCE_SECONDS.end()
            ));
        }
        if !INTERVAL_SECONDS.contains(&self.interval_seconds) {
            return Err(format!(
                "{TIMING_KEY}.interval_seconds must be a whole number of seconds from {} to {}",
                INTERVAL_SECONDS.start(),
                INTERVAL_SECONDS.end()
            ));
        }
        Ok(self)
    }
}

/// Issue #1106: the trimmed text, `None` for a blank one (the default), or
/// the refusal for one over the limit. Never shortened.
pub(crate) fn instructions(text: &str) -> Result<Option<String>, String> {
    let text = text.trim();
    if text.chars().count() > INSTRUCTIONS_CHARS {
        return Err(format!(
            "Feedback instructions can have at most {INSTRUCTIONS_CHARS} characters"
        ));
    }
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

/// The text a session with these instructions uses.
pub(crate) fn effective(instructions: Option<&str>) -> &str {
    instructions.unwrap_or(DEFAULT_INSTRUCTIONS)
}

/// Every write of an ambient key passes here, whichever route sent it.
pub(crate) fn validate_preference(key: &str, value: Option<&str>) -> Result<(), String> {
    let Some(text) = value else { return Ok(()) };
    match key {
        TIMING_KEY => serde_json::from_str::<FeedbackTiming>(text)
            .map_err(|e| format!("{TIMING_KEY} is invalid: {e}"))
            .and_then(FeedbackTiming::validate)
            .map(|_| ()),
        DIARIZATION_KEY => serde_json::from_str::<bool>(text)
            .map(|_| ())
            .map_err(|e| format!("{DIARIZATION_KEY} must be true or false: {e}")),
        REVISION_ENABLED_KEY | AUTO_GAIN_KEY | NOISE_SUPPRESSION_KEY => {
            serde_json::from_str::<bool>(text)
                .map(|_| ())
                .map_err(|e| format!("{key} must be true or false: {e}"))
        }
        INSTRUCTIONS_KEY => serde_json::from_str::<String>(text)
            .map_err(|e| format!("{INSTRUCTIONS_KEY} must be a text: {e}"))
            .and_then(|text| instructions(&text))
            .map(|_| ()),
        _ => Ok(()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AmbientSettings {
    pub(crate) model: Option<FeedbackModel>,
    pub(crate) timing: FeedbackTiming,
    pub(crate) diarization: bool,
    /// Issue #1106: `None` means `DEFAULT_INSTRUCTIONS`.
    pub(crate) instructions: Option<String>,
    /// Issue #1114: off by default; its own model.
    pub(crate) revision_enabled: bool,
    pub(crate) revision_model: Option<FeedbackModel>,
    /// Issue #1369: both off by default.
    pub(crate) auto_gain: bool,
    pub(crate) noise_suppression: bool,
}

/// A partial change; `model: Some(None)` clears the model.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SettingsPatch {
    #[serde(default, deserialize_with = "explicit_option")]
    pub(crate) model: Option<Option<FeedbackModel>>,
    pub(crate) timing: Option<FeedbackTiming>,
    pub(crate) diarization: Option<bool>,
    /// Issue #1106: a blank text restores the default.
    pub(crate) instructions: Option<String>,
    /// Issue #1114.
    pub(crate) revision_enabled: Option<bool>,
    #[serde(default, deserialize_with = "explicit_option")]
    pub(crate) revision_model: Option<Option<FeedbackModel>>,
    /// Issue #1369.
    pub(crate) auto_gain: Option<bool>,
    pub(crate) noise_suppression: Option<bool>,
}

fn explicit_option<'de, D>(deserializer: D) -> Result<Option<Option<FeedbackModel>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<FeedbackModel>::deserialize(deserializer).map(Some)
}

pub(crate) fn read(
    profile_dir: &Path,
    store: &UiPreferenceStore,
) -> Result<AmbientSettings, String> {
    let identity_models = read_identity_models(profile_dir)?;
    let values = store.all()?;
    let timing = match values.get(TIMING_KEY) {
        Some(text) => serde_json::from_str::<FeedbackTiming>(text)
            .map_err(|e| format!("{TIMING_KEY} is invalid: {e}"))?
            .validate()?,
        None => FeedbackTiming::default(),
    };
    let diarization = match values.get(DIARIZATION_KEY) {
        Some(text) => serde_json::from_str(text)
            .map_err(|e| format!("{DIARIZATION_KEY} must be true or false: {e}"))?,
        None => true,
    };
    let instructions = match values.get(INSTRUCTIONS_KEY) {
        Some(text) => instructions(
            &serde_json::from_str::<String>(text)
                .map_err(|e| format!("{INSTRUCTIONS_KEY} must be a text: {e}"))?,
        )?,
        None => None,
    };
    let revision_enabled = match values.get(REVISION_ENABLED_KEY) {
        Some(text) => serde_json::from_str(text)
            .map_err(|e| format!("{REVISION_ENABLED_KEY} must be true or false: {e}"))?,
        None => false,
    };
    let switch = |key: &str| -> Result<bool, String> {
        values.get(key).map_or(Ok(false), |text| {
            serde_json::from_str(text).map_err(|e| format!("{key} must be true or false: {e}"))
        })
    };
    Ok(AmbientSettings {
        model: identity_models.model,
        timing,
        diarization,
        instructions,
        revision_enabled,
        revision_model: identity_models.revision_model,
        auto_gain: switch(AUTO_GAIN_KEY)?,
        noise_suppression: switch(NOISE_SUPPRESSION_KEY)?,
    })
}

/// The concrete catalogue models feedback may use: the same choices as
/// library preparation, never a hosted automatic router.
pub(crate) fn concrete_available(models: &ModelRegistry, choice: &FeedbackModel) -> bool {
    if choice.model.is_auto() {
        return false;
    }
    let id = choice.model.to_string();
    crate::function_model::available(models, &choice.model.provider, &id)
}

fn concrete(models: &ModelRegistry, model: &FeedbackModel) -> bool {
    if model.model.is_auto() {
        return false;
    }
    let id = model.model.to_string();
    models
        .snapshot()
        .iter()
        .any(|entry| entry.id == id && !models.hosted_automatic(entry))
}

/// Validates the whole change first; nothing is stored unless all of it is valid.
pub(crate) fn update(
    profile_dir: &Path,
    store: &UiPreferenceStore,
    models: &ModelRegistry,
    patch: SettingsPatch,
) -> Result<AmbientSettings, String> {
    let current = read(profile_dir, store)?;
    for (key, chosen, saved) in [
        (MODEL_KEY, &patch.model, &current.model),
        (
            REVISION_MODEL_KEY,
            &patch.revision_model,
            &current.revision_model,
        ),
    ] {
        let Some(Some(model)) = chosen else { continue };
        if model.route.is_some() || model.model.is_auto() {
            return Err(format!(
                "{key}: choose a concrete model from the current catalogue"
            ));
        }
        let same_model = saved.as_ref().is_some_and(|s| s.model == model.model);
        if !same_model && !concrete(models, model) {
            return Err(format!(
                "{key}: choose a concrete model from the current catalogue"
            ));
        }
        // REQ-PAP-404 / DET-PAP-407: only a level the model offers.
        let id = model.model.to_string();
        let entry_provider = models
            .snapshot()
            .into_iter()
            .find(|e| e.id == id)
            .map(|e| e.provider)
            .unwrap_or_else(|| model.model.provider.clone());
        crate::function_model::validate(
            models,
            key,
            &entry_provider,
            &id,
            model.thinking.as_deref(),
            saved.as_ref() == Some(model),
        )?;
    }
    let timing = patch.timing.map(FeedbackTiming::validate).transpose()?;
    let new_instructions = patch
        .instructions
        .as_deref()
        .map(instructions)
        .transpose()?;
    if patch.model.is_some() || patch.revision_model.is_some() {
        let mut next_models = read_identity_models(profile_dir)?;
        if let Some(model) = patch.model {
            next_models.model = model;
        }
        if let Some(model) = patch.revision_model {
            next_models.revision_model = model;
        }
        write_identity_models(profile_dir, &next_models)?;
    }
    if let Some(timing) = timing {
        store.set(
            TIMING_KEY,
            Some(serde_json::to_string(&timing).map_err(|e| e.to_string())?),
        )?;
    }
    if let Some(on) = patch.diarization {
        store.set(DIARIZATION_KEY, Some(on.to_string()))?;
    }
    if let Some(on) = patch.revision_enabled {
        store.set(REVISION_ENABLED_KEY, Some(on.to_string()))?;
    }
    if let Some(on) = patch.auto_gain {
        store.set(AUTO_GAIN_KEY, Some(on.to_string()))?;
    }
    if let Some(on) = patch.noise_suppression {
        store.set(NOISE_SUPPRESSION_KEY, Some(on.to_string()))?;
    }
    if let Some(text) = new_instructions {
        let text = text
            .map(|t| serde_json::to_string(&t))
            .transpose()
            .map_err(|e| e.to_string())?;
        store.set(INSTRUCTIONS_KEY, text)?;
    }
    read(profile_dir, store)
}

pub(crate) fn snapshot(
    profile_dir: &Path,
    store: &UiPreferenceStore,
    models: &ModelRegistry,
) -> Result<Value, String> {
    let settings = read(profile_dir, store)?;
    let entries = models.snapshot();
    let choices = entries
        .iter()
        .filter(|entry| !models.hosted_automatic(entry))
        .map(|entry| {
            json!({
                "id": entry.id, "provider": entry.provider, "label": entry.label,
                "available": entry.client.is_some(), "reason": entry.unavailable_reason,
                "local": crate::config::serving_origin(&entry.provider).is_some_and(|o| o.local),
                // REQ-PAP-404 / DET-PAP-407: the levels this choice offers.
                "thinking": crate::function_model::projection(models, &entries, entry),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "admitted": super::admitted(),
        "model": settings.model,
        "timing": settings.timing,
        "diarization": settings.diarization,
        "instructions": effective(settings.instructions.as_deref()),
        "default_instructions": DEFAULT_INSTRUCTIONS,
        "revision": { "enabled": settings.revision_enabled, "model": settings.revision_model },
        "microphone": { "auto_gain": settings.auto_gain, "noise_suppression": settings.noise_suppression },
        "limits": {
            "instructions_chars": INSTRUCTIONS_CHARS,
            "silence_seconds": [SILENCE_SECONDS.start(), SILENCE_SECONDS.end()],
            "interval_seconds": [INTERVAL_SECONDS.start(), INTERVAL_SECONDS.end()],
        },
        "models": choices,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(mode: TimingMode, silence: u32, interval: u32) -> String {
        serde_json::to_string(&FeedbackTiming {
            mode,
            silence_seconds: silence,
            interval_seconds: interval,
        })
        .unwrap()
    }

    #[test]
    fn ut_pap_710_timing_preferences_accept_ranges_and_refuse_the_rest() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: a 45-second interval, a 1-second or 31-second silence,
        // a fraction or an unknown mode is stored.
        for (silence, interval) in [(2, 60), (30, 300), (3, 120)] {
            for mode in [TimingMode::Silence, TimingMode::Interval] {
                assert!(
                    validate_preference(TIMING_KEY, Some(&timing(mode, silence, interval))).is_ok()
                );
            }
        }
        for (silence, interval, field) in [
            (1, 120, "silence_seconds"),
            (31, 120, "silence_seconds"),
            (3, 59, "interval_seconds"),
            (3, 301, "interval_seconds"),
        ] {
            let error = validate_preference(
                TIMING_KEY,
                Some(&timing(TimingMode::Interval, silence, interval)),
            )
            .unwrap_err();
            assert!(error.contains(field), "{error}");
        }
        for bad in [
            r#"{"mode":"turn","silence_seconds":3,"interval_seconds":120}"#,
            r#"{"mode":"silence","silence_seconds":2.5,"interval_seconds":120}"#,
            r#"{"silence_seconds":3,"interval_seconds":120}"#,
            r#"{"mode":"silence","silence_seconds":3,"interval_seconds":120,"extra":1}"#,
        ] {
            assert!(validate_preference(TIMING_KEY, Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn ut_pap_710_settings_default_and_keep_both_durations() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: switching mode loses the other duration, or a refused
        // change still writes part of itself.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let registry = ModelRegistry::configured(vec![], vec![]);
        let fresh = read(dir.path(), &store).unwrap();
        assert_eq!(fresh.model, None);
        assert_eq!(fresh.timing, FeedbackTiming::default());
        assert_eq!(fresh.timing.mode, TimingMode::Silence);
        assert_eq!(fresh.timing.silence_seconds, 3);
        assert_eq!(fresh.timing.interval_seconds, 120);

        let interval = FeedbackTiming {
            mode: TimingMode::Interval,
            silence_seconds: 5,
            interval_seconds: 90,
        };
        let saved = update(
            dir.path(),
            &store,
            &registry,
            SettingsPatch {
                diarization: None,
                instructions: None,
                revision_enabled: None,
                revision_model: None,
                auto_gain: None,
                noise_suppression: None,
                model: None,
                timing: Some(interval),
            },
        )
        .unwrap();
        assert_eq!(saved.timing, interval);
        let back = FeedbackTiming {
            mode: TimingMode::Silence,
            ..interval
        };
        let switched = update(
            dir.path(),
            &store,
            &registry,
            SettingsPatch {
                diarization: None,
                instructions: None,
                revision_enabled: None,
                revision_model: None,
                auto_gain: None,
                noise_suppression: None,
                model: None,
                timing: Some(back),
            },
        )
        .unwrap();
        assert_eq!(switched.timing.silence_seconds, 5);
        assert_eq!(switched.timing.interval_seconds, 90);

        let refused = update(
            dir.path(),
            &store,
            &registry,
            SettingsPatch {
                diarization: None,
                instructions: None,
                revision_enabled: None,
                revision_model: None,
                auto_gain: None,
                noise_suppression: None,
                model: Some(Some(FeedbackModel::with_model(
                    crate::model_selection::ModelRef::parse("xai/missing").unwrap(),
                ))),
                timing: Some(FeedbackTiming {
                    interval_seconds: 45,
                    ..back
                }),
            },
        );
        assert!(refused.is_err());
        assert_eq!(
            read(dir.path(), &store).unwrap().timing,
            back,
            "nothing of a refused change is stored"
        );
        assert_eq!(read(dir.path(), &store).unwrap().model, None);
        let unknown = update(
            dir.path(),
            &store,
            &registry,
            SettingsPatch {
                diarization: None,
                instructions: None,
                revision_enabled: None,
                revision_model: None,
                auto_gain: None,
                noise_suppression: None,
                model: Some(Some(FeedbackModel::with_model(
                    crate::model_selection::ModelRef::parse("xai/missing").unwrap(),
                ))),
                timing: None,
            },
        )
        .unwrap_err();
        assert!(unknown.contains("concrete model"), "{unknown}");
        let cleared = update(
            dir.path(),
            &store,
            &registry,
            SettingsPatch {
                diarization: None,
                instructions: None,
                revision_enabled: None,
                revision_model: None,
                auto_gain: None,
                noise_suppression: None,
                model: Some(None),
                timing: None,
            },
        )
        .unwrap();
        assert_eq!(cleared.model, None);
    }

    #[test]
    fn ut_pap_710_speaker_labels_default_is_on_and_boolean() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: a new installation starts without speaker labels,
        // a non-boolean value is stored, or the switch is not saved.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let registry = ModelRegistry::configured(vec![], vec![]);
        assert!(read(dir.path(), &store).unwrap().diarization);
        assert_eq!(
            snapshot(dir.path(), &store, &registry).unwrap()["diarization"],
            true
        );
        for bad in ["\"no\"", "1", "null", "{}"] {
            assert!(
                validate_preference(DIARIZATION_KEY, Some(bad)).is_err(),
                "{bad}"
            );
        }
        assert!(validate_preference(DIARIZATION_KEY, Some("false")).is_ok());
        let patch = SettingsPatch {
            diarization: Some(false),
            ..Default::default()
        };
        assert!(
            !update(dir.path(), &store, &registry, patch)
                .unwrap()
                .diarization
        );
        assert!(
            !read(dir.path(), &UiPreferenceStore::open(dir.path()))
                .unwrap()
                .diarization
        );
    }

    #[test]
    fn ut_pap_832_microphone_settings() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-832
        // COUNTEREXAMPLE: a switch turns on by default, one switch changes
        // the other, or an invalid stored value is accepted (issue #1369).
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let registry = ModelRegistry::configured(vec![], vec![]);
        let settings = read(dir.path(), &store).unwrap();
        assert!(!settings.auto_gain && !settings.noise_suppression);
        assert_eq!(
            snapshot(dir.path(), &store, &registry).unwrap()["microphone"],
            json!({ "auto_gain": false, "noise_suppression": false })
        );
        for key in [AUTO_GAIN_KEY, NOISE_SUPPRESSION_KEY] {
            for bad in ["\"yes\"", "1", "null", "{}"] {
                assert!(validate_preference(key, Some(bad)).is_err(), "{key} {bad}");
            }
            assert!(validate_preference(key, Some("true")).is_ok());
        }
        let gain = SettingsPatch {
            auto_gain: Some(true),
            ..Default::default()
        };
        let saved = update(dir.path(), &store, &registry, gain).unwrap();
        assert!(
            saved.auto_gain && !saved.noise_suppression,
            "only its own key"
        );
        let noise = SettingsPatch {
            noise_suppression: Some(true),
            ..Default::default()
        };
        let saved = update(dir.path(), &store, &registry, noise).unwrap();
        assert!(saved.auto_gain && saved.noise_suppression);
        assert_eq!(
            snapshot(dir.path(), &UiPreferenceStore::open(dir.path()), &registry).unwrap()
                ["microphone"],
            json!({ "auto_gain": true, "noise_suppression": true })
        );
        // A stored value that is not a boolean is never read as on.
        if store.set(AUTO_GAIN_KEY, Some("\"on\"".into())).is_ok() {
            assert!(read(dir.path(), &store).is_err());
        }
    }

    #[test]
    fn ut_pap_710_feedback_instructions_limit_default_and_blank() {
        // CONFORMANCE: REQ-PAP-364 / UT-PAP-710
        // COUNTEREXAMPLE: 1,001 characters are stored or silently shortened,
        // multi-byte letters count as bytes, or clearing leaves an empty prompt.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let registry = ModelRegistry::configured(vec![], vec![]);
        assert_eq!(read(dir.path(), &store).unwrap().instructions, None);
        let snap = snapshot(dir.path(), &store, &registry).unwrap();
        assert_eq!(snap["instructions"], DEFAULT_INSTRUCTIONS);
        assert_eq!(snap["default_instructions"], DEFAULT_INSTRUCTIONS);
        assert_eq!(snap["limits"]["instructions_chars"], 1000);

        let full = "ü".repeat(INSTRUCTIONS_CHARS);
        assert_eq!(instructions(&full).unwrap().as_deref(), Some(full.as_str()));
        let over = "ü".repeat(INSTRUCTIONS_CHARS + 1);
        assert!(instructions(&over).unwrap_err().contains("1000"));
        assert_eq!(instructions("  \n ").unwrap(), None);
        assert!(validate_preference(
            INSTRUCTIONS_KEY,
            Some(&serde_json::to_string(&over).unwrap())
        )
        .is_err());
        assert!(validate_preference(INSTRUCTIONS_KEY, Some("42")).is_err());

        let custom = "Point out every number that needs a source.";
        let patch = |text: &str| SettingsPatch {
            instructions: Some(text.into()),
            ..Default::default()
        };
        let saved = update(
            dir.path(),
            &store,
            &registry,
            patch(&format!("  {custom}\n")),
        )
        .unwrap();
        assert_eq!(saved.instructions.as_deref(), Some(custom));
        assert_eq!(
            snapshot(dir.path(), &store, &registry).unwrap()["instructions"],
            custom
        );
        assert!(update(dir.path(), &store, &registry, patch(&over)).is_err());
        assert_eq!(
            read(dir.path(), &store).unwrap().instructions.as_deref(),
            Some(custom),
            "nothing of a refused change is stored"
        );
        assert_eq!(
            update(dir.path(), &store, &registry, patch(""))
                .unwrap()
                .instructions,
            None
        );
        assert_eq!(
            snapshot(dir.path(), &store, &registry).unwrap()["instructions"],
            DEFAULT_INSTRUCTIONS
        );
    }

    #[tokio::test]
    async fn ut_pap_981_ambient_models_keep_only_offered_levels() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-981
        // COUNTEREXAMPLE: a feedback or revision level is lost, an unoffered
        // level is stored, or the Settings choices carry no levels.
        let f = crate::function_model::tests::fixture().await;
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        let chosen = |thinking: Option<&str>| FeedbackModel {
            model: crate::model_selection::ModelRef::parse("deepseek/d").unwrap(),
            route: None,
            thinking: thinking.map(str::to_owned),
        };
        let saved = update(
            dir.path(),
            &store,
            &f.models,
            SettingsPatch {
                model: Some(Some(chosen(Some("low")))),
                revision_model: Some(Some(chosen(Some("high")))),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(saved.model, Some(chosen(Some("low"))));
        assert_eq!(saved.revision_model, Some(chosen(Some("high"))));
        for (patch, key) in [
            (
                SettingsPatch {
                    model: Some(Some(chosen(Some("medium")))),
                    ..Default::default()
                },
                MODEL_KEY,
            ),
            (
                SettingsPatch {
                    revision_model: Some(Some(chosen(Some("medium")))),
                    ..Default::default()
                },
                REVISION_MODEL_KEY,
            ),
        ] {
            let error = update(dir.path(), &store, &f.models, patch).unwrap_err();
            assert_eq!(
                error,
                format!("{key}: choose a thinking level this model offers")
            );
        }
        let kept = read(dir.path(), &store).unwrap();
        assert_eq!(
            (kept.model, kept.revision_model),
            (Some(chosen(Some("low"))), Some(chosen(Some("high"))))
        );
        let ambient_disk: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(IDENTITY_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            ambient_disk["model"],
            json!({"model": "deepseek/d", "thinking": "low"})
        );
        let projected = snapshot(dir.path(), &store, &f.models).unwrap();
        let choice = |id: &str| {
            projected["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(
            choice("deepseek/d")["thinking"],
            json!({"levels": ["none", "low", "high", "max"]})
        );
        assert_eq!(
            choice("openai/gpt-5.6-sol")["thinking"],
            json!({"levels": ["low", "high"]})
        );
        assert_eq!(choice("ollama/o")["thinking"], Value::Null);
    }
}
