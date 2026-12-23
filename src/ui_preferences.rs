//! REQ-PAP-116 / DET-PAP-356 (issue #1063): interface preferences that the
//! page used to keep only in browser storage, which is per port. Held here,
//! they survive Papyrus starting on another loopback port.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

const FILE: &str = "ui-preferences.json";
const MAX_VALUE: usize = 262_144;
const MAX_TOTAL: usize = 4_194_304;
const GLOBAL_KEYS: [&str; 14] = [
    crate::ambient::settings::TIMING_KEY,
    crate::ambient::settings::DIARIZATION_KEY,
    crate::ambient::settings::INSTRUCTIONS_KEY,
    crate::ambient::settings::REVISION_ENABLED_KEY,
    crate::ambient::settings::AUTO_GAIN_KEY,
    crate::ambient::settings::NOISE_SUPPRESSION_KEY,
    "papyrus-hidden-model-providers",
    "papyrus-ollama-cloud-models",
    // REQ-PAP-366 / REQ-PAP-116 (issue #1185): the card library or the older list.
    "papyrus-library-workspace",
    // REQ-PAP-025 (issue #1361): the providers whose web search is off.
    crate::llm::web_search::PREFERENCE_KEY,
    // REQ-PAP-465 (issue #2335): per-provider cloud endpoint regions.
    crate::llm::endpoints::PREFERENCE_KEY,
    // REQ-PAP-474 (issue #2433): OpenAI active authentication method.
    crate::openai_oauth::PREFERENCE_AUTH_MODE,
    // REQ-PAP-388 (issue #1485): consent to web fonts in documents.
    crate::web_fonts::PREFERENCE_KEY,
    // REQ-PAP-164 / SYS-PAP-087 (issue #2159): active speech recognition model.
    crate::speech::MODEL_PREFERENCE_KEY,
];

/// Exactly the browser keys this store replaces; their scoping is unchanged.
pub(crate) fn admitted(key: &str) -> bool {
    if GLOBAL_KEYS.contains(&key) {
        return true;
    }
    key.strip_prefix("papyrus-workspace:").is_some_and(|id| {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

pub(crate) struct UiPreferenceStore {
    path: PathBuf,
    values: Mutex<Result<BTreeMap<String, String>, String>>,
}

impl UiPreferenceStore {
    pub(crate) fn open(root: &Path) -> Self {
        let path = root.join(FILE);
        let values = match crate::library_fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| format!("Interface preferences are invalid; repair {FILE}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(format!("Cannot read {FILE}: {e}")),
        };
        Self {
            path,
            values: Mutex::new(values),
        }
    }

    /// The directory holding the preferences; the web-font cache sits beside it.
    pub(crate) fn directory(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub(crate) fn all(&self) -> Result<BTreeMap<String, String>, String> {
        self.values.lock().expect("ui preferences").clone()
    }

    /// Store `Some(value)` or delete with `None`. Nothing is written when the
    /// change is refused; memory changes only after the file has.
    pub(crate) fn set(&self, key: &str, value: Option<String>) -> Result<(), String> {
        if !admitted(key) {
            return Err(format!("Unknown interface preference: {key}"));
        }
        if value.as_ref().is_some_and(|v| v.len() > MAX_VALUE) {
            return Err("Interface preference value is too large".into());
        }
        // REQ-PAP-364 / DET-PAP-358: ambient values are validated on every route.
        crate::ambient::settings::validate_preference(key, value.as_deref())?;
        if key == crate::llm::web_search::PREFERENCE_KEY {
            crate::llm::web_search::parse(value.as_deref())?;
        }
        if key == crate::llm::endpoints::PREFERENCE_KEY {
            crate::llm::endpoints::parse(value.as_deref())?;
        }
        if key == crate::openai_oauth::PREFERENCE_AUTH_MODE {
            crate::openai_oauth::OpenAiAuthMode::parse(value.as_deref())?;
        }
        if key == crate::web_fonts::PREFERENCE_KEY {
            crate::web_fonts::parse(value.as_deref())?;
        }
        if key == crate::speech::MODEL_PREFERENCE_KEY {
            crate::speech::parse_model_preference(value.as_deref())?;
        }
        let mut guard = self.values.lock().expect("ui preferences");
        let current = guard.as_ref().map_err(Clone::clone)?;
        let mut next = current.clone();
        match value {
            Some(value) => next.insert(key.to_owned(), value),
            None => next.remove(key),
        };
        let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_TOTAL {
            return Err("Interface preferences are too large".into());
        }
        crate::identities::atomic_write_owner_only(&self.path, &bytes)
            .map_err(|e| e.to_string())?;
        *guard = Ok(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_701_preference_store_admits_persists_and_refuses() {
        // CONFORMANCE: REQ-PAP-116 / UT-PAP-701
        // COUNTEREXAMPLE: an unknown key is stored, or a corrupt file is
        // silently replaced by an empty one.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        assert!(store.all().unwrap().is_empty());
        let workspace = "papyrus-workspace:Ab_09-fp";
        // Ambient keys hold validated JSON; UT-PAP-710 covers them.
        let plain = GLOBAL_KEYS.iter().copied().filter(|k| {
            !k.starts_with("ambient.")
                    && *k != crate::llm::web_search::PREFERENCE_KEY
                    && *k != crate::llm::endpoints::PREFERENCE_KEY
                    && *k != crate::openai_oauth::PREFERENCE_AUTH_MODE
                    // UT-PAP-913 covers the web-font consent value.
                    && *k != crate::web_fonts::PREFERENCE_KEY
                    // UT-PAP-701 below covers validated speech.model values.
                    && *k != crate::speech::MODEL_PREFERENCE_KEY
        });
        for key in plain.chain([workspace]) {
            store.set(key, Some(format!("value of {key}"))).unwrap();
        }
        let reopened = UiPreferenceStore::open(dir.path());
        assert_eq!(reopened.all().unwrap().len(), 4);
        // CONFORMANCE: REQ-PAP-366 / UT-PAP-737
        // COUNTEREXAMPLE: the library choice is refused, so it stays per port.
        assert_eq!(
            reopened
                .all()
                .unwrap()
                .get("papyrus-library-workspace")
                .map(String::as_str),
            Some("value of papyrus-library-workspace")
        );
        assert_eq!(
            reopened.all().unwrap()[workspace],
            format!("value of {workspace}")
        );
        reopened
            .set("papyrus-hidden-model-providers", None)
            .unwrap();
        assert!(!UiPreferenceStore::open(dir.path())
            .all()
            .unwrap()
            .contains_key("papyrus-hidden-model-providers"));

        let file = dir.path().join(FILE);
        let before = std::fs::read(&file).unwrap();
        for key in [
            "papyrus-mode",
            "papyrus-model",
            "ambient.feedback_model",
            "ambient.revision_model",
            "papyrus-workspace:",
            "papyrus-workspace:bad/id",
            &format!("papyrus-workspace:{}", "a".repeat(129)),
        ] {
            assert!(reopened.set(key, Some("x".into())).is_err(), "{key}");
        }
        assert!(reopened
            .set(
                "papyrus-hidden-model-providers",
                Some("x".repeat(MAX_VALUE + 1))
            )
            .is_err());
        for n in 0..16 {
            let key = format!("papyrus-workspace:fill{n}");
            if reopened.set(&key, Some("y".repeat(MAX_VALUE))).is_err() {
                break;
            }
        }
        let full = std::fs::read(&file).unwrap();
        assert!(full.len() <= MAX_TOTAL);
        assert!(reopened
            .set("papyrus-workspace:over", Some("z".repeat(MAX_VALUE)))
            .is_err());
        assert_eq!(std::fs::read(&file).unwrap(), full);
        assert_ne!(before, full);

        let corrupt = tempfile::tempdir().unwrap();
        std::fs::write(corrupt.path().join(FILE), b"{not json").unwrap();
        let broken = UiPreferenceStore::open(corrupt.path());
        assert!(broken.all().unwrap_err().contains(FILE));
        assert!(broken
            .set("papyrus-hidden-model-providers", Some("[]".into()))
            .is_err());
        assert_eq!(
            std::fs::read(corrupt.path().join(FILE)).unwrap(),
            b"{not json"
        );
        let directory = tempfile::tempdir().unwrap();
        std::fs::create_dir(directory.path().join(FILE)).unwrap();
        assert!(UiPreferenceStore::open(directory.path()).all().is_err());
    }

    #[test]
    fn ut_pap_701_speech_model_preference_validation() {
        // CONFORMANCE: REQ-PAP-164 / UT-PAP-701
        // COUNTEREXAMPLE: an unknown speech model name is persisted in speech.model, or valid voxtral/nemotron choices fail to persist.
        let dir = tempfile::tempdir().unwrap();
        let store = UiPreferenceStore::open(dir.path());
        store
            .set(crate::speech::MODEL_PREFERENCE_KEY, Some("nemotron".into()))
            .unwrap();
        assert_eq!(
            store
                .all()
                .unwrap()
                .get(crate::speech::MODEL_PREFERENCE_KEY)
                .map(String::as_str),
            Some("nemotron")
        );
        store
            .set(crate::speech::MODEL_PREFERENCE_KEY, Some("voxtral".into()))
            .unwrap();
        assert_eq!(
            store
                .all()
                .unwrap()
                .get(crate::speech::MODEL_PREFERENCE_KEY)
                .map(String::as_str),
            Some("voxtral")
        );
        assert!(store
            .set(crate::speech::MODEL_PREFERENCE_KEY, Some("parakeet".into()))
            .is_err());
        assert_eq!(
            store
                .all()
                .unwrap()
                .get(crate::speech::MODEL_PREFERENCE_KEY)
                .map(String::as_str),
            Some("voxtral")
        );
    }
}
