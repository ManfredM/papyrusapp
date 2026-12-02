//! REQ-PAP-363 / DET-PAP-357 (issue #1092): read the listening transcript
//! fragments REQ-PAP-351 delivers. The speech worker transports formatted
//! text, so a new voice run starts with `\n[<time> · <label>] `, where time is
//! `~MM:SS.mmm` from the start of the stream or `time uncertain`. The format is
//! owned by `crate::llm::speech_listening`; its tests round-trip through this
//! parser so the two cannot drift.

/// Samples per second on the shared listening clock.
pub(crate) const RATE: u64 = 16_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fragment {
    /// `Some` when the fragment opens a new voice run.
    pub(crate) run: Option<Run>,
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) label: String,
    /// Stream-relative start in samples; `None` when the time is uncertain.
    pub(crate) start_sample: Option<u64>,
}

pub(crate) fn parse(raw: &str) -> Fragment {
    let Some(rest) = raw.strip_prefix("\n[") else {
        return Fragment {
            run: None,
            text: raw.to_owned(),
        };
    };
    let Some((header, text)) = rest.split_once("] ") else {
        return Fragment {
            run: None,
            text: raw.to_owned(),
        };
    };
    // Issue #1098: an unlabelled paragraph carries its time only.
    let (time, label) = match header.split_once(" · ") {
        Some(pair) => pair,
        None if header == "time uncertain"
            || header.strip_prefix('~').and_then(parse_time).is_some() =>
        {
            (header, "")
        }
        None => {
            return Fragment {
                run: None,
                text: raw.to_owned(),
            }
        }
    };
    Fragment {
        run: Some(Run {
            label: label.to_owned(),
            start_sample: time.strip_prefix('~').and_then(parse_time),
        }),
        text: text.to_owned(),
    }
}

fn parse_time(time: &str) -> Option<u64> {
    let (minutes, rest) = time.split_once(':')?;
    let (seconds, millis) = rest.split_once('.')?;
    if minutes.len() < 2 || seconds.len() != 2 || millis.len() != 3 {
        return None;
    }
    let (minutes, seconds, millis): (u64, u64, u64) = (
        minutes.parse().ok()?,
        seconds.parse().ok()?,
        millis.parse().ok()?,
    );
    if seconds >= 60 {
        return None;
    }
    Some(((minutes * 60 + seconds) * 1000 + millis) * RATE / 1000)
}

/// `H:MM:SS` for a session sample.
pub(crate) fn clock(sample: u64) -> String {
    let seconds = sample / RATE;
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Whether a fragment says anything: punctuation and spaces are not speech.
pub(crate) fn lexical(text: &str) -> bool {
    text.chars().any(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_709_fragments_parse_every_header_form() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: a continuation is mistaken for a new turn, an
        // uncertain time becomes 0:00, or the label keeps the separator.
        assert_eq!(
            parse("\n[~01:23.456 · Speaker 2]  Hello"),
            Fragment {
                run: Some(Run {
                    label: "Speaker 2".into(),
                    start_sample: Some(83_456 * 16)
                }),
                text: " Hello".into()
            }
        );
        assert_eq!(
            parse("\n[time uncertain · Speaker uncertain] tail"),
            Fragment {
                run: Some(Run {
                    label: "Speaker uncertain".into(),
                    start_sample: None
                }),
                text: "tail".into()
            }
        );
        assert_eq!(
            parse("\n[~30:00.000 · Overlapping speakers] both"),
            Fragment {
                run: Some(Run {
                    label: "Overlapping speakers".into(),
                    start_sample: Some(1_800 * RATE)
                }),
                text: "both".into()
            }
        );
        for continuation in [" and more", ".", "\nnot a header", "\n[bracket] text"] {
            assert_eq!(
                parse(continuation),
                Fragment {
                    run: None,
                    text: continuation.into()
                }
            );
        }
        assert_eq!(
            parse("\n[~00:61.000 · Speaker 1] x")
                .run
                .unwrap()
                .start_sample,
            None
        );
        assert_eq!(clock(0), "0:00:00");
        assert_eq!(clock(RATE * 3_725 + 15_999), "1:02:05");
        assert!(lexical(" Hello") && lexical("123") && !lexical(" …, ."));
    }
}
