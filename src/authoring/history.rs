//! Bounded pull-based authoring history projection (DD-015).

use crate::store::ChatTurn;
use crate::tools::{floor_boundary, READ_BUDGET};

/// DD-015, REQ-PAP-162 (issue #1650): the most recent `requested` entries that
/// fit the read budget, newest kept first and returned in chronological
/// order. Only an entry that alone exceeds the budget is shortened, and the
/// result says how many requested entries were left out.
pub(crate) fn recent(history: &[ChatTurn], requested: Option<u64>) -> String {
    if history.is_empty() {
        return "(no earlier dialog entries)".into();
    }
    let count = requested.unwrap_or(10).clamp(1, 50) as usize;
    let start = history.len().saturating_sub(count);
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0;
    for turn in history[start..].iter().rev() {
        let line = format!("{}: {}", turn.role, turn.model_history_text());
        let separator = usize::from(!kept.is_empty());
        if used + separator + line.len() <= READ_BUDGET {
            used += separator + line.len();
            kept.push(line);
            continue;
        }
        if kept.is_empty() {
            let note = format!(" (shortened from {} characters)", line.chars().count());
            let cut = floor_boundary(&line, READ_BUDGET.saturating_sub(note.len()));
            kept.push(format!("{}{note}", &line[..cut]));
        }
        break;
    }
    let left_out = (history.len() - start) - kept.len();
    kept.reverse();
    let entries = kept.join("\n");
    if left_out == 0 {
        entries
    } else {
        format!("({left_out} earlier entries left out to stay within the read budget)\n{entries}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(role: &str, text: &str) -> ChatTurn {
        serde_json::from_value(serde_json::json!({
            "role": role,
            "text": text,
            "timestamp": "2026-11-19T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn ut_pap_997_chat_history_fits_the_read_budget() {
        // CONFORMANCE: REQ-PAP-162 / UT-PAP-997
        // COUNTEREXAMPLE: one long pasted entry makes the result exceed the
        // budget, newest entries are dropped before older ones, or omissions
        // are silent.
        let mut history: Vec<ChatTurn> =
            (0..10).map(|i| turn("user", &format!("old {i}"))).collect();
        let huge = "ä".repeat(100 * 1024); // 200 KiB of two-byte characters
        history.push(turn("user", &huge));
        for i in 0..3 {
            history.push(turn("assistant", &format!("new {i}")));
        }

        let all = recent(&history, Some(50));
        assert!(all.len() <= READ_BUDGET + 128, "{} bytes", all.len());
        assert_eq!(
            all,
            "(11 earlier entries left out to stay within the read budget)\n\
             assistant: new 0\nassistant: new 1\nassistant: new 2"
        );

        // The newest entry alone exceeds the budget: it is shortened, never
        // dropped, and the cut lands on a character boundary.
        let newest_huge: Vec<ChatTurn> = vec![turn("user", "before"), turn("user", &huge)];
        let shortened = recent(&newest_huge, Some(2));
        assert!(
            shortened.len() <= READ_BUDGET + 128,
            "{} bytes",
            shortened.len()
        );
        assert!(shortened
            .starts_with("(1 earlier entries left out to stay within the read budget)\nuser: ää"));
        assert!(
            shortened.ends_with(" (shortened from 102406 characters)"),
            "{}",
            &shortened[shortened.len() - 60..]
        );

        // Within the budget nothing changes.
        assert_eq!(
            recent(&history, Some(3)),
            "assistant: new 0\nassistant: new 1\nassistant: new 2"
        );
        assert_eq!(recent(&[], Some(3)), "(no earlier dialog entries)");
    }

    #[test]
    fn ut_pap_1206_recent_history_projects_comment_reference_without_mutating_text() {
        // CONFORMANCE: REQ-PAP-460 / UT-PAP-1206
        // COUNTEREXAMPLE: pull history omits comment reference target context or
        // mutates the raw stored ChatTurn.text.
        let mut commented: ChatTurn = serde_json::from_value(serde_json::json!({
            "role": "user",
            "text": "/ste Tighten @Brief",
            "timestamp": "2026-12-09T10:00:00Z",
            "comment_reference": {
                "quote": "Opening \"draft\" paragraph",
                "anchor": "p-1",
                "tag": "p"
            }
        }))
        .unwrap();
        let projected = recent(&[commented.clone()], Some(5));
        assert_eq!(
            projected,
            "user: [Comment on \"Opening 'draft' paragraph\"]: /ste Tighten @Brief"
        );
        assert_eq!(commented.text, "/ste Tighten @Brief");

        commented.comment_reference = Some(crate::store::CommentReference {
            quote: "x".repeat(200),
            anchor: None,
            tag: Some("p".into()),
            style_id: None,
            style_label: None,
            destination: None,
        });
        let long_projected = recent(&[commented], Some(5));
        assert!(long_projected.starts_with("user: [Comment on \""));
        assert!(long_projected.contains("…\"]: /ste Tighten @Brief"));
    }
}
