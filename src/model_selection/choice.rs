//! DET-PAP-434: One choice record `{ model, route?, thinking? }` and its
//! conversions from every legacy shape.
use super::reference::ModelRef;
use serde::{Deserialize, Serialize};

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ModelChoice {
    pub model: ModelRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawModelChoice {
    model: ModelRef,
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
}

impl<'de> Deserialize<'de> for ModelChoice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = RawModelChoice::deserialize(deserializer)?;
        Self::new(raw.model, raw.route, raw.thinking).map_err(serde::de::Error::custom)
    }
}

impl ModelChoice {
    pub fn new(
        model: ModelRef,
        route: Option<String>,
        thinking: Option<String>,
    ) -> Result<Self, String> {
        let route = clean(route.as_deref());
        let thinking = clean(thinking.as_deref());
        if route.is_some() && !model.is_auto() {
            return Err("route is only for an automatic choice".into());
        }
        Ok(Self {
            model,
            route,
            thinking,
        })
    }

    pub fn with_model(model: ModelRef) -> Self {
        Self {
            model,
            route: None,
            thinking: None,
        }
    }

    /// DET-PAP-434: writing profile `{modelId, routeMode, thinkingEffort}` ->
    /// `{model, route?, thinking?}`. `routeMode == "automatic"` becomes absent.
    pub fn from_writing_profile(
        model_id: Option<&str>,
        route_mode: Option<&str>,
        thinking_effort: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let Some(id) = clean(model_id) else {
            return Ok(None);
        };
        let model = ModelRef::parse(&id)?;
        let route = clean(route_mode).filter(|mode| mode != "automatic");
        let thinking = clean(thinking_effort);
        Self::new(
            model,
            if model_is_auto(&id) { route } else { None },
            thinking,
        )
        .map(Some)
    }

    /// DET-PAP-434: Library preparation `{model: {provider, id}, thinking}` or
    /// FunctionModel `{provider, id, thinking}` -> `{model, thinking?}`.
    pub fn from_function_model(
        provider: Option<&str>,
        id: Option<&str>,
        thinking: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let Some(raw_id) = clean(id) else {
            return Ok(None);
        };
        let model = if raw_id.contains('/') {
            ModelRef::parse(&raw_id)?
        } else if let Some(prov) = clean(provider) {
            ModelRef::parse(&format!("{prov}/{raw_id}"))?
        } else {
            return Err(format!("malformed model reference {raw_id}"));
        };
        Self::new(model, None, clean(thinking)).map(Some)
    }

    /// DET-PAP-434: style workspace `{model_id, route_mode, thinking, thinking_effort}`
    /// -> `{model, route?, thinking?}`.
    pub fn from_style_workspace(
        model_id: Option<&str>,
        route_mode: Option<&str>,
        thinking: Option<&str>,
        thinking_effort: Option<&str>,
    ) -> Result<Option<Self>, String> {
        let Some(id) = clean(model_id) else {
            return Ok(None);
        };
        let model = ModelRef::parse(&id)?;
        let route = clean(route_mode).filter(|mode| mode != "automatic");
        let effort = clean(thinking_effort).or_else(|| clean(thinking));
        let is_auto = model.is_auto();
        Self::new(model, if is_auto { route } else { None }, effort).map(Some)
    }
}

fn model_is_auto(id: &str) -> bool {
    ModelRef::parse(id).is_ok_and(|r| r.is_auto())
}
