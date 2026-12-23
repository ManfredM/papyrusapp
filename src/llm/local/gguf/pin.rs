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
const MINICPM_V47_PIN: &str = include_str!("../../../../docs/minicpm-v-4-7-checkpoint.json");
const QWEN4_PIN: &str = include_str!("../../../../docs/qwen4-35b-checkpoint.json");
const QWEN4_UNCENSORED_PIN: &str =
    include_str!("../../../../docs/qwen4-35b-uncensored-checkpoint.json");
const MEDGEMMA2_PIN: &str = include_str!("../../../../docs/medgemma2-26b-checkpoint.json");
const MISTRAL5_NANO_PIN: &str = include_str!("../../../../docs/mistral5-nano-checkpoint.json");

const GEMMA_MODELS: &[&str] = &[
    "mistralrs-community/gemma-4-31B-it-UQFF",
    "ggml-org/gemma-4-31B-it-GGUF",
];
const MUSE_MODELS: &[&str] = &["meta-models/Muse-Glimmer-30B-GGUF"];
const QWEN_MODELS: &[&str] = &["ggml-org/Qwen3.8-27B-GGUF"];
const INKLING_MODELS: &[&str] = &["ggml-org/Inkling-2-Mini-GGUF"];
const MINICPM_V47_MODELS: &[&str] = &["openbmb/MiniCPM-V-4.7-35B-A3B-gguf"];
const QWEN4_MODELS: &[&str] = &["ggml-org/Qwen4-35B-A3B-GGUF"];
const QWEN4_UNCENSORED_MODELS: &[&str] = &["AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF"];
const MEDGEMMA2_MODELS: &[&str] = &["ggml-org/medgemma-2-26B-A4B-it-GGUF"];
const MISTRAL5_NANO_MODELS: &[&str] = &["ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedFile {
    pub name: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// DET-PAP-216 / issue #1676 / issue #2450: how the helper starts this pin,
/// when the llama.cpp defaults (trained window, four slots) do not fit the model.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchProfile {
    pub parallel: u32,
    pub ubatch: u32,
    #[serde(default)]
    pub batch: Option<u32>,
    #[serde(default)]
    pub flash_attn: bool,
    pub cache_type: String,
    #[serde(default)]
    pub min_context: Option<u32>,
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
                || launch.batch == Some(0)
                || launch.min_context == Some(0)
                || launch
                    .large_memory
                    .as_ref()
                    .is_some_and(|large| large.min_bytes == 0 || large.ubatch == 0)
            {
                return Err("llama.cpp checkpoint pin launch values must be positive".into());
            }
            if let Some(batch) = launch.batch {
                if batch < launch.ubatch
                    || launch
                        .large_memory
                        .as_ref()
                        .is_some_and(|large| batch < large.ubatch)
                {
                    return Err(
                        "llama.cpp checkpoint pin launch batch must be at least ubatch".into(),
                    );
                }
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

    pub fn minicpm_v47() -> Result<Self, String> {
        Self::parse(MINICPM_V47_PIN)
    }

    pub fn qwen4() -> Result<Self, String> {
        Self::parse(QWEN4_PIN)
    }

    pub fn qwen4_uncensored() -> Result<Self, String> {
        Self::parse(QWEN4_UNCENSORED_PIN)
    }

    pub fn medgemma2() -> Result<Self, String> {
        Self::parse(MEDGEMMA2_PIN)
    }

    pub fn mistral5_nano() -> Result<Self, String> {
        Self::parse(MISTRAL5_NANO_PIN)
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
        let mut args = vec![
            "-np".into(),
            launch.parallel.to_string(),
            "-ub".into(),
            ubatch.to_string(),
        ];
        if let Some(batch) = launch.batch {
            args.extend(["-b".into(), batch.to_string()]);
        }
        if launch.flash_attn {
            args.extend(["-fa".into(), "on".into()]);
        }
        args.extend([
            "-ctk".into(),
            launch.cache_type.clone(),
            "-ctv".into(),
            launch.cache_type.clone(),
        ]);
        if let Some(min_context) = launch.min_context {
            args.extend(["--fit-ctx".into(), min_context.to_string()]);
        }
        args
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
        if MINICPM_V47_MODELS.contains(&model) {
            return Self::minicpm_v47();
        }
        if QWEN4_MODELS.contains(&model) {
            return Self::qwen4();
        }
        if QWEN4_UNCENSORED_MODELS.contains(&model) {
            return Self::qwen4_uncensored();
        }
        if MEDGEMMA2_MODELS.contains(&model) {
            return Self::medgemma2();
        }
        if MISTRAL5_NANO_MODELS.contains(&model) {
            return Self::mistral5_nano();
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
            || MINICPM_V47_MODELS.contains(&model)
            || QWEN4_MODELS.contains(&model)
            || QWEN4_UNCENSORED_MODELS.contains(&model)
            || MEDGEMMA2_MODELS.contains(&model)
            || MISTRAL5_NANO_MODELS.contains(&model)
    }

    pub fn hardware_guidance(&self) -> &'static str {
        if self.repo == PRISM_MODEL {
            "Weights and vision projector need about 7.8 GB of disk space. Runtime memory qualification is pending; allow additional memory for context, images and speech."
        } else if self.repo.contains("Inkling-2-Mini") {
            "Allow about 32 GB of available memory for this model, and about 47 GB to keep the longest documents in view, plus room for the speech model. 64 GB of unified memory is recommended."
        } else if self.repo.contains("MiniCPM-V-4.7") {
            "Allow about 26 GB of available memory for this model, plus room for the speech model."
        } else if self.repo.contains("NemoChonk-Nano") {
            "Weights, vision projector, and MTP drafter need about 58.7 GB of disk space. Runtime memory qualification is pending; allow at least 64 GB of available memory plus room for context and the speech model, and 128 GB of unified memory is recommended."
        } else if self.repo.contains("Qwen4-35B-A3B-Uncensored") {
            "Weights and vision projector need about 39.5 GB of disk space (with the per-layer embedding table read lazily from disk). Runtime memory qualification is pending; allow at least 32 GB of available memory plus room for the speech model, and 64 GB of unified memory is recommended."
        } else if self.repo.contains("Qwen4-35B") {
            "Weights and vision projector need about 33.5 GB of disk space (with the n-gram table read lazily from disk). Runtime memory qualification is pending; allow at least 32 GB of available memory plus room for the speech model, and 64 GB of unified memory is recommended."
        } else if self.repo.contains("Muse-Glimmer")
            || self.repo.contains("Qwen3.8")
            || self.repo.contains("medgemma-2-26B")
        {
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

    /// DET-PAP-216 (issue #2450): optional Multi-Token Prediction (MTP) drafter GGUF.
    pub fn mtp(&self, snapshot: &Path) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|file| file.name.ends_with(".gguf") && file.name.contains("mtp"))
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
            // COUNTEREXAMPLE: a 96 GiB Mac misses `-np 2` or a 64 GiB Mac gets `-np 2`.
            assert_eq!(
                pin.separate_slots,
                Some(SeparateSlots {
                    min_bytes: 96 * GIB,
                    parallel: 2
                }),
                "{}",
                pin.repo
            );
            assert_eq!(pin.cache_type.as_deref(), Some("q8_0"), "{}", pin.repo);
            for at_or_above in [96 * GIB, 128 * GIB] {
                assert_eq!(
                    pin.launch_args_for(at_or_above),
                    ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"],
                    "{}",
                    pin.repo
                );
            }
            for below in [0, 16 * GIB, 32 * GIB, 64 * GIB, 96 * GIB - 1] {
                assert_eq!(
                    pin.launch_args_for(below),
                    ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"],
                    "{} with {below} bytes keeps cache_type without -np 2",
                    pin.repo
                );
            }
        }
        // Inkling's profile sets its own slot; Muse enables q8_0 KV cache without separate_slots; Bonsai stays empty.
        let inkling = GgufPin::inkling().unwrap();
        assert_eq!(inkling.separate_slots, None);
        assert_eq!(inkling.cache_type, None);
        assert_eq!(inkling.launch_args_for(128 * GIB)[..2], ["-np", "1"]);
        let muse = GgufPin::muse().unwrap();
        assert_eq!(muse.separate_slots, None, "{}", muse.repo);
        assert_eq!(muse.cache_type.as_deref(), Some("q8_0"), "{}", muse.repo);
        assert_eq!(
            muse.launch_args_for(128 * GIB),
            ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"],
            "{}",
            muse.repo
        );
        let prism = GgufPin::parse(PRISM_PIN).unwrap();
        assert_eq!(prism.separate_slots, None, "{}", prism.repo);
        assert_eq!(prism.cache_type, None, "{}", prism.repo);
        assert!(
            prism.launch_args_for(128 * GIB).is_empty(),
            "{}",
            prism.repo
        );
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
                batch: None,
                flash_attn: false,
                cache_type: "q8_0".into(),
                min_context: Some(524_288),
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
        assert_eq!(entry["tool_loop"]["max_request_chars"].as_u64(), Some(0));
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

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1175
    // COUNTEREXAMPLE: selecting MedGemma 2 26B A4B returns the Gemma pin, omits
    // q8_0 KV cache / 64 GiB separate slots, or drops the thinking vocabulary.
    #[test]
    fn ut_pap_1175_catalog_resolves_medgemma2_26b_pin() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let medgemma = GgufPin::medgemma2().expect("MedGemma 2 26B A4B GGUF pin");
        assert_eq!(medgemma.schema, 1);
        assert_eq!(medgemma.repo, "ggml-org/medgemma-2-26B-A4B-it-GGUF");
        assert_eq!(
            medgemma.revision,
            "45b0d6b03715c0b5616e54c66ea91f3aa46830ee"
        );
        assert_eq!(
            medgemma.files,
            vec![
                PinnedFile {
                    name: "medgemma-2-26B-A4B-it-Q4_K_M.gguf".into(),
                    bytes: 17_545_884_832,
                    sha256: Some(
                        "ea0cc30939ea64910a74dcf191fcde9fb4ce84c352d907a05e9f1b95ec7cd17d".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-medgemma-2-26B-A4B-it-Q8_0.gguf".into(),
                    bytes: 806_408_256,
                    sha256: Some(
                        "251a354550621f4f24eda36fdc5dea35f9fd475f8bfde35433228d6d5fc3e592".into()
                    ),
                },
            ]
        );
        assert_eq!(medgemma.total_bytes, 18_352_293_088);
        assert_eq!(
            medgemma.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/medgemma-2-26B-A4B-it-Q4_K_M.gguf")
        );
        assert_eq!(
            medgemma.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-medgemma-2-26B-A4B-it-Q8_0.gguf")
        );
        assert_eq!(medgemma.launch, None);
        assert_eq!(
            medgemma.separate_slots,
            Some(SeparateSlots {
                min_bytes: 96 * GIB,
                parallel: 2
            })
        );
        assert_eq!(medgemma.cache_type.as_deref(), Some("q8_0"));
        assert_eq!(
            medgemma.launch_args_for(96 * GIB),
            ["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );
        assert_eq!(
            medgemma.launch_args_for(64 * GIB),
            ["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );

        assert_eq!(
            GgufPin::for_model("ggml-org/medgemma-2-26B-A4B-it-GGUF").unwrap(),
            medgemma
        );
        assert!(GgufPin::gguf_only("ggml-org/medgemma-2-26B-A4B-it-GGUF"));
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
            "ggml-org/Inkling-2-Mini-GGUF",
        ] {
            let pin = GgufPin::for_model(other).unwrap();
            assert_ne!(pin, medgemma, "{other}");
        }
        assert_eq!(
            crate::llm::LlamaCppClient::thinking_vocabulary("ggml-org/medgemma-2-26B-A4B-it-GGUF"),
            Some(&crate::llm::thinking::LOCAL)
        );

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let entry = yaml["llm"]["alternatives"]
            .as_sequence()
            .expect("alts")
            .iter()
            .find(|entry| entry["model"].as_str() == Some("ggml-org/medgemma-2-26B-A4B-it-GGUF"))
            .expect("MedGemma 2 26B A4B alternative");
        assert_eq!(entry["label"].as_str(), Some("MedGemma 2 26B A4B"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("45b0d6b03715c0b5616e54c66ea91f3aa46830ee")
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
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("ggml-org/medgemma-2-26B-A4B-it-GGUF")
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

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1174
    // COUNTEREXAMPLE: selecting MiniCPM-V 4.7 returns the Gemma pin, omits separate_slots
    // or cache_type, or drops the llm.shipped ledger row.
    #[test]
    fn ut_pap_1174_catalog_resolves_minicpm_v47() {
        let minicpm = GgufPin::minicpm_v47().expect("MiniCPM-V 4.7 35B-A3B GGUF pin");
        assert_eq!(minicpm.schema, 1);
        assert_eq!(minicpm.repo, "openbmb/MiniCPM-V-4.7-35B-A3B-gguf");
        assert_eq!(minicpm.revision, "adc779c0f3c4936016d7124395ccf260ec696567");
        assert_eq!(
            minicpm.files,
            vec![
                PinnedFile {
                    name: "MiniCPM-V-4_7-35B-A3B-Q4_K_M.gguf".into(),
                    bytes: 21_166_255_008,
                    sha256: Some(
                        "9ecf91e814d7e9adc64325b1b65f8628a9b1bb8da4f61a92869ca7489bfd888e".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-model-f16.gguf".into(),
                    bytes: 1_119_575_840,
                    sha256: Some(
                        "bff3b688e14c300eca273092c37c50a0ddfcc2054e079af1a0480edeed5d20f1".into()
                    ),
                },
            ]
        );
        assert_eq!(minicpm.total_bytes, 22_285_830_848);
        assert_eq!(minicpm.launch, None);
        assert_eq!(
            minicpm.separate_slots,
            Some(SeparateSlots {
                min_bytes: 103_079_215_104,
                parallel: 2,
            })
        );
        assert_eq!(minicpm.cache_type.as_deref(), Some("q8_0"));
        assert_eq!(
            minicpm.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/MiniCPM-V-4_7-35B-A3B-Q4_K_M.gguf")
        );
        assert_eq!(
            minicpm.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-model-f16.gguf")
        );
        assert_eq!(minicpm.dflash(Path::new("/cache")), None);
        assert_eq!(
            minicpm.launch_args_for(64_u64 * 1024 * 1024 * 1024),
            vec!["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );
        assert_eq!(
            minicpm.launch_args_for(96_u64 * 1024 * 1024 * 1024),
            vec!["-np", "2", "-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );

        assert_eq!(
            GgufPin::for_model("openbmb/MiniCPM-V-4.7-35B-A3B-gguf").unwrap(),
            minicpm
        );
        assert!(GgufPin::gguf_only("openbmb/MiniCPM-V-4.7-35B-A3B-gguf"));
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
            "ggml-org/Inkling-2-Mini-GGUF",
        ] {
            assert_ne!(GgufPin::for_model(other).unwrap(), minicpm, "{other}");
        }

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let entry = yaml["llm"]["alternatives"]
            .as_sequence()
            .expect("alts")
            .iter()
            .find(|entry| entry["model"].as_str() == Some("openbmb/MiniCPM-V-4.7-35B-A3B-gguf"))
            .expect("MiniCPM-V 4.7 35B-A3B alternative");
        assert_eq!(entry["label"].as_str(), Some("MiniCPM-V 4.7 35B-A3B"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("adc779c0f3c4936016d7124395ccf260ec696567")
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
        assert_eq!(entry["tool_loop"]["max_request_chars"].as_u64(), Some(0));
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("openbmb/MiniCPM-V-4.7-35B-A3B-gguf")
        }));
        assert_eq!(
            yaml["llm"]["model"].as_str(),
            Some("mistralrs-community/gemma-4-31B-it-UQFF"),
            "Gemma stays the default native entry"
        );
    }

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1184
    // COUNTEREXAMPLE: selecting Qwen 4 35B returns the Gemma or Qwen 3.8 pin,
    // text_gguf picks a later shard or projector, or llm.shipped drops the row.
    #[test]
    fn ut_pap_1184_catalog_resolves_qwen4_35b() {
        let qwen4 = GgufPin::qwen4().expect("Qwen 4 35B GGUF pin");
        assert_eq!(qwen4.schema, 1);
        assert_eq!(qwen4.repo, "ggml-org/Qwen4-35B-A3B-GGUF");
        assert_eq!(qwen4.revision, "d41263c4956a3c8eaec6b6f3b7139b0f82fb7f2e");
        assert_eq!(
            qwen4.files,
            vec![
                PinnedFile {
                    name: "Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf".into(),
                    bytes: 10_948_032,
                    sha256: Some(
                        "3541f3a49fa532033534566924d059f408365636fb0bb7e43743e3a1868e972c".into()
                    ),
                },
                PinnedFile {
                    name: "Qwen4-35B-A3B-Q4_K_M-00002-of-00003.gguf".into(),
                    bytes: 27_989_660_224,
                    sha256: Some(
                        "5adee87dac6970b651dae0221d822f8ffbe99f3dbd49b9f654c750ae091a0634".into()
                    ),
                },
                PinnedFile {
                    name: "Qwen4-35B-A3B-Q4_K_M-00003-of-00003.gguf".into(),
                    bytes: 4_897_230_240,
                    sha256: Some(
                        "70d8ede707bb6c36bdd91c3d728b76378e61a991177cdcc7b65bee70dde5f5e7".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-Qwen4-35B-A3B-Q8_0.gguf".into(),
                    bytes: 614_194_208,
                    sha256: Some(
                        "a9a7a9f782a7865bf7df063814d0c7914d4c726979c397f9bcad7bd8a79cc491".into()
                    ),
                },
            ]
        );
        assert_eq!(qwen4.total_bytes, 33_512_032_704);
        assert_eq!(qwen4.launch, None);
        assert_eq!(qwen4.separate_slots, None);
        assert_eq!(qwen4.cache_type.as_deref(), Some("q8_0"));
        assert_eq!(
            qwen4.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf")
        );
        assert_eq!(
            qwen4.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-Qwen4-35B-A3B-Q8_0.gguf")
        );
        assert_eq!(qwen4.dflash(Path::new("/cache")), None);
        assert_eq!(
            qwen4.launch_args_for(64_u64 * 1024 * 1024 * 1024),
            vec!["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );

        assert_eq!(
            GgufPin::for_model("ggml-org/Qwen4-35B-A3B-GGUF").unwrap(),
            qwen4
        );
        assert!(GgufPin::gguf_only("ggml-org/Qwen4-35B-A3B-GGUF"));
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
            "ggml-org/Inkling-2-Mini-GGUF",
            "openbmb/MiniCPM-V-4.7-35B-A3B-gguf",
        ] {
            assert_ne!(GgufPin::for_model(other).unwrap(), qwen4, "{other}");
        }

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let alts = yaml["llm"]["alternatives"].as_sequence().expect("alts");
        let qwen4_pos = alts
            .iter()
            .position(|entry| entry["model"].as_str() == Some("ggml-org/Qwen4-35B-A3B-GGUF"))
            .expect("Qwen 4 35B alternative");
        let qwen38_pos = alts
            .iter()
            .position(|entry| entry["model"].as_str() == Some("ggml-org/Qwen3.8-27B-GGUF"))
            .expect("Qwen 3.8 27B alternative");
        assert!(qwen4_pos < qwen38_pos, "Qwen 4 35B precedes Qwen 3.8 27B");
        let entry = &alts[qwen4_pos];
        assert_eq!(entry["label"].as_str(), Some("Qwen 4 35B"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("d41263c4956a3c8eaec6b6f3b7139b0f82fb7f2e")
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
        assert_eq!(entry["tool_loop"]["max_request_chars"].as_u64(), Some(0));
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("ggml-org/Qwen4-35B-A3B-GGUF")
        }));
        assert_eq!(
            yaml["llm"]["model"].as_str(),
            Some("mistralrs-community/gemma-4-31B-it-UQFF"),
            "Gemma stays the default native entry"
        );
    }

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1185
    // COUNTEREXAMPLE: selecting Qwen 4 35B Uncensored returns the Gemma or standard
    // Qwen 4 35B pin, hardware_guidance falls through to 33.5 GB, or llm.shipped drops the row.
    #[test]
    fn ut_pap_1185_catalog_resolves_qwen4_35b_uncensored() {
        let qwen4_u = GgufPin::qwen4_uncensored().expect("Qwen 4 35B Uncensored GGUF pin");
        assert_eq!(qwen4_u.schema, 1);
        assert_eq!(qwen4_u.repo, "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF");
        assert_eq!(qwen4_u.revision, "cad1f6be6a0dfaf5fa1fbdd47b2f7a18dd547681");
        assert_eq!(
            qwen4_u.files,
            vec![
                PinnedFile {
                    name: "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M.gguf".into(),
                    bytes: 38_576_714_016,
                    sha256: Some(
                        "3081f7e216cc65e1d07073a7df90917a175cc1d36a00b6f2aac5676d2d3ec683".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-Qwen4-35B-A3B-F16.gguf".into(),
                    bytes: 899_283_104,
                    sha256: Some(
                        "2cbab98319622627295d8bc182e79e504e5417c868633119fe1c0037561f1855".into()
                    ),
                },
            ]
        );
        assert_eq!(qwen4_u.total_bytes, 39_475_997_120);
        assert_eq!(qwen4_u.launch, None);
        assert_eq!(qwen4_u.separate_slots, None);
        assert_eq!(qwen4_u.cache_type.as_deref(), Some("q8_0"));
        assert_eq!(
            qwen4_u.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/Qwen4-35B-A3B-Uncensored-AD-Q4_K_M.gguf")
        );
        assert_eq!(
            qwen4_u.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-Qwen4-35B-A3B-F16.gguf")
        );
        assert_eq!(qwen4_u.dflash(Path::new("/cache")), None);
        assert_eq!(
            qwen4_u.launch_args_for(64_u64 * 1024 * 1024 * 1024),
            vec!["-fa", "on", "-ctk", "q8_0", "-ctv", "q8_0"]
        );
        assert!(
            qwen4_u.hardware_guidance().contains("39.5 GB"),
            "{}",
            qwen4_u.hardware_guidance()
        );
        assert!(
            GgufPin::qwen4()
                .unwrap()
                .hardware_guidance()
                .contains("33.5 GB"),
            "standard Qwen 4 guidance must remain 33.5 GB"
        );

        assert_eq!(
            GgufPin::for_model("AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF").unwrap(),
            qwen4_u
        );
        assert!(GgufPin::gguf_only(
            "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF"
        ));
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
            "ggml-org/Inkling-2-Mini-GGUF",
            "openbmb/MiniCPM-V-4.7-35B-A3B-gguf",
            "ggml-org/Qwen4-35B-A3B-GGUF",
        ] {
            assert_ne!(GgufPin::for_model(other).unwrap(), qwen4_u, "{other}");
        }

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let alts = yaml["llm"]["alternatives"].as_sequence().expect("alts");
        let qwen4_pos = alts
            .iter()
            .position(|entry| entry["model"].as_str() == Some("ggml-org/Qwen4-35B-A3B-GGUF"))
            .expect("Qwen 4 35B alternative");
        let uncensored_pos = alts
            .iter()
            .position(|entry| {
                entry["model"].as_str() == Some("AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF")
            })
            .expect("Qwen 4 35B Uncensored alternative");
        let qwen38_pos = alts
            .iter()
            .position(|entry| entry["model"].as_str() == Some("ggml-org/Qwen3.8-27B-GGUF"))
            .expect("Qwen 3.8 27B alternative");
        assert!(
            qwen4_pos < uncensored_pos && uncensored_pos < qwen38_pos,
            "Qwen 4 35B Uncensored sits after Qwen 4 35B and before Qwen 3.8 27B"
        );
        let entry = &alts[uncensored_pos];
        assert_eq!(entry["label"].as_str(), Some("Qwen 4 35B Uncensored"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("cad1f6be6a0dfaf5fa1fbdd47b2f7a18dd547681")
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
        assert_eq!(entry["tool_loop"]["max_request_chars"].as_u64(), Some(0));
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF")
        }));
        assert_eq!(
            yaml["llm"]["model"].as_str(),
            Some("mistralrs-community/gemma-4-31B-it-UQFF"),
            "Gemma stays the default native entry"
        );
    }

    // CONFORMANCE: REQ-PAP-233 / UT-PAP-1281
    // COUNTEREXAMPLE: selecting Mistral 5 Nano returns another model's pin,
    // text_gguf picks the projector or MTP drafter, mtp() omits the drafter,
    // launch drops -np 1 -ub 2048 -b 4096 -fa on -ctk q8_0 -ctv q8_0, invalid
    // batch parses, hardware_guidance falls through or reports stale 55.2 GB,
    // thinking vocabulary is advertised prematurely, or llm.shipped drops the row.
    #[test]
    fn ut_pap_1281_catalog_resolves_mistral5_nano() {
        let nano = GgufPin::mistral5_nano().expect("Mistral 5 Nano GGUF pin");
        assert_eq!(nano.schema, 1);
        assert_eq!(nano.repo, "ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF");
        assert_eq!(nano.revision, "f3fb9c7ea5b4f026692ac12c81666e7692a6ed2b");
        assert_eq!(
            nano.files,
            vec![
                PinnedFile {
                    name: "NemoChonk-Nano-95B-A7B-Preview-MXFP4.gguf".into(),
                    bytes: 53_382_640_032,
                    sha256: Some(
                        "ddd9c24d20d8d7b0d7c0a0f20a57f547eb09296ad45817645e0c3a2baa1d6347".into()
                    ),
                },
                PinnedFile {
                    name: "mmproj-NemoChonk-Nano-95B-A7B-Preview-Q8_0.gguf".into(),
                    bytes: 1_827_190_752,
                    sha256: Some(
                        "8684b6ce25ab0206fb4fdcf61d491ad9ae9d685c5f0282b580aee67778061345".into()
                    ),
                },
                PinnedFile {
                    name: "mtp-NemoChonk-Nano-95B-A7B-Preview-MXFP4.gguf".into(),
                    bytes: 3_530_462_432,
                    sha256: Some(
                        "36ce093d088dd22895b633231b15a126de621ebe18b4b9d68d5d222734b51b19".into()
                    ),
                },
            ]
        );
        assert_eq!(nano.total_bytes, 58_740_293_216);
        assert_eq!(
            nano.launch,
            Some(LaunchProfile {
                parallel: 1,
                ubatch: 2048,
                batch: Some(4096),
                flash_attn: true,
                cache_type: "q8_0".into(),
                min_context: None,
                large_memory: None,
            })
        );
        assert_eq!(nano.separate_slots, None);
        assert_eq!(nano.cache_type, None);
        assert_eq!(
            nano.text_gguf(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/NemoChonk-Nano-95B-A7B-Preview-MXFP4.gguf")
        );
        assert_eq!(
            nano.mmproj(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mmproj-NemoChonk-Nano-95B-A7B-Preview-Q8_0.gguf")
        );
        assert_eq!(
            nano.mtp(Path::new("/cache")).unwrap(),
            PathBuf::from("/cache/mtp-NemoChonk-Nano-95B-A7B-Preview-MXFP4.gguf")
        );
        assert_eq!(nano.dflash(Path::new("/cache")), None);
        assert_eq!(
            nano.launch_args_for(128_u64 * 1024 * 1024 * 1024),
            vec![
                "-np", "1", "-ub", "2048", "-b", "4096", "-fa", "on", "-ctk", "q8_0", "-ctv",
                "q8_0"
            ]
        );
        assert!(
            nano.hardware_guidance().contains("58.7 GB")
                && nano.hardware_guidance().contains("128 GB"),
            "{}",
            nano.hardware_guidance()
        );

        let raw: serde_json::Value = serde_json::from_str(MISTRAL5_NANO_PIN).unwrap();
        let mut zero_batch = raw.clone();
        zero_batch["launch"]["batch"] = serde_json::json!(0);
        assert!(GgufPin::parse(&zero_batch.to_string())
            .unwrap_err()
            .contains("positive"));
        let mut small_batch = raw.clone();
        small_batch["launch"]["batch"] = serde_json::json!(1024);
        assert!(GgufPin::parse(&small_batch.to_string())
            .unwrap_err()
            .contains("at least ubatch"));
        let mut small_large_batch = raw;
        small_large_batch["launch"]["large_memory"] =
            serde_json::json!({"min_bytes": 103_079_215_104_u64, "ubatch": 8192});
        assert!(GgufPin::parse(&small_large_batch.to_string())
            .unwrap_err()
            .contains("at least ubatch"));

        assert_eq!(
            GgufPin::for_model("ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF").unwrap(),
            nano
        );
        assert!(GgufPin::gguf_only(
            "ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF"
        ));
        assert!(
            crate::llm::LlamaCppClient::thinking_vocabulary(
                "ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF"
            )
            .is_none(),
            "thinking vocabulary must stay unadvertised until real-model qualification"
        );
        for other in [
            "mistralrs-community/gemma-4-31B-it-UQFF",
            "ggml-org/gemma-4-31B-it-GGUF",
            "meta-models/Muse-Glimmer-30B-GGUF",
            "ggml-org/Qwen3.8-27B-GGUF",
            "ggml-org/Inkling-2-Mini-GGUF",
            "openbmb/MiniCPM-V-4.7-35B-A3B-gguf",
            "ggml-org/Qwen4-35B-A3B-GGUF",
            "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF",
            "ggml-org/medgemma-2-26B-A4B-it-GGUF",
        ] {
            let other_pin = GgufPin::for_model(other).unwrap();
            assert_ne!(other_pin, nano, "{other}");
            assert_eq!(other_pin.mtp(Path::new("/cache")), None, "{other}");
        }

        let yaml: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../../../papyrus.yaml")).expect("shipped YAML");
        let alts = yaml["llm"]["alternatives"].as_sequence().expect("alts");
        let uncensored_pos = alts
            .iter()
            .position(|entry| {
                entry["model"].as_str() == Some("AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF")
            })
            .expect("Qwen 4 35B Uncensored alternative");
        let nano_pos = alts
            .iter()
            .position(|entry| {
                entry["model"].as_str() == Some("ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF")
            })
            .expect("Mistral 5 Nano alternative");
        let qwen38_pos = alts
            .iter()
            .position(|entry| entry["model"].as_str() == Some("ggml-org/Qwen3.8-27B-GGUF"))
            .expect("Qwen 3.8 27B alternative");
        assert!(
            uncensored_pos < nano_pos && nano_pos < qwen38_pos,
            "Mistral 5 Nano sits after Qwen 4 35B Uncensored and before Qwen 3.8 27B"
        );
        let entry = &alts[nano_pos];
        assert_eq!(entry["label"].as_str(), Some("Mistral 5 Nano"));
        assert_eq!(entry["provider"].as_str(), Some("mistralrs"));
        assert_eq!(
            entry["revision"].as_str(),
            Some("f3fb9c7ea5b4f026692ac12c81666e7692a6ed2b")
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
        assert_eq!(entry["tool_loop"]["max_request_chars"].as_u64(), Some(0));
        let shipped = yaml["llm"]["shipped"].as_sequence().expect("ledger");
        assert!(shipped.iter().any(|row| {
            row["provider"].as_str() == Some("mistralrs")
                && row["model"].as_str() == Some("ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF")
        }));
        assert_eq!(
            yaml["llm"]["model"].as_str(),
            Some("mistralrs-community/gemma-4-31B-it-UQFF"),
            "Gemma stays the default native entry"
        );
    }
}
