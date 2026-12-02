//! Proof-block codec and presented-document verification (DET-PAP-027,
//! SYS-PAP-017, REQ-PAP-053/054).
//!
//! A *published artifact* is the canonical rendering (`share::canonical_html`)
//! with the signed ledger entry embedded in it as an inert script block. This
//! module owns exactly two operations and one invariant:
//!
//!   * `embed`  — canonical bytes + entry → artifact
//!   * `strip`  — artifact → canonical bytes + entry JSON (byte-exact inverse)
//!   * the invariant: **only inert markup may be excluded from the content
//!     hash** (DD-032).
//!
//! The exclusion region is a `<script>` whose `type` is not a JavaScript MIME
//! type. The HTML parser treats such an element's contents as raw text: it is
//! never rendered and never executed, so nothing concealed inside it can reach
//! a reader. Excluding a *rendered* element — the attribution banner, say —
//! would hand an attacker a hash-invisible region to write visible text into.
//! That is why the banner is inside the hash and this block is not.
//!
//! `strip` is a byte-exact substring removal, never an HTML parse: a parse
//! would normalise the surrounding bytes (attribute order, entities, implied
//! `<tbody>`) and the recovered bytes would no longer hash to what was signed.
//!
//! Everything here fails closed. Zero proof blocks is `Unsigned`; anything
//! ambiguous — two blocks, unterminated, unparseable — is `Malformed`. There is
//! no best-effort path, because a best-effort verifier is not a verifier.

use crate::{content_hash, verify_document, LedgerEntry, LedgerError};

/// Opening marker of the proof block. Matched as an exact byte string.
pub const PROOF_OPEN: &str = "<script type=\"application/papyrus-ledger+json\" data-papyrus-proof>";
/// Closing marker. A `<script>` element's content ends at the first `</script>`.
pub const PROOF_CLOSE: &str = "</script>";

pub const BODY_CLOSE: &str = "</body>";

/// The single verdict of presented-mode verification (REQ-PAP-054).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Exactly one well-formed proof block; the signature validates under the
    /// key it names; the canonical bytes hash to the recorded content hash.
    ///
    /// This asserts *these bytes were signed by that key* — never that the key
    /// belongs to any particular person or organisation.
    Verified,
    /// The signature is valid over its own payload, but the document's bytes no
    /// longer hash to what was signed: it was altered after publication.
    Tampered,
    /// The signature does not validate under the author key the entry names:
    /// the record itself is forged. Reported *instead of* `Tampered` — a forged
    /// entry must never be downgraded to mere tampering.
    BadSignature,
    /// No proof block: the document was never published.
    Unsigned,
    /// The proof block is duplicated, unterminated, or unparseable.
    Malformed,
}

/// Why canonicalisation failed. Every variant surfaces as [`Verdict::Malformed`].
#[derive(Debug)]
pub enum ProofError {
    /// More than one proof block — e.g. an attacker appending their own entry
    /// rather than replacing the author's. Never silently pick one.
    Duplicate,
    /// An opening marker with no closing `</script>`.
    Unterminated,
    /// The block's contents are not a `LedgerEntry`.
    Json(String),
    /// The document is not valid UTF-8.
    NotUtf8,
    /// The canonical rendering already contains the opening marker — i.e. the
    /// document's *own content* includes it (a code sample, say). Embedding a
    /// block would create a second occurrence, and `strip` would refuse the
    /// result forever. Refuse at publish time instead of minting an artifact
    /// that can never be verified.
    MarkerInContent,
}

impl std::fmt::Display for ProofError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProofError::Duplicate => write!(f, "the document carries more than one proof block"),
            ProofError::Unterminated => write!(f, "the proof block is not terminated"),
            ProofError::Json(e) => write!(f, "the proof block is not a valid ledger entry: {e}"),
            ProofError::NotUtf8 => write!(f, "the document is not valid UTF-8"),
            ProofError::MarkerInContent => write!(
                f,
                "the document's own content contains the proof-block marker; \
                 it cannot be published without making it unverifiable"
            ),
        }
    }
}

impl std::error::Error for ProofError {}

/// The outcome of verifying a presented document. `entry` is what the document
/// *claims* about itself — present whenever a well-formed block was found, even
/// when the verdict rejects it.
#[derive(Debug)]
pub struct Presented {
    pub verdict: Verdict,
    pub entry: Option<LedgerEntry>,
    pub detail: String,
}

/// Insert the signed entry immediately before the final `</body>` (pure).
///
/// No surrounding whitespace is added: [`strip`] must reproduce `canonical`
/// byte for byte, or every published document verifies as tampered.
///
/// Fails with [`ProofError::MarkerInContent`] when the document's own content
/// already contains the opening marker. Embedding anyway would yield an
/// artifact that `strip` rejects as `Duplicate` for the rest of its life — a
/// document silently published into permanent unverifiability. Better to refuse
/// the publish and say why.
pub fn embed(canonical: &str, entry: &LedgerEntry) -> Result<String, ProofError> {
    if canonical.contains(PROOF_OPEN) {
        return Err(ProofError::MarkerInContent);
    }
    entry
        .validate_shape()
        .map_err(|e| ProofError::Json(e.to_string()))?;
    let json = serde_json::to_string(entry)
        .expect("a LedgerEntry always serializes")
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    debug_assert!(
        !json.contains(['<', '>']),
        "proof JSON never carries raw angle brackets"
    );
    let block = format!("{PROOF_OPEN}{json}{PROOF_CLOSE}");
    Ok(match canonical.rfind(BODY_CLOSE) {
        Some(i) => format!("{}{block}{}", &canonical[..i], &canonical[i..]),
        None => format!("{canonical}{block}"),
    })
}

/// Remove exactly one proof block, returning `(canonical_bytes, entry_json)`.
///
/// `Ok(None)` means the document carries no proof block at all (unsigned).
/// Byte-exact substring removal — see the module note on why this is not a
/// parse. Fails closed on anything ambiguous, including any raw `<` or `>`
/// inside the proof slice that could close or escape `<script>` in HTML5
/// (DD-032, REQ-PAP-054, issue #1843).
pub fn strip(artifact: &str) -> Result<Option<(String, String)>, ProofError> {
    let mut markers = artifact.match_indices(PROOF_OPEN);
    let Some((start, _)) = markers.next() else {
        return Ok(None);
    };
    if markers.next().is_some() {
        // A second block. Choosing either one would let an attacker decide
        // which record the verifier reads.
        return Err(ProofError::Duplicate);
    }
    let after_open = start + PROOF_OPEN.len();
    let Some(rel_close) = artifact[after_open..].find(PROOF_CLOSE) else {
        return Err(ProofError::Unterminated);
    };
    let close = after_open + rel_close;
    let json_slice = &artifact[after_open..close];
    if json_slice.contains(['<', '>']) {
        return Err(ProofError::Json(
            "proof block contains raw angle brackets".into(),
        ));
    }
    let json = json_slice.to_string();
    let mut canonical = String::with_capacity(artifact.len());
    canonical.push_str(&artifact[..start]);
    canonical.push_str(&artifact[close + PROOF_CLOSE.len()..]);
    Ok(Some((canonical, json)))
}

/// [`strip`] plus parse and canonical field-shape validation (DET-PAP-027,
/// issue #1843). `Ok(None)` when the document is unsigned.
pub fn extract(artifact: &str) -> Result<Option<(String, LedgerEntry)>, ProofError> {
    let Some((canonical, json)) = strip(artifact)? else {
        return Ok(None);
    };
    let entry: LedgerEntry =
        serde_json::from_str(&json).map_err(|e| ProofError::Json(e.to_string()))?;
    entry
        .validate_shape()
        .map_err(|e| ProofError::Json(e.to_string()))?;
    Ok(Some((canonical, entry)))
}

/// Verify a document handed in as raw bytes, against the record carried inside
/// it (REQ-PAP-054). Requires no ledger, no document id, no network, no I/O.
///
/// This is the only verification a recipient can perform, and therefore the
/// only one that matters for the product's central claim.
pub fn verify_presented(artifact: &[u8]) -> Presented {
    let Ok(text) = std::str::from_utf8(artifact) else {
        return Presented {
            verdict: Verdict::Malformed,
            entry: None,
            detail: ProofError::NotUtf8.to_string(),
        };
    };
    let extracted = match extract(text) {
        Ok(v) => v,
        Err(e) => {
            return Presented {
                verdict: Verdict::Malformed,
                entry: None,
                detail: e.to_string(),
            }
        }
    };
    let Some((canonical, entry)) = extracted else {
        return Presented {
            verdict: Verdict::Unsigned,
            entry: None,
            detail: "this document carries no signed record; it was never published".into(),
        };
    };

    // `verify_document` checks the signature *before* the content hash, so a
    // forged record is reported as such and never softened into "tampered".
    match verify_document(canonical.as_bytes(), &entry) {
        Ok(()) => {
            debug_assert_eq!(content_hash(canonical.as_bytes()), entry.content_hash);
            Presented {
                verdict: Verdict::Verified,
                detail: format!(
                    "these bytes were signed by the key {}. \
                     Papyrus does not know who holds that key.",
                    short_key(&entry.author)
                ),
                entry: Some(entry),
            }
        }
        Err(LedgerError::BadSignature { .. }) => Presented {
            verdict: Verdict::BadSignature,
            detail: "the signed record does not validate under the key it names — \
                     the record itself is forged"
                .into(),
            entry: Some(entry),
        },
        Err(LedgerError::ContentMismatch) => Presented {
            verdict: Verdict::Tampered,
            detail: "the record's signature is valid, but the document no longer \
                     matches the bytes that were signed"
                .into(),
            entry: Some(entry),
        },
        Err(e) => Presented {
            verdict: Verdict::Malformed,
            detail: e.to_string(),
            entry: Some(entry),
        },
    }
}

fn short_key(hex: &str) -> String {
    match hex.len() {
        0..=16 => hex.to_string(),
        _ => format!("{}…{}", &hex[..8], &hex[hex.len() - 8..]),
    }
}

/// The text of the first `<title>` of a presented document (issue #1697: the
/// Store names an offer by it), with the five predefined entities
/// decoded and surrounding white space removed, or "".
pub fn title_of(artifact: &str) -> String {
    let Some(start) = artifact.find("<title>") else {
        return String::new();
    };
    let rest = &artifact[start + "<title>".len()..];
    let Some(end) = rest.find("</title>") else {
        return String::new();
    };
    decode_title(rest[..end].as_bytes())
}

fn decode_title(raw: &[u8]) -> String {
    std::str::from_utf8(raw)
        .unwrap_or_default()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .trim()
        .to_string()
}

const MAX_PROOF_JSON_BYTES: usize = 64 * 1024;
const MAX_TITLE_BYTES: usize = 16 * 1024;
const TITLE_OPEN: &[u8] = b"<title>";
const TITLE_CLOSE: &[u8] = b"</title>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProofScanState {
    BeforeOpen,
    InProof,
    AfterClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TitleScanState {
    SearchingOpen,
    CollectingClose,
    Done,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn prefix_overlap(haystack: &[u8], needle: &[u8]) -> usize {
    let max_k = haystack.len().min(needle.len().saturating_sub(1));
    for k in (1..=max_k).rev() {
        if haystack.ends_with(&needle[..k]) {
            return k;
        }
    }
    0
}

/// O(1)-memory streaming equivalent of [`verify_presented`] + [`title_of`]
/// (issue #1880, REQ-PAP-376, DET-PAP-421).
///
/// Validates UTF-8 incrementally, scans the proof block across arbitrary chunk
/// boundaries, hashes the canonical bytes (everything outside the single proof
/// block) incrementally with SHA-256, and extracts the first `<title>`.
pub struct StreamingVerifier {
    utf8_tail: [u8; 4],
    utf8_tail_len: usize,
    utf8_failed: bool,
    state: ProofScanState,
    pending: Vec<u8>,
    proof_json: Vec<u8>,
    proof_overflow: bool,
    duplicate: bool,
    hasher: sha2::Sha256,
    title_state: TitleScanState,
    title_pending: Vec<u8>,
    title_buf: Vec<u8>,
}

impl Default for StreamingVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingVerifier {
    pub fn new() -> Self {
        use sha2::Digest;
        Self {
            utf8_tail: [0; 4],
            utf8_tail_len: 0,
            utf8_failed: false,
            state: ProofScanState::BeforeOpen,
            pending: Vec::with_capacity(PROOF_OPEN.len()),
            proof_json: Vec::new(),
            proof_overflow: false,
            duplicate: false,
            hasher: sha2::Sha256::new(),
            title_state: TitleScanState::SearchingOpen,
            title_pending: Vec::with_capacity(TITLE_CLOSE.len()),
            title_buf: Vec::new(),
        }
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        if self.utf8_failed || chunk.is_empty() {
            return;
        }
        let mut offset = 0;
        if self.utf8_tail_len > 0 {
            while offset < chunk.len() && self.utf8_tail_len < 4 {
                self.utf8_tail[self.utf8_tail_len] = chunk[offset];
                self.utf8_tail_len += 1;
                offset += 1;
                match std::str::from_utf8(&self.utf8_tail[..self.utf8_tail_len]) {
                    Ok(_) => {
                        let tail = self.utf8_tail;
                        let tail_len = self.utf8_tail_len;
                        self.utf8_tail_len = 0;
                        self.process_valid_utf8(&tail[..tail_len]);
                        break;
                    }
                    Err(e) if e.error_len().is_some() => {
                        self.utf8_failed = true;
                        return;
                    }
                    Err(_) => {}
                }
            }
            if self.utf8_tail_len > 0 {
                return;
            }
        }
        let rest = &chunk[offset..];
        match std::str::from_utf8(rest) {
            Ok(s) => self.process_valid_utf8(s.as_bytes()),
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    self.process_valid_utf8(&rest[..valid]);
                }
                if e.error_len().is_some() {
                    self.utf8_failed = true;
                } else {
                    let rem = &rest[valid..];
                    self.utf8_tail[..rem.len()].copy_from_slice(rem);
                    self.utf8_tail_len = rem.len();
                }
            }
        }
    }

    fn process_valid_utf8(&mut self, bytes: &[u8]) {
        self.feed_title(bytes);
        self.feed_proof(bytes);
    }

    fn feed_title(&mut self, bytes: &[u8]) {
        if self.title_state == TitleScanState::Done {
            return;
        }
        self.title_pending.extend_from_slice(bytes);
        loop {
            match self.title_state {
                TitleScanState::SearchingOpen => {
                    if let Some(pos) = find_bytes(&self.title_pending, TITLE_OPEN) {
                        self.title_pending.drain(..pos + TITLE_OPEN.len());
                        self.title_state = TitleScanState::CollectingClose;
                    } else {
                        let keep = prefix_overlap(&self.title_pending, TITLE_OPEN);
                        let drop_len = self.title_pending.len() - keep;
                        self.title_pending.drain(..drop_len);
                        break;
                    }
                }
                TitleScanState::CollectingClose => {
                    if let Some(pos) = find_bytes(&self.title_pending, TITLE_CLOSE) {
                        let space = MAX_TITLE_BYTES.saturating_sub(self.title_buf.len());
                        let take = pos.min(space);
                        self.title_buf
                            .extend_from_slice(&self.title_pending[..take]);
                        self.title_pending.clear();
                        self.title_state = TitleScanState::Done;
                        break;
                    } else {
                        let keep = prefix_overlap(&self.title_pending, TITLE_CLOSE);
                        let flush_len = self.title_pending.len() - keep;
                        if flush_len > 0 {
                            let space = MAX_TITLE_BYTES.saturating_sub(self.title_buf.len());
                            let take = flush_len.min(space);
                            self.title_buf
                                .extend_from_slice(&self.title_pending[..take]);
                            self.title_pending.drain(..flush_len);
                        }
                        break;
                    }
                }
                TitleScanState::Done => break,
            }
        }
    }

    fn feed_proof(&mut self, bytes: &[u8]) {
        use sha2::Digest;
        if self.duplicate || self.proof_overflow {
            return;
        }
        let open = PROOF_OPEN.as_bytes();
        let close = PROOF_CLOSE.as_bytes();
        self.pending.extend_from_slice(bytes);
        loop {
            match self.state {
                ProofScanState::BeforeOpen => {
                    if let Some(pos) = find_bytes(&self.pending, open) {
                        self.hasher.update(&self.pending[..pos]);
                        self.pending.drain(..pos + open.len());
                        self.state = ProofScanState::InProof;
                    } else {
                        let keep = prefix_overlap(&self.pending, open);
                        let flush_len = self.pending.len() - keep;
                        if flush_len > 0 {
                            self.hasher.update(&self.pending[..flush_len]);
                            self.pending.drain(..flush_len);
                        }
                        break;
                    }
                }
                ProofScanState::InProof => {
                    if let Some(pos) = find_bytes(&self.pending, close) {
                        if self.proof_json.len() + pos > MAX_PROOF_JSON_BYTES {
                            self.proof_overflow = true;
                            self.pending.clear();
                            break;
                        }
                        self.proof_json.extend_from_slice(&self.pending[..pos]);
                        self.pending.drain(..pos + close.len());
                        self.state = ProofScanState::AfterClose;
                    } else {
                        let keep = prefix_overlap(&self.pending, close);
                        let flush_len = self.pending.len() - keep;
                        if flush_len > 0 {
                            if self.proof_json.len() + flush_len > MAX_PROOF_JSON_BYTES {
                                self.proof_overflow = true;
                                self.pending.clear();
                                break;
                            }
                            self.proof_json
                                .extend_from_slice(&self.pending[..flush_len]);
                            self.pending.drain(..flush_len);
                        }
                        break;
                    }
                }
                ProofScanState::AfterClose => {
                    if find_bytes(&self.pending, open).is_some() {
                        self.duplicate = true;
                        self.pending.clear();
                        break;
                    }
                    let keep = prefix_overlap(&self.pending, open);
                    let flush_len = self.pending.len() - keep;
                    if flush_len > 0 {
                        self.hasher.update(&self.pending[..flush_len]);
                        self.pending.drain(..flush_len);
                    }
                    break;
                }
            }
        }
    }

    pub fn finish(mut self) -> (Presented, String) {
        use sha2::Digest;
        if self.utf8_failed || self.utf8_tail_len > 0 {
            return (
                Presented {
                    verdict: Verdict::Malformed,
                    entry: None,
                    detail: ProofError::NotUtf8.to_string(),
                },
                String::new(),
            );
        }
        let title = if self.title_state == TitleScanState::Done {
            decode_title(&self.title_buf)
        } else {
            String::new()
        };
        if self.duplicate {
            return (
                Presented {
                    verdict: Verdict::Malformed,
                    entry: None,
                    detail: ProofError::Duplicate.to_string(),
                },
                title,
            );
        }
        match self.state {
            ProofScanState::BeforeOpen => {
                self.hasher.update(&self.pending);
                (
                    Presented {
                        verdict: Verdict::Unsigned,
                        entry: None,
                        detail: "this document carries no signed record; it was never published"
                            .into(),
                    },
                    title,
                )
            }
            ProofScanState::InProof => (
                Presented {
                    verdict: Verdict::Malformed,
                    entry: None,
                    detail: if self.proof_overflow {
                        ProofError::Json("proof block exceeds limit".into()).to_string()
                    } else {
                        ProofError::Unterminated.to_string()
                    },
                },
                title,
            ),
            ProofScanState::AfterClose => {
                self.hasher.update(&self.pending);
                let json = match std::str::from_utf8(&self.proof_json) {
                    Ok(s) => s,
                    Err(_) => {
                        return (
                            Presented {
                                verdict: Verdict::Malformed,
                                entry: None,
                                detail: ProofError::NotUtf8.to_string(),
                            },
                            title,
                        );
                    }
                };
                if json.contains(['<', '>']) {
                    return (
                        Presented {
                            verdict: Verdict::Malformed,
                            entry: None,
                            detail: ProofError::Json(
                                "proof block contains raw angle brackets".into(),
                            )
                            .to_string(),
                        },
                        title,
                    );
                }
                let entry: LedgerEntry = match serde_json::from_str(json) {
                    Ok(e) => e,
                    Err(e) => {
                        return (
                            Presented {
                                verdict: Verdict::Malformed,
                                entry: None,
                                detail: ProofError::Json(e.to_string()).to_string(),
                            },
                            title,
                        );
                    }
                };
                if let Err(e) = entry.validate_shape() {
                    return (
                        Presented {
                            verdict: Verdict::Malformed,
                            entry: None,
                            detail: ProofError::Json(e.to_string()).to_string(),
                        },
                        title,
                    );
                }
                match crate::verify_signature(&entry) {
                    Err(LedgerError::BadSignature { .. }) => (
                        Presented {
                            verdict: Verdict::BadSignature,
                            detail: "the signed record does not validate under the key it names — \
                                     the record itself is forged"
                                .into(),
                            entry: Some(entry),
                        },
                        title,
                    ),
                    Err(e) => (
                        Presented {
                            verdict: Verdict::Malformed,
                            detail: e.to_string(),
                            entry: Some(entry),
                        },
                        title,
                    ),
                    Ok(()) => {
                        let computed = crate::hex_encode(&self.hasher.finalize());
                        if computed == entry.content_hash {
                            (
                                Presented {
                                    verdict: Verdict::Verified,
                                    detail: format!(
                                        "these bytes were signed by the key {}. \
                                         Papyrus does not know who holds that key.",
                                        short_key(&entry.author)
                                    ),
                                    entry: Some(entry),
                                },
                                title,
                            )
                        } else {
                            (
                                Presented {
                                    verdict: Verdict::Tampered,
                                    detail: "the record's signature is valid, but the document no longer \
                                             matches the bytes that were signed"
                                        .into(),
                                    entry: Some(entry),
                                },
                                title,
                            )
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ut_pap_1039_streaming_verifier_matches_corpus_across_chunk_sizes() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        let expected: std::collections::BTreeMap<String, serde_json::Value> =
            serde_json::from_slice(&std::fs::read(dir.join("expected.json")).unwrap()).unwrap();
        for (name, exp) in &expected {
            let bytes = std::fs::read(dir.join(format!("{name}.html"))).unwrap();
            let one_shot = verify_presented(&bytes);
            let one_shot_title = std::str::from_utf8(&bytes)
                .map(title_of)
                .unwrap_or_default();
            for chunk_size in [1usize, 7, 13, 64, 4096] {
                let mut stream = StreamingVerifier::new();
                for chunk in bytes.chunks(chunk_size) {
                    stream.feed(chunk);
                }
                let (streamed, streamed_title) = stream.finish();
                assert_eq!(streamed.verdict, one_shot.verdict, "{name} @ {chunk_size}");
                assert_eq!(
                    streamed.entry, one_shot.entry,
                    "{name} entry @ {chunk_size}"
                );
                assert_eq!(
                    streamed_title, one_shot_title,
                    "{name} title @ {chunk_size}"
                );
                assert_eq!(
                    serde_json::to_value(streamed.verdict).unwrap(),
                    exp["verdict"],
                    "{name} expected verdict @ {chunk_size}"
                );
            }
        }
    }
}
