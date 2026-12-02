//! REQ-PAP-351 / DET-PAP-344: preparation never opens the microphone.
pub(crate) async fn prepare(
    specs: &[crate::llm::ToolSpec],
    events: &tokio::sync::mpsc::UnboundedSender<serde_json::Value>,
) -> String {
    if !specs.iter().any(|spec| spec.name == "prepare_listening") {
        return "error: listening preparation is available only in the main conversation".into();
    }
    match crate::speech::listening::prepare().await {
        Ok(()) => {
            let _ = events.send(serde_json::json!({"type":"listening_prepared"}));
            "Speaker-aware listening is prepared for the next microphone capture in this conversation. Recording has NOT started. Ask the author to press the microphone, then Stop and review the timestamped speaker transcript before sending it. Approximate timing and speaker uncertainty are shown explicitly. This development feature has not been qualified for all languages.".into()
        }
        Err(error) => format!("error: {error}"),
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn ut_pap_635_preparation_is_main_conversation_only() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: a helper can arm the author's next microphone session.
        let main = super::super::compose_tool_specs(false);
        let helpers = super::super::helper_tool_specs();
        assert_eq!(
            main.iter()
                .filter(|s| s.name == "prepare_listening")
                .count(),
            1
        );
        assert!(!helpers.iter().any(|s| s.name == "prepare_listening"));
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: a shipping build still refuses the listening runtime as
        // development-only after the owner admitted listening (issue #1257).
        if let Err(error) = crate::speech::listening::library_path() {
            assert!(!error.contains("only in Papyrus Dev"), "{error}");
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(super::prepare(&helpers, &tx).await.starts_with("error:"));
        assert!(rx.try_recv().is_err());
    }
}
