use super::{optional_text, required, resolve_llm, ConfigError, FileModelAlt, ModelChoice};
use serde::Deserialize;

/// Shared factory-policy reason used by the separate application bootstrap.
pub const GEMINI_AUTHORING_MINIMUM_ERROR: &str =
    "Gemini authoring models require Gemini 4 or newer.";

/// REQ-PAP-354 / DET-PAP-347: parsed Gemini authoring model identity and rank components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedGeminiAuthoring<'a> {
    pub family: &'a str,
    pub version: Vec<u64>,
    pub canonical: bool,
}

const GEMINI_LEGACY_UNVERSIONED: [&str; 8] = [
    "pro",
    "flash",
    "flash-lite",
    "ultra",
    "nano",
    "thinking",
    "pro-vision",
    "flash-exp",
];

const GEMINI_AUTHORING_SPECIALIST: [&str; 23] = [
    "image",
    "tts",
    "live",
    "audio",
    "native",
    "transcribe",
    "translate",
    "embedding",
    "robotics",
    "computer",
    "customtools",
    "preview",
    "latest",
    "video",
    "vision",
    "exp",
    "experimental",
    "learnlm",
    "research",
    "deep-research",
    "aqa",
    "bison",
    "gecko",
];

fn is_valid_gemini_authoring_family(family: &str, allow_legacy_unversioned: bool) -> bool {
    if !allow_legacy_unversioned
        && (GEMINI_LEGACY_UNVERSIONED.contains(&family)
            || family == "nano-banana"
            || family.starts_with("nano-banana-"))
    {
        return false;
    }
    if GEMINI_AUTHORING_SPECIALIST.contains(&family) {
        return false;
    }
    !family
        .split('-')
        .any(|word| GEMINI_AUTHORING_SPECIALIST.contains(&word))
}

/// REQ-PAP-354 / DET-PAP-347: one numeric & post-4 named admission rule for discovery,
/// Auto snapshots and concrete execution. Issue #1637 / UT-PAP-991: prefix-versioned
/// Gemini releases require version >= 4.0. Issue #2393 / UT-PAP-1266: unversioned and
/// suffix-versioned post-4 authoring releases (such as `gemini-helium`) are also admitted
/// while legacy pre-4 unversioned aliases and specialist variants stay excluded.
pub(crate) fn parse_gemini_authoring_id(id: &str) -> Option<ParsedGeminiAuthoring<'_>> {
    static PREFIX_VERSIONED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SUFFIX_VERSIONED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static UNVERSIONED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    if let Some(parts) = PREFIX_VERSIONED
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([0-9]+)(?:\.([0-9]+))?-([a-z]+(?:-[a-z]+)*?)(?:-(preview)(?:-[0-9-]+)?|-([0-9]{4}-[0-9]{2}(?:-[0-9]{2})?|[0-9]{8}))?$",
            )
            .expect("Gemini prefix-versioned authoring family")
        })
        .captures(id)
    {
        let major = parts.get(1)?.as_str().parse::<u64>().ok()?;
        let minor = parts
            .get(2)
            .map_or(Some(0), |part| part.as_str().parse::<u64>().ok())?;
        if (major, minor) < (4, 0) {
            return None;
        }
        let family = parts.get(3)?.as_str();
        if !is_valid_gemini_authoring_family(family, true) {
            return None;
        }
        return Some(ParsedGeminiAuthoring {
            family,
            version: vec![0, major, minor],
            canonical: parts.get(4).is_none() && parts.get(5).is_none(),
        });
    }

    if let Some(parts) = SUFFIX_VERSIONED
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([a-z]+(?:-[a-z]+)*?)-([0-9]+)(?:\.([0-9]+))?(?:-(preview)(?:-[0-9-]+)?|-([0-9]{4}-[0-9]{2}(?:-[0-9]{2})?|[0-9]{8}))?$",
            )
            .expect("Gemini suffix-versioned authoring family")
        })
        .captures(id)
    {
        let family = parts.get(1)?.as_str();
        if !is_valid_gemini_authoring_family(family, false) {
            return None;
        }
        let major = parts.get(2)?.as_str().parse::<u64>().ok()?;
        let minor = parts
            .get(3)
            .map_or(Some(0), |part| part.as_str().parse::<u64>().ok())?;
        return Some(ParsedGeminiAuthoring {
            family,
            version: vec![1, major, minor],
            canonical: parts.get(4).is_none() && parts.get(5).is_none(),
        });
    }

    let parts = UNVERSIONED
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([a-z]+(?:-[a-z]+)*?)(?:-(preview)(?:-[0-9-]+)?|-([0-9]{4}-[0-9]{2}(?:-[0-9]{2})?|[0-9]{8}))?$",
            )
            .expect("Gemini unversioned authoring family")
        })
        .captures(id)?;
    let family = parts.get(1)?.as_str();
    if !is_valid_gemini_authoring_family(family, false) {
        return None;
    }
    Some(ParsedGeminiAuthoring {
        family,
        version: vec![2],
        canonical: parts.get(2).is_none() && parts.get(3).is_none(),
    })
}

pub(crate) fn gemini_authoring_family(id: &str) -> Option<&str> {
    parse_gemini_authoring_id(id).map(|parsed| parsed.family)
}

/// REQ-PAP-439 / DET-PAP-455: rank eligible Google Gemini native image
/// generation models discovered from `/v1beta/models` (`generateContent`),
/// rejecting retired `imagen-*` and non-image models while leaving
/// `gemini_authoring_family` untouched so image models never enter text routing.
pub(crate) fn gemini_image_model_rank(id: &str) -> Option<(bool, u8, u8, u64, u64, u8, &str)> {
    const EXCLUDED: [&str; 10] = [
        "tts",
        "audio",
        "native",
        "transcribe",
        "translate",
        "embedding",
        "robotics",
        "computer",
        "live",
        "video",
    ];
    static STANDARD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static NANO_BANANA: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static NANO_BANANA_UNVERSIONED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static SUFFIX_IMAGE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static UNVERSIONED_IMAGE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    if let Some(parts) = NANO_BANANA
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-nano-banana-([0-9]+)(?:\.([0-9]+))?(?:-(preview|exp)(?:-[0-9-]+)?)?$",
            )
            .expect("Gemini nano-banana image pattern")
        })
        .captures(id)
    {
        let major = parts.get(1)?.as_str().parse::<u64>().ok()?;
        let minor = parts
            .get(2)
            .map_or(Some(0), |part| part.as_str().parse::<u64>().ok())?;
        let stable = u8::from(parts.get(3).is_none());
        return Some((major >= 4, 0, 3, major, minor, stable, id));
    }

    if let Some(parts) = NANO_BANANA_UNVERSIONED
        .get_or_init(|| {
            regex::Regex::new(r"^gemini-nano-banana(?:-(preview|exp)(?:-[0-9-]+)?)?$")
                .expect("Gemini unversioned nano-banana image pattern")
        })
        .captures(id)
    {
        let stable = u8::from(parts.get(1).is_none());
        return Some((true, 2, 3, 0, 0, stable, id));
    }

    let image_tier = |family: &str| match family {
        "argon" | "pro" | "ultra" => 4,
        "flash" => 2,
        "flash-lite" => 1,
        _ => 2,
    };

    if let Some(parts) = STANDARD
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([0-9]+)(?:\.([0-9]+))?-([a-z]+(?:-[a-z]+)*)-image(?:-(preview|exp)(?:-[0-9-]+)?)?$",
            )
            .expect("Gemini image model pattern")
        })
        .captures(id)
    {
        let major = parts.get(1)?.as_str().parse::<u64>().ok()?;
        let minor = parts
            .get(2)
            .map_or(Some(0), |part| part.as_str().parse::<u64>().ok())?;
        let family = parts.get(3)?.as_str();
        if family.split('-').any(|word| EXCLUDED.contains(&word)) {
            return None;
        }
        let tier = image_tier(family);
        let stable = u8::from(parts.get(4).is_none());
        return Some((major >= 4, 0, tier, major, minor, stable, id));
    }

    if let Some(parts) = SUFFIX_IMAGE
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([a-z]+(?:-[a-z]+)*)-([0-9]+)(?:\.([0-9]+))?-image(?:-(preview|exp)(?:-[0-9-]+)?)?$",
            )
            .expect("Gemini suffix-versioned image pattern")
        })
        .captures(id)
    {
        let family = parts.get(1)?.as_str();
        if GEMINI_LEGACY_UNVERSIONED.contains(&family)
            || family.split('-').any(|word| EXCLUDED.contains(&word))
        {
            return None;
        }
        let major = parts.get(2)?.as_str().parse::<u64>().ok()?;
        let minor = parts
            .get(3)
            .map_or(Some(0), |part| part.as_str().parse::<u64>().ok())?;
        let tier = image_tier(family);
        let stable = u8::from(parts.get(4).is_none());
        return Some((true, 1, tier, major, minor, stable, id));
    }

    let parts = UNVERSIONED_IMAGE
        .get_or_init(|| {
            regex::Regex::new(
                r"^gemini-([a-z]+(?:-[a-z]+)*)-image(?:-(preview|exp)(?:-[0-9-]+)?)?$",
            )
            .expect("Gemini unversioned image pattern")
        })
        .captures(id)?;
    let family = parts.get(1)?.as_str();
    if GEMINI_LEGACY_UNVERSIONED.contains(&family)
        || family.split('-').any(|word| EXCLUDED.contains(&word))
    {
        return None;
    }
    let tier = image_tier(family);
    let stable = u8::from(parts.get(2).is_none());
    Some((true, 2, tier, 0, 0, stable, id))
}

/// Select the highest-ranked Gemini image model from discovered `/v1beta/models` IDs.
pub(crate) fn select_gemini_image_model<'a>(
    ids: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    ids.into_iter()
        .filter_map(|id| gemini_image_model_rank(id).map(|rank| (rank, id)))
        .max_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, id)| id)
}

/// REQ-PAP-354 / DET-PAP-347: configuration declares policy, never a live version.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum ModelDiscovery {
    Automatic,
    Latest,
}

pub fn discovery_model(provider: &str, policy: &str) -> Option<&'static str> {
    match (provider, policy) {
        ("openai", "automatic") => Some("openai-auto-router"),
        ("anthropic", "automatic") => Some("anthropic-auto-router"),
        ("gemini", "automatic") => Some("gemini-auto-router"),
        ("gemini", "latest") => Some("gemini-catalogue"),
        ("xai", "latest") => Some("xai-catalogue"),
        _ => None,
    }
}

pub fn model_config_identity(value: &serde_yaml::Value) -> Option<(&str, &str)> {
    let provider = value.get("provider")?.as_str()?;
    let model = value
        .get("model")
        .and_then(serde_yaml::Value::as_str)
        .or_else(|| discovery_model(provider, value.get("discovery")?.as_str()?))?;
    Some((provider, model))
}

pub(super) fn resolve_model_selection(
    provider: Option<&str>,
    model: Option<String>,
    discovery: Option<ModelDiscovery>,
    context: Option<u64>,
    effort: Option<&str>,
) -> Result<Option<String>, ConfigError> {
    let Some(discovery) = discovery else {
        return Ok(model);
    };
    if model.is_some() || context.is_some() || effort.is_some() {
        return Err(ConfigError::Yaml(
            "discovery cannot also declare model, context_window or thinking_level".into(),
        ));
    }
    let policy = match discovery {
        ModelDiscovery::Automatic => "automatic",
        ModelDiscovery::Latest => "latest",
    };
    discovery_model(provider.unwrap_or_default(), policy)
        .map(|model| Some(model.to_owned()))
        .ok_or_else(|| ConfigError::Yaml("unsupported provider discovery policy".into()))
}

pub(super) fn resolve_alternatives_with_secret_reader(
    alternatives: &[FileModelAlt],
    secret_reader: impl Fn(&str) -> Option<String>,
) -> Result<Vec<ModelChoice>, ConfigError> {
    let mut resolved = Vec::new();
    for alt in alternatives {
        let key_env = alt.api_key_env.clone();
        let resolved_key = key_env.as_deref().and_then(&secret_reader);
        let llm = resolve_llm(
            alt.provider.clone(),
            resolve_model_selection(
                alt.provider.as_deref(),
                alt.model.clone(),
                alt.discovery,
                alt.context_window,
                alt.thinking_level.as_deref(),
            )?,
            alt.url.clone(),
            key_env.as_deref(),
            resolved_key,
            alt.web_search,
            alt.thinking_level.clone(),
            alt.chaining,
            alt.context_window,
            &alt.capabilities,
            &alt.native,
            &alt.tool_loop,
        )?;
        let label = required(alt.label.clone(), "llm.alternatives[].label")?;
        resolved.push(ModelChoice {
            label,
            blurb: optional_text(alt.blurb.clone()),
            llm,
        });
    }
    Ok(resolved)
}
