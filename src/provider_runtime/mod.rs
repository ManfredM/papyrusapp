//! Provider application-policy composition root (REQ-PAP-273/275).
//! Only registration knows concrete adapters; coordination stays neutral.
mod coordinator;
pub use coordinator::*;
mod switch;
pub(crate) use switch::forget_conversation_provider;
pub use switch::switch_conversation_provider;
pub mod options;

static DEFAULT: DefaultPolicy = DefaultPolicy;
static OPENAI: crate::llm::openai::application::Policy = crate::llm::openai::application::Policy;
static ANTHROPIC: crate::llm::anthropic::application::Policy =
    crate::llm::anthropic::application::Policy;
static XAI: crate::llm::xai::application::Policy = crate::llm::xai::application::Policy;
static GEMINI: crate::llm::gemini::application::Policy = crate::llm::gemini::application::Policy;
static MOONSHOT: crate::llm::moonshot::application::Policy =
    crate::llm::moonshot::application::Policy;
static DEEPSEEK: crate::llm::deepseek::application::Policy =
    crate::llm::deepseek::application::Policy;

// Keep the established document lock order: replay lease, retained context,
// then routed conversation. Register owners even without configured clients.
pub fn policies() -> [&'static dyn ProviderPolicy; 6] {
    [&ANTHROPIC, &MOONSHOT, &DEEPSEEK, &GEMINI, &XAI, &OPENAI]
}
pub fn policy(provider: &str) -> &'static dyn ProviderPolicy {
    policies()
        .into_iter()
        .find(|policy| policy.provider() == provider)
        .unwrap_or(&DEFAULT)
}
struct DefaultPolicy;
#[async_trait::async_trait]
impl ProviderPolicy for DefaultPolicy {}
