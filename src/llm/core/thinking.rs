//! REQ-PAP-404 / DET-PAP-408 (issue #1615): the one thinking-level type and,
//! per provider, which levels it accepts and which is its default. Every
//! surface (configuration, composer, Settings, request options, routed
//! capabilities, local budgets) takes its levels from here.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThinkingLevel {
    None,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ThinkingLevel {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Xhigh,
        Self::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == value)
    }

    /// Kept for the OpenAI and Anthropic option types this type replaced.
    pub fn from_level(value: &str) -> Option<Self> {
        Self::parse(value)
    }
}

impl std::fmt::Display for ThinkingLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The levels one provider accepts and its default.
#[derive(Debug, PartialEq, Eq)]
pub struct Vocabulary {
    pub levels: &'static [ThinkingLevel],
    pub default: ThinkingLevel,
    /// Whether the configuration file may fix a level for one model.
    pub configurable: bool,
    /// The composer chooses per conversation through a routed provider.
    pub automatic: bool,
    /// `token_budget` for local allowances.
    pub kind: Option<&'static str>,
}

use ThinkingLevel::{High, Low, Max, Medium, None as NoThinking, Xhigh};

const OPENAI: Vocabulary = Vocabulary {
    levels: &[NoThinking, Low, Medium, High, Xhigh, Max],
    default: Medium,
    configurable: false,
    automatic: true,
    kind: None,
};
const ANTHROPIC: Vocabulary = Vocabulary {
    levels: &[Low, Medium, High, Xhigh, Max],
    default: Medium,
    configurable: false,
    automatic: true,
    kind: None,
};
const XAI: Vocabulary = Vocabulary {
    levels: &[Low, Medium, High, Xhigh],
    default: High,
    configurable: false,
    automatic: false,
    kind: None,
};
const GEMINI: Vocabulary = Vocabulary {
    levels: &[Low, Medium, High],
    default: High,
    configurable: true,
    automatic: false,
    kind: None,
};
const MOONSHOT: Vocabulary = Vocabulary {
    levels: &[Low, High, Max],
    default: Max,
    configurable: true,
    automatic: false,
    kind: None,
};
const DEEPSEEK: Vocabulary = Vocabulary {
    levels: &[NoThinking, Low, High, Max],
    default: Max,
    configurable: true,
    automatic: false,
    kind: None,
};
/// DET-PAP-340: the local thinking models' token allowances.
// CONFORMANCE: REQ-PAP-345 / UT-PAP-622
// Issue #1810: the default is none. For Gemma and Qwen only none shortened a
// measured turn; low, medium and high behaved alike.
pub const LOCAL: Vocabulary = Vocabulary {
    levels: &[NoThinking, Low, Medium, High],
    default: NoThinking,
    configurable: true,
    automatic: false,
    kind: Some("token_budget"),
};

/// DET-PAP-430: Inkling's own effort levels, written by its chat template.
/// Not allowances: no `none`, and no upper bound is promised.
// Issue #1810: the default is low (a letter took 146 s at low, 555 s at high).
pub const LOCAL_EFFORT: Vocabulary = Vocabulary {
    levels: &[Low, Medium, High],
    default: Low,
    configurable: true,
    automatic: false,
    kind: Some("model_effort"),
};

/// The vocabulary of a hosted provider; `None` for one with no thinking dial.
pub fn vocabulary(provider: &str) -> Option<&'static Vocabulary> {
    match provider {
        "openai" => Some(&OPENAI),
        "anthropic" => Some(&ANTHROPIC),
        "xai" => Some(&XAI),
        "gemini" => Some(&GEMINI),
        "moonshot" => Some(&MOONSHOT),
        "deepseek" => Some(&DEEPSEEK),
        _ => None,
    }
}

/// DET-PAP-021 1c: the vocabulary a configuration-file `thinking_level` is
/// checked against, or `None` when the provider takes no fixed level.
pub fn configurable(provider: &str, model: &str) -> Option<&'static Vocabulary> {
    if provider == "mistralrs"
        && crate::native_engine::selected() == crate::native_engine::NativeEngineKind::LlamaCpp
    {
        if let Some(vocabulary) = crate::llm::LlamaCppClient::thinking_vocabulary(model) {
            return Some(vocabulary);
        }
    }
    vocabulary(provider).filter(|v| v.configurable)
}

impl Vocabulary {
    pub fn accepts(&self, value: &str) -> Option<ThinkingLevel> {
        ThinkingLevel::parse(value).filter(|level| self.levels.contains(level))
    }

    /// The levels as a person reads them: "None, Low, Medium or High".
    pub fn choices(&self) -> String {
        let names: Vec<String> = self
            .levels
            .iter()
            .map(|level| {
                let name = level.as_str();
                name[..1].to_uppercase() + &name[1..]
            })
            .collect();
        match names.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
            Some((last, _)) => last.clone(),
            None => String::new(),
        }
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.levels.iter().map(|level| level.as_str()).collect()
    }

    /// `/api/models` `thinking`: `{levels, default, automatic?, kind?}`.
    /// `default` replaces the vocabulary default (a configured level).
    pub fn projection(&self, default: Option<&str>) -> Value {
        let mut value = json!({
            "levels": self.names(),
            "default": default.unwrap_or(self.default.as_str()),
        });
        if self.automatic {
            value["automatic"] = json!(true);
        }
        if let Some(kind) = self.kind {
            value["kind"] = json!(kind);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_985_levels_round_trip() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-985
        // COUNTEREXAMPLE: a level is spelled differently on one surface, or an
        // unknown spelling parses.
        for level in ThinkingLevel::ALL {
            assert_eq!(ThinkingLevel::parse(level.as_str()), Some(level));
            let text = serde_json::to_string(&level).unwrap();
            assert_eq!(text, format!("\"{level}\""));
            assert_eq!(serde_json::from_str::<ThinkingLevel>(&text).unwrap(), level);
        }
        for bad in ["minimal", "", "LOW", "extra"] {
            assert_eq!(ThinkingLevel::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn ut_pap_985_each_provider_has_one_vocabulary() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-985
        // COUNTEREXAMPLE: a provider's levels or default differ from the
        // design, or a provider without a dial reports one.
        let table = [
            (
                "openai",
                vec!["none", "low", "medium", "high", "xhigh", "max"],
                "medium",
                false,
            ),
            (
                "anthropic",
                vec!["low", "medium", "high", "xhigh", "max"],
                "medium",
                false,
            ),
            ("xai", vec!["low", "medium", "high", "xhigh"], "high", false),
            ("gemini", vec!["low", "medium", "high"], "high", true),
            ("moonshot", vec!["low", "high", "max"], "max", true),
            ("deepseek", vec!["none", "low", "high", "max"], "max", true),
        ];
        for (provider, levels, default, configurable) in table {
            let v = vocabulary(provider).unwrap();
            assert_eq!(v.names(), levels, "{provider}");
            assert_eq!(v.default.as_str(), default, "{provider}");
            assert_eq!(v.configurable, configurable, "{provider}");
            assert!(v.levels.contains(&v.default), "{provider}");
        }
        for provider in ["ollama", "ollama-cloud", "mistralrs", "prism"] {
            assert!(vocabulary(provider).is_none(), "{provider}");
        }
        assert_eq!(LOCAL.names(), ["none", "low", "medium", "high"]);
        assert_eq!(
            LOCAL.projection(None),
            json!({"levels":["none","low","medium","high"],"default":"none","kind":"token_budget"})
        );
        assert_eq!(vocabulary("anthropic").unwrap().accepts("none"), None);
        assert_eq!(
            vocabulary("openai").unwrap().accepts("none"),
            Some(ThinkingLevel::None)
        );
    }

    #[test]
    fn ut_pap_985_composer_projection_comes_from_the_vocabulary() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-985
        // COUNTEREXAMPLE: /api/models offers levels or a default the
        // vocabulary does not hold.
        for provider in [
            "openai",
            "anthropic",
            "xai",
            "gemini",
            "moonshot",
            "deepseek",
        ] {
            assert_eq!(
                crate::http::providers::composer_thinking(provider),
                Some(vocabulary(provider).unwrap().projection(None)),
                "{provider}"
            );
        }
        assert_eq!(crate::http::providers::composer_thinking("ollama"), None);
        assert_eq!(
            crate::http::providers::composer_thinking("openai").unwrap()["automatic"],
            json!(true)
        );
        let gemini: Vec<String> = crate::provider_runtime::options::GEMINI_EFFORTS
            .iter()
            .map(|level| level.to_string())
            .collect();
        assert_eq!(gemini, vocabulary("gemini").unwrap().names());
    }

    #[test]
    fn ut_pap_985_front_end_efforts_match_openai() {
        // CONFORMANCE: REQ-PAP-404 / UT-PAP-985
        // COUNTEREXAMPLE: the composer's OpenAI effort list drifts from the
        // server's vocabulary.
        // DD-094: resolved from the working directory, never a compile-time path.
        let source = std::fs::read_to_string("static/openai-routing.js").unwrap();
        let line = source
            .lines()
            .find(|line| line.contains("const EFFORTS"))
            .expect("EFFORTS in static/openai-routing.js");
        let names: Vec<&str> = line.split('\'').skip(1).step_by(2).collect();
        assert_eq!(names, vocabulary("openai").unwrap().names(), "{line}");
    }
}
