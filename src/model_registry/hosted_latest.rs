//! REQ-PAP-354 / DET-PAP-347: latest authoring families, never capability inference.
use super::Model;
use std::collections::BTreeMap;

pub(super) fn select(provider: &str, models: BTreeMap<String, Model>) -> BTreeMap<String, Model> {
    let pattern = match provider {
        "anthropic" => {
            // Issue #1509 / UT-PAP-922: any published Claude family word.
            r"^claude-([a-z]+)-([0-9]+(?:-[0-9]{1,2})?)(?:-([0-9]{8}))?$"
        }
        "gemini" => {
            // Issue #1509 / UT-PAP-922: the family comes from the shared parser.
            r"^gemini-([0-9]+(?:\.[0-9]+)?)-([a-z]+(?:-[a-z]+)*?)(?:-(preview)(?:-[0-9-]+)?)?$"
        }
        "openai" => {
            // Issue #1509 / UT-PAP-922: any single-word published tier.
            r"^gpt-([0-9]+(?:\.[0-9]+)?)(?:-([a-z]+))?(?:-([0-9]{4}-[0-9]{2}-[0-9]{2}))?$"
        }
        "xai" => r"^grok-(?:(build|code(?:-fast)?)-)?([0-9]+(?:\.[0-9]+)?)(?:-([0-9]+))?$",
        // DET-PAP-347 (#1206): each tier/speed pair is its own family.
        "moonshot" => r"^kimi-k([0-9]+(?:\.[0-9]+)?)(-pro)?(-highspeed)?$",
        // An unversioned id is DeepSeek's current alias for its tier.
        "deepseek" => r"^deepseek-(?:v([0-9]+(?:\.[0-9]+)?)-)?([a-z]+)$",
        _ => return models,
    };
    let expression = regex::Regex::new(pattern).expect("static hosted family pattern");
    let mut candidates = Vec::new();
    for model in models.into_values() {
        // REQ-PAP-354 / UT-PAP-651 / UT-PAP-1266: share one parser with discovery and Auto
        // so unversioned and suffix-versioned post-4 Gemini families rank uniformly.
        if provider == "gemini" {
            if let Some(parsed) = crate::config::parse_gemini_authoring_id(&model.id) {
                candidates.push((
                    parsed.family.to_owned(),
                    parsed.version,
                    parsed.canonical,
                    model,
                ));
            }
            continue;
        }
        let Some(parts) = expression.captures(&model.id) else {
            continue;
        };
        let (family, number, canonical) = match provider {
            "anthropic" => (
                parts[1].to_owned(),
                parts[2].to_owned(),
                parts.get(3).is_none(),
            ),
            "openai" => (
                parts.get(2).map_or("standard", |m| m.as_str()).to_owned(),
                parts[1].to_owned(),
                parts.get(3).is_none(),
            ),
            "moonshot" => (
                format!(
                    "{}{}",
                    parts.get(2).map_or("", |m| m.as_str()),
                    parts.get(3).map_or("", |m| m.as_str())
                ),
                parts[1].to_owned(),
                true,
            ),
            "deepseek" => (
                parts[2].to_owned(),
                parts
                    .get(1)
                    .map_or_else(|| u64::MAX.to_string(), |m| m.as_str().to_owned()),
                true,
            ),
            _ => (
                if parts.get(1).is_some() {
                    "code"
                } else {
                    "chat"
                }
                .to_owned(),
                parts[2].to_owned(),
                parts.get(3).is_none(),
            ),
        };
        let Some(version) = number
            .split(['.', '-'])
            .map(|v| v.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if provider == "xai" && model.created.is_none() {
            continue;
        }
        candidates.push((family, version, canonical, model));
    }
    let newest_major = candidates.iter().map(|(_, version, _, _)| version[0]).max();
    let mut families = BTreeMap::new();
    for (family, version, canonical, model) in candidates {
        if provider == "openai"
            && matches!(family.as_str(), "standard" | "pro" | "mini" | "nano")
            && Some(version[0]) != newest_major
        {
            continue;
        }
        let rank = (
            if provider == "xai" {
                model.created.unwrap_or(0)
            } else {
                0
            },
            version,
            canonical,
        );
        let replace = families
            .get(&family)
            .is_none_or(|(old_rank, old): &(_, Model)| {
                rank > *old_rank || (rank == *old_rank && model.id < old.id)
            });
        if replace {
            families.insert(family, (rank, model));
        }
    }
    families
        .into_values()
        .map(|(_, model)| (model.id.clone(), model))
        .collect()
}
