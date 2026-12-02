//! DET-PAP-436: One resolver for every function.
use super::choice::ModelChoice;
use super::functions::Function;
use super::reference::ModelRef;
use crate::config::ToolLoopConfig;
use crate::llm::{LlmClient, ToolSpec, TurnRouteRequest, TurnSelection};
use crate::model_registry::{ModelEntry, ModelRegistry};
use std::sync::Arc;

#[derive(Clone)]
pub struct Resolved {
    pub client: Arc<dyn LlmClient>,
    pub entry: ModelEntry,
    pub reference: ModelRef,
    pub route: Option<String>,
    pub thinking: Option<String>,
}

/// Prepared selection ready for single-shot `resolve` or `policy.prepare` in
/// an interactive writing turn (never invokes `resolve_turn` twice).
#[derive(Clone)]
pub struct PreparedChoice {
    pub client: Arc<dyn LlmClient>,
    pub entry: ModelEntry,
    pub reference: ModelRef,
    pub selection: TurnSelection,
    pub needs_route_resolution: bool,
    pub route: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub reference: ModelRef,
    pub reason: String,
    pub unavailable_error: Option<String>,
}

impl Refusal {
    fn new(reference: &ModelRef, reason: impl Into<String>) -> Self {
        Self {
            reference: reference.clone(),
            reason: reason.into(),
            unavailable_error: None,
        }
    }

    fn from_llm(reference: &ModelRef, err: crate::llm::LlmError) -> Self {
        match err {
            crate::llm::LlmError::Unavailable(message) => Self {
                reference: reference.clone(),
                reason: format!("Model service unavailable: {message}"),
                unavailable_error: Some(message),
            },
            other => Self::new(reference, other.to_string()),
        }
    }

    pub fn to_llm_error(self) -> crate::llm::LlmError {
        match self.unavailable_error {
            Some(message) => crate::llm::LlmError::Unavailable(message),
            None => crate::llm::LlmError::Protocol(self.reason),
        }
    }
}

fn route_request(
    instruction: &str,
    selection: TurnSelection,
    tools: &[ToolSpec],
) -> TurnRouteRequest {
    TurnRouteRequest {
        instruction: instruction.to_owned(),
        selection,
        insight: None,
        document_context: None,
        source_context: None,
        visible_history: vec![],
        scope: None,
        available_tools: tools.to_vec(),
    }
}

fn resolve_route_thinking(
    provider: &str,
    efforts: &[String],
    requested: Option<&str>,
    reference: &ModelRef,
) -> Result<Option<String>, Refusal> {
    if let Some(level) = requested {
        if !efforts.iter().any(|e| e == level) {
            return Err(Refusal::new(
                reference,
                "Choose a thinking level this model offers.",
            ));
        }
        return Ok(Some(level.to_owned()));
    }
    Ok(crate::function_model::default_effort_for_route(
        provider, efforts,
    ))
}

/// DET-PAP-436 steps (1)-(6): validate and bind `choice` for `function` without
/// executing `resolve_turn` yet, so callers with full turn context (`policy.prepare`)
/// invoke `resolve_turn` once and stateless callers use `resolve`.
pub fn prepare_choice(
    models: &ModelRegistry,
    function: Function,
    choice: &ModelChoice,
) -> Result<PreparedChoice, Refusal> {
    let entries = models.snapshot();
    let reference_str = choice.model.to_string();

    // (1) Find the entry by choice.model.
    let Some(entry) = entries.iter().find(|entry| entry.id == reference_str) else {
        return Err(Refusal::new(
            &choice.model,
            "Selected model is no longer available; choose another model.",
        ));
    };

    if let Some(floor_reason) = models.configured_gemini_floor_error(&entry.id) {
        return Err(Refusal::new(&choice.model, floor_reason));
    }

    let is_auto = choice.model.is_auto() || models.hosted_automatic(entry);

    // (2) Target::Auto and !function.accepts_auto() -> Refusal.
    if is_auto && !function.accepts_auto() {
        return Err(Refusal::new(
            &choice.model,
            "This needs a specific model; choose one.",
        ));
    }

    if is_auto {
        // (3) Entry without a client -> Refusal with its unavailable_reason.
        let Some(automatic) = entry.client.as_ref() else {
            return Err(Refusal::new(
                &choice.model,
                entry
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Selected model is unavailable.".into()),
            ));
        };
        let mode = choice.route.as_deref().unwrap_or("automatic");
        let caps = models
            .routed_capabilities(&entry.id)
            .and_then(|res| res.ok())
            .flatten();
        let resolved_thinking = if mode == "automatic" {
            if caps.as_ref().is_some_and(|c| !c.automatic) {
                return Err(Refusal::new(
                    &choice.model,
                    "No current eligible model is available for this provider. Refresh models in Settings.",
                ));
            }
            if choice.thinking.is_some() {
                return Err(Refusal::new(
                    &choice.model,
                    "Automatic routing uses the provider's default thinking level.",
                ));
            }
            None
        } else if let Some(caps) = &caps {
            let Some(route) = caps.models.iter().find(|r| r.mode == mode) else {
                return Err(Refusal::new(
                    &choice.model,
                    format!(
                        "Selected route '{mode}' is no longer available; choose another model."
                    ),
                ));
            };
            resolve_route_thinking(
                &entry.provider,
                &route.efforts,
                choice.thinking.as_deref(),
                &choice.model,
            )?
        } else {
            choice.thinking.clone()
        };
        return Ok(PreparedChoice {
            client: Arc::clone(automatic),
            entry: entry.clone(),
            reference: choice.model.clone(),
            selection: TurnSelection {
                mode: mode.to_owned(),
                reasoning_effort: resolved_thinking.clone(),
            },
            needs_route_resolution: true,
            route: choice.route.clone(),
            thinking: resolved_thinking,
        });
    }

    // (5) Concrete OpenAI, Anthropic or Gemini model: through its automatic
    // entry's explicit route when available.
    if let Some((automatic, route)) = crate::function_model::routed_entry_for_concrete(
        models,
        &entries,
        &entry.provider,
        &entry.id,
    ) {
        let Some(automatic) = automatic else {
            return Err(Refusal::new(
                &choice.model,
                entry
                    .unavailable_reason
                    .clone()
                    .unwrap_or_else(|| "Selected model is unavailable.".into()),
            ));
        };
        let resolved_thinking = resolve_route_thinking(
            &entry.provider,
            &route.efforts,
            choice.thinking.as_deref(),
            &choice.model,
        )?;
        return Ok(PreparedChoice {
            client: Arc::clone(&automatic),
            entry: entry.clone(),
            reference: choice.model.clone(),
            selection: TurnSelection {
                mode: route.mode,
                reasoning_effort: resolved_thinking.clone(),
            },
            needs_route_resolution: true,
            route: None,
            thinking: resolved_thinking,
        });
    }

    // (6) Direct entry client.
    let Some(base_client) = entry.client.as_ref() else {
        return Err(Refusal::new(
            &choice.model,
            entry
                .unavailable_reason
                .clone()
                .unwrap_or_else(|| "Selected model is unavailable.".into()),
        ));
    };

    let mut client = Arc::clone(base_client);
    let offered = crate::function_model::levels_for_entry(models, &entries, entry);
    let resolved_thinking = if let Some(level) = choice.thinking.as_deref() {
        if !offered.iter().any(|l| l == level) {
            return Err(Refusal::new(
                &choice.model,
                "Choose a thinking level this model offers.",
            ));
        }
        Some(level.to_owned())
    } else {
        crate::function_model::default_level_for_entry(models, &entries, entry, &offered)
    };
    if let Some(level) = resolved_thinking.as_deref() {
        crate::http::providers::resolve_client_thinking(
            client.as_ref(),
            &entry.provider,
            Some(level),
        )
        .map_err(|err| Refusal::new(&choice.model, err))?;
        client = client.with_thinking_override(Some(level)).ok_or_else(|| {
            Refusal::new(&choice.model, "Choose a thinking level this model offers.")
        })?;
    }

    Ok(PreparedChoice {
        client,
        entry: entry.clone(),
        reference: choice.model.clone(),
        selection: TurnSelection::default(),
        needs_route_resolution: false,
        route: None,
        thinking: resolved_thinking,
    })
}

/// DET-PAP-436: resolve `choice` for `function` without ever substituting
/// another entry.
pub async fn resolve(
    models: &ModelRegistry,
    function: Function,
    choice: &ModelChoice,
    instruction: &str,
    tools: &[ToolSpec],
) -> Result<Resolved, Refusal> {
    let prepared = prepare_choice(models, function, choice)?;
    let client = if prepared.needs_route_resolution {
        let resolved = prepared
            .client
            .resolve_turn(route_request(instruction, prepared.selection, tools))
            .await
            .map_err(|err| Refusal::from_llm(&choice.model, err))?;
        if choice.model.is_auto() {
            resolved.map_or(prepared.client, |r| r.client)
        } else {
            resolved.map(|r| r.client).ok_or_else(|| {
                Refusal::new(
                    &choice.model,
                    "Selected model is no longer available; choose another model.",
                )
            })?
        }
    } else {
        match prepared
            .client
            .resolve_turn(route_request(instruction, TurnSelection::default(), tools))
            .await
            .map_err(|err| Refusal::from_llm(&choice.model, err))?
        {
            Some(resolved) => resolved.client,
            None => prepared.client,
        }
    };

    Ok(Resolved {
        client,
        entry: prepared.entry,
        reference: prepared.reference,
        route: prepared.route,
        thinking: prepared.thinking,
    })
}

pub fn tool_loop_of(resolved: &Resolved) -> ToolLoopConfig {
    resolved.entry.tool_loop
}
