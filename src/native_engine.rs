//! Native chat-engine selection (DET-PAP-213, REQ-PAP-230).
//!
//! Process-wide: `--native-engine` / `PAPYRUS_NATIVE_ENGINE` pick how a
//! `provider: mistralrs` YAML entry is served. Speech never reads this module.

use std::sync::RwLock;

/// The two engines a native YAML entry may be served by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeEngineKind {
    MistralRs,
    LlamaCpp,
}

impl NativeEngineKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MistralRs => "mistralrs",
            Self::LlamaCpp => "llamacpp",
        }
    }
}

fn parse_value(value: &str) -> Result<NativeEngineKind, String> {
    match value {
        "mistralrs" => Ok(NativeEngineKind::MistralRs),
        "llamacpp" => Ok(NativeEngineKind::LlamaCpp),
        other => Err(format!(
            "unknown --native-engine value '{other}'; expected 'mistralrs' or 'llamacpp'"
        )),
    }
}

/// Resolve the engine from argv then the optional environment value.
/// The flag wins when both are set. Absent both, the default is llama.cpp.
pub fn resolve(args: &[String], env: Option<&str>) -> Result<NativeEngineKind, String> {
    if let Some(position) = args
        .iter()
        .position(|argument| argument == "--native-engine")
    {
        let value = args.get(position + 1).map(String::as_str).unwrap_or("");
        if value.is_empty() || value.starts_with("--") {
            return Err(
                "--native-engine requires a value; expected 'mistralrs' or 'llamacpp'".into(),
            );
        }
        return parse_value(value);
    }
    match env {
        Some(value) if !value.is_empty() => parse_value(value)
            .map_err(|error| error.replace("--native-engine value", "PAPYRUS_NATIVE_ENGINE value")),
        _ => Ok(NativeEngineKind::LlamaCpp),
    }
}

static SELECTED: RwLock<NativeEngineKind> = RwLock::new(NativeEngineKind::LlamaCpp);

/// Install the process-wide engine (bootstrap). Tests that need a matrix use
/// `in_process_for` / `serving_origin_for` instead of mutating this.
pub fn install(kind: NativeEngineKind) {
    *SELECTED.write().expect("native engine lock") = kind;
}

pub fn selected() -> NativeEngineKind {
    *SELECTED.read().expect("native engine lock")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CONFORMANCE: REQ-PAP-230 / UT-PAP-300
    /// COUNTEREXAMPLE: env silently overrides the flag, or absent both defaults to mistralrs.
    #[test]
    fn ut_pap_300_engine_flag_wins_over_env() {
        assert_eq!(
            resolve(&[], None).unwrap(),
            NativeEngineKind::LlamaCpp,
            "absent flag and env use the newer writing engine"
        );
        assert_eq!(
            resolve(&["--native-engine".into(), "mistralrs".into()], None).unwrap(),
            NativeEngineKind::MistralRs
        );
        assert_eq!(
            resolve(&[], Some("mistralrs")).unwrap(),
            NativeEngineKind::MistralRs
        );
        assert_eq!(
            resolve(
                &["--native-engine".into(), "llamacpp".into()],
                Some("mistralrs")
            )
            .unwrap(),
            NativeEngineKind::LlamaCpp,
            "the flag wins when both are set"
        );
    }

    /// CONFORMANCE: REQ-PAP-230 / UT-PAP-301
    /// COUNTEREXAMPLE: an unknown value is coerced to the default.
    #[test]
    fn ut_pap_301_unknown_engine_is_a_fact() {
        let unknown_flag = resolve(&["--native-engine".into(), "ollama".into()], None).unwrap_err();
        assert!(unknown_flag.contains("ollama"), "{unknown_flag}");
        assert!(unknown_flag.contains("mistralrs"), "{unknown_flag}");
        assert!(unknown_flag.contains("llamacpp"), "{unknown_flag}");

        let missing = resolve(&["--native-engine".into()], None).unwrap_err();
        assert!(missing.contains("requires a value"), "{missing}");
        assert!(missing.contains("mistralrs"), "{missing}");

        let unknown_env = resolve(&[], Some("candle")).unwrap_err();
        assert!(unknown_env.contains("candle"), "{unknown_env}");
        assert!(unknown_env.contains("llamacpp"), "{unknown_env}");
    }
}
