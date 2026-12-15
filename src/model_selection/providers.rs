//! DET-PAP-435 / REQ-PAP-429: single canonical provider display-name and
//! locality table. Mirrored in `design-system/model-providers.js`.
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderGroupInfo {
    /// Canonical group identifier (e.g. `"anthropic"`, `"papyrus"`, `"ollama-cloud"`).
    pub id: Cow<'static, str>,
    /// User-facing display name (`"Anthropic Claude"`, `"Papyrus local"`, …).
    pub name: Cow<'static, str>,
    /// `"online"` or `"this_computer"`.
    pub runs: &'static str,
}

/// One table of provider display names and where their models run.
/// `mistralrs` and `prism` share the `"papyrus"` group (`"Papyrus local"`, `"this_computer"`).
pub fn provider_group(provider: &str) -> ProviderGroupInfo {
    match provider {
        "openai" => ProviderGroupInfo {
            id: Cow::Borrowed("openai"),
            name: Cow::Borrowed("OpenAI"),
            runs: "online",
        },
        "anthropic" => ProviderGroupInfo {
            id: Cow::Borrowed("anthropic"),
            name: Cow::Borrowed("Anthropic Claude"),
            runs: "online",
        },
        "gemini" => ProviderGroupInfo {
            id: Cow::Borrowed("gemini"),
            name: Cow::Borrowed("Google Gemini"),
            runs: "online",
        },
        "xai" => ProviderGroupInfo {
            id: Cow::Borrowed("xai"),
            name: Cow::Borrowed("xAI Grok"),
            runs: "online",
        },
        "deepseek" => ProviderGroupInfo {
            id: Cow::Borrowed("deepseek"),
            name: Cow::Borrowed("DeepSeek"),
            runs: "online",
        },
        "moonshot" => ProviderGroupInfo {
            id: Cow::Borrowed("moonshot"),
            name: Cow::Borrowed("Moonshot"),
            runs: "online",
        },
        "ollama-cloud" => ProviderGroupInfo {
            id: Cow::Borrowed("ollama-cloud"),
            name: Cow::Borrowed("Ollama Cloud"),
            runs: "online",
        },
        "lent" => ProviderGroupInfo {
            id: Cow::Borrowed("lent"),
            name: Cow::Borrowed("Lent by peers"),
            runs: "online",
        },
        "mistralrs" | "prism" | "papyrus" => ProviderGroupInfo {
            id: Cow::Borrowed("papyrus"),
            name: Cow::Borrowed("Papyrus local"),
            runs: "this_computer",
        },
        // Papyrus ships no local Ollama provider (Ollama is offered online as
        // Ollama Cloud); explicit `provider: ollama` entries stay supported
        // only for custom configurations and loopback test fixtures.
        "ollama" => ProviderGroupInfo {
            id: Cow::Borrowed("ollama"),
            name: Cow::Borrowed("Ollama"),
            runs: "this_computer",
        },
        other => ProviderGroupInfo {
            id: Cow::Owned(other.to_owned()),
            name: Cow::Owned(other.to_owned()),
            runs: if crate::config::serving_origin(other).is_some_and(|o| o.local) {
                "this_computer"
            } else {
                "online"
            },
        },
    }
}

pub fn display_name(provider: &str) -> Cow<'static, str> {
    provider_group(provider).name
}
