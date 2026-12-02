//! REQ-PAP-363 / DET-PAP-366 (issue #1385): speech detection.
//!
//! Silero VAD 6.2.0 (MIT, Silero Team), its 16 kHz model as whisper.cpp's
//! converter writes it in GGML form, compiled into the server and run here
//! in plain Rust, one 512-sample window at a time, as Silero's own wrapper
//! runs it. It labels audio as speech or not; it never filters, delays or
//! drops a sample. The loudness rule that came before it stays selectable,
//! so the two can be compared.
use std::sync::OnceLock;

/// Samples per window: 32 ms at 16 kHz.
pub const WINDOW: usize = 512;
/// The previous window's last samples that precede each window.
const CONTEXT: usize = 64;
const INPUT: usize = CONTEXT + WINDOW;
/// The STFT: 256-sample filters, hop 128, 129 bins, real and imaginary.
const FILTER: usize = 256;
const HOP: usize = 128;
const BINS: usize = 129;
const FRAMES: usize = (INPUT + CONTEXT - FILTER) / HOP + 1;
const HIDDEN: usize = 128;
/// A window is speech at this probability or above (Silero's default).
pub const THRESHOLD: f32 = 0.5;

/// The pinned model (`docs/silero-vad-checkpoint.json`).
static MODEL_BYTES: &[u8] = include_bytes!("../../models/silero-vad/ggml-silero-v6.2.0.bin");

/// Which signal decides whether voice was heard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceBy {
    /// The speech-detection model.
    Model,
    /// A batch at least a tenth of the loudest so far and at least -65 dBFS
    /// (the rule before issue #1385).
    #[default]
    Loudness,
}

impl VoiceBy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Loudness => "loudness",
        }
    }
}

/// The choice for a process: the model, unless the loudness rule was asked
/// for (debug and development builds only) or the model cannot be read.
/// Returns the log line that states it.
pub fn choose(requested: Option<&str>, model: Result<(), &str>) -> (VoiceBy, String) {
    match (requested.map(str::trim), model) {
        (Some("loudness"), _) => (
            VoiceBy::Loudness,
            "voice by loudness: chosen with PAPYRUS_VOICE_DETECTION".to_owned(),
        ),
        (_, Ok(())) => (
            VoiceBy::Model,
            "voice by the speech-detection model".to_owned(),
        ),
        (_, Err(fact)) => (
            VoiceBy::Loudness,
            format!("voice by loudness: the speech-detection model could not be read: {fact}"),
        ),
    }
}

fn requested() -> Option<String> {
    if cfg!(any(debug_assertions, feature = "development-build")) {
        std::env::var("PAPYRUS_VOICE_DETECTION").ok()
    } else {
        None
    }
}

/// The signal that decides in this process, logged once.
pub fn chosen() -> VoiceBy {
    static CHOSEN: OnceLock<VoiceBy> = OnceLock::new();
    *CHOSEN.get_or_init(|| {
        let (by, line) = choose(
            requested().as_deref(),
            model().map(|_| ()).map_err(String::as_str),
        );
        eprintln!("[speech] {line}");
        by
    })
}

/// The compiled model, read once.
pub fn model() -> Result<&'static Model, &'static String> {
    static MODEL: OnceLock<Result<Model, String>> = OnceLock::new();
    MODEL.get_or_init(|| Model::parse(MODEL_BYTES)).as_ref()
}

/// A fresh detector, whenever the model can be read (whatever decides: the
/// model's count is logged beside the loudness rule's for comparison).
pub fn detector() -> Option<Detector> {
    model().ok().map(Detector::new)
}

struct Conv {
    weight: Vec<f32>,
    bias: Vec<f32>,
    inputs: usize,
    outputs: usize,
    stride: usize,
}

impl Conv {
    /// Kernel 3, padding 1: `input` is `inputs × length`, row by row.
    fn apply(&self, input: &[f32], length: usize) -> (Vec<f32>, usize) {
        let out_length = (length + 2 - 3) / self.stride + 1;
        let width = self.inputs * 3;
        let mut column = vec![0f32; width];
        let mut out = vec![0f32; self.outputs * out_length];
        for t in 0..out_length {
            // The receptive field of output t, laid out as the weights are
            // (channel, then kernel tap); outside the input it is zero.
            for c in 0..self.inputs {
                for k in 0..3 {
                    let i = (t * self.stride + k).wrapping_sub(1);
                    column[c * 3 + k] = if i < length {
                        input[c * length + i]
                    } else {
                        0.0
                    };
                }
            }
            for o in 0..self.outputs {
                let sum = self.bias[o] + dot(&self.weight[o * width..(o + 1) * width], &column);
                out[o * out_length + t] = sum.max(0.0);
            }
        }
        (out, out_length)
    }
}

/// Silero VAD's weights.
pub struct Model {
    /// 2 × 129 filters of 256 samples: real parts, then imaginary parts.
    basis: Vec<f32>,
    encoder: Vec<Conv>,
    /// 4 × 128 gates (input, forget, cell, output) by 128 inputs.
    input_weights: Vec<f32>,
    hidden_weights: Vec<f32>,
    /// Both LSTM biases, summed.
    bias: Vec<f32>,
    out_weight: Vec<f32>,
    out_bias: f32,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len());
        let end = end.ok_or("the model file is truncated")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn count(&mut self) -> Result<usize, String> {
        usize::try_from(self.i32()?).map_err(|_| "a negative size in the model file".to_owned())
    }
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let mantissa = u32::from(bits & 0x3ff);
    let value = match (exponent, mantissa) {
        (0, 0) => sign,
        (0, _) => {
            // Subnormal: normalise.
            let shift = mantissa.leading_zeros() - 21;
            let mantissa = (mantissa << shift) & 0x3ff;
            sign | ((113 - shift) << 23) | (mantissa << 13)
        }
        (0x1f, _) => sign | 0x7f80_0000 | (mantissa << 13),
        _ => sign | ((exponent + 112) << 23) | (mantissa << 13),
    };
    f32::from_bits(value)
}

impl Model {
    /// Reads whisper.cpp's GGML form of Silero VAD; anything else is refused.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { bytes, at: 0 };
        if r.i32()? != 0x6767_6d6c {
            return Err("not a GGML model".into());
        }
        let name = r.count()?;
        if r.take(name)? != b"silero-16k" {
            return Err("not Silero's 16 kHz speech-detection model".into());
        }
        let _version = (r.i32()?, r.i32()?, r.i32()?);
        let sizes: Vec<usize> = (0..17).map(|_| r.count()).collect::<Result<_, _>>()?;
        let expected = [
            WINDOW, CONTEXT, 4, BINS, 128, 3, 128, 64, 3, 64, 64, 3, 64, 128, 3, HIDDEN, HIDDEN,
        ];
        if sizes != expected || (r.count()?, r.count()?) != (HIDDEN, 1) {
            return Err("unexpected model geometry".into());
        }
        let mut tensors = std::collections::HashMap::new();
        while r.at < bytes.len() {
            let dims = r.count()?;
            let name = r.count()?;
            let kind = r.i32()?;
            if dims > 4 {
                return Err("a tensor with too many dimensions".into());
            }
            // GGML stores dimensions innermost first; keep PyTorch's order.
            let mut shape: Vec<usize> = (0..dims).map(|_| r.count()).collect::<Result<_, _>>()?;
            shape.reverse();
            let name = String::from_utf8(r.take(name)?.to_vec()).map_err(|e| e.to_string())?;
            let count: usize = shape.iter().product();
            let values: Vec<f32> = match kind {
                0 => r
                    .take(count * 4)?
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect(),
                1 => r
                    .take(count * 2)?
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f16_to_f32(u16::from_le_bytes(*b)))
                    .collect(),
                _ => return Err(format!("tensor {name} has an unknown type")),
            };
            tensors.insert(name, (shape, values));
        }
        let mut tensor = |name: &str, shape: &[usize]| -> Result<Vec<f32>, String> {
            match tensors.remove(&format!("_model.{name}")) {
                Some((found, values)) if found == shape => Ok(values),
                Some((found, _)) => {
                    Err(format!("tensor {name} has shape {found:?}, not {shape:?}"))
                }
                None => Err(format!("tensor {name} is missing")),
            }
        };
        let channels = [(BINS, 128, 1), (128, 64, 2), (64, 64, 2), (64, 128, 1)];
        let mut encoder = Vec::new();
        for (i, (inputs, outputs, stride)) in channels.into_iter().enumerate() {
            encoder.push(Conv {
                weight: tensor(
                    &format!("encoder.{i}.reparam_conv.weight"),
                    &[outputs, inputs, 3],
                )?,
                bias: tensor(&format!("encoder.{i}.reparam_conv.bias"), &[outputs])?,
                inputs,
                outputs,
                stride,
            });
        }
        let input_weights = tensor("decoder.rnn.weight_ih", &[4 * HIDDEN, HIDDEN])?;
        let hidden_weights = tensor("decoder.rnn.weight_hh", &[4 * HIDDEN, HIDDEN])?;
        let bias = tensor("decoder.rnn.bias_ih", &[4 * HIDDEN])?
            .iter()
            .zip(tensor("decoder.rnn.bias_hh", &[4 * HIDDEN])?)
            .map(|(a, b)| a + b)
            .collect();
        let out_weight = tensor("decoder.decoder.2.weight", &[HIDDEN])?;
        let out_bias = tensor("decoder.decoder.2.bias", &[])?[0];
        let basis = tensor("stft.forward_basis_buffer", &[2 * BINS, 1, FILTER])?;
        if !tensors.is_empty() {
            return Err("the model file holds unexpected tensors".into());
        }
        Ok(Self {
            basis,
            encoder,
            input_weights,
            hidden_weights,
            bias,
            out_weight,
            out_bias,
        })
    }
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0f32; 8];
    let mut i = 0;
    while i + 8 <= n {
        let (x, y) = (&a[i..i + 8], &b[i..i + 8]);
        acc[0] += x[0] * y[0];
        acc[1] += x[1] * y[1];
        acc[2] += x[2] * y[2];
        acc[3] += x[3] * y[3];
        acc[4] += x[4] * y[4];
        acc[5] += x[5] * y[5];
        acc[6] += x[6] * y[6];
        acc[7] += x[7] * y[7];
        i += 8;
    }
    let mut sum = (acc[0] + acc[4]) + (acc[1] + acc[5]) + (acc[2] + acc[6]) + (acc[3] + acc[7]);
    while i < n {
        sum += a[i] * b[i];
        i += 1;
    }
    sum
}

/// One stream's detector: the LSTM state and the context carry from window
/// to window, and samples wait until a window is complete.
pub struct Detector {
    model: &'static Model,
    hidden: [f32; HIDDEN],
    cell: [f32; HIDDEN],
    context: [f32; CONTEXT],
    pending: Vec<f32>,
    /// Speech samples heard but not yet returned (a call returns at most
    /// what it was given).
    owed: u64,
}

impl Detector {
    pub fn new(model: &'static Model) -> Self {
        Self {
            model,
            hidden: [0.0; HIDDEN],
            cell: [0.0; HIDDEN],
            context: [0.0; CONTEXT],
            pending: Vec::with_capacity(WINDOW),
            owed: 0,
        }
    }

    /// The same model, from a clean state.
    pub fn fresh(&self) -> Self {
        Self::new(self.model)
    }

    /// Forget everything heard: the next audio does not follow the last.
    pub fn reset(&mut self) {
        *self = self.fresh();
    }

    /// The speech probability of one window of exactly `WINDOW` samples.
    pub fn probability(&mut self, window: &[f32]) -> f32 {
        assert_eq!(window.len(), WINDOW, "one window at a time");
        let model = self.model;
        // The previous window's last 64 samples, then this window, reflected
        // by 64 on the right.
        let mut padded = [0f32; INPUT + CONTEXT];
        padded[..CONTEXT].copy_from_slice(&self.context);
        padded[CONTEXT..INPUT].copy_from_slice(window);
        for j in 0..CONTEXT {
            padded[INPUT + j] = padded[INPUT - 2 - j];
        }
        self.context
            .copy_from_slice(&padded[INPUT - CONTEXT..INPUT]);
        // STFT magnitudes: 129 bins × 4 frames, bin-major.
        let mut magnitudes = vec![0f32; BINS * FRAMES];
        for t in 0..FRAMES {
            let frame = &padded[t * HOP..t * HOP + FILTER];
            for bin in 0..BINS {
                let real = dot(&model.basis[bin * FILTER..(bin + 1) * FILTER], frame);
                let imaginary = dot(
                    &model.basis[(bin + BINS) * FILTER..(bin + BINS + 1) * FILTER],
                    frame,
                );
                magnitudes[bin * FRAMES + t] = (real * real + imaginary * imaginary).sqrt();
            }
        }
        let (mut features, mut length) = (magnitudes, FRAMES);
        for conv in &model.encoder {
            (features, length) = conv.apply(&features, length);
        }
        // The first (and only) frame of 128 channels.
        let input: Vec<f32> = (0..HIDDEN).map(|c| features[c * length]).collect();
        let mut gates = [0f32; 4 * HIDDEN];
        for (g, gate) in gates.iter_mut().enumerate() {
            *gate = model.bias[g]
                + dot(&model.input_weights[g * HIDDEN..(g + 1) * HIDDEN], &input)
                + dot(
                    &model.hidden_weights[g * HIDDEN..(g + 1) * HIDDEN],
                    &self.hidden,
                );
        }
        for k in 0..HIDDEN {
            let input_gate = sigmoid(gates[k]);
            let forget = sigmoid(gates[HIDDEN + k]);
            let candidate = gates[2 * HIDDEN + k].tanh();
            let output = sigmoid(gates[3 * HIDDEN + k]);
            self.cell[k] = forget * self.cell[k] + input_gate * candidate;
            self.hidden[k] = output * self.cell[k].tanh();
        }
        let hidden: Vec<f32> = self.hidden.iter().map(|h| h.max(0.0)).collect();
        sigmoid(dot(&model.out_weight, &hidden) + model.out_bias)
    }

    /// Whether any whole window of `pcm`, heard from a clean state, is
    /// speech; stops at the first one.
    pub fn any_speech(&self, pcm: &[f32]) -> bool {
        let mut detector = self.fresh();
        pcm.as_chunks::<WINDOW>()
            .0
            .iter()
            .any(|window| detector.probability(window) >= THRESHOLD)
    }

    /// Feed audio; the speech samples among the windows it completed
    /// (speech windows × `WINDOW`). A call returns at most the length it was
    /// given; the rest follows with the next calls.
    pub fn push(&mut self, pcm: &[f32]) -> u64 {
        self.pending.extend_from_slice(pcm);
        let mut start = 0;
        while self.pending.len() - start >= WINDOW {
            let window: Vec<f32> = self.pending[start..start + WINDOW].to_vec();
            if self.probability(&window) >= THRESHOLD {
                self.owed += WINDOW as u64;
            }
            start += WINDOW;
        }
        self.pending.drain(..start);
        let speech = self.owed.min(pcm.len() as u64);
        self.owed -= speech;
        speech
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A 16 kHz mono 16-bit WAV from the repository, as samples.
    pub(crate) fn recording(path: &str) -> Vec<f32> {
        let bytes = std::fs::read(path).expect("recording");
        let mut at = 12;
        while at + 8 <= bytes.len() {
            let id = &bytes[at..at + 4];
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            if id == b"fmt " {
                let format = &bytes[at + 8..at + 8 + size];
                assert_eq!(u16::from_le_bytes([format[2], format[3]]), 1, "mono");
                assert_eq!(u32::from_le_bytes(format[4..8].try_into().unwrap()), 16_000);
                assert_eq!(u16::from_le_bytes([format[14], format[15]]), 16, "16-bit");
            }
            if id == b"data" {
                return bytes[at + 8..at + 8 + size]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                    .collect();
            }
            at += 8 + size + (size & 1);
        }
        panic!("no audio in {path}");
    }

    pub(crate) fn dbfs(pcm: &[f32]) -> f64 {
        let energy = pcm
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>();
        10.0 * (energy / pcm.len() as f64).log10()
    }

    pub(crate) fn at_level(pcm: &[f32], target: f64) -> Vec<f32> {
        let gain = 10f64.powf((target - dbfs(pcm)) / 20.0) as f32;
        pcm.iter().map(|s| s * gain).collect()
    }

    /// Seeded noise: white, or brown (a fan's low rumble) when `brown`.
    pub(crate) fn noise(samples: usize, target: f64, brown: bool) -> Vec<f32> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut white = || {
            // Two uniforms → one normal (Box-Muller).
            let mut uniform = || {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 11) as f64 / (1u64 << 53) as f64
            };
            let (a, b) = (uniform().max(1e-12), uniform());
            (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
        };
        let mut level = 0.0f64;
        let raw: Vec<f32> = (0..samples)
            .map(|_| {
                if brown {
                    // A leaky integrator: rumble without drift.
                    level = level * 0.995 + white();
                    level as f32
                } else {
                    white() as f32
                }
            })
            .collect();
        at_level(&raw, target)
    }

    fn speech_share(pcm: &[f32]) -> f64 {
        let mut detector = detector().expect("the compiled model loads");
        detector.push(pcm) as f64 / (pcm.len() / WINDOW * WINDOW) as f64
    }

    #[test]
    fn ut_pap_849_matches_silero() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-849
        // COUNTEREXAMPLE: the detector loads other weights than the pinned
        // ones, or its answers drift from Silero's.
        let pin: serde_json::Value =
            serde_json::from_str(include_str!("../../docs/silero-vad-checkpoint.json")).unwrap();
        assert_eq!(MODEL_BYTES.len() as u64, pin["bytes"].as_u64().unwrap());
        let digest = {
            use sha2::Digest;
            let hash = sha2::Sha256::digest(MODEL_BYTES);
            hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(digest, pin["sha256"].as_str().unwrap());
        let model = model().expect("the compiled model loads");
        let reference: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string("tests/fixtures/voice-detection/silero-v6.2-reference.json")
                .unwrap(),
        )
        .unwrap();
        let pcm = recording(reference["recording"].as_str().unwrap());
        let expected: Vec<f64> = reference["probabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_f64().unwrap())
            .collect();
        let mut detector = Detector::new(model);
        let windows: Vec<&[f32]> = pcm
            .as_chunks::<WINDOW>()
            .0
            .iter()
            .map(|w| w.as_slice())
            .collect();
        assert_eq!(windows.len(), expected.len());
        let mut worst = 0f64;
        for (i, (window, want)) in windows.iter().zip(&expected).enumerate() {
            let got = f64::from(detector.probability(window));
            worst = worst.max((got - want).abs());
            assert_eq!(
                got >= 0.5,
                *want >= 0.5,
                "window {i}: {got} against Silero's {want}"
            );
        }
        assert!(worst < 0.002, "largest difference {worst}");
        // Streaming in uneven batches gives the same speech count.
        let mut whole = Detector::new(model);
        let mut batched = Detector::new(model);
        let speech_whole = whole.push(&pcm);
        let speech_batched: u64 = pcm.chunks(1_600).map(|batch| batched.push(batch)).sum();
        assert_eq!(speech_whole, speech_batched + batched.owed);
        assert!(batched.owed < 2 * WINDOW as u64);
        assert_eq!(
            speech_whole,
            expected.iter().filter(|&&p| p >= 0.5).count() as u64 * WINDOW as u64
        );
        // Anything else is refused.
        assert!(Model::parse(&MODEL_BYTES[..MODEL_BYTES.len() - 10]).is_err());
        let mut wrong = MODEL_BYTES.to_vec();
        wrong[0] ^= 1;
        assert!(Model::parse(&wrong).is_err());
        let mut reshaped = MODEL_BYTES.to_vec();
        // The first tensor's first dimension (kernel 3) after the 19 sizes.
        let first_tensor = 4 + 4 + 10 + 12 + 19 * 4;
        reshaped[first_tensor + 12..first_tensor + 16].copy_from_slice(&5i32.to_le_bytes());
        assert!(Model::parse(&reshaped).is_err());
    }

    #[test]
    fn ut_pap_850_speech_not_noise() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-850
        // COUNTEREXAMPLE: noise or hiss counts as speech, or quiet speech is missed.
        let speech = recording("tests/fixtures/dictation-pause-fixture.wav");
        assert!(speech_share(&speech) > 0.5, "speech as recorded");
        let quiet = at_level(&speech, -55.0);
        assert!(speech_share(&quiet) > 0.5, "speech at -55 dBFS");
        let fan = noise(10 * 16_000, -45.0, true);
        let hiss = noise(10 * 16_000, -60.0, false);
        let silence = vec![0f32; 10 * 16_000];
        for (name, pcm) in [("fan", &fan), ("hiss", &hiss), ("silence", &silence)] {
            assert_eq!(speech_share(pcm), 0.0, "{name}");
        }
        // The loudness rule takes the fan and the hiss for voice.
        for (name, pcm) in [("fan", &fan), ("hiss", &hiss)] {
            let mut loudest = 0f32;
            let batches: Vec<f32> = pcm
                .chunks(1_600)
                .map(|b| (b.iter().map(|s| s * s).sum::<f32>() / b.len() as f32).sqrt())
                .collect();
            let loud = batches
                .iter()
                .filter(|&&rms| {
                    loudest = loudest.max(rms);
                    crate::http::ambient_recognition::loud(rms, loudest)
                })
                .count();
            assert!(
                loud * 10 >= batches.len() * 9,
                "{name}: {loud} of {}",
                batches.len()
            );
        }
    }

    #[test]
    fn ut_pap_853_choice() {
        // CONFORMANCE: REQ-PAP-363 / UT-PAP-853
        // COUNTEREXAMPLE: the loudness rule cannot be chosen for comparison.
        assert_eq!(choose(None, Ok(())).0, VoiceBy::Model);
        assert_eq!(choose(Some("model"), Ok(())).0, VoiceBy::Model);
        assert_eq!(choose(Some(" loudness\n"), Ok(())).0, VoiceBy::Loudness);
        let (by, line) = choose(None, Err("truncated"));
        assert_eq!(by, VoiceBy::Loudness);
        assert!(line.contains("could not be read: truncated"), "{line}");
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
    }
}
