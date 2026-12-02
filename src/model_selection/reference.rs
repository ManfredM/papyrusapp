//! DET-PAP-433: `provider/model`, `provider/auto` and `provider/catalogue`.
use std::fmt;

/// What a reference names inside its provider.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Target {
    /// The provider's automatic choice (`provider/auto`).
    Auto,
    /// A concrete model, a catalogue placeholder or a disambiguated duplicate.
    Model(String),
}

/// A stable model reference. A well-formed reference that names no model
/// is still valid: it is stored and never resolves.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelRef {
    pub provider: String,
    pub target: Target,
}

impl ModelRef {
    /// DET-PAP-433: split at the first `/`; the provider is a non-empty token
    /// of lower-case letters, digits and `-`, the model a non-empty string.
    pub fn parse(value: &str) -> Result<Self, String> {
        let malformed = || format!("malformed model reference {value}");
        let (provider, model) = value.split_once('/').ok_or_else(malformed)?;
        if provider.is_empty()
            || model.is_empty()
            || !provider
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(malformed());
        }
        Ok(Self {
            provider: provider.to_owned(),
            target: if model == "auto" {
                Target::Auto
            } else {
                Target::Model(model.to_owned())
            },
        })
    }

    pub fn is_auto(&self) -> bool {
        self.target == Target::Auto
    }

    pub fn model_name(&self) -> Option<&str> {
        match &self.target {
            Target::Auto => None,
            Target::Model(model) => Some(model.as_str()),
        }
    }
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.target {
            Target::Auto => write!(f, "{}/auto", self.provider),
            Target::Model(model) => write!(f, "{}/{model}", self.provider),
        }
    }
}

impl serde::Serialize for ModelRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for ModelRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// DET-PAP-433: the reference of one configured row before disambiguation.
/// An automatic router is `provider/auto`; a `discovery: latest` catalogue
/// placeholder is `provider/catalogue`; anything else is `provider/model`.
pub fn reference_for(config: &crate::config::LlmConfig) -> ModelRef {
    reference_for_row(&config.provider, &config.model)
}

/// The same for a row given as its provider and its (resolved) model.
pub fn reference_for_row(provider: &str, model: &str) -> ModelRef {
    let target = if model == format!("{provider}-auto-router") {
        Target::Auto
    } else if model == format!("{provider}-catalogue") {
        Target::Model("catalogue".into())
    } else {
        Target::Model(model.to_owned())
    };
    ModelRef {
        provider: provider.to_owned(),
        target,
    }
}

/// DET-PAP-433: the first of several equal references keeps it; every later
/// one, in order, becomes `…~2`, `…~3`, ….
pub fn disambiguate(references: Vec<ModelRef>) -> Vec<ModelRef> {
    let mut seen: std::collections::HashMap<ModelRef, usize> = Default::default();
    references
        .into_iter()
        .map(|reference| {
            let count = seen.entry(reference.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                return reference;
            }
            ModelRef {
                target: Target::Model(format!("{}~{}", target_text(&reference.target), count)),
                provider: reference.provider,
            }
        })
        .collect()
}

fn target_text(target: &Target) -> &str {
    match target {
        Target::Auto => "auto",
        Target::Model(model) => model,
    }
}

/// DET-PAP-433: the references of a configured list in its order.
pub fn references_for(configs: &[&crate::config::LlmConfig]) -> Vec<ModelRef> {
    disambiguate(configs.iter().map(|config| reference_for(config)).collect())
}

/// The same for rows given as `(provider, model)`.
pub fn references_for_rows(rows: &[(String, String)]) -> Vec<ModelRef> {
    disambiguate(
        rows.iter()
            .map(|(provider, model)| reference_for_row(provider, model))
            .collect(),
    )
}
