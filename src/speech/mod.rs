//! The speech model lifecycle (SYS-PAP-088, issue #317).
//!
//! Everything between "a release pins a checkpoint" and "the microphone may
//! appear": the pin that declares what the dictation model is and what it
//! needs (DET-PAP-149), the ledger that remembers what Papyrus itself
//! downloaded so removal can never reach anything else (REQ-PAP-167), and
//! the one-pass background acquirer (DET-PAP-150). Readiness is filesystem
//! state, derived on demand — the REQ-PAP-063 rule the chat model already
//! follows.

pub mod acquire;
pub mod ledger;
pub mod listening;
pub mod pin;
pub mod voice;

use std::path::PathBuf;

use acquire::{SpeechPhase, SpeechStatus};

/// Global UI preference key selecting the active speech recognition model.
pub const MODEL_PREFERENCE_KEY: &str = "speech.model";

/// Supported speech-recognition model choices exposed under Settings -> AI defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechModelKind {
    #[default]
    Voxtral,
    Nemotron,
}

impl SpeechModelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Voxtral => "voxtral",
            Self::Nemotron => "nemotron",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "voxtral" => Ok(Self::Voxtral),
            "nemotron" => Ok(Self::Nemotron),
            _ => Err(format!(
                "unsupported speech model '{raw}'; expected 'voxtral' or 'nemotron'"
            )),
        }
    }
}

/// Whether NVIDIA Nemotron 3.5 ASR can run in this build and platform.
pub fn nemotron_supported() -> bool {
    cfg!(all(feature = "native-inference", target_os = "macos"))
}

/// Validate a stored or requested `speech.model` preference value (`None` resets to Voxtral).
pub fn parse_model_preference(value: Option<&str>) -> Result<SpeechModelKind, String> {
    match value {
        None => Ok(SpeechModelKind::Voxtral),
        Some(raw) => SpeechModelKind::parse(raw.trim()),
    }
}

/// Resolve the active speech model from persisted preferences, falling back to Voxtral
/// on platforms/builds where Nemotron is unsupported.
pub(crate) fn selected_model(prefs: &crate::ui_preferences::UiPreferenceStore) -> SpeechModelKind {
    let raw = prefs
        .all()
        .ok()
        .and_then(|map| map.get(MODEL_PREFERENCE_KEY).cloned());
    let parsed = parse_model_preference(raw.as_deref()).unwrap_or(SpeechModelKind::Voxtral);
    if parsed == SpeechModelKind::Nemotron && !nemotron_supported() {
        SpeechModelKind::Voxtral
    } else {
        parsed
    }
}

/// Machine-readable speech model catalogue returned alongside `/api/dictation` status.
pub fn available_models_payload() -> serde_json::Value {
    serde_json::json!([
        { "id": SpeechModelKind::Voxtral.as_str(), "supported": true },
        { "id": SpeechModelKind::Nemotron.as_str(), "supported": nemotron_supported() },
    ])
}

/// The readiness resource's exact shape (DET-PAP-151): the phase as one
/// token, the per-phase facts, and `can_dictate` — whether a session may
/// start right now, which is the one bit the microphone's visibility
/// follows. `engine_warm` is the speech resident's loaded mirror
/// (REQ-PAP-168 rev 2.129: a control that appears must work at a press),
/// so a servable-but-unloaded checkpoint reports `loading` — the models
/// surface's preparing-speech-input sentence — and never a microphone.
/// Every number is the pin's declaration flowing through the acquirer's
/// state; nothing here consults a repository id.
pub fn status_payload(status: &SpeechStatus, engine_warm: bool) -> serde_json::Value {
    let mut payload = match &status.phase {
        SpeechPhase::Off => serde_json::json!({ "state": "off" }),
        SpeechPhase::Preparing {
            done_bytes,
            total_bytes,
        } => serde_json::json!({
            "state": "preparing",
            "done_bytes": done_bytes,
            "total_bytes": total_bytes,
        }),
        SpeechPhase::Ready => serde_json::json!({ "state": "ready" }),
        SpeechPhase::NoRoom { needed, available } => serde_json::json!({
            "state": "no_room",
            "needed_bytes": needed,
            "available_bytes": available,
        }),
        SpeechPhase::Failed { fact } => serde_json::json!({
            "state": "failed",
            "fact": fact,
        }),
    };
    let can_dictate = engine_warm && status.serving.is_some();
    if !can_dictate && matches!(status.phase, SpeechPhase::Ready) {
        payload["state"] = serde_json::Value::String("loading".into());
    }
    payload["can_dictate"] = serde_json::Value::Bool(can_dictate);
    payload
}

/// The user's Hugging Face hub cache — the same resolution chain
/// `preparation()` uses for the chat model (src/api.rs, REQ-PAP-063):
/// `HUGGINGFACE_HUB_CACHE`, then `HF_HOME/hub`, then `~/.cache/huggingface/hub`.
pub fn hub_cache_dir() -> PathBuf {
    std::env::var_os("HUGGINGFACE_HUB_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HF_HOME").map(|home| PathBuf::from(home).join("hub")))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache/huggingface/hub"))
        })
        .unwrap_or_else(|| PathBuf::from("~/.cache/huggingface/hub"))
}

#[cfg(test)]
mod tests {
    use super::acquire::{ServingModel, SpeechPhase, SpeechStatus};
    use super::*;

    fn with_serving(phase: SpeechPhase, serving: bool) -> SpeechStatus {
        SpeechStatus {
            phase,
            serving: serving.then(|| ServingModel {
                repo: "acme/tiny-asr".into(),
                revision: "a".repeat(40),
                snapshot: PathBuf::from("/tmp/snapshot"),
            }),
        }
    }

    /// UT-PAP-193 (resource half): the payload carries exactly the
    /// per-state facts, `can_dictate` follows serving alone, and every
    /// number is the declaration flowing through — no repository-id
    /// comparison exists on this path.
    #[test]
    fn ut_pap_193_payload_reports_the_declaration_in_every_state() {
        // Off: one token, nothing else but the bit.
        let payload = status_payload(&with_serving(SpeechPhase::Off, false), false);
        assert_eq!(payload["state"], "off");
        assert_eq!(payload["can_dictate"], false);
        assert_eq!(payload.as_object().unwrap().len(), 2);

        // Preparing carries the progress pair — and only it.
        let payload = status_payload(
            &with_serving(
                SpeechPhase::Preparing {
                    done_bytes: 1234,
                    total_bytes: 8_874_374_435,
                },
                false,
            ),
            false,
        );
        assert_eq!(payload["state"], "preparing");
        assert_eq!(payload["done_bytes"], 1234);
        assert_eq!(payload["total_bytes"], 8_874_374_435u64);
        assert_eq!(payload.as_object().unwrap().len(), 4);

        // Ready with the engine warm: the token and the bit.
        let payload = status_payload(&with_serving(SpeechPhase::Ready, true), true);
        assert_eq!(payload["state"], "ready");
        assert_eq!(payload["can_dictate"], true);
        assert_eq!(payload.as_object().unwrap().len(), 2);

        // Ready on disk but NOT loaded: the state is loading, the microphone
        // bit is off — a control that appears must work at a press
        // (REQ-PAP-168 rev 2.129) — and the models surface says speech input
        // is being prepared.
        let payload = status_payload(&with_serving(SpeechPhase::Ready, true), false);
        assert_eq!(payload["state"], "loading");
        assert_eq!(payload["can_dictate"], false);

        // Warm alone is not enough either: nothing servable, no microphone.
        let payload = status_payload(&with_serving(SpeechPhase::Off, false), true);
        assert_eq!(payload["can_dictate"], false);

        // NoRoom carries the byte facts — and only them.
        let payload = status_payload(
            &with_serving(
                SpeechPhase::NoRoom {
                    needed: 11_021_916_163,
                    available: 4_500_000_000,
                },
                false,
            ),
            false,
        );
        assert_eq!(payload["state"], "no_room");
        assert_eq!(payload["needed_bytes"], 11_021_916_163u64);
        assert_eq!(payload["available_bytes"], 4_500_000_000u64);
        assert_eq!(payload.as_object().unwrap().len(), 4);

        // Failed carries the fact — and only it.
        let payload = status_payload(
            &with_serving(
                SpeechPhase::Failed {
                    fact: "the wire broke".into(),
                },
                false,
            ),
            false,
        );
        assert_eq!(payload["state"], "failed");
        assert_eq!(payload["fact"], "the wire broke");
        assert_eq!(payload.as_object().unwrap().len(), 3);

        // REQ-PAP-167's continuity, visible at the surface: a failed or
        // preparing update with a serving predecessor still says
        // `can_dictate` — the microphone never blinks during an update.
        // The loaded predecessor keeps the bit through an update fetch or a
        // failed update (REQ-PAP-167): serving present AND engine warm.
        let payload = status_payload(
            &with_serving(
                SpeechPhase::Preparing {
                    done_bytes: 0,
                    total_bytes: 100,
                },
                true,
            ),
            true,
        );
        assert_eq!(payload["can_dictate"], true);
        let payload = status_payload(
            &with_serving(
                SpeechPhase::Failed {
                    fact: "the wire broke".into(),
                },
                true,
            ),
            true,
        );
        assert_eq!(payload["can_dictate"], true);

        // Declared, not hardcoded (REQ-PAP-168), structurally: the numbers
        // above followed fabricated pins, and this module never compares a
        // repository id anywhere on the payload path.
        let source = include_str!("mod.rs");
        let payload_region = source
            .split("pub fn status_payload")
            .nth(1)
            .and_then(|after| after.split("#[cfg(test)]").next())
            .unwrap();
        assert!(
            !payload_region.contains("mistralai") && !payload_region.contains("gemma"),
            "the payload path must not special-case any repository id"
        );
    }

    #[test]
    fn ut_pap_193_speech_model_selection_and_available_models() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-193
        // COUNTEREXAMPLE: unknown model strings pass parse_model_preference or available_models drops Voxtral or Nemotron.
        assert_eq!(
            SpeechModelKind::parse("voxtral"),
            Ok(SpeechModelKind::Voxtral)
        );
        assert_eq!(
            SpeechModelKind::parse("nemotron"),
            Ok(SpeechModelKind::Nemotron)
        );
        assert!(SpeechModelKind::parse("canary").is_err());
        assert_eq!(parse_model_preference(None), Ok(SpeechModelKind::Voxtral));
        assert_eq!(
            parse_model_preference(Some("nemotron")),
            Ok(SpeechModelKind::Nemotron)
        );
        assert!(parse_model_preference(Some("")).is_err());

        let models = available_models_payload();
        let arr = models.as_array().expect("array of models");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], "voxtral");
        assert_eq!(arr[0]["supported"], true);
        assert_eq!(arr[1]["id"], "nemotron");
        assert_eq!(arr[1]["supported"], nemotron_supported());

        let dir = tempfile::tempdir().unwrap();
        let prefs = crate::ui_preferences::UiPreferenceStore::open(dir.path());
        assert_eq!(selected_model(&prefs), SpeechModelKind::Voxtral);
        prefs
            .set(MODEL_PREFERENCE_KEY, Some("nemotron".into()))
            .unwrap();
        let expected = if nemotron_supported() {
            SpeechModelKind::Nemotron
        } else {
            SpeechModelKind::Voxtral
        };
        assert_eq!(selected_model(&prefs), expected);
    }
}
