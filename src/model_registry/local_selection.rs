//! Persisted authorization for supported local models (REQ-PAP-353 / DET-PAP-346).
use super::{ModelEntry, ModelRegistry};
use std::{collections::BTreeSet, io::Write, path::PathBuf};

#[derive(Default)]
pub(super) struct LocalSelection {
    path: Option<PathBuf>,
    disabled: BTreeSet<String>,
}
fn native(entry: &ModelEntry) -> bool {
    matches!(entry.provider.as_str(), "mistralrs" | "prism")
}
impl ModelRegistry {
    pub fn with_local_preferences(self, path: PathBuf) -> Result<Self, String> {
        let disabled = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<BTreeSet<String>>(&bytes)
                .map_err(|e| format!("Cannot read local-model selection: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => return Err(format!("Cannot read local-model selection: {e}")),
        };
        *self.local_selection.write().expect("local selection lock") = LocalSelection {
            path: Some(path),
            disabled,
        };
        Ok(self)
    }
    pub(crate) fn local_enabled(&self, id: &str) -> bool {
        !self
            .local_selection
            .read()
            .expect("local selection lock")
            .disabled
            .contains(id)
    }
    pub(super) fn project_local(&self, entries: &mut [ModelEntry]) {
        let selection = self.local_selection.read().expect("local selection lock");
        for entry in entries.iter_mut().filter(|entry| native(entry)) {
            if selection.disabled.contains(&entry.id) {
                entry.client = None;
                entry.unavailable_reason = Some("This local model is disabled in Settings.".into());
            }
        }
    }
    pub(crate) fn set_local_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let _mutation = self.mutation.lock().expect("provider mutation lock");
        if !self
            .entries
            .read()
            .expect("model registry lock")
            .iter()
            .any(|e| e.id == id && native(e))
        {
            return Err("Choose a supported Papyrus local model.".into());
        }
        let mut selection = self.local_selection.write().expect("local selection lock");
        let mut candidate = selection.disabled.clone();
        if enabled {
            candidate.remove(id);
        } else {
            candidate.insert(id.to_owned());
        }
        if let Some(path) = &selection.path {
            let bytes = serde_json::to_vec(&candidate).map_err(|e| e.to_string())?;
            let mut nonce = [0_u8; 16];
            getrandom::fill(&mut nonce)
                .map_err(|error| format!("Cannot save local-model selection: {error}"))?;
            let temp = path.with_extension(format!("{}.tmp", u128::from_le_bytes(nonce)));
            let saved = (|| {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                std::fs::rename(&temp, path)
            })();
            if let Err(error) = saved {
                let _ = std::fs::remove_file(&temp);
                return Err(format!("Cannot save local-model selection: {error}"));
            }
        }
        selection.disabled = candidate;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn registry() -> ModelRegistry {
        ModelRegistry::fixed(
            ["mistralrs", "prism", "openai"]
                .into_iter()
                .enumerate()
                .map(|(i, provider)| ModelEntry {
                    id: format!("m{i}"),
                    label: format!("Model {i}"),
                    provider: provider.into(),
                    client: Some(std::sync::Arc::new(crate::llm::ScriptedClient::new(vec![]))),
                    unavailable_reason: None,
                    tool_loop: crate::config::ToolLoopConfig {
                        max_iterations: 60,
                        max_identical_calls: 4,
                        max_stale_reads: 8,
                        max_no_progress_writes: 5,
                        max_request_chars: 0,
                    },
                    file_upload: None,
                    web_search: false,
                    blurb: None,
                })
                .collect(),
        )
    }
    #[test]
    fn ut_pap_650_local_selection_persistence_and_admission() {
        // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
        // COUNTEREXAMPLE: disabled Bonsai still receives requests, prepares weights, or becomes enabled after relaunch.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selection.json");
        let asset = dir.path().join("downloaded-model.gguf");
        std::fs::write(&asset, b"existing model bytes").unwrap();
        let r = registry().with_local_preferences(path.clone()).unwrap();
        for id in ["m0", "m1"] {
            assert!(r.select(Some(id)).client.is_some());
            r.set_local_enabled(id, false).unwrap();
            assert!(!r.local_enabled(id));
            assert!(r.select(Some(id)).client.is_none());
            assert_eq!(r.select(Some(id)).id, id);
            assert_eq!(
                r.select(Some(id)).unavailable_reason.as_deref(),
                Some("This local model is disabled in Settings.")
            );
            assert_eq!(
                r.start_native_prepare(id).unwrap_err(),
                "This local model is disabled in Settings."
            );
        }
        assert!(r.select(Some("m2")).client.is_some());
        for id in ["m2", "missing"] {
            assert!(r.set_local_enabled(id, false).is_err());
        }
        let restored = registry().with_local_preferences(path.clone()).unwrap();
        assert!(!restored.local_enabled("m0"));
        assert!(!restored.local_enabled("m1"));
        restored.set_local_enabled("m1", true).unwrap();
        assert!(restored.select(Some("m1")).client.is_some());
        assert!(!restored.local_enabled("m0"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[\"m0\"]");
        assert_eq!(std::fs::read(&asset).unwrap(), b"existing model bytes");
        let interrupted_path = dir.path().join("interrupted.json");
        let interrupted = registry()
            .with_local_preferences(interrupted_path.clone())
            .unwrap();
        std::fs::create_dir(&interrupted_path).unwrap();
        assert!(interrupted.set_local_enabled("m0", false).is_err());
        assert!(interrupted.local_enabled("m0"));
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|e| e == "tmp")));

        std::fs::write(&path, b"{}").unwrap();
        assert!(registry().with_local_preferences(path).is_err());
        let failed = registry()
            .with_local_preferences(dir.path().join("missing/selection.json"))
            .unwrap();
        assert!(failed.set_local_enabled("m0", false).is_err());
        assert!(failed.local_enabled("m0"));
        assert!(failed.select(Some("m0")).client.is_some());
    }
}
