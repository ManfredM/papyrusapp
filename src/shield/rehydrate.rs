//! DET-PAP-376: restoring placeholders in a streamed answer.

use std::collections::HashMap;
use std::sync::Arc;

use super::table::restore;

/// The stream holds back at most this many characters after an opening
/// bracket that may still begin a placeholder (REQ-PAP-378).
pub const HOLD_CHARS: usize = 40;

/// Restores complete placeholders as deltas arrive; passes everything else on
/// at once.
pub struct Rehydrator {
    map: Arc<HashMap<String, String>>,
    pending: String,
}

impl Rehydrator {
    pub fn new(map: Arc<HashMap<String, String>>) -> Self {
        Self {
            map,
            pending: String::new(),
        }
    }

    pub fn push(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        let hold_from = self.pending.rfind('[').filter(|&at| {
            let tail = &self.pending[at..];
            !tail.contains(']')
                && tail.chars().count() <= HOLD_CHARS
                && tail[1..].chars().all(|c| c.is_alphanumeric() || c == ' ')
        });
        match hold_from {
            Some(at) => {
                let ready = self.pending[..at].to_string();
                self.pending.drain(..at);
                restore(&self.map, &ready)
            }
            None => {
                let ready = std::mem::take(&mut self.pending);
                restore(&self.map, &ready)
            }
        }
    }

    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        restore(&self.map, &rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> Arc<HashMap<String, String>> {
        Arc::new(HashMap::from([
            ("[Person 1]".to_string(), "Ann Lee".to_string()),
            ("[Email 1]".to_string(), "ann@example.org".to_string()),
        ]))
    }

    /// CONFORMANCE: REQ-PAP-378 / UT-PAP-904
    /// COUNTEREXAMPLE: a placeholder split across deltas reaches the person;
    /// ordinary text is delayed; a bracket that never closes is lost.
    #[test]
    fn ut_pap_904_holds_back_only_a_possible_placeholder() {
        let mut r = Rehydrator::new(map());
        assert_eq!(r.push("Dear [Per"), "Dear ");
        assert_eq!(r.push("son 1], thanks"), "Ann Lee, thanks");
        assert_eq!(r.push("plain text"), "plain text");
        assert_eq!(r.push("see [a"), "see ");
        assert_eq!(r.push("](b)"), "[a](b)");
        assert_eq!(r.push("x [not-a-label"), "x [not-a-label");
        let long = format!("[{}", "a".repeat(45));
        assert_eq!(
            r.push(&long),
            long,
            "a tail longer than the hold is released"
        );
        assert_eq!(r.push("end [Ema"), "end ");
        assert_eq!(r.finish(), "[Ema", "finish releases the tail as written");
    }

    #[test]
    fn ut_pap_904_every_split_equals_restoring_the_whole() {
        let text = "Hi [Person 1], mail [Email 1] or [x] [Person 2] [Email 1]!";
        let whole = restore(&map(), text);
        assert_eq!(
            whole,
            "Hi Ann Lee, mail ann@example.org or [x] [Person 2] ann@example.org!"
        );
        let bounds: Vec<usize> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect();
        for &a in &bounds {
            for &b in bounds.iter().filter(|&&b| b >= a) {
                let mut r = Rehydrator::new(map());
                let mut out = r.push(&text[..a]);
                out += &r.push(&text[a..b]);
                out += &r.push(&text[b..]);
                out += &r.finish();
                assert_eq!(out, whole, "split at {a}/{b}");
            }
        }
    }
}
