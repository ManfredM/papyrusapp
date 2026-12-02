//! GGUF chat pin for the llama.cpp engine (DET-PAP-216, REQ-PAP-233).
//!
//! Sibling of `docs/native-checkpoint.json`. Readiness is the pinned files at
//! their pinned sizes — the UQFF Gemma snapshot cannot satisfy this pin.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const SHIPPED_PIN: &str = include_str!("../../../../docs/llamacpp-checkpoint.json");
const MUSE_PIN: &str = include_str!("../../../../docs/muse-glimmer-checkpoint.json");
pub const PRISM_MODEL: &str = "prism-ml/Ternary-Bonsai-2-27B-gguf";
const PRISM_PIN: &str = include_str!("../../../../docs/prism-bonsai2-checkpoint.json");

const QWEN_PIN: &str = include_str!("../../../../docs/qwen38-27b-checkpoint.json");
const INKLING_PIN: &str = include_str!("../../../../docs/inkling2-mini-checkpoint.json");

const GEMMA_MODELS: &[&str] = &[
    "mistralrs-community/gemma-4-31B-it-UQFF",
    "ggml-org/gemma-4-31B-it-GGUF",
];
const MUSE_MODELS: &[&str] = &["meta-models/Muse-Glimmer-30B-GGUF"];
const QWEN_MODELS: &[&str] = &["ggml-org/Qwen3.8-27B-GGUF"];
const INKLING_MODELS: &[&str] = &["ggml-org/Inkling-2-Mini-GGUF"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedFile {
    pub name: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// DET-PAP-216 / issue #1676: how the helper starts this pin, when the
/// llama.cpp defaults (trained window, four slots) do not fit the model.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchProfile {
    pub parallel: u32,
    pub ubatch: u32,
    pub cache_type: String,
    pub min_context: u32,
    /// DET-PAP-216 / issue #1685: a larger micro-batch where memory allows.
    #[serde(default)]
    pub large_memory: Option<LargeMemory>,
}

/// DET-PAP-216 / issue #1685: `ubatch` replaces the profile's micro-batch on
/// computers with at least `min_bytes` of physical memory.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LargeMemory {
    pub min_bytes: u64,
    pub ubatch: u32,
}

/// DET-PAP-216 / DET-PAP-451 (issue #1810): on computers with at least
/// `min_bytes` of physical memory the helper starts with `parallel` slots that
/// each keep their own read, instead of the engine's default of four slots
/// in one shared memory, where using one slot costs the others their read.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeparateSlots {
    pub min_bytes: u64,
    pub parallel: u32,
}

/// Physical memory of this computer, in bytes (0 when unknown).
pub fn physical_memory_bytes() -> u64 {
    let Ok(mut system) = sysinfo::System::new() else {
        return 0;
    };
    system.refresh_memory();
    system.total_memory()
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GgufPin {
    pub schema: u32,
    pub repo: String,
    pub revision: String,
    pub files: Vec<PinnedFile>,
    pub total_bytes: u64,
    #[serde(default)]
    pub launch: Option<LaunchProfile>,
    /// Only for a pin without `launch`, whose profile sets its own slots.
    #[serde(default)]
    pub separate_slots: Option<SeparateSlots>,
    /// DET-PAP-216 (issue #1828): optional KV cache quantization (`f16`, `q8_0`,
    /// `q4_0`) for a pin without `launch`, emitted as `-fa on -ctk <t> -ctv <t>`.
    #[serde(default)]
    pub cache_type: Option<String>,
}

impl GgufPin {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let pin: GgufPin = serde_json::from_str(raw)
            .map_err(|error| format!("llama.cpp checkpoint pin is not valid JSON: {error}"))?;
        if pin.schema != 1 {
            return Err(format!(
                "llama.cpp checkpoint pin declares unsupported schema {}",
                pin.schema
            ));
        }
        if pin.repo.is_empty() || !pin.repo.contains('/') {
            return Err(format!(
                "llama.cpp checkpoint pin repo '{}' is not an owner/name id",
                pin.repo
            ));
        }
        if pin.revision.len() != 40
            || !pin
                .revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!(
                "llama.cpp checkpoint pin revision '{}' is not a full commit id",
                pin.revision
            ));
        }
        if pin.files.is_empty() {
            return Err("llama.cpp checkpoint pin declares no files".into());
        }
        for file in &pin.files {
            if file.sha256.as_ref().is_some_and(|digest| {
                digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) {
                return Err(format!("invalid SHA-256 for {}", file.name));
            }
            if file.name.is_empty() || file.name.contains('/') || file.name.contains('\\') {
                return Err(format!(
                    "llama.cpp checkpoint pin file name '{}' is not a plain file name",
                    file.name
                ));
            }
        }
        if let Some(launch) = &pin.launch {
            if launch.parallel == 0
                || launch.ubatch == 0
                || launch.min_context == 0
                || launch
                    .large_memory
                    .as_ref()
                    .is_some_and(|large| large.min_bytes == 0 || large.ubatch == 0)
            {
                return Err("llama.cpp checkpoint pin launch values must be positive".into());
            }
            if !["f16", "q8_0", "q4_0"].contains(&launch.cache_type.as_str()) {
                return Err(format!(
                    "llama.cpp checkpoint pin launch cache_type '{}' is not f16, q8_0 or q4_0",
                    launch.cache_type
                ));
            }
        }
        if let Some(slots) = &pin.separate_slots {
            if pin.launch.is_some() {
                return Err(
                    "llama.cpp checkpoint pin sets separate_slots beside a launch profile, which sets its own slots"
                        .into(),
                );
            }
            if slots.min_bytes == 0 || slots.parallel < 2 {
                return Err(
                    "llama.cpp checkpoint pin separate_slots needs a positive min_bytes and at least 2 slots"
                        .into(),
                );
            }
        }
        if let Some(cache_type) = &pin.cache_type {
            if pin.launch.is_some() {
                return Err(
                    "llama.cpp checkpoint pin sets cache_type beside a launch profile, which sets its own cache_type"
                        .into(),
                );
            }
            if !["f16", "q8_0", "q4_0"].contains(&cache_type.as_str()) {
                return Err(format!(
                    "llama.cpp checkpoint pin cache_type '{cache_type}' is not f16, q8_0 or q4_0"
                ));
            }
        }
        let sum: u64 = pin.files.iter().map(|file| file.bytes).sum();
        if sum != pin.total_bytes {
            return Err(format!(
                "llama.cpp checkpoint pin total_bytes {} disagrees with the sum of its files {}",
                pin.total_bytes, sum
            ));
        }
        Ok(pin)
    }

    pub fn shipped() -> Result<Self, String> {
        Self::parse(SHIPPED_PIN)
    }

    pub fn muse() -> Result<Self, String> {
        Self::parse(MUSE_PIN)
    }

    pub fn qwen() -> Result<Self, String> {
        Self::parse(QWEN_PIN)
    }

    pub fn inkling() -> Result<Self, String> {
        Self::parse(INKLING_PIN)
    }

    /// DET-PAP-215 / DET-PAP-216: helper arguments from the launch profile
    /// for this computer's memory; empty for a pin without one.
    pub fn launch_args(&self) -> Vec<String> {
        self.launch_args_for(physical_memory_bytes())
    }

    /// DET-PAP-216: the launch arguments for a computer with `physical_bytes`
    /// of memory; empty for a pin without a profile, slots or cache_type.
    pub fn launch_args_for(&self, physical_bytes: u64) -> Vec<String> {
        let Some(launch) = &self.launch else {
            // CONFORMANCE: REQ-PAP-426 / UT-PAP-1118
            let mut args = Vec::new();
            if let Some(slots) = &self.separate_slots {
                if physical_bytes >= slots.min_bytes {
                    args.extend(["-np".into(), slots.parallel.to_string()]);
                }
            }
            if let Some(cache_type) = &self.cache_type {
                args.extend([
                    "-fa".into(),
                    "on".into(),
                    "-ctk".into(),
                    cache_type.clone(),
                    "-ctv".into(),
                    cache_type.clone(),
                ]);
            }
            return args;
        };
        let ubatch = match &launch.large_memory {
            Some(large) if physical_bytes >= large.min_bytes => large.ubatch,
            _ => launch.ubatch,
        };
        vec![
            "-np".into(),
            launch.parallel.to_string(),
            "-ub".into(),
            ubatch.to_string(),
            "-ctk".into(),
            launch.cache_type.clone(),
            "-ctv".into(),
            launch.cache_type.clone(),
            "--fit-ctx".into(),
            launch.min_context.to_string(),
        ]
    }

    /// DET-PAP-216: the selected native model identity chooses the pin.
    pub fn for_model(model: &str) -> Result<Self, String> {
        if model == PRISM_MODEL {
            return Self::parse(PRISM_PIN);
        }
        if MUSE_MODELS.contains(&model) {
            return Self::muse();
        }
        if QWEN_MODELS.contains(&model) {
            return Self::qwen();
        }
        if INKLING_MODELS.contains(&model) {
            return Self::inkling();
        }
        if GEMMA_MODELS.contains(&model) {
            return Self::shipped();
        }
        Err(format!("no llama.cpp GGUF pin for model '{model}'"))
    }

    /// True when this identity has a GGUF pin and no UQFF counterpart.
    pub fn gguf_only(model: &str) -> bool {
        MUSE_MODELS.contains(&model)
            || QWEN_MODELS.contains(&model)
            || INKLING_MODELS.contains(&model)
    }

    pub fn hardware_guidance(&self) -> &'static str {
        if self.repo == PRISM_MODEL {
            "Weights and vision projector need about 7.8 GB of disk space. Runtime memory qualification is pending; allow additional memory for context, images and speech."
        } else if self.repo.contains("Inkling-2-Mini") {
            "Allow about 32 GB of available memory for this model, and about 47 GB to keep the longest documents in view, plus room for the speech model. 64 GB of unified memory is recommended."
        } else if self.repo.contains("Muse-Glimmer") || self.repo.contains("Qwen3.8") {
            "Allow about 24 GB of available memory for this model, plus room for the speech model."
        } else {
            "This is a separate download from the usual local model. Allow room for the speech model as well; 64 GB of unified memory is recommended."
        }
    }

    pub fn snapshot_dir(&self, hub_cache: &Path) -> PathBuf {
        hub_cache
            .join(format!("models--{}", self.repo.replace('/', "--")))
            .join("snapshots")
            .join(&self.revision)
    }

    /// Issue #996: residency from metadata and earlier verification only; `None`
    /// while a digest still has to be computed. Never reads a model file.
    pub fn resident_known(&self, hub_cache: &Path) -> Option<bool> {
        files_resident_known(&self.snapshot_dir(hub_cache), &self.files)
    }

    pub fn resident_snapshot(&self, hub_cache: &Path) -> Option<PathBuf> {
        let snapshot = self.snapshot_dir(hub_cache);
        files_resident(&snapshot, &self.files).then_some(snapshot)
    }

    pub fn text_gguf(&self, snapshot: &Path) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|file| {
                file.name.ends_with(".gguf")
                    && !file.name.contains("mmproj")
                    && !file.name.contains("draft")
                    && !file.name.contains("dflash")
                    && !file.name.contains("mtp")
            })
            .map(|file| snapshot.join(&file.name))
    }

    pub fn mmproj(&self, snapshot: &Path) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|file| file.name.contains("mmproj"))
            .map(|file| snapshot.join(&file.name))
    }

    /// DET-PAP-216 (issue #1833): optional DFlash block-diffusion drafter GGUF.
    pub fn dflash(&self, snapshot: &Path) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|file| file.name.ends_with(".gguf") && file.name.contains("dflash"))
            .map(|file| snapshot.join(&file.name))
    }
}

pub fn files_resident(snapshot: &Path, files: &[PinnedFile]) -> bool {
    !files.is_empty()
        && files
            .iter()
            .all(|file| file_matches(&snapshot.join(&file.name), file))
}

/// Issue #996: `files_resident` without reading any file: a missing or wrong-sized
/// file is `Some(false)`, every file verified earlier is `Some(true)`, and a
/// digest not computed yet is `None`.
pub fn files_resident_known(snapshot: &Path, files: &[PinnedFile]) -> Option<bool> {
    if files.is_empty() {
        return Some(false);
    }
    let mut known = Some(true);
    for file in files {
        match file_known(&snapshot.join(&file.name), file) {
            Some(false) => return Some(false),
            None => known = None,
            Some(true) => {}
        }
    }
    known
}

/// REQ-PAP-342 / DET-PAP-337: lengths alone cannot prove digest-bearing readiness.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}
fn file_stamp(path: &Path) -> Option<FileStamp> {
    let m = crate::library_fs::metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(FileStamp {
        len: m.len(),
        modified: m.modified().ok(),
        #[cfg(unix)]
        identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
    })
}

type Verified = std::collections::HashMap<PathBuf, (FileStamp, String)>;
fn verified() -> &'static std::sync::Mutex<Verified> {
    static VERIFIED: std::sync::OnceLock<std::sync::Mutex<Verified>> = std::sync::OnceLock::new();
    VERIFIED.get_or_init(Default::default)
}

/// Issue #996: what `file_matches` would answer, when that needs no digest.
fn file_known(path: &Path, file: &PinnedFile) -> Option<bool> {
    let Some(before) = file_stamp(path) else {
        return Some(false);
    };
    if before.len != file.bytes {
        return Some(false);
    }
    let Some(expected) = &file.sha256 else {
        return Some(true);
    };
    let Ok(key) = path.canonicalize() else {
        return Some(false);
    };
    verified()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .is_some_and(|(stamp, digest)| stamp == &before && digest == expected)
        .then_some(true)
}

pub fn file_matches(path: &Path, file: &PinnedFile) -> bool {
    if let Some(known) = file_known(path, file) {
        return known;
    }
    let Some(before) = file_stamp(path) else {
        return false;
    };
    let Some(expected) = &file.sha256 else {
        return true;
    };
    let cache = verified();
    let Ok(key) = path.canonicalize() else {
        return false;
    };
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let Ok(mut input) = crate::library_fs::File::open(path) else {
        return false;
    };
    let mut digest = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let Ok(n) = input.read(&mut buf) else {
            return false;
        };
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    if file_stamp(path).as_ref() != Some(&before) {
        return false;
    }
    if digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        != *expected
    {
        return false;
    }
    let mut verified = cache.lock().unwrap_or_else(|e| e.into_inner());
    if verified.len() >= 64 {
        verified.clear();
    }
    verified.insert(key, (before, expected.clone()));
    true
}

pub fn hub_cache_dir() -> PathBuf {
    crate::speech::hub_cache_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-305
    /// COUNTEREXAMPLE: a UQFF-only snapshot or a disagreeing total is treated as ready.
    #[test]
    fn ut_pap_233_pin_rejects_inconsistent_declaration() {
        let shipped = GgufPin::shipped().expect("shipped GGUF pin is valid");
        assert_eq!(shipped.schema, 1);
        assert!(shipped.repo.contains('/'));
        assert_eq!(shipped.revision.len(), 40);
        assert_eq!(
            shipped.files.iter().map(|f| f.bytes).sum::<u64>(),
            shipped.total_bytes
        );

        assert_eq!(shipped.repo, "ggml-org/gemma-4-31B-it-GGUF");
        assert_eq!(shipped.revision, "4fa4fdf38bee237b5c9e8a5b4e72cf39404c9dcc");
        assert!(
            shipped.files.iter().any(|file| file.name.ends_with(".gguf")
                && !file.name.contains("mmproj")
                && !file.name.contains("uqff")),
            "GGUF pin must name a text GGUF, not the UQFF cache"
        );

        let mut lying = serde_json::from_str::<serde_json::Value>(SHIPPED_PIN).unwrap();
        lying["total_bytes"] = serde_json::json!(1);
        let refusal = GgufPin::parse(&lying.to_string()).unwrap_err();
        assert!(refusal.contains("disagrees with the sum"), "{refusal}");

        let mut extra = serde_json::from_str::<serde_json::Value>(SHIPPED_PIN).unwrap();
        extra["uqff"] = serde_json::json!("afq4-0.uqff");
        let unknown = GgufPin::parse(&extra.to_string()).unwrap_err();
        assert!(
            unknown.contains("unknown") || unknown.contains("uqff"),
            "{unknown}"
        );
    }

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-306
    /// COUNTEREXAMPLE: selecting Muse returns the Gemma pin, or an unknown model silently downloads Gemma.
    #[test]
    fn ut_pap_306_catalog_resolves_gemma_and_muse_by_model() {
        let gemma = GgufPin::shipped().expect("Gemma GGUF pin");
        let muse = GgufPin::muse().expect("Muse Glimmer GGUF pin");
        assert_eq!(muse.schema, 1);
        assert_eq!(muse.repo, "meta-models/Muse-Glimmer-30B-GGUF");
        assert_eq!(muse.revision, "70bf1b61ac09f91b24d39038091b41c582bc5d7a");
        assert_eq!(muse.revision.len(), 40);
        assert_eq!(
            muse.files.iter().map(|file| file.bytes).sum::<u64>(),
            muse.total_bytes
        );
        assert_eq!(muse.total_bytes, 18_157_012_832);
        assert!(
            muse.files.iter().any(|file| {
                file.name == "Muse-Glimmer-30B-KQuant-17GB-Q4_K_M.gguf"
                    && file.bytes == 16_756_683_904
            }),
            "{muse:?}"
        );
        assert!(
            muse.files.iter().any(|file| {
                file.name == "mmproj-Muse-Glimmer-30B-Q4_K_M.gguf" && file.bytes == 1_400_328_928
            }),
            "{muse:?}"
        );
        assert!(
            muse.files
                .iter()
                .all(|file| !file.name.contains("dflash") && !file.name.contains("uqff")),
            "{muse:?}"
        );

        assert_eq!(
            GgufPin::for_model("mistralrs-community/gemma-4-31B-it-UQFF").unwrap(),
            gemma
        );
        assert_eq!(
            GgufPin::for_model("ggml-org/gemma-4-31B-it-GGUF").unwrap(),
            gemma
        );
        assert_eq!(
            GgufPin::for_model("meta-models/Muse-Glimmer-30B-GGUF").unwrap(),
            muse
        );
        // CONFORMANCE: REQ-PAP-233 / UT-PAP-306
        // COUNTEREXAMPLE: selecting Qwen returns the Gemma pin.
        let qwen = GgufPin::qwen().expect("Qwen 3.8 27B GGUF pin");
        assert_eq!(qwen.schema, 1);
        assert_eq!(qwen.repo, "ggml-org/Qwen3.8-27B-GGUF");
        assert_eq!(qwen.revision, "c1869413dece09109e55b7dcc2c77ef382b0d0bd");
        assert_eq!(qwen.total_bytes, 21_127_277_760);
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "Qwen3.8-27B-Q4_K_M.gguf" && file.bytes == 19_403_684_480
            }),
            "{qwen:?}"
        );
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "mmproj-Qwen3.8-27B-Q8_0.gguf" && file.bytes == 629_247_008
            }),
            "{qwen:?}"
        );
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "dflash-Qwen3.8-27B-Q4_0.gguf" && file.bytes == 1_094_346_272
            }),
            "{qwen:?}"
        );
        assert!(
            qwen.files
                .iter()
                .all(|file| !file.name.contains("mtp") && !file.name.contains("uqff")),
            "{qwen:?}"
        );
        assert_eq!(
            GgufPin::for_model("ggml-org/Qwen3.8-27B-GGUF").unwrap(),
            qwen
        );
        let unknown = GgufPin::for_model("acme/unknown").unwrap_err();
        assert!(unknown.contains("acme/unknown"), "{unknown}");
        assert!(!unknown.contains(&gemma.repo), "{unknown}");
        assert!(!unknown.contains(&muse.repo), "{unknown}");
        assert!(!unknown.contains(&qwen.repo), "{unknown}");

        assert!(!GgufPin::gguf_only(
            "mistralrs-community/gemma-4-31B-it-UQFF"
        ));
        assert!(GgufPin::gguf_only("meta-models/Muse-Glimmer-30B-GGUF"));
        assert!(GgufPin::gguf_only("ggml-org/Qwen3.8-27B-GGUF"));
        assert!(!GgufPin::gguf_only("acme/unknown"));

        let with_draft = GgufPin::parse(
            r#"{
              "schema": 1,
              "repo": "acme/tiny-gguf",
              "revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
              "files": [
                {"name": "dflash-tiny.gguf", "bytes": 8},
                {"name": "tiny.gguf", "bytes": 16}
              ],
              "total_bytes": 24
            }"#,
        )
        .unwrap();
        let snapshot = std::path::Path::new("/tmp");
        assert_eq!(
            with_draft.text_gguf(snapshot).unwrap(),
            snapshot.join("tiny.gguf")
        );
        assert_eq!(
            with_draft.dflash(snapshot).unwrap(),
            snapshot.join("dflash-tiny.gguf")
        );

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let alternatives = yaml["llm"]["alternatives"].as_sequence().expect("alts");
        let muse_yaml = alternatives
            .iter()
            .find(|entry| entry["model"].as_str() == Some("meta-models/Muse-Glimmer-30B-GGUF"))
            .expect("Muse Glimmer alternative");
        assert_eq!(muse_yaml["provider"].as_str(), Some("mistralrs"));
        assert_eq!(muse_yaml["label"].as_str(), Some("Muse Glimmer 30B"));
        assert!(muse_yaml.get("uqff").is_none(), "{muse_yaml:?}");
        let qwen_yaml = alternatives
            .iter()
            .find(|entry| entry["model"].as_str() == Some("ggml-org/Qwen3.8-27B-GGUF"))
            .expect("Qwen 3.8 27B alternative");
        assert_eq!(qwen_yaml["provider"].as_str(), Some("mistralrs"));
        assert_eq!(qwen_yaml["label"].as_str(), Some("Qwen 3.8 27B"));
        assert!(qwen_yaml.get("uqff").is_none(), "{qwen_yaml:?}");
    }

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-318
    /// COUNTEREXAMPLE: selecting Qwen returns the Gemma or Muse pin, omits
    /// dflash-Qwen3.8-27B-Q4_0.gguf, or text_gguf() picks the drafter.
    #[test]
    fn ut_pap_318_catalog_resolves_qwen_by_model() {
        let gemma = GgufPin::shipped().expect("Gemma GGUF pin");
        let muse = GgufPin::muse().expect("Muse Glimmer GGUF pin");
        let qwen = GgufPin::qwen().expect("Qwen 3.8 27B GGUF pin");
        assert_eq!(qwen.schema, 1);
        assert_eq!(qwen.repo, "ggml-org/Qwen3.8-27B-GGUF");
        assert_eq!(qwen.revision, "c1869413dece09109e55b7dcc2c77ef382b0d0bd");
        assert_eq!(qwen.revision.len(), 40);
        assert_eq!(
            qwen.files.iter().map(|file| file.bytes).sum::<u64>(),
            qwen.total_bytes
        );
        assert_eq!(qwen.total_bytes, 21_127_277_760);
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "Qwen3.8-27B-Q4_K_M.gguf" && file.bytes == 19_403_684_480
            }),
            "{qwen:?}"
        );
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "mmproj-Qwen3.8-27B-Q8_0.gguf" && file.bytes == 629_247_008
            }),
            "{qwen:?}"
        );
        // CONFORMANCE: REQ-PAP-233 / UT-PAP-318
        // COUNTEREXAMPLE: Qwen pin omits dflash-Qwen3.8-27B-Q4_0.gguf or text_gguf() picks it.
        assert!(
            qwen.files.iter().any(|file| {
                file.name == "dflash-Qwen3.8-27B-Q4_0.gguf" && file.bytes == 1_094_346_272
            }),
            "{qwen:?}"
        );
        assert_eq!(
            qwen.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Qwen3.8-27B-Q4_K_M.gguf")
        );
        assert_eq!(
            qwen.dflash(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/dflash-Qwen3.8-27B-Q4_0.gguf")
        );
        assert_eq!(gemma.dflash(Path::new("/cache")), None);
        assert_eq!(muse.dflash(Path::new("/cache")), None);
        assert!(
            qwen.files
                .iter()
                .all(|file| !file.name.contains("mtp") && !file.name.contains("uqff")),
            "{qwen:?}"
        );
        assert_eq!(
            GgufPin::for_model("ggml-org/Qwen3.8-27B-GGUF").unwrap(),
            qwen
        );
        assert_ne!(
            GgufPin::for_model("ggml-org/Qwen3.8-27B-GGUF").unwrap(),
            gemma
        );
        assert_ne!(
            GgufPin::for_model("ggml-org/Qwen3.8-27B-GGUF").unwrap(),
            muse
        );
        assert!(GgufPin::gguf_only("ggml-org/Qwen3.8-27B-GGUF"));
        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let qwen_yaml = yaml["llm"]["alternatives"]
            .as_sequence()
            .expect("alts")
            .iter()
            .find(|entry| entry["model"].as_str() == Some("ggml-org/Qwen3.8-27B-GGUF"))
            .expect("Qwen 3.8 27B alternative");
        assert_eq!(qwen_yaml["provider"].as_str(), Some("mistralrs"));
        assert_eq!(qwen_yaml["label"].as_str(), Some("Qwen 3.8 27B"));
        assert!(qwen_yaml.get("uqff").is_none(), "{qwen_yaml:?}");
    }
    /// CONFORMANCE: REQ-PAP-342 / UT-PAP-618
    /// COUNTEREXAMPLE: a same-length corrupt model, missing projector or replaced file is still ready through a stale hash cache.
    #[test]
    fn ut_pap_618_prism_digest_readiness() {
        use sha2::{Digest, Sha256};
        let pin = GgufPin::for_model(PRISM_MODEL).unwrap();
        assert_eq!(pin.schema, 1);
        assert_eq!(pin.repo, PRISM_MODEL);
        assert_eq!(pin.revision, "6ed5e12bf84b7a63069882c91dd9e9218647d17b");
        assert_eq!(pin.total_bytes, 7_835_415_904);
        assert_eq!(
            pin.files,
            vec![
                PinnedFile {
                    name: "Ternary-Bonsai-2-27B-PQ2_0.gguf".into(),
                    bytes: 7_206_168_928,
                    sha256: Some(
                        "3907dc1658db1f78a9826bf8d5bcb8dc65db0d466388937af57f2294fae62ec1".into()
                    )
                },
                PinnedFile {
                    name: "Ternary-Bonsai-2-27B-mmproj-Q8_0.gguf".into(),
                    bytes: 629_246_976,
                    sha256: Some(
                        "6807ede61d570bb86ba34b756a0fa109edc33668604de867c6ea6d8f1d631903".into()
                    )
                },
            ]
        );
        assert_eq!(
            pin.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Ternary-Bonsai-2-27B-PQ2_0.gguf")
        );
        assert_eq!(
            pin.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Ternary-Bonsai-2-27B-mmproj-Q8_0.gguf")
        );
        let tmp = tempfile::tempdir().unwrap();
        let hash = |b: &[u8]| {
            Sha256::digest(b)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let mut tiny = pin.clone();
        tiny.files = vec![
            PinnedFile {
                name: "model.gguf".into(),
                bytes: 4,
                sha256: Some(hash(b"good")),
            },
            PinnedFile {
                name: "mmproj.gguf".into(),
                bytes: 4,
                sha256: Some(hash(b"lens")),
            },
        ];
        tiny.total_bytes = 8;
        let dir = tiny.snapshot_dir(tmp.path());
        crate::library_fs::create_dir_all(&dir).unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("model.gguf"), b"good").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("wrong-mmproj.gguf"), b"lens").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("mmproj.gguf"), b"len").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("mmproj.gguf"), b"evil").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("mmproj.gguf"), b"lens").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), Some(dir.clone()));
        assert_eq!(tiny.resident_snapshot(tmp.path()), Some(dir.clone())); // cached
        crate::library_fs::write(dir.join("model.gguf"), b"evil").unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), None);
        crate::library_fs::write(dir.join("replacement"), b"good").unwrap();
        crate::library_fs::rename(dir.join("replacement"), dir.join("model.gguf")).unwrap();
        assert_eq!(tiny.resident_snapshot(tmp.path()), Some(dir.clone()));
        let mut stale = tiny.clone();
        stale.revision = "a".repeat(40);
        assert_eq!(stale.resident_snapshot(tmp.path()), None);
        for digest in ["", "f", &"G".repeat(64)] {
            let mut raw: serde_json::Value = serde_json::from_str(PRISM_PIN).unwrap();
            raw["files"][0]["sha256"] = serde_json::json!(digest);
            assert!(GgufPin::parse(&raw.to_string())
                .unwrap_err()
                .contains("invalid SHA-256"));
        }
        for old in [
            GgufPin::shipped().unwrap(),
            GgufPin::muse().unwrap(),
            GgufPin::qwen().unwrap(),
        ] {
            assert!(old.files.iter().all(|f| f.sha256.is_none()));
        }
    }

    /// CONFORMANCE: REQ-PAP-426 / UT-PAP-1118
    /// COUNTEREXAMPLE: a computer below the threshold gets the two-slot start,
    /// Gemma or Qwen loses `-fa on -ctk q8_0 -ctv q8_0`, or top-level
    /// `cache_type` / `separate_slots` may be set beside a launch profile.
    #[test]
    fn ut_pap_1118_separate_slots_where_memory_allows() {
        const GIB: u64 = 1024 * 1024 * 1024;
        for pin in [GgufPin::shipped().unwrap(), GgufPin::qwen().unwrap()] {
            assert_eq!(pin.launch, None, "{}", pin.repo);
            // CONFORMANCE: REQ-PAP-426 / UT-PAP-1118
            // COUNTEREXAMPLE: a 64 GiB Mac misses `-np 2` or a 32 GiB Mac gets `-np 2`.
            assert_eq!(
                pin.separate_slots,
                Some(SeparateSlots {
                    min_bytes: 64 * GIB,
                    parallel: 2
                }),
                "{}",
                pin.repo
            );
            assert_eq!(pin.cache_type.as_deref(), Some("q8_0"), "{}", pin.repo);
            for at_or_above in [64 * GIB, 96 * GIB, 128 * GIB] {
                assert_eq!(
                    pin.launch_args_for(at_or_above),
                    ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"],
                    "{}",
                    pin.repo
                );
            }
            for below in [0, 16 * GIB, 32 * GIB, 64 * GIB - 1] {
                assert_eq!(
                    pin.launch_args_for(below),
                    ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"],
                    "{} with {below} bytes keeps cache_type without -np 2",
                    pin.repo
                );
            }
        }
        // Inkling's profile sets its own slot; Muse and Bonsai are unchanged.
        let inkling = GgufPin::inkling().unwrap();
        assert_eq!(inkling.separate_slots, None);
        assert_eq!(inkling.cache_type, None);
        assert_eq!(inkling.launch_args_for(128 * GIB)[..2], ["-np", "1"]);
        for other in [GgufPin::muse().unwrap(), GgufPin::parse(PRISM_PIN).unwrap()] {
            assert_eq!(other.separate_slots, None, "{}", other.repo);
            assert_eq!(other.cache_type, None, "{}", other.repo);
            assert!(
                other.launch_args_for(128 * GIB).is_empty(),
                "{}",
                other.repo
            );
        }
        // Refused: beside a launch profile, fewer than two slots, no threshold, bad cache_type, unknown key.
        let with = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut pin: serde_json::Value = serde_json::from_str(SHIPPED_PIN).unwrap();
            edit(&mut pin);
            GgufPin::parse(&pin.to_string())
        };
        assert!(with(&|_| {}).is_ok());
        assert!(with(&|pin| pin["launch"] = serde_json::json!({"parallel": 1, "ubatch": 64, "cache_type": "q8_0", "min_context": 4096})).is_err());
        assert!(with(&|pin| pin["separate_slots"]["parallel"] = 1.into()).is_err());
        assert!(with(&|pin| pin["separate_slots"]["min_bytes"] = 0.into()).is_err());
        assert!(with(&|pin| pin["separate_slots"]["batch"] = 2.into()).is_err());
        assert!(with(&|pin| pin["cache_type"] = "q2_k".into()).is_err());
        assert!(with(&|pin| {
            pin.as_object_mut().unwrap().remove("separate_slots");
            pin.as_object_mut().unwrap().remove("cache_type");
        })
        .is_ok());
    }

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1012
    // COUNTEREXAMPLE: selecting Inkling returns the Gemma pin, or the Inkling
    // pin parses without its launch profile so the helper starts at four
    // slots on the 1M window and needs 155 GB.
    #[test]
    fn ut_pap_1012_catalog_resolves_inkling_with_launch_profile() {
        let inkling = GgufPin::inkling().expect("Inkling 2 Mini GGUF pin");
        assert_eq!(inkling.schema, 1);
        assert_eq!(inkling.repo, "ggml-org/Inkling-2-Mini-GGUF");
        assert_eq!(inkling.revision, "e8a2cecf0e78914f07cc27b9be711a9b2c7561d9");
        assert_eq!(
            inkling.files,
            vec![
                PinnedFile {
                    name: "Inkling-2-Mini-IQ4_NL.gguf".into(),
                    bytes: 17_627_940_768,
                    sha256: Some(
                        "cbdf3fa9dc50a4124977980f37da4f1fa764b0cfe800d275cd43d26ce2a81af4".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-Inkling-2-Mini-Q8_0.gguf".into(),
                    bytes: 345_910_944,
                    sha256: Some(
                        "233287272ec5ac39b4168677aba54a4c024f202410f5629fac1830e1059f8abb".into()
                    ),
                },
            ]
        );
        assert_eq!(inkling.total_bytes, 17_973_851_712);
        assert_eq!(
            inkling.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Inkling-2-Mini-IQ4_NL.gguf")
        );
        assert_eq!(
            inkling.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-Inkling-2-Mini-Q8_0.gguf")
        );
        assert_eq!(
            inkling.launch,
            Some(LaunchProfile {
                parallel: 1,
                ubatch: 64,
                cache_type: "q8_0".into(),
                min_context: 524_288,
                large_memory: Some(LargeMemory {
                    min_bytes: 103_079_215_104,
                    ubatch: 256,
                }),
            })
        );

        assert_eq!(
            GgufPin::for_model("ggml-org/Inkling-2-Mini-GGUF").unwrap(),
            inkling
        );
        assert!(GgufPin::gguf_only("ggml-org/Inkling-2-Mini-GGUF"));
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
        ] {
            let pin = GgufPin::for_model(other).unwrap();
            assert_ne!(pin, inkling, "{other}");
            assert_eq!(pin.launch, None, "{other} must keep the default start");
        }

        let raw: serde_json::Value = serde_json::from_str(INKLING_PIN).unwrap();
        let refuse = |field: &str, value: serde_json::Value| {
            let mut bad = raw.clone();
            bad["launch"][field] = value;
            GgufPin::parse(&bad.to_string()).unwrap_err()
        };
        assert!(refuse("ctx_size", serde_json::json!(4096)).contains("unknown field"));
        assert!(refuse("parallel", serde_json::json!(0)).contains("positive"));
        assert!(refuse("min_context", serde_json::json!(0)).contains("positive"));
        assert!(refuse("cache_type", serde_json::json!("q5_1")).contains("q5_1"));

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let entry = yaml["llm"]["alternatives"]
            .as_sequence()
            .expect("alts")
            .iter()
            .find(|entry| entry["model"].as_str() == Some("ggml-org/Inkling-2-Mini-GGUF"))
            .expect("Inkling 2 Mini alternative");
        assert_eq!(entry["label"].as_str(), Some("Inkling 2 Mini"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("e8a2cecf0e78914f07cc27b9be711a9b2c7561d9")
        );
        assert!(entry.get("uqff").is_none(), "{entry:?}");
        assert!(entry.get("context_window").is_none(), "{entry:?}");
        let mimes: Vec<&str> = entry["capabilities"]["file_upload"]["mime_types"]
            .as_sequence()
            .expect("image upload types")
            .iter()
            .filter_map(|mime| mime.as_str())
            .collect();
        assert_eq!(
            mimes,
            ["image/png", "image/jpeg", "image/webp", "image/gif"]
        );
        assert_eq!(
            entry["tool_loop"]["max_request_chars"].as_u64(),
            Some(1_500_000)
        );
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("ggml-org/Inkling-2-Mini-GGUF")
        }));
        assert_eq!(
            yaml["llm"]["model"].as_str(),
            Some("mistralrs-community/gemma-4-31B-it-UQFF"),
            "Gemma stays the default native entry"
        );
    }

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-791
    // COUNTEREXAMPLE: the model list reads a whole model file to answer, so a
    // cold start holds every request for as long as the digest takes (#996).
    #[test]
    fn ut_pap_791_residency_is_known_without_reading_a_file() {
        use sha2::{Digest, Sha256};
        let tmp = tempfile::tempdir().unwrap();
        let bytes = b"ut-pap-791 model bytes";
        let digest: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let file = |name: &str, sha256: Option<String>| PinnedFile {
            name: name.into(),
            bytes: bytes.len() as u64,
            sha256,
        };
        let pinned = vec![
            file("model.gguf", Some(digest.clone())),
            file("plain.gguf", None),
        ];
        assert_eq!(
            files_resident_known(tmp.path(), &pinned),
            Some(false),
            "missing"
        );
        std::fs::write(tmp.path().join("model.gguf"), bytes).unwrap();
        std::fs::write(tmp.path().join("plain.gguf"), bytes).unwrap();
        assert_eq!(
            files_resident_known(tmp.path(), &pinned),
            None,
            "digest not computed yet"
        );
        assert!(files_resident(tmp.path(), &pinned));
        assert_eq!(
            files_resident_known(tmp.path(), &pinned),
            Some(true),
            "verified once"
        );
        std::fs::write(tmp.path().join("plain.gguf"), b"short").unwrap();
        assert_eq!(
            files_resident_known(tmp.path(), &pinned),
            Some(false),
            "wrong size"
        );
        assert_eq!(files_resident_known(tmp.path(), &[]), Some(false));
    }
}
