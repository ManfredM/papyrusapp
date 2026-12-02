use super::*;

fn dialog(count: usize, bytes: usize) -> Vec<ToolMessage> {
    (0..count)
        .map(|index| {
            let text = format!("entry-{index}-{}", "x".repeat(bytes));
            if index % 2 == 0 {
                ToolMessage::User(text)
            } else {
                ToolMessage::Assistant(text)
            }
        })
        .collect()
}

#[test]
fn ut_pap_220_openai_visible_context_is_bounded_and_private() {
    // CONFORMANCE: REQ-PAP-192 / UT-PAP-220
    // COUNTEREXAMPLE: OpenAI routing receives tool/private traffic, invalid
    // UTF-8, more than 24 entries, or more than 24 KiB of recent history.
    let mut history = vec![
        ToolMessage::System("private system".into()),
        ToolMessage::ToolResult {
            call_id: "private-call".into(),
            name: "read_element".into(),
            content: "private tool result".into(),
        },
    ];
    for index in 0..30 {
        let text = format!("entry-{index}-{}", "界".repeat(500));
        history.push(if index % 2 == 0 {
            ToolMessage::User(text)
        } else {
            ToolMessage::Assistant(text)
        });
    }
    let plan = OpenAiTurnContext::plan(history, Some("current insight".into()), None, None);
    assert!(plan.compaction_input().is_some());
    let (context, _) = plan.finish(None);
    assert_eq!(context.visible().len(), 30);
    assert_eq!(
        message_bytes(context.visible()),
        (0..30)
            .map(|index| format!("entry-{index}-{}", "界".repeat(500)).len())
            .sum::<usize>()
    );
    let rendered = serde_json::to_string(&context.classifier_items()).unwrap();
    assert!(rendered.contains("entry-29"));
    assert!(!rendered.contains("private system"));
    assert!(!rendered.contains("private tool result"));
}

#[test]
fn ut_pap_221_openai_compaction_is_volume_driven_and_prefix_bound() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: OpenAI compacts every turn, trusts a sidecar for a
    // changed prefix, or changes/drops canonical compact output.
    let history = dialog(25, 16);
    let initial = OpenAiTurnContext::plan(history.clone(), None, None, None);
    assert_eq!(initial.compaction_input().unwrap().len(), 1);
    let opaque = vec![json!({"type":"compaction","encrypted_content":"opaque"})];
    let (context, state) = initial.finish(Some(opaque.clone()));
    let state = state.expect("initial compaction state");
    assert_eq!(&context.classifier_items()[0], &opaque[0]);

    let under = OpenAiTurnContext::plan(dialog(32, 16), None, None, Some(state.clone()));
    assert!(under.compaction_input().is_none());
    let threshold = OpenAiTurnContext::plan(dialog(33, 16), None, None, Some(state.clone()));
    let input = threshold
        .compaction_input()
        .expect("eight displaced entries");
    assert_eq!(&input[0], &opaque[0]);
    assert_eq!(input.len(), 9);

    let mut byte_threshold = history.clone();
    byte_threshold[1] = ToolMessage::Assistant("z".repeat(RECOMPACT_BYTES));
    byte_threshold.push(ToolMessage::User("new tail".into()));
    let byte_plan = OpenAiTurnContext::plan(byte_threshold, None, None, Some(state.clone()));
    assert_eq!(byte_plan.compaction_input().unwrap().len(), 2);

    for invalid_state in [
        OpenAiCompactionState {
            version: COMPACTION_VERSION + 1,
            ..state.clone()
        },
        OpenAiCompactionState {
            covered_entries: history.len() + 1,
            ..state.clone()
        },
        OpenAiCompactionState {
            output: Vec::new(),
            ..state.clone()
        },
    ] {
        let rejected = OpenAiTurnContext::plan(history.clone(), None, None, Some(invalid_state));
        assert!(rejected.compaction_input().is_some());
        assert_ne!(rejected.compaction_input().unwrap()[0], opaque[0]);
    }

    let mut changed = history;
    changed[0] = ToolMessage::User("mutated prefix".into());
    let invalid = OpenAiTurnContext::plan(changed, None, None, Some(state));
    assert!(invalid.compaction_input().is_some());
    assert_ne!(invalid.compaction_input().unwrap()[0], opaque[0]);
    assert!(!valid_compaction_output(&[]));
}

#[test]
fn ut_pap_221_openai_context_injects_before_current_instruction() {
    // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
    // COUNTEREXAMPLE: A newly selected OpenAI model receives the current
    // instruction without canonical dialog and current insight.
    let context = OpenAiTurnContext::new(
        vec![
            ToolMessage::User("Frühere Frage".into()),
            ToolMessage::Assistant("Frühere Antwort".into()),
        ],
        Some("Zusammenfassung des Dokuments".into()),
    );
    let items = context.execution_items();
    assert_eq!(items[0], json!({"role":"user","content":"Frühere Frage"}));
    assert_eq!(
        items[1],
        json!({"role":"assistant","content":"Frühere Antwort"})
    );
    assert_eq!(items[2]["role"], "system");
    assert!(items[2]["content"]
        .as_str()
        .unwrap()
        .contains("Zusammenfassung des Dokuments"));
}

#[test]
fn ut_pap_645_guard_removal_keeps_whole_history_when_compaction_fails() {
    // CONFORMANCE: REQ-PAP-352 / UT-PAP-645
    // COUNTEREXAMPLE: the oldest visible message is clipped or a failed compaction forgets displaced input.
    for size in [1, 3000, 30_000] {
        let mut history = dialog(40, size);
        history.push(ToolMessage::User(format!("FIRST{}LAST", "界".repeat(size))));
        let expected = messages_to_items(&history);
        let plan = OpenAiTurnContext::plan(history.clone(), None, None, None);
        let (context, update) = plan.finish(None);
        assert!(update.is_none());
        assert_eq!(
            context.execution_items(),
            expected,
            "complete failed-maintenance fallback"
        );
        let plan = OpenAiTurnContext::plan(history, None, None, None);
        let input = plan.compaction_input().unwrap().to_vec();
        let opaque = vec![json!({"type":"compaction","encrypted_content":"kept"})];
        let (context, state) = plan.finish(Some(opaque.clone()));
        let mut reconstructed = input;
        reconstructed.extend(messages_to_items(context.visible()));
        assert_eq!(
            reconstructed, expected,
            "no clipped boundary even on success"
        );
        assert_eq!(context.execution_items()[0], opaque[0]);
        assert!(state.is_some());
    }
}
