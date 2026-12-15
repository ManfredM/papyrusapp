//! Configured provider registry and adapter construction.

use super::*;

/// Construct one provider client from resolved configuration (REQ-PAP-040,
/// REQ-PAP-064). Kept in the provider layer so the live model registry can
/// rebuild an affected cloud client after a Keychain mutation.
pub fn client_from_config(cfg: &crate::config::LlmConfig) -> Result<Arc<dyn LlmClient>, String> {
    // REQ-PAP-123: the declared capacity rides along with every client through
    // one builder call, so adding it changed no constructor's arity.
    let window = cfg.context_window;
    // REQ-PAP-025 (issue #1361): a provider's own search is its fact; the
    // author's switch, applied per turn, decides whether it is used.
    let web_search = super::web_search::supported(&cfg.provider);
    let client: Arc<dyn LlmClient> = match cfg.provider.as_str() {
        "ollama" => Arc::new(
            ollama::OllamaClient::new(cfg.url.clone(), cfg.model.clone())
                .with_context_window(window),
        ),
        "ollama-cloud" => Arc::new(
            ollama::OllamaClient::with_api_key(
                cfg.url.clone(),
                cfg.model.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "ollama-cloud API key is unavailable".to_string())?,
            )
            .with_context_window(window)
            .with_file_capability(cfg.file_upload.as_ref()),
        ),
        "gemini" if cfg.model == "gemini-auto-router" => Arc::new(
            gemini::GeminiAutoClient::new(
                cfg.url.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "Gemini API key is unavailable".to_string())?,
                web_search,
            )
            .with_chaining(cfg.chaining),
        ),
        // REQ-PAP-354 / UT-PAP-651: a retained fixed preference cannot
        // bypass discovery's version floor, including preparation callers.
        "gemini" if crate::config::gemini_authoring_family(&cfg.model).is_none() => {
            return Err(crate::config::GEMINI_AUTHORING_MINIMUM_ERROR.into());
        }
        "gemini" => Arc::new(
            gemini::GeminiClient::new(
                cfg.url.clone(),
                cfg.model.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "Gemini API key is unavailable".to_string())?,
                web_search,
                cfg.thinking_level.clone(),
            )
            .with_chaining(cfg.chaining)
            .with_context_window(window),
        ),
        "xai" => Arc::new(
            xai::XaiClient::new(
                cfg.url.clone(),
                cfg.model.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "xAI API key is unavailable".to_string())?,
                web_search,
            )
            .with_chaining(cfg.chaining)
            .with_context_window(window),
        ),
        "openai" => Arc::new(
            openai::OpenAiAutoClient::new(
                cfg.url.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "OpenAI API key is unavailable".to_string())?,
                web_search,
            )
            .with_fixed_model(&cfg.model),
        ),
        "anthropic" => Arc::new(
            anthropic::AnthropicAutoClient::new(
                cfg.url.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "Anthropic API key is unavailable".to_string())?,
                web_search,
            )
            .with_inference_geo(cfg.inference_geo.clone())
            .with_fixed_model(&cfg.model),
        ),
        "moonshot" => Arc::new(
            moonshot::MoonshotClient::new(
                cfg.url.clone(),
                cfg.model.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "Moonshot API key is unavailable".to_string())?,
            )
            .with_thinking_level(cfg.thinking_level.clone())
            .with_context_window(window),
        ),
        "deepseek" => Arc::new(
            deepseek::DeepSeekClient::new(
                cfg.url.clone(),
                cfg.model.clone(),
                cfg.api_key
                    .clone()
                    .ok_or_else(|| "DeepSeek API key is unavailable".to_string())?,
            )
            .with_thinking_level(cfg.thinking_level.clone())
            .with_context_window(window),
        ),
        "prism" => {
            Arc::new(llamacpp::LlamaCppClient::prism(cfg.model.clone()).with_context_window(window))
        }
        "mistralrs" => match crate::native_engine::selected() {
            crate::native_engine::NativeEngineKind::LlamaCpp => Arc::new(
                llamacpp::LlamaCppClient::new(
                    cfg.model.clone(),
                    cfg.native
                        .clone()
                        .ok_or_else(|| "native model options are unavailable".to_string())?,
                )
                .with_context_window(window)
                .with_thinking_level(cfg.thinking_level.clone()),
            ),
            crate::native_engine::NativeEngineKind::MistralRs => {
                #[cfg(feature = "native-inference")]
                {
                    Arc::new(
                        mistralrs::MistralRsClient::new(
                            cfg.model.clone(),
                            cfg.native
                                .clone()
                                .ok_or_else(|| "mistral.rs options are unavailable".to_string())?,
                        )
                        .with_context_window(window),
                    )
                }
                #[cfg(not(feature = "native-inference"))]
                {
                    return Err(
                        "llm.provider 'mistralrs' requires a Papyrus build with native inference"
                            .to_string(),
                    );
                }
            }
        },
        other => return Err(format!("unsupported llm.provider '{other}'")),
    };
    Ok(client)
}
