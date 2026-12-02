//! Existing HTTP wire compatibility; generic workflows see only TurnSelection.
use crate::llm::{
    AnthropicMode, AnthropicReasoningEffort, OpenAiMode, OpenAiReasoningEffort, TurnSelection,
};
use serde::Deserialize;
/// Issue #1509 / UT-PAP-923: `automatic` or any well-formed published family;
/// whether that family is current is decided by the Gemini Auto resolver.
#[derive(Clone)]
struct GeminiMode(String);
impl Default for GeminiMode {
    fn default() -> Self {
        Self("automatic".into())
    }
}
impl<'de> Deserialize<'de> for GeminiMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mode = String::deserialize(deserializer)?;
        if crate::llm::gemini::well_formed_mode(&mode) {
            Ok(Self(mode))
        } else {
            Err(serde::de::Error::custom(format!(
                "unknown Gemini family `{mode}`"
            )))
        }
    }
}
impl GeminiMode {
    fn as_str(&self) -> &str {
        &self.0
    }
}
#[derive(Default)]
struct Supplied<T> {
    value: T,
    present: bool,
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Supplied<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            value: T::deserialize(deserializer)?,
            present: true,
        })
    }
}
/// Issue #1543 / UT-PAP-944: the thinking levels every current Gemini
/// family accepts (verified live 2026-11-12); null keeps the provider default.
pub(crate) const GEMINI_EFFORTS: [&str; 3] = ["low", "medium", "high"];
#[derive(Default)]
struct GeminiEffort(Option<String>);
impl<'de> Deserialize<'de> for GeminiEffort {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            None => Ok(Self(None)),
            Some(level) if GEMINI_EFFORTS.contains(&level.as_str()) => Ok(Self(Some(level))),
            Some(level) => Err(serde::de::Error::custom(format!(
                "unknown Gemini thinking level `{level}`; expected low, medium or high"
            ))),
        }
    }
}
#[derive(Default, Deserialize)]
pub struct RequestOptions {
    #[serde(default)]
    openai_mode: Supplied<OpenAiMode>,
    #[serde(default)]
    openai_reasoning_effort: Supplied<Option<OpenAiReasoningEffort>>,
    #[serde(default)]
    anthropic_mode: Supplied<AnthropicMode>,
    #[serde(default)]
    anthropic_reasoning_effort: Supplied<Option<AnthropicReasoningEffort>>,
    #[serde(default)]
    gemini_mode: Supplied<GeminiMode>,
    #[serde(default)]
    gemini_reasoning_effort: Supplied<GeminiEffort>,
}
impl RequestOptions {
    pub fn selection(
        &self,
        provider: &str,
        thinking: Option<&str>,
        automatic: bool,
    ) -> Result<TurnSelection, String> {
        if provider != "gemini"
            && (self.gemini_mode.present || self.gemini_reasoning_effort.present)
        {
            return Err("Gemini route settings require the Gemini provider".into());
        }
        // REQ-PAP-354 / UT-PAP-651: direct Gemini execution has no family router.
        if provider == "gemini" && !automatic && self.gemini_mode.value.as_str() != "automatic" {
            return Err("Fixed Gemini models do not accept a family override; choose an automatic provider to select a family".into());
        }
        if provider == "gemini"
            && automatic
            && (thinking.is_some()
                || self.openai_mode.present
                || self.openai_reasoning_effort.present
                || self.anthropic_mode.present
                || self.anthropic_reasoning_effort.present)
        {
            return Err("Gemini Auto accepts only its own family and thinking level".into());
        }
        // DET-PAP-408: an Anthropic effort is one of its own vocabulary.
        if let Some(level) = self.anthropic_reasoning_effort.value {
            if crate::llm::thinking::vocabulary("anthropic")
                .is_none_or(|v| !v.levels.contains(&level))
            {
                return Err(format!("unknown Anthropic effort `{level}`"));
            }
        }
        let gemini_effort = self.gemini_reasoning_effort.value.0.clone();
        // REQ-PAP-354 / UT-PAP-944 (issue #1543): a level belongs to an
        // explicit Gemini Auto family; Automatic keeps the provider default.
        if provider == "gemini"
            && gemini_effort.is_some()
            && (!automatic || self.gemini_mode.value.as_str() == "automatic")
        {
            return Err(
                "A Gemini thinking level needs an explicit Gemini family; Automatic uses the provider default".into(),
            );
        }
        Ok(match provider {
            "openai" => self.openai_mode.value.selection(
                self.openai_reasoning_effort
                    .value
                    .or_else(|| thinking.and_then(OpenAiReasoningEffort::from_level)),
            ),
            "anthropic" => self.anthropic_mode.value.selection(
                if self.anthropic_mode.value == AnthropicMode::Automatic {
                    None
                } else {
                    self.anthropic_reasoning_effort.value.or_else(|| {
                        thinking.and_then(|level| {
                            crate::llm::thinking::vocabulary("anthropic")
                                .and_then(|v| v.accepts(level))
                        })
                    })
                },
            ),
            "gemini" => TurnSelection {
                mode: self.gemini_mode.value.as_str().into(),
                reasoning_effort: gemini_effort,
            },
            _ => TurnSelection::default(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: Gemini options leak to another provider, Auto accepts forced effort/foreign routes, or direct Gemini loses its legacy thinking setting.
    #[test]
    fn ut_pap_651_gemini_request_options() {
        for mode in ["automatic", "argon", "pro", "flash", "flash-lite"] {
            for effort in [false, true] {
                let mut value = json!({"gemini_mode":mode});
                if effort {
                    value["gemini_reasoning_effort"] = json!(null);
                }
                let options: RequestOptions = serde_json::from_value(value).unwrap();
                assert_eq!(
                    options.selection("gemini", None, true).unwrap(),
                    TurnSelection {
                        mode: mode.into(),
                        reasoning_effort: None
                    }
                );
                for provider in ["openai", "anthropic", "xai", "local"] {
                    assert!(options.selection(provider, None, true).is_err());
                }
                assert!(options.selection("gemini", Some("high"), true).is_err());
                if mode == "automatic" {
                    assert_eq!(
                        options
                            .selection("gemini", Some("high"), false)
                            .unwrap()
                            .reasoning_effort,
                        None
                    );
                } else {
                    assert!(
                        options.selection("gemini", Some("high"), false).is_err(),
                        "fixed Gemini must refuse {mode}"
                    );
                }
            }
        }
        for value in [json!("minimal"), json!(""), json!(42), json!({}), json!([])] {
            assert!(serde_json::from_value::<RequestOptions>(
                json!({"gemini_reasoning_effort":value})
            )
            .is_err());
        }
        // Issue #1509: any well-formed family parses; malformed names do not.
        for value in [
            json!("Sonnet"),
            json!("flash_lite"),
            json!(""),
            json!(42),
            json!({}),
        ] {
            assert!(
                serde_json::from_value::<RequestOptions>(json!({"gemini_mode":value})).is_err()
            );
        }
        for value in [
            json!({"openai_mode":"automatic"}),
            json!({"openai_reasoning_effort":"high"}),
            json!({"anthropic_mode":"automatic"}),
            json!({"anthropic_reasoning_effort":"high"}),
        ] {
            let options: RequestOptions = serde_json::from_value(value).unwrap();
            assert!(options.selection("gemini", None, true).is_err());
            assert!(options.selection("gemini", None, false).is_ok());
        }
    }
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-478
    // COUNTEREXAMPLE: legacy aliases stop decoding, effort overrides leak to
    // another provider, automatic Anthropic gains forced effort, or malformed
    // unused-provider settings are silently accepted.
    #[test]
    fn ut_pap_478_legacy_selection_contract() {
        let defaults: RequestOptions = serde_json::from_value(json!({})).unwrap();
        for provider in ["openai", "anthropic", "xai", "local"] {
            let selection = defaults.selection(provider, None, false).unwrap();
            assert_eq!(selection.mode, "automatic");
            assert_eq!(selection.reasoning_effort, None);
        }
        for (provider, modes, efforts) in [
            (
                "openai",
                vec![
                    ("automatic", "automatic"),
                    ("fast", "luna"),
                    ("luna", "luna"),
                    ("terra", "terra"),
                    ("thorough", "sol"),
                    ("sol", "sol"),
                    ("astra", "astra"),
                ],
                vec!["none", "low", "medium", "high", "xhigh", "max"],
            ),
            (
                "anthropic",
                vec![
                    ("automatic", "automatic"),
                    ("haiku", "haiku"),
                    ("sonnet", "sonnet"),
                    ("opus", "opus"),
                    ("fable", "fable"),
                ],
                vec!["low", "medium", "high", "xhigh", "max"],
            ),
        ] {
            for (wire, mode) in modes {
                for effort in std::iter::once(None).chain(efforts.iter().map(|e| Some(*e))) {
                    let options: RequestOptions = serde_json::from_value(json!({format!("{provider}_mode"):wire,format!("{provider}_reasoning_effort"):effort})).unwrap();
                    for fallback in [None, Some("high"), Some("invalid")] {
                        let selection = options.selection(provider, fallback, false).unwrap();
                        assert_eq!(selection.mode, mode);
                        let expected = if provider == "anthropic" && mode == "automatic" {
                            None
                        } else {
                            effort.or(fallback.filter(|v| *v == "high"))
                        };
                        assert_eq!(selection.reasoning_effort.as_deref(), expected);
                    }
                    for other in ["openai", "anthropic", "xai", "local"]
                        .into_iter()
                        .filter(|p| *p != provider)
                    {
                        let selection = options.selection(other, None, false).unwrap();
                        assert_eq!(selection.mode, "automatic");
                        assert_eq!(selection.reasoning_effort, None);
                    }
                }
            }
            for field in [
                format!("{provider}_mode"),
                format!("{provider}_reasoning_effort"),
            ] {
                for value in [json!("invalid"), json!(42), json!({})] {
                    assert!(
                        serde_json::from_value::<RequestOptions>(json!({field.clone():value}))
                            .is_err()
                    );
                }
            }
        }
    }
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-923
    // COUNTEREXAMPLE: `gemini_mode: carbon` is refused before the resolver sees it,
    // or a malformed family name parses.
    #[test]
    fn ut_pap_923_gemini_mode_accepts_published_families() {
        for mode in ["carbon", "nova-max"] {
            let options: RequestOptions =
                serde_json::from_value(json!({"gemini_mode":mode})).unwrap();
            assert_eq!(
                options.selection("gemini", None, true).unwrap(),
                TurnSelection {
                    mode: mode.into(),
                    reasoning_effort: None
                }
            );
            assert!(options.selection("gemini", None, false).is_err());
            assert!(options.selection("openai", None, true).is_err());
        }
        for mode in ["Carbon!", "", "carbon-", "4-carbon", "flash_lite"] {
            assert!(
                serde_json::from_value::<RequestOptions>(json!({"gemini_mode":mode})).is_err(),
                "{mode}"
            );
        }
    }
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-944
    // COUNTEREXAMPLE: `gemini_reasoning_effort: medium` with the Flash family is
    // refused or dropped, or a level is admitted with Automatic, a fixed Gemini
    // model or another provider.
    #[test]
    fn ut_pap_944_gemini_reasoning_effort_options() {
        for level in GEMINI_EFFORTS {
            let options: RequestOptions = serde_json::from_value(
                json!({"gemini_mode":"flash","gemini_reasoning_effort":level}),
            )
            .unwrap();
            assert_eq!(
                options.selection("gemini", None, true).unwrap(),
                TurnSelection {
                    mode: "flash".into(),
                    reasoning_effort: Some(level.into())
                }
            );
            assert!(options.selection("gemini", None, false).is_err());
            assert!(options.selection("anthropic", None, false).is_err());
            for mode in [json!("automatic"), serde_json::Value::Null] {
                let mut value = json!({"gemini_reasoning_effort":level});
                if !mode.is_null() {
                    value["gemini_mode"] = mode;
                }
                let automatic: RequestOptions = serde_json::from_value(value).unwrap();
                assert!(automatic.selection("gemini", None, true).is_err());
                assert!(automatic.selection("gemini", None, false).is_err());
            }
        }
        let unset: RequestOptions =
            serde_json::from_value(json!({"gemini_mode":"flash","gemini_reasoning_effort":null}))
                .unwrap();
        assert_eq!(
            unset
                .selection("gemini", None, true)
                .unwrap()
                .reasoning_effort,
            None
        );
        for value in [
            json!("minimal"),
            json!(""),
            json!(42),
            json!({}),
            json!("HIGH"),
        ] {
            assert!(serde_json::from_value::<RequestOptions>(
                json!({"gemini_mode":"flash","gemini_reasoning_effort":value})
            )
            .is_err());
        }
    }
}
