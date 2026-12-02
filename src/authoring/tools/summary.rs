//! REQ-PAP-355 / DET-PAP-348: shared readers over an immutable saved snapshot.
use crate::authoring::turn::ConversationDomain;
use crate::llm::{LlmError, ToolCall, ToolSpec};

// REQ-PAP-355/358 / DET-PAP-348/351: captured readers share inference,
// continuation and accounting while retaining domain-specific fallback data.
pub(crate) trait SummaryReader: ConversationDomain {
    fn specs(&self) -> &[ToolSpec];
    fn fallback_user(&self, overview: &str) -> String;
}

pub(crate) struct SummaryDocument {
    body: String,
    annotated: String,
    specs: Vec<ToolSpec>,
}

impl SummaryReader for SummaryDocument {
    fn specs(&self) -> &[ToolSpec] {
        self.specs()
    }
    fn fallback_user(&self, overview: &str) -> String {
        // REQ-PAP-162 (issue #1650): a model without tools still receives the
        // placeholder view, never embedded images or payloads, and at most the
        // read budget of it, flagged with its full length when cut.
        let projected = crate::doc_images::substitute(self.body());
        let cut = crate::tools::floor_boundary(&projected, crate::tools::READ_BUDGET);
        let mut user =
            serde_json::json!({"overview":overview,"authored_body_html":&projected[..cut]});
        if cut < projected.len() {
            user["authored_body_html_excerpt"] = serde_json::json!(true);
            user["authored_body_html_bytes"] = serde_json::json!(projected.len());
        }
        user.to_string()
    }
}

impl SummaryDocument {
    pub(crate) fn new(body: &str) -> Self {
        Self {
            body: body.to_owned(),
            annotated: crate::tools::annotate(body),
            specs: super::tool_specs()
                .into_iter()
                .filter(|spec| matches!(spec.name.as_str(), "get_outline" | "read_element"))
                .collect(),
        }
    }
    pub(crate) fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }
    pub(crate) fn body(&self) -> &str {
        &self.body
    }
}

#[async_trait::async_trait]
impl ConversationDomain for SummaryDocument {
    /// Issue #1687: a background summary treats an empty answer as a failed
    /// preparation, never as an answer to show.
    fn answers_author(&self) -> bool {
        false
    }
    fn check_live(&self) -> Result<(), LlmError> {
        Ok(())
    }
    fn is_write(&self, _name: &str) -> bool {
        false
    }
    fn handles(&self, name: &str) -> bool {
        self.specs.iter().any(|spec| spec.name == name)
    }
    fn has_changes(&self) -> bool {
        false
    }
    async fn dispatch(&self, call: &ToolCall) -> Result<(String, bool), LlmError> {
        let refused = |message: &str| Ok((format!("error: {message}"), false));
        let Some(spec) = self.specs.iter().find(|spec| spec.name == call.name) else {
            return refused("Summary generation has read-only access to this document");
        };
        if let Err(error) = crate::llm::validate_tool_arguments(spec, &call.arguments) {
            return refused(&error);
        }
        if call.arguments.get("source_id").is_some() {
            return refused("Summary generation cannot read another source");
        }
        let outcome = super::dispatch(call, &self.annotated, false, &[], &[], &Default::default());
        debug_assert!(outcome.new_body.is_none());
        Ok((outcome.result_text, false))
    }
}
