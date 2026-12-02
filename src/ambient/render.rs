//! REQ-PAP-365 / DET-PAP-359 (issue #1092): the finished conversation as one
//! document section. Every transcript and model text is inserted as text.
use super::fragment::clock;
use super::session::{SegmentReason, Timeline};
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use std::cell::RefCell;
use std::collections::BTreeMap;

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The localized copy the browser supplies with Finish.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Copy {
    /// e.g. "Conversation, 19 October 2026, 09:12" in the author's language.
    pub(crate) heading: String,
    /// Shown where a new listening segment began.
    pub(crate) segment: String,
    /// Issue #1131: shown where listening continued on a fresh stream.
    #[serde(default)]
    pub(crate) continued: Option<String>,
    /// Issue #1107: per feedback `seq`, the chat renderer's HTML of its text.
    #[serde(default)]
    pub(crate) feedback_html: BTreeMap<u64, String>,
    /// Issue #1149: the author's decision on open corrections, if asked.
    #[serde(default)]
    pub(crate) corrections: Option<super::session::FinishCorrections>,
    /// Issue #1371: names a stretch that stays not transcribed.
    #[serde(default)]
    pub(crate) not_transcribed: Option<String>,
}

/// Issue #1107 / DET-PAP-359: the elements the chat Markdown renderer emits
/// and the document may receive.
const FORMATTED: &[&str] = &[
    "p",
    "br",
    "strong",
    "em",
    "b",
    "i",
    "s",
    "del",
    "code",
    "pre",
    "ul",
    "ol",
    "li",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "hr",
    "table",
    "thead",
    "tbody",
    "tr",
    "th",
    "td",
    "a",
    "sup",
    "sub",
    "small",
];

fn attribute(tag: &str, name: &str, value: &str) -> Option<String> {
    let safe = match (tag, name) {
        ("a", "href") => {
            let lower = value.trim().to_ascii_lowercase();
            ["http://", "https://", "mailto:"]
                .iter()
                .any(|scheme| lower.starts_with(scheme))
        }
        ("th" | "td", "data-align") => matches!(value, "left" | "center" | "right"),
        _ => return None,
    };
    safe.then(|| format!(" {name}=\"{}\"", escape(value)))
}

/// Re-serializes the renderer's HTML from its tokens with only the formatted
/// elements and their allowed attributes; `None` for anything else, so the
/// caller inserts the text instead. Unknown attributes (`target`, `rel`) are
/// dropped; an unknown element, a comment or unbalanced tags refuse.
pub(crate) fn formatted(html: &str) -> Option<String> {
    #[derive(Default)]
    struct State {
        out: String,
        open: Vec<String>,
        refused: bool,
    }
    struct Sink(RefCell<State>);
    impl TokenSink for Sink {
        type Handle = ();
        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            let mut state = self.0.borrow_mut();
            match token {
                Token::TagToken(tag) => {
                    let name = tag.name.to_string();
                    if !FORMATTED.contains(&name.as_str()) {
                        state.refused = true;
                    } else if tag.kind == TagKind::StartTag {
                        let mut text = format!("<{name}");
                        for attr in &tag.attrs {
                            if let Some(kept) =
                                attribute(&name, attr.name.local.as_ref(), &attr.value)
                            {
                                text.push_str(&kept);
                            }
                        }
                        text.push('>');
                        state.out.push_str(&text);
                        if !matches!(name.as_str(), "br" | "hr") {
                            state.open.push(name);
                        }
                    } else if matches!(name.as_str(), "br" | "hr") {
                        state.refused = true;
                    } else if state.open.pop().as_deref() == Some(&name) {
                        state.out.push_str(&format!("</{name}>"));
                    } else {
                        state.refused = true;
                    }
                }
                Token::CharacterTokens(text) => state.out.push_str(&escape(&text)),
                Token::EOFToken | Token::ParseError(_) => {}
                _ => state.refused = true,
            }
            TokenSinkResult::Continue
        }
    }
    let queue = BufferQueue::default();
    queue.push_back(html.into());
    let tokenizer = Tokenizer::new(Sink(RefCell::new(State::default())), Default::default());
    let _ = tokenizer.feed(&queue);
    tokenizer.end();
    let state = tokenizer.sink.0.into_inner();
    (!state.refused && state.open.is_empty() && !state.out.trim().is_empty()).then_some(state.out)
}

pub(crate) fn marker(session_id: &str) -> String {
    format!("data-papyrus-ambient=\"{}\"", escape(session_id))
}

/// `None` for an empty session. Feedback item *i* follows the last turn (in
/// timeline order) that started at or before its anchor; items before every
/// turn come first; ties keep arrival order. Failures are never inserted.
pub(crate) fn section(session_id: &str, timeline: &Timeline, copy: &Copy) -> Option<String> {
    if timeline.is_empty() {
        return None;
    }
    let turns = &timeline.turns;
    let place = |anchor: u64| turns.iter().rposition(|t| t.start_sample <= anchor);
    // Issue #1107: formatted like the workspace shows it, or as text.
    let feedback = |item: &super::session::FeedbackItem| match copy
        .feedback_html
        .get(&item.seq)
        .and_then(|html| formatted(html))
    {
        Some(body) => format!(
            "<aside data-papyrus-ambient-feedback><time>{}</time>{body}</aside>",
            clock(item.anchor_sample)
        ),
        None => format!(
            "<aside data-papyrus-ambient-feedback><time>{}</time> {}</aside>",
            clock(item.anchor_sample),
            escape(&item.text)
        ),
    };
    let mut html = format!(
        "<section {}><h2>{}</h2>",
        marker(session_id),
        escape(&copy.heading)
    );
    for item in timeline
        .feedback
        .iter()
        .filter(|f| place(f.anchor_sample).is_none())
    {
        html.push_str(&feedback(item));
    }
    // Issue #1371: a stretch that stays not transcribed, in its place in time.
    let gap = |gap: &super::session::Gap| {
        format!(
            "<p data-papyrus-ambient-gap>{} (<time>{}</time>–<time>{}</time>)</p>",
            escape(copy.not_transcribed.as_deref().unwrap_or("Not transcribed")),
            clock(gap.start_sample),
            clock(gap.end_sample)
        )
    };
    let mut gaps: Vec<_> = timeline.gaps.iter().collect();
    gaps.sort_by_key(|g| g.start_sample);
    let mut gaps = gaps.into_iter().peekable();
    for (index, turn) in turns.iter().enumerate() {
        while let Some(next) = gaps.next_if(|g| g.start_sample < turn.start_sample) {
            html.push_str(&gap(next));
        }
        if index > 0 && turn.segment > turns[index - 1].segment {
            let continued = timeline
                .segments
                .iter()
                .any(|s| s.index == turn.segment && s.reason == SegmentReason::Continued);
            let note = match (&copy.continued, continued) {
                (Some(text), true) => text,
                _ => &copy.segment,
            };
            html.push_str(&format!(
                "<p data-papyrus-ambient-segment>{}</p>",
                escape(note)
            ));
        }
        // Issue #1098: a paragraph without speaker labels carries no name.
        let name = if turn.speaker_label.is_empty() {
            String::new()
        } else {
            format!("<strong>{}</strong> ", escape(&turn.speaker_label))
        };
        html.push_str(&format!(
            "<p data-papyrus-ambient-turn>{name}<time>{}</time> {}</p>",
            clock(turn.start_sample),
            escape(turn.text.trim())
        ));
        for item in timeline
            .feedback
            .iter()
            .filter(|f| place(f.anchor_sample) == Some(index))
        {
            html.push_str(&feedback(item));
        }
    }
    for rest in gaps {
        html.push_str(&gap(rest));
    }
    html.push_str("</section>");
    Some(html)
}

/// Append after the body's last top-level element, leaving every prior byte
/// unchanged. A section already carrying this session's marker is not added
/// twice.
pub(crate) fn append(body: &str, session_id: &str, section: &str) -> Option<String> {
    if body.contains(&marker(session_id)) {
        return None;
    }
    Some(format!("{body}{section}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ambient::fragment::RATE;
    use crate::ambient::session::{FeedbackFailure, FeedbackItem, Segment, Turn};

    fn turn(seq: u64, segment: u32, label: &str, start: u64, text: &str) -> Turn {
        Turn {
            seq,
            segment,
            speaker_label: label.into(),
            start_sample: start * RATE,
            end_sample: start * RATE + RATE,
            text: text.into(),
            original: None,
            original_speaker: None,
            edited: false,
        }
    }
    fn item(seq: u64, anchor: u64, text: &str) -> FeedbackItem {
        FeedbackItem {
            seq,
            anchor_sample: anchor * RATE,
            covered_to_sample: 0,
            text: text.into(),
            covered_turn: None,
            covered_chars: None,
        }
    }

    #[test]
    fn ut_pap_711_section_order_labels_times_and_escaping() {
        // CONFORMANCE: REQ-PAP-365 / UT-PAP-711
        // COUNTEREXAMPLE: feedback lands at the end instead of where it
        // arrived, a failure is inserted, or model text becomes live markup.
        let timeline = Timeline {
            gaps: Vec::new(),
            segments: vec![
                Segment {
                    index: 0,
                    start_sample: 0,
                    reason: SegmentReason::Start,
                },
                Segment {
                    index: 1,
                    start_sample: 100 * RATE,
                    reason: SegmentReason::Failure,
                },
            ],
            turns: vec![
                turn(2, 0, "Speaker 1", 4, " Budget & <script>alert(1)</script> "),
                turn(3, 0, "Speaker 2", 19, "Agreed"),
                turn(6, 1, "Speaker uncertain", 3_725, "Back again"),
            ],
            feedback: vec![
                item(1, 2, "Before anyone spoke?"),
                item(4, 19, "Tie at 19 s, first"),
                item(5, 19, "Tie at 19 s, second <b>"),
                item(7, 3_800, "Last"),
            ],
            failures: vec![FeedbackFailure {
                seq: 8,
                anchor_sample: 5 * RATE,
                message: "provider down".into(),
            }],
        };
        let copy = Copy {
            continued: None,
            heading: "Conversation, 19 October 2026 & co".into(),
            segment: "Listening resumed; speaker labels may restart.".into(),
            feedback_html: Default::default(),
            corrections: None,
            not_transcribed: None,
        };
        let html = section("s1\"x", &timeline, &copy).unwrap();
        assert_eq!(
            html,
            concat!(
                "<section data-papyrus-ambient=\"s1&quot;x\"><h2>Conversation, 19 October 2026 &amp; co</h2>",
                "<aside data-papyrus-ambient-feedback><time>0:00:02</time> Before anyone spoke?</aside>",
                "<p data-papyrus-ambient-turn><strong>Speaker 1</strong> <time>0:00:04</time> Budget &amp; &lt;script&gt;alert(1)&lt;/script&gt;</p>",
                "<p data-papyrus-ambient-turn><strong>Speaker 2</strong> <time>0:00:19</time> Agreed</p>",
                "<aside data-papyrus-ambient-feedback><time>0:00:19</time> Tie at 19 s, first</aside>",
                "<aside data-papyrus-ambient-feedback><time>0:00:19</time> Tie at 19 s, second &lt;b&gt;</aside>",
                "<p data-papyrus-ambient-segment>Listening resumed; speaker labels may restart.</p>",
                "<p data-papyrus-ambient-turn><strong>Speaker uncertain</strong> <time>1:02:05</time> Back again</p>",
                "<aside data-papyrus-ambient-feedback><time>1:03:20</time> Last</aside>",
                "</section>"
            )
        );
        assert!(!html.contains("provider down"), "failures are not inserted");
        assert!(
            section("s", &Timeline::default(), &copy).is_none(),
            "an empty session inserts nothing"
        );
    }

    #[test]
    fn ut_pap_711_append_keeps_prior_bytes_and_never_doubles() {
        // CONFORMANCE: REQ-PAP-365 / UT-PAP-711
        // COUNTEREXAMPLE: the existing body is rewritten, or a retried Finish
        // inserts the conversation twice.
        let body = "<script type=\"application/json\" data-papyrus-state>{}</script><h1>Plan</h1><p>Existing</p>\n";
        let added = append(
            body,
            "s1",
            "<section data-papyrus-ambient=\"s1\"></section>",
        )
        .unwrap();
        assert!(added.starts_with(body), "every prior byte unchanged");
        assert!(added.ends_with("<section data-papyrus-ambient=\"s1\"></section>"));
        assert_eq!(
            append(
                &added,
                "s1",
                "<section data-papyrus-ambient=\"s1\"></section>"
            ),
            None
        );
        assert!(append(
            &added,
            "s2",
            "<section data-papyrus-ambient=\"s2\"></section>"
        )
        .is_some());
    }

    #[test]
    fn ut_pap_711_turns_without_labels_carry_no_name() {
        // CONFORMANCE: REQ-PAP-365 / UT-PAP-711
        // COUNTEREXAMPLE: a conversation without speaker labels is inserted
        // with an empty name element or a stray separator.
        let timeline = Timeline {
            gaps: Vec::new(),
            segments: vec![Segment {
                index: 0,
                start_sample: 0,
                reason: SegmentReason::Start,
            }],
            turns: vec![
                turn(1, 0, "", 4, " First paragraph "),
                turn(2, 0, "", 19, "Second"),
            ],
            feedback: vec![item(3, 20, "Ask why")],
            failures: vec![],
        };
        let copy = Copy {
            continued: None,
            heading: "Conversation, {date}".into(),
            segment: "Speaker labels may restart here.".into(),
            feedback_html: Default::default(),
            corrections: None,
            not_transcribed: None,
        };
        let html = section("abc", &timeline, &copy).unwrap();
        assert!(html.contains("<p data-papyrus-ambient-turn><time>0:00:04</time> First paragraph</p><p data-papyrus-ambient-turn><time>0:00:19</time> Second</p><aside"));
        assert!(!html.contains("<strong>"));
    }

    #[test]
    fn ut_pap_711_formatted_feedback_keeps_only_the_renderer_elements() {
        // CONFORMANCE: REQ-PAP-365 / UT-PAP-711
        // COUNTEREXAMPLE: model text becomes live HTML in the document, an
        // unsafe link or attribute survives, or a refused item vanishes.
        let list = "<p><strong>Where</strong> does it hurt?</p><ol><li>Left <em>hip</em></li><li>A &amp; B</li></ol>";
        assert_eq!(formatted(list).as_deref(), Some(list));
        assert_eq!(
            formatted("<h3>Next</h3><p><a href=\"https://example.org/a?b=1&amp;c=2\" target=\"_blank\" rel=\"noopener\">source</a><br></p>").as_deref(),
            Some("<h3>Next</h3><p><a href=\"https://example.org/a?b=1&amp;c=2\">source</a><br></p>")
        );
        assert_eq!(
            formatted("<table><thead><tr><th data-align=\"center\">A</th></tr></thead><tbody><tr><td data-align=\"x\" style=\"color:red\">1</td></tr></tbody></table>").as_deref(),
            Some("<table><thead><tr><th data-align=\"center\">A</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table>")
        );
        assert_eq!(
            formatted("<p onclick=\"x()\">Hi</p>").as_deref(),
            Some("<p>Hi</p>")
        );
        assert_eq!(
            formatted("<p><a href=\"javascript:alert(1)\">x</a></p>").as_deref(),
            Some("<p><a>x</a></p>")
        );
        for refused in [
            "<p>Hi</p><script>alert(1)</script>",
            "<style>p{}</style><p>Hi</p>",
            "<p><span class=\"math\">x</span></p>",
            "<p>Hi<!-- note --></p>",
            "<p>Hi",
            "<p>Hi</em></p>",
            "</p>",
            "",
        ] {
            assert_eq!(formatted(refused), None, "{refused}");
        }

        let timeline = Timeline {
            gaps: Vec::new(),
            turns: vec![turn(1, 1, "Speaker 1", 0, "Hello")],
            segments: vec![],
            feedback: vec![
                item(2, 3, "**Where** does it hurt?"),
                item(3, 5, "<b>raw</b>"),
            ],
            failures: vec![],
        };
        let copy = Copy {
            continued: None,
            heading: "Conversation".into(),
            segment: "Resumed".into(),
            feedback_html: [(2, list.to_owned()), (3, "<script>x</script>".to_owned())].into(),
            corrections: None,
            not_transcribed: None,
        };
        let html = section("abc", &timeline, &copy).unwrap();
        assert!(
            html.contains(&format!(
                "<aside data-papyrus-ambient-feedback><time>0:00:03</time>{list}</aside>"
            )),
            "{html}"
        );
        assert!(html.contains("<aside data-papyrus-ambient-feedback><time>0:00:05</time> &lt;b&gt;raw&lt;/b&gt;</aside>"), "{html}");
        let plain = Copy {
            feedback_html: Default::default(),
            ..copy
        };
        assert!(section("abc", &timeline, &plain)
            .unwrap()
            .contains("<time>0:00:03</time> **Where** does it hurt?</aside>"));
    }

    #[test]
    fn ut_pap_836_gap_in_the_inserted_conversation() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-836
        // COUNTEREXAMPLE: the inserted conversation hides that a stretch was
        // not transcribed, or names it out of its place in time.
        let timeline = Timeline {
            turns: vec![
                turn(1, 0, "Speaker 1", 0, "Before"),
                turn(3, 0, "Speaker 2", 30, "After"),
            ],
            segments: vec![Segment {
                index: 0,
                start_sample: 0,
                reason: SegmentReason::Start,
            }],
            gaps: vec![
                crate::ambient::session::Gap {
                    seq: 4,
                    segment: 0,
                    start_sample: 40 * RATE,
                    end_sample: 45 * RATE,
                },
                crate::ambient::session::Gap {
                    seq: 2,
                    segment: 0,
                    start_sample: 5 * RATE,
                    end_sample: 12 * RATE,
                },
            ],
            ..Timeline::default()
        };
        let copy: Copy = serde_json::from_value(serde_json::json!({
            "heading": "Conversation",
            "segment": "Listening resumed",
        }))
        .unwrap();
        let html = section("s", &timeline, &copy).unwrap();
        let before = html.find("Before").unwrap();
        let first = html
            .find("Not transcribed (<time>0:00:05</time>–<time>0:00:12</time>)")
            .unwrap();
        let after = html.find("After").unwrap();
        let last = html
            .find("Not transcribed (<time>0:00:40</time>–<time>0:00:45</time>)")
            .unwrap();
        assert!(before < first && first < after && after < last, "{html}");
        let only_gap = Timeline {
            gaps: vec![timeline.gaps[1].clone()],
            ..Timeline::default()
        };
        let localized: Copy = serde_json::from_value(serde_json::json!({
            "heading": "Gespräch",
            "segment": "x",
            "not_transcribed": "Nicht transkribiert",
        }))
        .unwrap();
        let html = section("s", &only_gap, &localized).unwrap();
        assert!(html.contains("Nicht transkribiert (<time>"), "{html}");
    }
}
