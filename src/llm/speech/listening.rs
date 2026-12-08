//! REQ-PAP-351 / DET-PAP-344: continuous transcript attribution on the audio clock.
use std::collections::VecDeque;

pub(crate) const RATE: usize = 16_000;
const MAX_PENDING_SAMPLES: usize = RATE * 10;
/// Issue #1097 / DET-PAP-344: a short uncertain start continues the next speaker.
const MERGE_WORDS: usize = 3;
const MERGE_SAMPLES: usize = RATE * 3 / 2;
/// Issue #1100 / DET-PAP-344: Voxtral's nominal token times run behind the
/// audio; spans move this much earlier before attribution. Both clocks count
/// audio samples, so the shift is a property of the model, not of the
/// machine or its load. 240 ms (three tokens), calibrated with the ST-PAP-313
/// recordings: 0, 240, 480 and 720 ms leaked 3, 1, 0 and 2 words, with
/// speaker agreement 92.7, 100, 95.1 and 78.0 %. Used by the native stream.
#[cfg(all(target_os = "macos", feature = "native-inference"))]
pub(crate) const SPAN_SHIFT_SAMPLES: usize = RATE * 240 / 1000;

/// The shift in use: development builds may override it for calibration runs
/// with `PAPYRUS_LISTENING_SPAN_SHIFT_MS`; release builds use the constant.
#[cfg(all(target_os = "macos", feature = "native-inference"))]
pub(crate) fn span_shift() -> usize {
    if cfg!(feature = "development-build") {
        if let Some(ms) = std::env::var("PAPYRUS_LISTENING_SPAN_SHIFT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            return ms * RATE / 1000;
        }
    }
    SPAN_SHIFT_SAMPLES
}

/// Issue #1098 / DET-PAP-344: a pause this long starts a new unlabelled paragraph.
const PARAGRAPH_SAMPLES: usize = RATE;

pub(crate) fn is_punctuation(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || c.is_ascii_punctuation()
            || "…–—‘’“”«»‹›。、「」『』！？：；（）［］【】〈〉《》".contains(c)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Voice {
    Speaker(usize),
    Overlap,
    Unknown,
}

struct Piece {
    text: String,
    samples: Option<std::ops::Range<usize>>,
}
/// An uncertain start held back until the next speaker shows whether it is short.
struct Held {
    start: Option<usize>,
    first: Option<usize>,
    end: Option<usize>,
    text: String,
    /// Issue #1100: each held word with its own span, so a hold between two
    /// speakers can be split where the next speaker's voice begins.
    parts: Vec<(String, Option<std::ops::Range<usize>>)>,
}
impl Held {
    fn mergeable(&self) -> bool {
        self.text.split_whitespace().count() <= MERGE_WORDS
            && match (self.first, self.end) {
                (Some(first), Some(end)) => end.saturating_sub(first) <= MERGE_SAMPLES,
                _ => true,
            }
    }
}

fn clock(start: Option<usize>) -> String {
    start
        .map(|start| {
            let ms = start * 1000 / RATE;
            format!("~{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
        })
        .unwrap_or_else(|| "time uncertain".into())
}

/// Issue #1098: an unlabelled paragraph opens with its time only.
fn paragraph_prefix(start: Option<usize>) -> String {
    format!("\n[{}] ", clock(start))
}

fn run_prefix(voice: Voice, start: Option<usize>) -> String {
    let time = clock(start);
    let label = match voice {
        Voice::Speaker(n) => format!("Speaker {n}"),
        Voice::Overlap => "Overlapping speakers".into(),
        Voice::Unknown => "Speaker uncertain".into(),
    };
    format!("\n[{time} · {label}] ")
}

#[derive(Default)]
pub(crate) struct Transcript {
    pending: VecDeque<Piece>,
    last: Option<Voice>,
    pub(crate) accepted: usize,
    word_continuation: bool,
    held: Option<Held>,
    /// Issue #1100: samples every span moves earlier before attribution.
    pub(crate) shift: usize,
    /// Issue #1098: end of the last unlabelled piece with a known span.
    last_end: Option<usize>,
    /// Issue #1371: the end of the latest span taken from `pending`.
    drained_end: usize,
}
impl Transcript {
    pub(crate) fn accept_audio(&mut self, count: usize) -> Result<(), String> {
        self.accepted = self
            .accepted
            .checked_add(count)
            .ok_or("Listening duration overflow")?;
        Ok(())
    }

    /// Issue #1371 / DET-PAP-357: the stream sample up to which the text is
    /// committed: the start of a held uncertain start, else of the first
    /// pending piece, else the end of the last piece drained. Spans are
    /// already moved earlier by the timing shift, so a resume repeats a
    /// little rather than skipping.
    pub(crate) fn committed_through(&self) -> usize {
        if let Some(first) = self
            .held
            .as_ref()
            .and_then(|held| held.first.or(held.start))
        {
            return first;
        }
        self.pending
            .iter()
            .find_map(|piece| piece.samples.as_ref().map(|span| span.start))
            .unwrap_or(self.drained_end)
    }
    pub(crate) fn push(
        &mut self,
        text: String,
        samples: Option<std::ops::Range<usize>>,
    ) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        if let Some(span) = &samples {
            if span.start >= span.end || span.end > self.accepted {
                return Err("Invalid transcript audio span".into());
            }
        }
        if self.pending.len() >= 512 {
            return Err("Listening attribution fell behind; please restart.".into());
        }
        // Issue #1100: correct the model's late token times; a span keeps at
        // least one sample.
        let samples = samples.map(|span| {
            let start = span.start.saturating_sub(self.shift);
            start..span.end.saturating_sub(self.shift).max(start + 1)
        });
        self.pending.push_back(Piece { text, samples });
        Ok(())
    }
    pub(crate) fn drain(&mut self, frames: &Frames, finished: bool) -> Result<Vec<String>, String> {
        frames.validate(self.accepted)?;
        let mut output = Vec::new();
        while let Some(piece) = self.pending.front() {
            if let Some(span) = &piece.samples {
                if !finished && span.end.div_ceil(160) > frames.end {
                    if self.accepted.saturating_sub(span.start) > MAX_PENDING_SAMPLES {
                        return Err("Listening attribution fell behind; please restart.".into());
                    }
                    break;
                }
            }
            let piece = self.pending.pop_front().unwrap();
            if let Some(span) = &piece.samples {
                self.drained_end = self.drained_end.max(span.end);
            }
            // Issue #1097: punctuation and word continuations join a held start.
            if let Some(held) = &mut self.held {
                let punctuation = piece.text.chars().all(|c| {
                    c.is_whitespace()
                        || c.is_ascii_punctuation()
                        || "…–—‘’“”«»‹›。、「」『』！？：；（）［］【】〈〉《》".contains(c)
                });
                let continues =
                    self.word_continuation && piece.text.starts_with(|c: char| c.is_alphanumeric());
                if punctuation || continues {
                    if let Some(span) = &piece.samples {
                        held.end = Some(span.end);
                    }
                    held.text.push_str(&piece.text);
                    match held.parts.last_mut() {
                        Some(part) => part.0.push_str(&piece.text),
                        None => held.parts.push((piece.text.clone(), piece.samples.clone())),
                    }
                    self.word_continuation =
                        !punctuation && piece.text.ends_with(|c: char| c.is_alphanumeric());
                    continue;
                }
            }
            // REQ-PAP-351 / UT-PAP-635: punctuation has no independent speaker identity.
            if self.last.is_some()
                && piece.text.chars().all(|c| {
                    c.is_whitespace()
                        || c.is_ascii_punctuation()
                        || "…–—‘’“”«»‹›。、「」『』！？：；（）［］【】〈〉《》".contains(c)
                })
            {
                self.word_continuation = false;
                output.push(piece.text);
                continue;
            }
            // Issue #1100 / DET-PAP-344: a word is never split between speakers;
            // a continuation extends the current run whatever its own voice.
            if self.word_continuation
                && self.last.is_some()
                && piece.text.starts_with(|c: char| c.is_alphanumeric())
            {
                self.word_continuation = piece.text.ends_with(|c: char| c.is_alphanumeric());
                output.push(piece.text);
                continue;
            }
            let voice = piece
                .samples
                .as_ref()
                .map(|s| frames.voice(s.clone()))
                .unwrap_or(Voice::Unknown);
            self.word_continuation = piece.text.ends_with(|c: char| c.is_alphanumeric());
            // Issue #1097 / DET-PAP-344: hold an uncertain start; it continues the
            // next speaker when it stays short, and stays uncertain otherwise.
            if voice == Voice::Unknown && (self.held.is_some() || self.last != Some(Voice::Unknown))
            {
                let span = piece.samples.clone();
                let held = self.held.get_or_insert(Held {
                    start: span.as_ref().map(|s| s.start),
                    first: span.as_ref().map(|s| s.start),
                    end: None,
                    text: String::new(),
                    parts: Vec::new(),
                });
                if let Some(span) = &span {
                    held.first.get_or_insert(span.start);
                    held.end = Some(span.end);
                }
                held.text.push_str(&piece.text);
                held.parts.push((piece.text.clone(), span));
                if !held.mergeable() {
                    self.flush_held(Voice::Unknown, &mut output);
                }
                continue;
            }
            if self.held.is_some() {
                let into = if matches!(voice, Voice::Speaker(_))
                    && self.held.as_ref().is_some_and(Held::mergeable)
                {
                    voice
                } else {
                    Voice::Unknown
                };
                match (self.last, into) {
                    // Issue #1100: between two speakers, split where the next one's voice begins.
                    (Some(Voice::Speaker(p)), Voice::Speaker(n)) if p != n => {
                        self.flush_split(p, n, frames, &mut output)
                    }
                    _ => self.flush_held(into, &mut output),
                }
            }
            let start = piece.samples.as_ref().map(|s| s.start);
            output.push(format!("{}{}", self.prefix_for(voice, start), piece.text));
        }
        // A held start must not wait longer than any other pending text.
        let overdue = self
            .held
            .as_ref()
            .and_then(|held| held.first)
            .is_some_and(|first| self.accepted.saturating_sub(first) > MAX_PENDING_SAMPLES);
        if finished || overdue {
            self.flush_held(Voice::Unknown, &mut output);
        }
        Ok(output)
    }

    /// Issue #1098 / DET-PAP-344: diarization off. Every piece is emitted at
    /// once; the first piece and one after a pause of `PARAGRAPH_SAMPLES` open
    /// a timed paragraph without a label.
    pub(crate) fn drain_unlabelled(&mut self) -> Vec<String> {
        let mut output = Vec::new();
        while let Some(piece) = self.pending.pop_front() {
            let continues = is_punctuation(&piece.text)
                || (self.word_continuation
                    && piece.text.starts_with(|c: char| c.is_alphanumeric()));
            let start = piece.samples.as_ref().map(|s| s.start);
            let paused = match (start, self.last_end) {
                (Some(start), Some(end)) => start >= end + PARAGRAPH_SAMPLES,
                _ => false,
            };
            let mut text = String::new();
            if self.last.is_none() || (paused && !continues) {
                self.last = Some(Voice::Unknown);
                text.push_str(&paragraph_prefix(start));
            }
            if let Some(span) = &piece.samples {
                self.last_end = Some(span.end);
                self.drained_end = self.drained_end.max(span.end);
            }
            self.word_continuation =
                !is_punctuation(&piece.text) && piece.text.ends_with(|c: char| c.is_alphanumeric());
            text.push_str(&piece.text);
            output.push(text);
        }
        output
    }

    /// Issue #1098 / DET-PAP-344: the recognised text not yet attributed — the
    /// held start, then every pending piece — byte for byte.
    pub(crate) fn waiting(&self) -> String {
        let mut text = self
            .held
            .as_ref()
            .map(|h| h.text.clone())
            .unwrap_or_default();
        for piece in &self.pending {
            text.push_str(&piece.text);
        }
        text
    }

    fn prefix_for(&mut self, voice: Voice, start: Option<usize>) -> String {
        if self.last == Some(voice) {
            return String::new();
        }
        self.last = Some(voice);
        run_prefix(voice, start)
    }

    /// Issue #1100 / DET-PAP-344: held words go to the previous speaker while
    /// that speaker's activity over the word's own audio is at least the next
    /// speaker's; from the first word the next speaker dominates, the rest
    /// open the next speaker's run. Text bytes and order are unchanged.
    fn flush_split(
        &mut self,
        previous: usize,
        next: usize,
        frames: &Frames,
        output: &mut Vec<String>,
    ) {
        let Some(held) = self.held.take() else { return };
        let mut split = held.parts.len();
        for (index, (_, span)) in held.parts.iter().enumerate() {
            let previous_holds = span.as_ref().and_then(|span| {
                Some(
                    frames.activity(span.clone(), previous)?
                        >= frames.activity(span.clone(), next)?,
                )
            });
            // A word without a span or frames follows the word before it.
            if previous_holds == Some(false) {
                split = index;
                break;
            }
        }
        let head: String = held.parts[..split]
            .iter()
            .map(|(text, _)| text.as_str())
            .collect();
        let tail: String = held.parts[split..]
            .iter()
            .map(|(text, _)| text.as_str())
            .collect();
        if !head.is_empty() {
            let prefix = self.prefix_for(Voice::Speaker(previous), held.start);
            output.push(format!("{prefix}{head}"));
        }
        if !tail.is_empty() {
            let start = held.parts[split]
                .1
                .as_ref()
                .map(|span| span.start)
                .or(held.start);
            let prefix = self.prefix_for(Voice::Speaker(next), start);
            output.push(format!("{prefix}{tail}"));
        }
    }

    /// Emit the held start under `voice`, byte for byte.
    fn flush_held(&mut self, voice: Voice, output: &mut Vec<String>) {
        if let Some(held) = self.held.take() {
            let prefix = self.prefix_for(voice, held.start);
            output.push(format!("{prefix}{}", held.text));
        }
    }
}

pub(crate) struct Frames {
    base: usize,
    pub(crate) end: usize,
    probabilities: Vec<f32>,
}
impl Frames {
    fn validate(&self, accepted: usize) -> Result<(), String> {
        if self.base > self.end
            || self.end > accepted.div_ceil(160) + 9
            || self.probabilities.len() != (self.end - self.base) * 8
            || self
                .probabilities
                .iter()
                .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p))
        {
            return Err("Invalid speaker activity from the local model".into());
        }
        Ok(())
    }
    /// Issue #1100: a speaker's (1-based) mean activity over exactly the
    /// span's frames, without the look-back; `None` outside the frames.
    fn activity(&self, span: std::ops::Range<usize>, speaker: usize) -> Option<f64> {
        let (start, end) = (span.start / 160, span.end.div_ceil(160));
        if speaker == 0 || speaker > 8 || start < self.base || end > self.end || start >= end {
            return None;
        }
        let sum: f64 = (start..end)
            .map(|frame| self.probabilities[(frame - self.base) * 8 + speaker - 1] as f64)
            .sum();
        Some(sum / (end - start) as f64)
    }
    /// Issue #1371 / DET-PAP-357: frames from `from` on in which any speaker
    /// has an activity of at least 0.5.
    pub(crate) fn voiced_from(&self, from: usize) -> usize {
        (from.max(self.base)..self.end)
            .filter(|frame| {
                self.probabilities[(frame - self.base) * 8..(frame - self.base + 1) * 8]
                    .iter()
                    .any(|p| *p >= 0.5)
            })
            .count()
    }
    fn voice(&self, span: std::ops::Range<usize>) -> Voice {
        let start = span.start.saturating_sub(480 * RATE / 1000) / 160;
        let end = span.end.div_ceil(160);
        if start < self.base || end > self.end || start >= end {
            return Voice::Unknown;
        }
        let mut sums = [0f64; 8];
        let mut simultaneous = 0usize;
        for frame in start..end {
            if self.probabilities[(frame - self.base) * 8..(frame - self.base + 1) * 8]
                .iter()
                .filter(|p| **p >= 0.5)
                .count()
                >= 2
            {
                simultaneous += 1;
            }
            for (speaker, sum) in sums.iter_mut().enumerate() {
                *sum += self.probabilities[(frame - self.base) * 8 + speaker] as f64;
            }
        }
        let mut ranked: Vec<_> = sums
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i, v / (end - start) as f64))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        if ranked[0].1 >= 0.35 && ranked[1].1 >= 0.35 && simultaneous * 4 >= end - start {
            Voice::Overlap
        } else if ranked[0].1 >= 0.65 && ranked[1].1 < 0.25 {
            Voice::Speaker(ranked[0].0 + 1)
        } else {
            Voice::Unknown
        }
    }
}

#[cfg(all(target_os = "macos", feature = "native-inference"))]
#[path = "listening/native.rs"]
mod native;
#[cfg(all(target_os = "macos", feature = "native-inference"))]
pub(crate) use native::{Diarizer, ListeningStream};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ut_pap_635_punctuation_preserves_speaker_run() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: a final period in silence creates a new Speaker uncertain line, while hiding uncertain words would be equally wrong.
        let frames = Frames {
            base: 0,
            end: 10,
            probabilities: vec![0.; 80],
        };
        for prior in [Voice::Speaker(2), Voice::Unknown, Voice::Overlap] {
            for samples in [Some(0..1280), None] {
                for punctuation in [".", " ..", ",", "…", "。！？", " ”\n"] {
                    let mut transcript = Transcript {
                        last: Some(prior),
                        ..Default::default()
                    };
                    transcript.accept_audio(1600).unwrap();
                    transcript
                        .push(punctuation.into(), samples.clone())
                        .unwrap();
                    assert_eq!(transcript.drain(&frames, true).unwrap(), vec![punctuation]);
                    assert_eq!(transcript.last, Some(prior));
                }
            }
        }
        let mut transcript = Transcript::default();
        transcript.accept_audio(1600).unwrap();
        transcript.push(".".into(), None).unwrap();
        assert_eq!(
            transcript.drain(&frames, true).unwrap(),
            vec!["\n[time uncertain · Speaker uncertain] ."]
        );
        transcript.last = Some(Voice::Speaker(2));
        transcript.push(" word".into(), Some(0..1280)).unwrap();
        assert_eq!(
            transcript.drain(&frames, true).unwrap(),
            vec!["\n[~00:00.000 · Speaker uncertain]  word"]
        );
    }

    #[test]
    fn ut_pap_635_attribution_and_bounds() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: delayed, overlapping or padded output receives a confident wrong label.
        let mut t = Transcript::default();
        t.accept_audio(1600).unwrap();
        t.push(" Hello".into(), Some(0..1280)).unwrap();
        assert!(t
            .drain(
                &Frames {
                    base: 0,
                    end: 0,
                    probabilities: vec![]
                },
                false
            )
            .unwrap()
            .is_empty());
        let mut f = Frames {
            base: 0,
            end: 10,
            probabilities: vec![0.; 80],
        };
        for frame in f.probabilities.chunks_mut(8) {
            frame[2] = 0.9;
        }
        assert_eq!(
            t.drain(&f, false).unwrap(),
            vec!["\n[~00:00.000 · Speaker 3]  Hello"]
        );
        for frame in f.probabilities.chunks_mut(8) {
            frame[1] = 0.8;
        }
        assert_eq!(f.voice(0..1280), Voice::Overlap);
        for frame in f.probabilities.chunks_mut(8) {
            frame[2] = 0.64;
            frame[1] = 0.;
        }
        assert_eq!(f.voice(0..1280), Voice::Unknown);
        for frame in f.probabilities.chunks_mut(8) {
            frame[2] = 0.9;
            frame[1] = 0.3;
        }
        assert_eq!(f.voice(0..1280), Voice::Unknown);
        t.push(" tail".into(), None).unwrap();
        assert_eq!(
            t.drain(&f, true).unwrap(),
            vec!["\n[time uncertain · Speaker uncertain]  tail"]
        );
        let mut reset = Transcript::default();
        reset.accept_audio(1600).unwrap();
        reset.push(" first".into(), Some(0..1280)).unwrap();
        assert_eq!(
            reset.drain(&f, true).unwrap(),
            vec!["\n[~00:00.000 · Speaker uncertain]  first"]
        );
        f.probabilities[0] = f32::NAN;
        assert!(f.validate(1600).is_err());
        f.probabilities[0] = 1.1;
        assert!(f.validate(1600).is_err());
        f.probabilities[0] = 0.;
        f.probabilities.pop();
        assert!(f.validate(1600).is_err());
        assert!(t
            .push("bad".into(), Some(std::ops::Range { start: 2, end: 1 }))
            .is_err());
        assert!(t.push("bad".into(), Some(0..1601)).is_err());
        let mut bounded = Transcript::default();
        bounded.accept_audio(MAX_PENDING_SAMPLES + 1).unwrap();
        bounded.push(" old".into(), Some(0..1280)).unwrap();
        assert!(bounded
            .drain(
                &Frames {
                    base: 0,
                    end: 0,
                    probabilities: vec![]
                },
                false
            )
            .is_err());
        // Issue #1371: listening has no 30-minute limit; only overflow fails.
        assert!(bounded.accept_audio(RATE * 60 * 40).is_ok());
        assert!(bounded.accept_audio(usize::MAX).is_err());
    }

    #[test]
    fn ut_pap_835_voiced_samples_and_committed_position() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-835
        // COUNTEREXAMPLE: voice is counted twice for the same frames, or a
        // resume starts after words that were recognised but never written.
        let mut probabilities = vec![0f32; 10 * 8];
        for frame in [2, 3, 7] {
            probabilities[frame * 8 + 1] = 0.6;
        }
        probabilities[5 * 8] = 0.49;
        let frames = Frames {
            base: 0,
            end: 10,
            probabilities,
        };
        assert_eq!(frames.voiced_from(0), 3);
        assert_eq!(
            frames.voiced_from(4),
            1,
            "frames already counted are skipped"
        );
        assert_eq!(frames.voiced_from(10), 0);

        let mut t = Transcript::default();
        t.accept_audio(RATE * 4).unwrap();
        assert_eq!(t.committed_through(), 0, "nothing drained yet");
        t.push(" hello".into(), Some(0..8000)).unwrap();
        t.push(" there".into(), Some(16_000..24_000)).unwrap();
        assert_eq!(t.committed_through(), 0, "pending words are not committed");
        assert_eq!(t.drain_unlabelled().len(), 2);
        assert_eq!(t.committed_through(), 24_000);
    }

    /// Speaker 1 until 1 s, no confident speaker from 1 s to 4 s, then `next`.
    fn held_frames(next: Voice) -> Frames {
        let mut probabilities = vec![0f32; 600 * 8];
        for (frame, row) in probabilities.chunks_mut(8).enumerate() {
            let sample = frame * 160;
            if sample < 16_000 {
                row[0] = 0.9;
            } else if sample < 64_000 {
                // Issue #1100: an uncertain start carries some of the next
                // speaker's voice — too little to label, enough to place it.
                if next == Voice::Speaker(2) {
                    row[1] = 0.4;
                }
            } else {
                match next {
                    Voice::Speaker(n) => row[n - 1] = 0.9,
                    Voice::Overlap => {
                        row[0] = 0.9;
                        row[1] = 0.9;
                    }
                    Voice::Unknown => {}
                }
            }
        }
        Frames {
            base: 0,
            end: 600,
            probabilities,
        }
    }

    /// " Hello" by Speaker 1, then `words` in the uncertain stretch; a
    /// non-final drain, then " again" at 5 s (when `again`) and the final drain.
    fn held_run(
        words: &[(&str, std::ops::Range<usize>)],
        next: Voice,
        again: bool,
    ) -> (Vec<String>, String) {
        let frames = held_frames(next);
        let mut t = Transcript::default();
        t.accept_audio(96_000).unwrap();
        t.push(" Hello".into(), Some(8_000..12_000)).unwrap();
        for (text, span) in words {
            t.push((*text).into(), Some(span.clone())).unwrap();
        }
        let first = t.drain(&frames, false).unwrap();
        let mut all = first.clone();
        if again {
            t.push(" again".into(), Some(80_000..82_000)).unwrap();
        }
        all.extend(t.drain(&frames, true).unwrap());
        (first, all.concat())
    }

    const HELLO: &str = "\n[~00:00.500 · Speaker 1]  Hello";
    const SHORT: [(&str, std::ops::Range<usize>); 3] = [
        (" so", 22_000..23_000),
        (" we", 23_000..24_000),
        (" think", 24_000..25_000),
    ];

    #[test]
    fn ut_pap_635_short_uncertain_start_continues_next_speaker() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: one to three uncertain words between two known
        // stretches open their own Speaker uncertain line (issue #1097).
        let (first, text) = held_run(&SHORT, Voice::Speaker(1), true);
        assert_eq!(first, vec![HELLO], "a non-final drain holds the start");
        assert_eq!(text, format!("{HELLO} so we think again"));
        let (_, text) = held_run(&SHORT, Voice::Speaker(2), true);
        assert_eq!(
            text,
            format!("{HELLO}\n[~00:01.375 · Speaker 2]  so we think again")
        );
        // Punctuation joins the hold and does not count as a word.
        let punctuated = [
            (" so", 22_000..23_000),
            (",", 23_000..23_200),
            (" we", 23_200..24_000),
        ];
        let (_, text) = held_run(&punctuated, Voice::Speaker(2), true);
        assert_eq!(
            text,
            format!("{HELLO}\n[~00:01.375 · Speaker 2]  so, we again")
        );
        // Exactly 24 000 samples still merges.
        let edge = [(" so", 22_000..23_000), (" we", 45_000..46_000)];
        let (_, text) = held_run(&edge, Voice::Speaker(2), true);
        assert_eq!(
            text,
            format!("{HELLO}\n[~00:01.375 · Speaker 2]  so we again")
        );
    }

    #[test]
    fn ut_pap_635_long_or_unresolved_start_stays_uncertain() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: a long uncertain stretch, one before an overlap or
        // one left at the end is credited to a confident speaker or lost.
        let uncertain = "\n[~00:01.375 · Speaker uncertain] ";
        let four = [
            (" so", 22_000..23_000),
            (" we", 23_000..23_500),
            (" really", 23_500..24_000),
            (" think", 24_000..25_000),
        ];
        let (_, text) = held_run(&four, Voice::Speaker(2), true);
        assert_eq!(
            text,
            format!("{HELLO}{uncertain} so we really think\n[~00:05.000 · Speaker 2]  again")
        );
        let long = [(" so", 22_000..23_000), (" we", 45_000..46_001)];
        let (_, text) = held_run(&long, Voice::Speaker(2), true);
        assert_eq!(
            text,
            format!("{HELLO}{uncertain} so we\n[~00:05.000 · Speaker 2]  again")
        );
        let (_, text) = held_run(&SHORT, Voice::Overlap, true);
        assert_eq!(
            text,
            format!("{HELLO}{uncertain} so we think\n[~00:05.000 · Overlapping speakers]  again")
        );
        let (first, text) = held_run(&SHORT, Voice::Speaker(1), false);
        assert_eq!(first, vec![HELLO]);
        assert_eq!(text, format!("{HELLO}{uncertain} so we think"));
        for case in [&four[..], &long[..], &SHORT[..]] {
            for next in [Voice::Speaker(2), Voice::Overlap] {
                let (_, text) = held_run(case, next, true);
                assert_eq!(
                    text.matches("Speaker uncertain").count(),
                    usize::from(
                        !(std::ptr::eq(case, &SHORT[..]) && matches!(next, Voice::Speaker(_)))
                    )
                );
            }
        }
        // A held start never waits longer than other pending text.
        let frames = held_frames(Voice::Speaker(1));
        let mut t = Transcript::default();
        t.accept_audio(96_000).unwrap();
        t.push(" Hello".into(), Some(8_000..12_000)).unwrap();
        for (text, span) in &SHORT {
            t.push((*text).into(), Some(span.clone())).unwrap();
        }
        assert_eq!(t.drain(&frames, false).unwrap(), vec![HELLO]);
        t.accept_audio(MAX_PENDING_SAMPLES).unwrap();
        assert_eq!(
            t.drain(&frames, false).unwrap(),
            vec![format!("{uncertain} so we think")]
        );
    }

    #[test]
    fn ut_pap_709_formatted_runs_parse_back_to_label_and_time() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-709
        // COUNTEREXAMPLE: the ambient workspace reads a formatted run with the
        // wrong speaker, the wrong start or as a continuation of the last turn.
        let mut probabilities = vec![0f32; 300 * 8];
        for frame in 0..150 {
            probabilities[frame * 8] = 0.9;
        }
        for frame in 150..300 {
            probabilities[frame * 8 + 1] = 0.9;
        }
        let frames = Frames {
            base: 0,
            end: 300,
            probabilities,
        };
        let mut transcript = Transcript::default();
        transcript.accept_audio(48_000).unwrap();
        transcript
            .push(" Hello".into(), Some(8_000..9_280))
            .unwrap();
        transcript
            .push(" there".into(), Some(9_280..10_560))
            .unwrap();
        transcript
            .push(" Yes".into(), Some(40_000..41_280))
            .unwrap();
        transcript.push(" maybe".into(), None).unwrap();
        let parsed: Vec<_> = transcript
            .drain(&frames, true)
            .unwrap()
            .iter()
            .map(|raw| crate::ambient::fragment::parse(raw))
            .collect();
        let runs: Vec<_> = parsed
            .iter()
            .map(|f| f.run.as_ref().map(|r| (r.label.as_str(), r.start_sample)))
            .collect();
        assert_eq!(
            runs,
            vec![
                Some(("Speaker 1", Some(8_000))),
                None,
                Some(("Speaker 2", Some(40_000))),
                Some(("Speaker uncertain", None)),
            ]
        );
        assert_eq!(parsed[1].text, " there");
    }

    #[test]
    fn ut_pap_635_unlabelled_paragraphs_appear_at_once() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-635
        // COUNTEREXAMPLE: with speaker labels off, words wait for a speaker
        // model, a short pause splits a paragraph, a long one does not, or
        // punctuation after a pause opens an empty-looking paragraph.
        let mut t = Transcript::default();
        t.accept_audio(96_000).unwrap();
        for (text, span) in [
            (" Hello", 8_000..9_000),
            (" there", 9_000..10_000),
            // 15 999 samples of pause: still the same paragraph.
            (" still", 25_999..26_500),
            (" one", 26_500..27_000),
            (".", 27_000..27_200),
            // 16 000 samples: a new paragraph.
            (" New", 43_200..44_000),
            // A word continuation and punctuation never open one.
            ("er", 70_000..70_500),
            ("!", 90_000..90_100),
        ] {
            t.push(text.into(), Some(span)).unwrap();
        }
        // No speaker frames at all: everything is emitted on the first drain.
        assert_eq!(
            t.drain_unlabelled().concat(),
            "\n[~00:00.500]  Hello there still one.\n[~00:02.700]  Newer!"
        );
        t.accept_audio(32_000).unwrap();
        t.push(" again".into(), Some(110_000..111_000)).unwrap();
        t.push(" later".into(), None).unwrap();
        assert_eq!(t.drain_unlabelled().concat(), "\n[~00:06.875]  again later");
        let mut untimed = Transcript::default();
        untimed.push(" first".into(), None).unwrap();
        assert_eq!(
            untimed.drain_unlabelled(),
            vec!["\n[time uncertain]  first"]
        );
    }

    #[test]
    fn ut_pap_635_waiting_text_is_the_unattributed_text() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-635
        // COUNTEREXAMPLE: the waiting copy drops, reorders or alters words, or
        // keeps words that have already been attributed.
        let frames = held_frames(Voice::Speaker(2));
        let mut t = Transcript::default();
        t.accept_audio(96_000).unwrap();
        t.push(" Hello".into(), Some(8_000..12_000)).unwrap();
        for (text, span) in &SHORT {
            t.push((*text).into(), Some(span.clone())).unwrap();
        }
        assert_eq!(t.waiting(), " Hello so we think");
        let empty = Frames {
            base: 0,
            end: 0,
            probabilities: vec![],
        };
        assert!(t.drain(&empty, false).unwrap().is_empty());
        assert_eq!(t.waiting(), " Hello so we think", "nothing attributed yet");
        assert_eq!(t.drain(&frames, false).unwrap(), vec![HELLO]);
        assert_eq!(
            t.waiting(),
            " so we think",
            "the held start is still waiting"
        );
        t.push(" again".into(), Some(80_000..82_000)).unwrap();
        assert_eq!(t.waiting(), " so we think again");
        t.drain(&frames, true).unwrap();
        assert_eq!(t.waiting(), "");
    }

    /// Speaker 1 to 1 s, then `voices` (sample range, speaker 1 and 2
    /// activity) below the labelling threshold, then Speaker 2 from 4 s.
    fn boundary_frames(voices: &[(std::ops::Range<usize>, [f32; 2])]) -> Frames {
        let mut probabilities = vec![0f32; 600 * 8];
        for (frame, row) in probabilities.chunks_mut(8).enumerate() {
            let sample = frame * 160;
            if sample < 16_000 {
                row[0] = 0.9;
            } else if sample >= 64_000 {
                row[1] = 0.9;
            }
            for (range, [one, two]) in voices {
                if range.contains(&sample) {
                    row[0] = *one;
                    row[1] = *two;
                }
            }
        }
        Frames {
            base: 0,
            end: 600,
            probabilities,
        }
    }

    #[test]
    fn ut_pap_635_held_words_split_where_the_next_voice_begins() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: the previous speaker's last words open the next
        // speaker's turn (issue #1100), or the next speaker's first word is
        // credited to the previous speaker.
        let run = |frames: Frames| {
            let mut t = Transcript::default();
            t.accept_audio(96_000).unwrap();
            t.push(" Hello".into(), Some(8_000..12_000)).unwrap();
            for (text, span) in &SHORT {
                t.push((*text).into(), Some(span.clone())).unwrap();
            }
            t.push(" again".into(), Some(80_000..82_000)).unwrap();
            t.drain(&frames, true).unwrap().concat()
        };
        // " so we" still carry Speaker 1's voice, " think" Speaker 2's.
        let split =
            boundary_frames(&[(16_000..24_000, [0.45, 0.0]), (24_000..64_000, [0.0, 0.45])]);
        assert_eq!(
            run(split),
            format!("{HELLO} so we\n[~00:01.500 · Speaker 2]  think again")
        );
        // All three are the end of Speaker 1.
        let tail = boundary_frames(&[(16_000..64_000, [0.45, 0.0])]);
        assert_eq!(
            run(tail),
            format!("{HELLO} so we think\n[~00:05.000 · Speaker 2]  again")
        );
        // All three are the start of Speaker 2: the #1097 result.
        let start = boundary_frames(&[(16_000..64_000, [0.0, 0.45])]);
        assert_eq!(
            run(start),
            format!("{HELLO}\n[~00:01.375 · Speaker 2]  so we think again")
        );
    }

    #[test]
    fn ut_pap_635_a_word_is_never_split_between_speakers() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: the tail of the previous speaker's last word opens
        // the next speaker's turn ("hart|näckig", issue #1100), or an umlaut
        // continuation is not recognised as part of the word.
        for next in [Voice::Speaker(2), Voice::Unknown, Voice::Overlap] {
            for tail in ["näckig.", "äckig.", "iert"] {
                let frames = held_frames(next);
                let mut t = Transcript::default();
                t.accept_audio(96_000).unwrap();
                t.push(" Hello".into(), Some(8_000..12_000)).unwrap();
                t.push(" hart".into(), Some(12_000..14_000)).unwrap();
                // The continuation's own audio lies where the next voice speaks.
                t.push(tail.into(), Some(70_000..72_000)).unwrap();
                t.push(" Haben".into(), Some(80_000..82_000)).unwrap();
                let text = t.drain(&frames, true).unwrap().concat();
                let opened = match next {
                    Voice::Speaker(2) => "\n[~00:05.000 · Speaker 2]  Haben",
                    Voice::Overlap => "\n[~00:05.000 · Overlapping speakers]  Haben",
                    _ => "\n[~00:05.000 · Speaker uncertain]  Haben",
                };
                assert_eq!(
                    text,
                    format!("{HELLO} hart{tail}{opened}"),
                    "{next:?} {tail}"
                );
            }
        }
    }

    #[test]
    fn ut_pap_635_spans_move_earlier_by_the_timing_shift() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: late token times attribute a word to the speaker
        // who follows it, or a shifted span becomes empty or negative.
        let frames = boundary_frames(&[]);
        // " Hello" really spoken at 0.5 s but reported 0.8 s late, inside the
        // uncertain stretch: with the shift it is attributed to Speaker 1.
        let mut late = Transcript {
            shift: 12_800,
            ..Transcript::default()
        };
        late.accept_audio(96_000).unwrap();
        late.push(" Hello".into(), Some(20_800..24_800)).unwrap();
        assert_eq!(late.drain(&frames, true).unwrap(), vec![HELLO]);
        let mut unshifted = Transcript::default();
        unshifted.accept_audio(96_000).unwrap();
        unshifted
            .push(" Hello".into(), Some(20_800..24_800))
            .unwrap();
        assert_eq!(
            unshifted.drain(&frames, true).unwrap(),
            vec!["\n[~00:01.300 · Speaker uncertain]  Hello"]
        );
        let mut clamped = Transcript {
            shift: 50_000,
            ..Transcript::default()
        };
        clamped.accept_audio(96_000).unwrap();
        clamped.push(" first".into(), Some(1_000..2_000)).unwrap();
        let piece = clamped.pending.front().unwrap();
        assert_eq!(piece.samples, Some(0..1));
    }
}
