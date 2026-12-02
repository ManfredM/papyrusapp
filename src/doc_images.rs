//! Document images at the model boundary (SYS-PAP-086, DET-PAP-145).
//!
//! One invariant, held from both sides: a document always contains its images,
//! and a model conversation never does (REQ-PAP-162). This module owns the
//! textual `data:` URI scan, the digest-derived placeholder handle (DD-108),
//! substitution and re-inflation as provable inverses (DD-109), and the
//! picture codec `insert_image` embeds through (REQ-PAP-161): magic-byte
//! sniffing, header-only dimensions, passive SVG validation, and the
//! downscale/re-encode bounds.
//!
//! Nothing here knows about documents, chats, capabilities, or consent — the
//! authoring layer applies these functions to copies on the way out and to
//! fragments on the way in.

use std::collections::HashMap;
use std::sync::OnceLock;

use base64::Engine;
use regex::Regex;
use sha2::{Digest, Sha256};

/// A `data:` URI at or under this total length passes through untouched:
/// small enough to be harmless, not worth a level of indirection.
pub const PLACEHOLDER_THRESHOLD: usize = 1024;

/// The placeholder scheme. The full token is
/// `papyrus-image:<16 hex>;<media type>[;<width>x<height>]`; only the scheme
/// and the 16-hex handle carry meaning — re-inflation ignores the metadata.
pub const PLACEHOLDER_SCHEME: &str = "papyrus-image:";

/// REQ-PAP-162 (issue #1650): the placeholder scheme for an encoded data block
/// — the base64 text of a `<script>` element. The full token is
/// `papyrus-data:<16 hex>;<type or none>;<n>-bytes`; only the handle resolves.
pub const DATA_PLACEHOLDER_SCHEME: &str = "papyrus-data:";

const HANDLE_LEN: usize = 16;

/// REQ-PAP-161: the longest side an embedded still picture may have. Larger
/// stills are downscaled to fit on insertion — never refused.
pub const MAX_STILL_DIMENSION: u32 = 2048;

/// REQ-PAP-161: an animated picture within this byte bound embeds verbatim so
/// its motion survives; past it, the downscaled first frame is embedded and
/// the reduction is reported, because re-encoding every frame is not a smaller
/// picture — it is a different one.
pub const MAX_ANIMATION_BYTES: usize = 32 * 1024 * 1024;

/// Decoded-size ceiling shared with the native adapter's reasoning: a header
/// claiming enormous dimensions costs a diagnostic, not the process's memory.
const MAX_DECODED_PIXELS: u64 = 64 * 1024 * 1024;

/// DD-108: the handle is a truncated digest of the full URI string, so the
/// same image yields the same handle in every projection with nothing stored.
pub fn handle_of(uri: &str) -> String {
    let digest = Sha256::digest(uri.as_bytes());
    digest
        .iter()
        .take(HANDLE_LEN / 2)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One found `data:` URI: byte range within the scanned text.
struct FoundUri {
    start: usize,
    end: usize,
}

/// Characters that end a URI in every context it can legally appear in — an
/// attribute value, a `srcset` entry, or a CSS `url(...)`.
fn is_uri_delimiter(byte: u8) -> bool {
    matches!(byte, b'"' | b'\'' | b')' | b'<' | b'>') || byte.is_ascii_whitespace()
}

/// A `data:` occurrence counts as a URI start only where a URI can start:
/// after a quote, `(`, `=`, `,`, whitespace, or at the beginning of the text.
fn is_uri_lead_in(byte: Option<u8>) -> bool {
    match byte {
        None => true,
        Some(b) => matches!(b, b'"' | b'\'' | b'(' | b'=' | b',') || b.is_ascii_whitespace(),
    }
}

/// Textual scan for `data:` URIs (DET-PAP-145). Deliberately not DOM-aware: a
/// rewriter would re-serialize untouched bytes, and substitution must promise
/// byte-identity everywhere it did not substitute. Covers attribute values,
/// `srcset` entries, and CSS `url(...)` in `<style>` blocks and `style=`
/// attributes alike.
fn find_data_uris(text: &str) -> Vec<FoundUri> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(pos) = text[from..].find("data:") {
        let start = from + pos;
        from = start + "data:".len();
        if !is_uri_lead_in((start > 0).then(|| bytes[start - 1])) {
            continue;
        }
        // Header: media type and parameters up to the first comma. A real
        // data URI header is short and drawn from a narrow alphabet; anything
        // else is prose that happened to say "data:".
        let header_start = start + "data:".len();
        let mut cursor = header_start;
        let mut comma = None;
        while cursor < bytes.len() && cursor - header_start < 128 {
            let b = bytes[cursor];
            if b == b',' {
                comma = Some(cursor);
                break;
            }
            if !(b.is_ascii_alphanumeric() || matches!(b, b'/' | b'+' | b'.' | b';' | b'=' | b'-'))
            {
                break;
            }
            cursor += 1;
        }
        let Some(comma) = comma else { continue };
        let mut end = comma + 1;
        while end < bytes.len() && !is_uri_delimiter(bytes[end]) {
            end += 1;
        }
        found.push(FoundUri { start, end });
        from = end;
    }
    found
}

/// Exact stored-byte composition of every embedded data URI recognized by the
/// canonical model-boundary scanner. This reveals no payload bytes.
pub(crate) fn data_uri_stats(text: &str) -> (usize, usize) {
    let found = find_data_uris(text);
    let bytes = found.iter().map(|uri| uri.end - uri.start).sum();
    (found.len(), bytes)
}

/// The placeholder written in a URI's place: scheme, handle, media type, and —
/// when the payload decodes as a picture — pixel dimensions.
fn placeholder_for(uri: &str) -> String {
    let handle = handle_of(uri);
    let header = &uri["data:".len()..uri.find(',').unwrap_or(uri.len())];
    let media_type = header.split(';').next().unwrap_or("");
    let media_type = if media_type.is_empty() {
        "application/octet-stream"
    } else {
        media_type
    };
    let mut token = format!("{PLACEHOLDER_SCHEME}{handle};{media_type}");
    if let Some((_, bytes)) = decode_data_uri(uri) {
        if let Some((width, height)) = dimensions(&bytes) {
            token.push_str(&format!(";{width}x{height}"));
        }
    }
    token
}

/// DD-109: replace every qualifying `data:` URI with its placeholder, and
/// (issue #1650) every encoded data block's text with its own, touching
/// nothing else. Applied only to model-bound copies — never to anything stored.
pub fn substitute(text: &str) -> String {
    substitute_data_blocks(&substitute_uris(text))
}

fn substitute_uris(text: &str) -> String {
    let found = find_data_uris(text);
    if found.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for uri in found {
        if uri.end - uri.start <= PLACEHOLDER_THRESHOLD {
            continue;
        }
        out.push_str(&text[cursor..uri.start]);
        out.push_str(&placeholder_for(&text[uri.start..uri.end]));
        cursor = uri.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// One encoded data block: the byte range of a `<script>` element's content
/// and the element's `type` attribute, if any.
struct FoundBlock {
    start: usize,
    end: usize,
    media_type: Option<String>,
}

/// The characters an encoded binary payload is written in: standard and
/// URL-safe base64, padding, and line breaks. Readable code and JSON always
/// carry something else (a brace, quote, semicolon, space between words…).
fn is_encoded_payload(content: &str) -> bool {
    content.len() > PLACEHOLDER_THRESHOLD
        && content.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
                || b.is_ascii_whitespace()
        })
}

/// DET-PAP-145 (issue #1650): textual scan for `<script>` elements whose
/// content is an encoded payload above the threshold. Textual for the same
/// reason as the URI scan: everything outside the replaced content stays
/// byte-identical.
fn find_data_blocks(text: &str) -> Vec<FoundBlock> {
    static OPEN: OnceLock<Regex> = OnceLock::new();
    static TYPE: OnceLock<Regex> = OnceLock::new();
    let open = regex(&OPEN, r"(?i)<script\b[^>]*>");
    let media = regex(
        &TYPE,
        r#"(?i)\btype\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#,
    );
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(tag) = open.find_at(text, from) {
        let start = tag.end();
        let Some(close) = lower[start..].find("</script") else {
            break;
        };
        let end = start + close;
        from = end;
        if !is_encoded_payload(&text[start..end]) {
            continue;
        }
        let media_type = media.captures(tag.as_str()).and_then(|captures| {
            captures
                .get(1)
                .or_else(|| captures.get(2))
                .or_else(|| captures.get(3))
                .map(|value| value.as_str().trim().to_string())
        });
        found.push(FoundBlock {
            start,
            end,
            media_type,
        });
    }
    found
}

fn data_placeholder_for(content: &str, media_type: Option<&str>) -> String {
    let media_type = media_type
        .filter(|value| !value.is_empty())
        .map(|value| {
            value
                .chars()
                .filter(|c| !c.is_whitespace() && !matches!(c, ';' | '<' | '>' | '"' | '\''))
                .collect::<String>()
        })
        .unwrap_or_else(|| "none".into());
    format!(
        "{DATA_PLACEHOLDER_SCHEME}{};{media_type};{}-bytes",
        handle_of(content),
        content.len()
    )
}

fn substitute_data_blocks(text: &str) -> String {
    let found = find_data_blocks(text);
    if found.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for block in found {
        out.push_str(&text[cursor..block.start]);
        out.push_str(&data_placeholder_for(
            &text[block.start..block.end],
            block.media_type.as_deref(),
        ));
        cursor = block.end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Whether a model-authored fragment carries any placeholder that must be
/// re-inflated before it can become document content.
pub fn has_placeholder(text: &str) -> bool {
    text.contains(PLACEHOLDER_SCHEME) || text.contains(DATA_PLACEHOLDER_SCHEME)
}

/// DET-PAP-145 (issue #1650): handle → original text for every embedded image
/// URI and every encoded data block in the given bodies — the map every write
/// funnel re-inflates through.
pub fn embedded_map<'a>(bodies: impl IntoIterator<Item = &'a str>) -> HashMap<String, String> {
    let bodies: Vec<&str> = bodies.into_iter().collect();
    let mut map = image_map(bodies.iter().copied());
    for body in bodies {
        for block in find_data_blocks(body) {
            let content = &body[block.start..block.end];
            map.entry(handle_of(content))
                .or_insert_with(|| content.to_string());
        }
    }
    map
}

/// The handle → full URI map over the given document copies (DD-109's union:
/// pass the pre-turn body and the working copy). Every embedded image is
/// addressable even when it is small enough that model projection leaves its
/// URI inline. Recomputed whenever needed — the map is the document, never
/// stored state (DD-108).
pub fn image_map<'a>(bodies: impl IntoIterator<Item = &'a str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for body in bodies {
        for uri in find_data_uris(body) {
            let uri = &body[uri.start..uri.end];
            if !uri
                .get(5..)
                .is_some_and(|value| value.starts_with("image/"))
            {
                continue;
            }
            map.entry(handle_of(uri)).or_insert_with(|| uri.to_string());
        }
    }
    map
}

/// DET-PAP-233: true only when the current document contains an addressable,
/// locally crop-capable still raster. Prompt text and attachments never enter
/// this decision.
pub fn has_crop_source(body: &str) -> bool {
    image_map([body]).values().any(|uri| {
        let Some((_, bytes)) = decode_data_uri(uri) else {
            return false;
        };
        match sniff(&bytes) {
            Some(sniffed @ (Sniffed::Png | Sniffed::Jpeg)) => {
                dimensions(&bytes).is_some_and(|(width, height)| {
                    u64::from(width) * u64::from(height) <= MAX_DECODED_PIXELS
                        && sniffed.format().is_some()
                })
            }
            Some(Sniffed::Webp) => {
                !is_animated(&bytes, Sniffed::Webp)
                    && dimensions(&bytes).is_some_and(|(width, height)| {
                        u64::from(width) * u64::from(height) <= MAX_DECODED_PIXELS
                    })
            }
            _ => false,
        }
    })
}

/// A placeholder whose handle resolves to nothing (DD-109): the fragment is
/// refused naming the handle, never applied with a hole where a picture was.
#[derive(Debug, PartialEq, Eq)]
pub struct UnknownHandle(pub String);

impl std::fmt::Display for UnknownHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(handle) = self.0.strip_prefix(DATA_PLACEHOLDER_SCHEME) {
            return write!(
                f,
                "no embedded data in this document has handle '{DATA_PLACEHOLDER_SCHEME}{handle}' — keep each data placeholder exactly as read_element returned it"
            );
        }
        write!(
            f,
            "no image in this document has handle '{PLACEHOLDER_SCHEME}{}' — copy handles exactly from get_outline or read_element",
            self.0
        )
    }
}

/// DD-109: replace every `papyrus-image:` token with the full `data:` URI the
/// document holds for its handle, and (issue #1650) every `papyrus-data:`
/// token with the encoded block it stands for. Metadata after the handle is
/// consumed and ignored — only the handle resolves. The first unresolvable
/// handle refuses.
pub fn reinflate(fragment: &str, map: &HashMap<String, String>) -> Result<String, UnknownHandle> {
    let images = reinflate_scheme(fragment, map, PLACEHOLDER_SCHEME)?;
    reinflate_scheme(&images, map, DATA_PLACEHOLDER_SCHEME)
}

fn reinflate_scheme(
    fragment: &str,
    map: &HashMap<String, String>,
    scheme: &str,
) -> Result<String, UnknownHandle> {
    if !fragment.contains(scheme) {
        return Ok(fragment.to_string());
    }
    let bytes = fragment.as_bytes();
    let mut out = String::with_capacity(fragment.len());
    let mut cursor = 0;
    let mut from = 0;
    while let Some(pos) = fragment[from..].find(scheme) {
        let start = from + pos;
        let handle_start = start + scheme.len();
        let handle_end = handle_start + HANDLE_LEN;
        let is_handle = fragment.len() >= handle_end
            && fragment[handle_start..handle_end]
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        if !is_handle {
            from = handle_start;
            continue;
        }
        let handle = &fragment[handle_start..handle_end];
        let mut end = handle_end;
        while end < bytes.len() && !is_uri_delimiter(bytes[end]) {
            end += 1;
        }
        let resolved = map.get(handle).filter(|value| {
            // An image token resolves only to a URI, a data token only to a block.
            value.starts_with("data:") == (scheme == PLACEHOLDER_SCHEME)
        });
        let Some(value) = resolved else {
            return Err(UnknownHandle(if scheme == PLACEHOLDER_SCHEME {
                handle.to_string()
            } else {
                format!("{scheme}{handle}")
            }));
        };
        out.push_str(&fragment[cursor..start]);
        out.push_str(value);
        cursor = end;
        from = end;
    }
    out.push_str(&fragment[cursor..]);
    Ok(out)
}

/// Decode a `data:` URI's payload. Base64 payloads only — which is every
/// payload Papyrus itself writes.
pub fn decode_data_uri(uri: &str) -> Option<(String, Vec<u8>)> {
    let rest = uri.strip_prefix("data:")?;
    let comma = rest.find(',')?;
    let header = &rest[..comma];
    if !header
        .split(';')
        .any(|parameter| parameter.eq_ignore_ascii_case("base64"))
    {
        return None;
    }
    let media_type = header.split(';').next().unwrap_or("");
    let payload = &rest[comma + 1..];
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .ok()?;
    Some((media_type.to_string(), bytes))
}

/// What the bytes say a file is (DD-110). Names come from magic bytes alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sniffed {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
    Tiff,
    /// Vector image markup, accepted only after DD-111 validation.
    Svg,
}

impl Sniffed {
    pub fn media_type(self) -> &'static str {
        match self {
            Sniffed::Png => "image/png",
            Sniffed::Jpeg => "image/jpeg",
            Sniffed::Gif => "image/gif",
            Sniffed::Webp => "image/webp",
            Sniffed::Bmp => "image/bmp",
            Sniffed::Tiff => "image/tiff",
            Sniffed::Svg => "image/svg+xml",
        }
    }

    fn format(self) -> Option<image::ImageFormat> {
        Some(match self {
            Sniffed::Png => image::ImageFormat::Png,
            Sniffed::Jpeg => image::ImageFormat::Jpeg,
            Sniffed::Gif => image::ImageFormat::Gif,
            Sniffed::Webp => image::ImageFormat::WebP,
            Sniffed::Bmp => image::ImageFormat::Bmp,
            Sniffed::Tiff => image::ImageFormat::Tiff,
            Sniffed::Svg => return None,
        })
    }
}

/// Identify a picture from its bytes — never from a name or a declared type
/// (DD-110). SVG is recognised here and validated before embedding (DD-111).
pub fn sniff(bytes: &[u8]) -> Option<Sniffed> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(Sniffed::Png);
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(Sniffed::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(Sniffed::Gif);
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some(Sniffed::Webp);
    }
    if bytes.starts_with(b"BM") && bytes.len() > 14 {
        return Some(Sniffed::Bmp);
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2a, 0x00]) || bytes.starts_with(&[0x4d, 0x4d, 0x00, 0x2a])
    {
        return Some(Sniffed::Tiff);
    }
    // Text starting with markup: an SVG if the tag appears near the front.
    let head = &bytes[..bytes.len().min(1024)];
    let trimmed: Vec<u8> = head
        .strip_prefix(&[0xef, 0xbb, 0xbf][..])
        .unwrap_or(head)
        .to_vec();
    let text = String::from_utf8_lossy(&trimmed);
    let text = text.trim_start();
    if text.starts_with('<') && text.to_ascii_lowercase().contains("<svg") {
        return Some(Sniffed::Svg);
    }
    None
}

/// Pixel dimensions from headers only — no full decode.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let sniffed = sniff(bytes)?;
    if sniffed == Sniffed::Svg {
        let dimensions = svg_dimensions(validate_svg(bytes).ok()?);
        return (dimensions != (0, 0)).then_some(dimensions);
    }
    let format = sniffed.format()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    reader.set_format(format);
    reader.into_dimensions().ok()
}

/// The outcome of preparing bytes for embedding (REQ-PAP-161).
#[derive(Debug)]
pub struct Prepared {
    pub bytes: Vec<u8>,
    pub media_type: &'static str,
    /// Zero means the SVG declared no numeric size and supplied no usable
    /// viewBox. Raster formats always carry non-zero dimensions.
    pub width: u32,
    pub height: u32,
    /// True when an animation past its byte bound was reduced to its first
    /// frame — stated in the tool result, never done silently.
    pub reduced_to_still: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrepareError {
    /// DD-111: an SVG may enter only as a passive, self-contained image.
    UnsafeSvg(String),
    /// Names what was determined, so the refusal is about the bytes, not the
    /// author.
    Undecodable(String),
}

impl std::fmt::Display for PrepareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareError::UnsafeSvg(detail) => write!(
                f,
                "SVG is not a passive self-contained picture ({detail}); remove active content and external references before inserting it"
            ),
            PrepareError::Undecodable(detail) => {
                write!(f, "the file is not a picture Papyrus can decode ({detail})")
            }
        }
    }
}

fn regex(slot: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pattern).expect("static SVG validation regex"))
}

fn svg_text(bytes: &[u8]) -> Result<&str, PrepareError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| PrepareError::UnsafeSvg("SVG markup is not valid UTF-8".into()))?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if !text.to_ascii_lowercase().contains("<svg") {
        return Err(PrepareError::UnsafeSvg(
            "no SVG root element was found".into(),
        ));
    }
    Ok(text)
}

fn local_svg_reference(value: &str) -> bool {
    let value = value.trim();
    !value.contains('&')
        && (value.is_empty()
            || value.starts_with('#')
            || value
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:")))
}

/// DD-111: keep SVG in the browser's image context, and admit only input
/// whose own bytes are passive and self-contained. This validates; it never
/// rewrites, so successful insertion preserves the vector file byte-for-byte.
fn validate_svg(bytes: &[u8]) -> Result<&str, PrepareError> {
    static DECLARATIONS: OnceLock<Regex> = OnceLock::new();
    static SCRIPT: OnceLock<Regex> = OnceLock::new();
    static ACTIVE_ELEMENTS: OnceLock<Regex> = OnceLock::new();
    static EVENT_ATTRIBUTES: OnceLock<Regex> = OnceLock::new();
    static CSS_IMPORT: OnceLock<Regex> = OnceLock::new();
    static REFERENCES: OnceLock<Regex> = OnceLock::new();
    static CSS_URLS: OnceLock<Regex> = OnceLock::new();

    let text = svg_text(bytes)?;
    if regex(&DECLARATIONS, r"(?is)<!\s*(?:doctype|entity)\b").is_match(text) {
        return Err(PrepareError::UnsafeSvg(
            "document type or entity declaration".into(),
        ));
    }
    let mut root = text;
    if root.starts_with("<?xml") {
        let Some(end) = root.find("?>") else {
            return Err(PrepareError::UnsafeSvg("invalid XML declaration".into()));
        };
        root = root[end + 2..].trim_start();
    }
    while root.starts_with("<!--") {
        let Some(end) = root.find("-->") else {
            return Err(PrepareError::UnsafeSvg("unterminated XML comment".into()));
        };
        root = root[end + 3..].trim_start();
    }
    if !root
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<svg"))
    {
        return Err(PrepareError::UnsafeSvg(
            "the root element is not SVG".into(),
        ));
    }
    if regex(&SCRIPT, r"(?is)<\s*script\b").is_match(text) {
        return Err(PrepareError::UnsafeSvg("script element".into()));
    }
    if regex(
        &ACTIVE_ELEMENTS,
        r"(?is)<\s*(?:foreignobject|iframe|object|embed|audio|video|canvas|html)\b",
    )
    .is_match(text)
    {
        return Err(PrepareError::UnsafeSvg("active embedded content".into()));
    }
    if regex(&EVENT_ATTRIBUTES, r"(?i)\s+on[a-z0-9_.:-]+\s*=").is_match(text) {
        return Err(PrepareError::UnsafeSvg("event handler attribute".into()));
    }
    if regex(&CSS_IMPORT, r"(?i)@\s*import\b").is_match(text) {
        return Err(PrepareError::UnsafeSvg("CSS import".into()));
    }
    for captures in regex(
        &REFERENCES,
        r#"(?is)\b(?:href|xlink:href|src)\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
    )
    .captures_iter(text)
    {
        let value = captures
            .get(1)
            .or_else(|| captures.get(2))
            .unwrap()
            .as_str();
        if !local_svg_reference(value) {
            return Err(PrepareError::UnsafeSvg(
                "external resource reference".into(),
            ));
        }
    }
    for captures in regex(
        &CSS_URLS,
        r#"(?is)url\s*\(\s*(?:"([^"]*)"|'([^']*)'|([^)'\"]*))\s*\)"#,
    )
    .captures_iter(text)
    {
        let value = captures
            .get(1)
            .or_else(|| captures.get(2))
            .or_else(|| captures.get(3))
            .unwrap()
            .as_str();
        if !local_svg_reference(value) {
            return Err(PrepareError::UnsafeSvg(
                "external resource reference".into(),
            ));
        }
    }
    Ok(text)
}

fn svg_number(value: &str) -> Option<f64> {
    let value = value.trim().strip_suffix("px").unwrap_or(value.trim());
    let number = value.parse::<f64>().ok()?;
    (number.is_finite() && number > 0.0).then_some(number)
}

fn svg_dimensions(text: &str) -> (u32, u32) {
    static ROOT: OnceLock<Regex> = OnceLock::new();
    static WIDTH: OnceLock<Regex> = OnceLock::new();
    static HEIGHT: OnceLock<Regex> = OnceLock::new();
    static VIEWBOX: OnceLock<Regex> = OnceLock::new();
    let Some(root) = regex(&ROOT, r"(?is)<\s*svg\b[^>]*>").find(text) else {
        return (0, 0);
    };
    let root = root.as_str();
    let attribute = |slot, name: &str| {
        regex(
            slot,
            &format!(r#"(?i)\b{name}\s*=\s*(?:"([^"]*)"|'([^']*)')"#),
        )
        .captures(root)
        .and_then(|captures| captures.get(1).or_else(|| captures.get(2)))
        .map(|value| value.as_str())
    };
    let width = attribute(&WIDTH, "width").and_then(svg_number);
    let height = attribute(&HEIGHT, "height").and_then(svg_number);
    let (width, height) = match (width, height) {
        (Some(width), Some(height)) => (width, height),
        _ => {
            let Some(viewbox) = attribute(&VIEWBOX, "viewBox") else {
                return (0, 0);
            };
            let values = viewbox
                .split(|character: char| character.is_ascii_whitespace() || character == ',')
                .filter(|value| !value.is_empty())
                .filter_map(|value| value.parse::<f64>().ok())
                .collect::<Vec<_>>();
            if values.len() != 4 || !values[2].is_finite() || !values[3].is_finite() {
                return (0, 0);
            }
            (values[2], values[3])
        }
    };
    let bounded = |value: f64| {
        if value > 0.0 && value <= u32::MAX as f64 {
            value.round().max(1.0) as u32
        } else {
            0
        }
    };
    (bounded(width), bounded(height))
}

fn prepare_svg(bytes: &[u8]) -> Result<Prepared, PrepareError> {
    let text = validate_svg(bytes)?;
    let (width, height) = svg_dimensions(text);
    Ok(Prepared {
        bytes: bytes.to_vec(),
        media_type: Sniffed::Svg.media_type(),
        width,
        height,
        reduced_to_still: false,
    })
}

fn decode_still(bytes: &[u8], format: image::ImageFormat) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    reader.set_format(format);
    let mut limits = image::Limits::default();
    limits.max_image_width = None;
    limits.max_image_height = None;
    limits.max_alloc = Some(MAX_DECODED_PIXELS * 4);
    reader.limits(limits);
    reader.decode().map_err(|error| error.to_string())
}

/// Whether a GIF/WebP holds more than one frame. Decodes at most two frames.
fn is_animated(bytes: &[u8], sniffed: Sniffed) -> bool {
    use image::AnimationDecoder;
    let cursor = std::io::Cursor::new(bytes);
    let frames = match sniffed {
        Sniffed::Gif => match image::codecs::gif::GifDecoder::new(cursor) {
            Ok(decoder) => decoder.into_frames().take(2).count(),
            Err(_) => return false,
        },
        Sniffed::Webp => match image::codecs::webp::WebPDecoder::new(cursor) {
            Ok(decoder) => {
                if !decoder.has_animation() {
                    return false;
                }
                decoder.into_frames().take(2).count()
            }
            Err(_) => return false,
        },
        _ => return false,
    };
    frames > 1
}

fn encode_still(image: &image::DynamicImage) -> Result<(Vec<u8>, &'static str), String> {
    let mut out = std::io::Cursor::new(Vec::new());
    if image.color().has_alpha() {
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|error| error.to_string())?;
        Ok((out.into_inner(), "image/png"))
    } else {
        let rgb = image.to_rgb8();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
        rgb.write_with_encoder(encoder)
            .map_err(|error| error.to_string())?;
        Ok((out.into_inner(), "image/jpeg"))
    }
}

/// REQ-PAP-249 / DET-PAP-233: extract one exact source-pixel rectangle from
/// an addressable embedded still raster. The source body is read-only.
pub fn crop_embedded_image(
    body: &str,
    handle: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<Prepared, String> {
    if width == 0 || height == 0 {
        return Err("crop width and height must be positive".into());
    }
    let uri = image_map([body])
        .remove(handle)
        .ok_or_else(|| format!("no image in this document has handle '{handle}'"))?;
    let (_, bytes) = decode_data_uri(&uri)
        .ok_or_else(|| "the embedded image payload is not valid base64".to_string())?;
    let sniffed = sniff(&bytes).ok_or_else(|| "the embedded image is not decodable".to_string())?;
    let format = match sniffed {
        Sniffed::Png | Sniffed::Jpeg => sniffed.format().expect("still raster format"),
        Sniffed::Webp if !is_animated(&bytes, sniffed) => {
            sniffed.format().expect("still raster format")
        }
        Sniffed::Gif | Sniffed::Webp if is_animated(&bytes, sniffed) => {
            return Err("animated images cannot be cropped without discarding their motion".into())
        }
        Sniffed::Svg => return Err("SVG images must be rendered before pixel cropping".into()),
        _ => return Err("this embedded raster format is not supported for cropping".into()),
    };
    let (source_width, source_height) = dimensions(&bytes)
        .ok_or_else(|| "the embedded image dimensions are unreadable".to_string())?;
    let pixels = u64::from(source_width) * u64::from(source_height);
    if pixels > MAX_DECODED_PIXELS {
        return Err("the embedded image exceeds the safe decoded-pixel bound".into());
    }
    let right = x
        .checked_add(width)
        .ok_or_else(|| "crop bounds overflow".to_string())?;
    let bottom = y
        .checked_add(height)
        .ok_or_else(|| "crop bounds overflow".to_string())?;
    if right > source_width || bottom > source_height {
        return Err(format!(
            "crop bounds {x},{y} {width}x{height} exceed source {source_width}x{source_height}"
        ));
    }
    let decoded = decode_still(&bytes, format)
        .map_err(|error| format!("the embedded image could not be decoded: {error}"))?;
    let cropped = decoded.crop_imm(x, y, width, height);
    let mut out = std::io::Cursor::new(Vec::new());
    cropped
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|error| format!("the cropped image could not be encoded: {error}"))?;
    Ok(Prepared {
        bytes: out.into_inner(),
        media_type: "image/png",
        width,
        height,
        reduced_to_still: false,
    })
}

/// REQ-PAP-161's bounds: verbatim when sensible, converted or downscaled when
/// not, refused only for what the bytes are — never for how big they are.
pub fn prepare_for_embedding(bytes: &[u8]) -> Result<Prepared, PrepareError> {
    prepare_within(bytes, MAX_ANIMATION_BYTES)
}

/// The exact embeddable source type determined from bytes, before any resize
/// or still conversion. Direct drops compare this with both name and declared
/// type rather than trusting browser metadata (DET-PAP-188).
pub fn source_media_type(bytes: &[u8]) -> Option<&'static str> {
    sniff(bytes).map(Sniffed::media_type)
}

/// The same preparation with the animation bound supplied. Only the shipped
/// bound is ever used in the product; the parameter exists so UT-PAP-187 can
/// execute the past-the-bound branch — which its plan always described — with
/// a small fixture instead of a 32 MiB one it would otherwise skip (#325).
pub fn prepare_within(bytes: &[u8], max_animation_bytes: usize) -> Result<Prepared, PrepareError> {
    let sniffed = match sniff(bytes) {
        Some(Sniffed::Svg) => return prepare_svg(bytes),
        Some(sniffed) => sniffed,
        None => return Err(PrepareError::Undecodable("unrecognized data".into())),
    };
    let format = sniffed.format().expect("every non-SVG sniff has a format");

    if matches!(sniffed, Sniffed::Gif | Sniffed::Webp) && is_animated(bytes, sniffed) {
        let (width, height) = dimensions(bytes).ok_or_else(|| {
            PrepareError::Undecodable(format!("unreadable {} header", sniffed.media_type()))
        })?;
        if bytes.len() <= max_animation_bytes {
            return Ok(Prepared {
                bytes: bytes.to_vec(),
                media_type: sniffed.media_type(),
                width,
                height,
                reduced_to_still: false,
            });
        }
        // Past the bound: the downscaled first frame, said out loud.
        let first = decode_still(bytes, format)
            .map_err(PrepareError::Undecodable)?
            .thumbnail(MAX_STILL_DIMENSION, MAX_STILL_DIMENSION);
        let (encoded, media_type) = encode_still(&first).map_err(PrepareError::Undecodable)?;
        let (width, height) = (first.width(), first.height());
        return Ok(Prepared {
            bytes: encoded,
            media_type,
            width,
            height,
            reduced_to_still: true,
        });
    }

    let (width, height) = dimensions(bytes).ok_or_else(|| {
        PrepareError::Undecodable(format!("unreadable {} header", sniffed.media_type()))
    })?;
    let embeddable = matches!(
        sniffed,
        Sniffed::Png | Sniffed::Jpeg | Sniffed::Gif | Sniffed::Webp
    );
    if embeddable && width.max(height) <= MAX_STILL_DIMENSION {
        return Ok(Prepared {
            bytes: bytes.to_vec(),
            media_type: sniffed.media_type(),
            width,
            height,
            reduced_to_still: false,
        });
    }

    // Oversized, or a decodable type browsers do not render (BMP, TIFF).
    let decoded = decode_still(bytes, format).map_err(PrepareError::Undecodable)?;
    let resized = if decoded.width().max(decoded.height()) > MAX_STILL_DIMENSION {
        decoded.thumbnail(MAX_STILL_DIMENSION, MAX_STILL_DIMENSION)
    } else {
        decoded
    };
    let (encoded, media_type) = encode_still(&resized).map_err(PrepareError::Undecodable)?;
    let (width, height) = (resized.width(), resized.height());
    Ok(Prepared {
        bytes: encoded,
        media_type,
        width,
        height,
        reduced_to_still: false,
    })
}

/// Build the embedded `<img>` fragment `insert_image` applies (DET-PAP-146).
pub fn img_fragment(prepared: &Prepared, alt: &str) -> String {
    let payload = base64::engine::general_purpose::STANDARD.encode(&prepared.bytes);
    let escaped = alt
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        "<img src=\"data:{};base64,{payload}\" alt=\"{escaped}\">",
        prepared.media_type
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([120, 40, 200]),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn png_with_alpha(width: u32, height: u32) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([120, 40, 200, 128]),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
        let rgb = image::RgbImage::from_pixel(width, height, image::Rgb([10, 90, 30]));
        let mut out = std::io::Cursor::new(Vec::new());
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
        rgb.write_with_encoder(encoder).unwrap();
        out.into_inner()
    }

    fn encoded(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([1, 2, 3]),
        ));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn animated_gif(frames: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for i in 0..frames {
                let frame = image::Frame::new(image::RgbaImage::from_pixel(
                    8,
                    8,
                    image::Rgba([(i * 40) as u8, 0, 0, 255]),
                ));
                encoder.encode_frame(frame).unwrap();
            }
        }
        out
    }

    fn data_uri(media_type: &str, bytes: &[u8]) -> String {
        format!(
            "data:{media_type};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    /// A URI guaranteed past the placeholder threshold: a noise image, so the
    /// PNG cannot compress below the bound a solid colour would slip under.
    fn big_png_uri() -> String {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(64, 48, |x, y| {
            image::Rgb([
                ((x * 7 + y * 13) % 256) as u8,
                ((x * 31 + y * 3) % 256) as u8,
                ((x * 17 + y * 29) % 256) as u8,
            ])
        }));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        data_uri("image/png", &out.into_inner())
    }

    #[test]
    fn ut_pap_357_crop_is_exact_and_preserves_the_source() {
        // CONFORMANCE: REQ-PAP-249 / UT-PAP-357
        // COUNTEREXAMPLE: The crop clamps coordinates, changes a selected
        // pixel or alpha value, consumes its source, or accepts animation.
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(32, 32, |x, y| {
            image::Rgba([
                x as u8,
                y as u8,
                (x + y) as u8,
                if x % 2 == 0 { 64 } else { 255 },
            ])
        }));
        let mut source_png = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut source_png, image::ImageFormat::Png)
            .unwrap();
        let uri = data_uri("image/png", &source_png.into_inner());
        assert!(uri.len() > PLACEHOLDER_THRESHOLD);
        let body = format!("<figure><img src=\"{uri}\" alt=\"source\"></figure><p>target</p>");
        let handle = handle_of(&uri);
        assert!(has_crop_source(&body));
        assert!(!has_crop_source(
            "<p>crop this image.png</p><img src=\"https://example.com/x.png\">"
        ));

        let cropped = crop_embedded_image(&body, &handle, 7, 9, 5, 4).unwrap();
        assert_eq!((cropped.width, cropped.height), (5, 4));
        assert_eq!(cropped.media_type, "image/png", "alpha requires PNG");
        let decoded = image::load_from_memory(&cropped.bytes).unwrap().to_rgba8();
        for y in 0..4 {
            for x in 0..5 {
                assert_eq!(
                    decoded.get_pixel(x, y),
                    image.to_rgba8().get_pixel(x + 7, y + 9)
                );
            }
        }
        assert!(
            body.contains(&uri),
            "the operation reads but never consumes its source"
        );

        let opaque_uri = data_uri("image/jpeg", &jpeg_bytes(24, 24));
        let opaque_body = format!("<img src=\"{opaque_uri}\" alt=\"opaque\">");
        let opaque =
            crop_embedded_image(&opaque_body, &handle_of(&opaque_uri), 3, 4, 6, 5).unwrap();
        assert_eq!(opaque.media_type, "image/png", "all crops are lossless");
        let source =
            image::load_from_memory(&decode_data_uri(&opaque_uri).expect("jpeg payload").1)
                .unwrap()
                .to_rgba8();
        let result = image::load_from_memory(&opaque.bytes).unwrap().to_rgba8();
        for y in 0..5 {
            for x in 0..6 {
                assert_eq!(result.get_pixel(x, y), source.get_pixel(x + 3, y + 4));
            }
        }
        assert!(crop_embedded_image(&body, &handle, 30, 30, 3, 3)
            .unwrap_err()
            .contains("bounds"));

        let webp_uri = data_uri("image/webp", &encoded(image::ImageFormat::WebP, 12, 10));
        let webp_body = format!("<img src=\"{webp_uri}\" alt=\"still WebP\">");
        assert!(has_crop_source(&webp_body));
        let webp = crop_embedded_image(&webp_body, &handle_of(&webp_uri), 2, 3, 4, 5).unwrap();
        assert_eq!((webp.width, webp.height), (4, 5));
        assert_eq!(webp.media_type, "image/png");

        let svg_uri = data_uri(
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#,
        );
        let svg_body = format!("<img src=\"{svg_uri}\" alt=\"vector\">");
        assert!(!has_crop_source(&svg_body));
        assert!(
            crop_embedded_image(&svg_body, &handle_of(&svg_uri), 0, 0, 1, 1)
                .unwrap_err()
                .contains("SVG")
        );

        let mut animated = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut animated);
            for frame in 0..2 {
                let pixels = image::RgbaImage::from_fn(64, 64, |x, y| {
                    image::Rgba([
                        ((x * 7 + y * 13 + frame) % 256) as u8,
                        ((x * 31 + y * 3) % 256) as u8,
                        ((x * 17 + y * 29) % 256) as u8,
                        255,
                    ])
                });
                encoder.encode_frame(image::Frame::new(pixels)).unwrap();
            }
        }
        let animated_uri = data_uri("image/gif", &animated);
        assert!(animated_uri.len() > PLACEHOLDER_THRESHOLD);
        let animated_body = format!("<img src=\"{animated_uri}\" alt=\"animated\">");
        assert!(
            crop_embedded_image(&animated_body, &handle_of(&animated_uri), 0, 0, 1, 1)
                .unwrap_err()
                .contains("animated")
        );
    }

    // UT-PAP-184: substitution reaches attributes, srcset-like positions, and
    // CSS, uses one handle for one set of bytes, and keeps small URIs inline.
    #[test]
    fn ut_pap_184_substitution_covers_every_position_and_is_stable() {
        let uri = big_png_uri();
        assert!(uri.len() > PLACEHOLDER_THRESHOLD, "fixture must qualify");
        let small = "data:image/gif;base64,R0lGODlhAQABAA==";
        let body = format!(
            "<p>intro</p><img src=\"{uri}\" alt=\"a chart\"><figure><img src=\"{uri}\" alt=\"again\"></figure>\
             <div style=\"background:url({uri})\">x</div>\
             <style>.hero {{ background-image: url('{uri}'); }}</style>\
             <img src=\"{small}\" alt=\"tiny\">"
        );
        let stripped = substitute(&body);
        assert!(!stripped.contains(";base64,i"), "no large payload survives");
        let handle = handle_of(&uri);
        let token = format!("{PLACEHOLDER_SCHEME}{handle};image/png;64x48");
        assert_eq!(
            stripped.matches(&token).count(),
            4,
            "same bytes, same handle, all four positions"
        );
        assert!(
            stripped.contains(small),
            "under-threshold URI passes through"
        );
        assert!(
            stripped.contains("alt=\"a chart\""),
            "alt text stays in place"
        );
        assert!(substitute("<p>no images at all</p>") == "<p>no images at all</p>");
        // Prose that merely says "data:" is not a URI.
        let prose = "<p>the data: prefix is discussed here</p>";
        assert_eq!(substitute(prose), prose);
    }

    // UT-PAP-185: substitution and re-inflation are inverses; unknown handles
    // refuse by name.
    #[test]
    fn ut_pap_995_encoded_data_blocks_are_placeholders_both_ways() {
        // CONFORMANCE: REQ-PAP-162 / UT-PAP-995
        // COUNTEREXAMPLE: the scan stops at data URIs and ships the encoded
        // block, it swallows readable code or JSON, or re-inflation drops or
        // alters the payload.
        use base64::Engine;
        let raw: Vec<u8> = (0..49_152u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let payload = base64::engine::general_purpose::STANDARD.encode(&raw);
        assert_eq!(payload.len(), 65_536);
        let probe = &payload[30_000..30_064];
        let code = format!(
            "const scene = {{}};\n{}",
            "scene.add(mesh);\n".repeat(4_000)
        );
        let json = format!("{{\"points\":[{}0]}}", "1,".repeat(30_000));
        let small = base64::engine::general_purpose::STANDARD.encode([7u8; 300]);
        let uri = big_png_uri();
        let body = format!(
            "<section><script type=\"application/x-model+gzip+base64\" data-chunk=\"0\">{payload}</script>\
             <SCRIPT type='application/x-model+gzip+base64'>{payload}</SCRIPT>\
             <script>{code}</script>\
             <script type=\"application/json\">{json}</script>\
             <script type=\"application/x-small\">{small}</script>\
             <img src=\"{uri}\" alt=\"photo\"></section>"
        );
        let projected = substitute(&body);
        let token = format!(
            "{DATA_PLACEHOLDER_SCHEME}{};application/x-model+gzip+base64;65536-bytes",
            handle_of(&payload)
        );
        assert_eq!(
            projected.matches(&token).count(),
            2,
            "{}",
            &projected[..400]
        );
        assert!(!projected.contains(probe), "no payload byte survives");
        assert!(projected.contains(&format!("<script>{code}</script>")));
        assert!(projected.contains(&format!(
            "<script type=\"application/json\">{json}</script>"
        )));
        assert!(projected.contains(&format!(">{small}</script>")));
        assert!(projected.contains(&format!("{PLACEHOLDER_SCHEME}{}", handle_of(&uri))));
        assert!(!projected.contains(&uri));
        assert!(projected.len() < body.len() / 2);
        assert!(has_placeholder(&projected));

        // Re-inflation through the write funnel's map is the exact inverse.
        let map = embedded_map([body.as_str()]);
        assert_eq!(reinflate(&projected, &map).unwrap(), body);
        // A data token never resolves to an image and vice versa.
        let images_only = image_map([body.as_str()]);
        let err = reinflate(&projected, &images_only).unwrap_err();
        assert_eq!(
            err.0,
            format!("{DATA_PLACEHOLDER_SCHEME}{}", handle_of(&payload))
        );

        // An unknown data handle refuses, naming it.
        let bogus = format!(
            "<script type=\"x\">{DATA_PLACEHOLDER_SCHEME}0123456789abcdef;x;9-bytes</script>"
        );
        let err = reinflate(&bogus, &map).unwrap_err();
        assert!(
            err.to_string().contains("papyrus-data:0123456789abcdef"),
            "{err}"
        );
        assert!(err.to_string().contains("embedded data"));
    }

    #[test]
    fn ut_pap_185_round_trip_and_refusal() {
        let uri = big_png_uri();
        let other = data_uri("image/jpeg", &jpeg_bytes(32, 32));
        let body = format!(
            "<figure><img src=\"{uri}\" alt=\"one\"></figure>\
             <style>.a {{ background: url({other}) }}</style>"
        );
        let stripped = substitute(&body);
        let map = image_map([body.as_str()]);
        assert_eq!(reinflate(&stripped, &map).unwrap(), body);

        // A fragment carrying a fabricated handle refuses, naming it.
        let bogus =
            format!("<img src=\"{PLACEHOLDER_SCHEME}0123456789abcdef;image/png;9x9\" alt=\"x\">");
        let err = reinflate(&bogus, &map).unwrap_err();
        assert_eq!(err.0, "0123456789abcdef");
        assert!(err.to_string().contains("0123456789abcdef"));

        // The union map answers delete-then-reinsert: the pre-turn body still
        // holds an image the working copy no longer does.
        let working = "<p>image deleted</p>";
        let union = image_map([body.as_str(), working]);
        let fragment = format!(
            "<img src=\"{PLACEHOLDER_SCHEME}{};image/png;64x48\" alt=\"one\">",
            handle_of(&uri)
        );
        let inflated = reinflate(&fragment, &union).unwrap();
        assert!(inflated.contains(&uri));

        // A bare handle without metadata resolves too.
        let bare = format!(
            "<img src=\"{PLACEHOLDER_SCHEME}{}\" alt=\"one\">",
            handle_of(&uri)
        );
        assert!(reinflate(&bare, &union).unwrap().contains(&uri));

        // Text that resembles the scheme but has no valid handle passes through.
        let prose = "<p>papyrus-image: is the placeholder scheme</p>";
        assert_eq!(reinflate(prose, &map).unwrap(), prose);
    }

    /// UT-PAP-186: the bytes say what a picture is, including every passive
    /// SVG acceptance and active/external refusal branch.
    #[test]
    fn ut_pap_186_sniffing_dimensions_and_svg_validation() {
        // CONFORMANCE: REQ-PAP-161 / UT-PAP-186
        // COUNTEREXAMPLE: A self-contained vector picture is refused, changed,
        // or admitted with active content or an external resource dependency.
        assert_eq!(sniff(&png_bytes(4, 4)), Some(Sniffed::Png));
        assert_eq!(sniff(&jpeg_bytes(4, 4)), Some(Sniffed::Jpeg));
        assert_eq!(sniff(&animated_gif(1)), Some(Sniffed::Gif));
        assert_eq!(
            sniff(&encoded(image::ImageFormat::WebP, 4, 4)),
            Some(Sniffed::Webp)
        );
        assert_eq!(
            sniff(&encoded(image::ImageFormat::Bmp, 4, 4)),
            Some(Sniffed::Bmp)
        );
        assert_eq!(
            sniff(&encoded(image::ImageFormat::Tiff, 4, 4)),
            Some(Sniffed::Tiff)
        );
        // A misnamed file is still what its bytes are — the caller never
        // passes a name in, so there is nothing else to be fooled by.
        assert_eq!(sniff(&png_bytes(4, 4)), Some(Sniffed::Png));
        assert_eq!(dimensions(&png_bytes(64, 48)), Some((64, 48)));
        assert_eq!(dimensions(&jpeg_bytes(31, 17)), Some((31, 17)));

        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='640' height='320'><defs><path id='coast' d='M0 0'/></defs><use href='#coast'/></svg>";
        assert_eq!(sniff(svg), Some(Sniffed::Svg));
        let prepared = prepare_for_embedding(svg).expect("passive SVG embeds");
        assert_eq!(prepared.bytes, svg, "SVG bytes stay exact");
        assert_eq!(prepared.media_type, "image/svg+xml");
        assert_eq!((prepared.width, prepared.height), (640, 320));
        assert_eq!(dimensions(svg), Some((640, 320)));

        let svg_xml = b"\xef\xbb\xbf  <?xml version=\"1.0\"?>\n<svg viewBox='0 0 1200 600'><style>.land{fill:url(#paint)}</style><linearGradient id='paint'/><path class='land'/></svg>";
        assert_eq!(sniff(svg_xml), Some(Sniffed::Svg));
        let prepared = prepare_for_embedding(svg_xml).expect("local references are safe");
        assert_eq!(prepared.bytes, svg_xml);
        assert_eq!((prepared.width, prepared.height), (1200, 600));
        assert_eq!(dimensions(svg_xml), Some((1200, 600)));

        let dimensionless = b"<svg xmlns='http://www.w3.org/2000/svg'><path/></svg>";
        let prepared = prepare_for_embedding(dimensionless).expect("dimensions are optional");
        assert_eq!((prepared.width, prepared.height), (0, 0));
        assert_eq!(dimensions(dimensionless), None);

        for (label, unsafe_svg) in [
            (
                "document type",
                "<!DOCTYPE svg [<!ENTITY x SYSTEM 'file:///etc/passwd'>]><svg>&x;</svg>",
            ),
            ("script", "<svg><script>alert(1)</script></svg>"),
            ("event handler", "<svg onload='alert(1)'></svg>"),
            (
                "active embedded content",
                "<svg><foreignObject><p>x</p></foreignObject></svg>",
            ),
            (
                "active embedded content",
                "<svg><iframe src='data:text/html,x'/></svg>",
            ),
            (
                "CSS import",
                "<svg><style>@import url(data:text/css,x)</style></svg>",
            ),
            (
                "external resource",
                "<svg><image href='https://example.test/a.png'/></svg>",
            ),
            (
                "external resource",
                "<svg><image xlink:href='map.png'/></svg>",
            ),
            (
                "external resource",
                "<svg><style>.x{fill:url(https://example.test/a)}</style></svg>",
            ),
        ] {
            match prepare_for_embedding(unsafe_svg.as_bytes()) {
                Err(error) => assert!(
                    error.to_string().contains(label),
                    "{unsafe_svg:?}: expected {label:?}, got {error:?}"
                ),
                other => panic!("{unsafe_svg:?} must refuse as {label}, got {other:?}"),
            }
        }

        assert_eq!(sniff(b"not an image at all"), None);
        match prepare_for_embedding(b"junk junk junk") {
            Err(PrepareError::Undecodable(_)) => {}
            other => panic!("junk must be undecodable, got {other:?}"),
        }
        // No panic on empty input.
        assert_eq!(sniff(b""), None);
        assert!(prepare_for_embedding(b"").is_err());
    }

    // UT-PAP-187: verbatim when sensible, downscaled when oversized, converted
    // when the browser cannot render it, never refused for size.
    #[test]
    fn ut_pap_187_insertion_bounds() {
        // In-bounds stills embed byte-for-byte.
        for bytes in [
            png_bytes(64, 48),
            jpeg_bytes(64, 48),
            encoded(image::ImageFormat::WebP, 32, 32),
            animated_gif(1),
        ] {
            let prepared = prepare_for_embedding(&bytes).unwrap();
            assert_eq!(prepared.bytes, bytes, "in-bounds still must be verbatim");
            assert!(!prepared.reduced_to_still);
        }

        // An oversized photo comes back JPEG within the bound.
        let big = jpeg_bytes(MAX_STILL_DIMENSION + 400, 120);
        let prepared = prepare_for_embedding(&big).unwrap();
        assert_eq!(prepared.media_type, "image/jpeg");
        assert!(prepared.width.max(prepared.height) <= MAX_STILL_DIMENSION);

        // Alpha survives as PNG.
        let big_alpha = png_with_alpha(MAX_STILL_DIMENSION + 400, 100);
        let prepared = prepare_for_embedding(&big_alpha).unwrap();
        assert_eq!(prepared.media_type, "image/png");
        assert!(prepared.width.max(prepared.height) <= MAX_STILL_DIMENSION);

        // BMP and TIFF convert even when small.
        for format in [image::ImageFormat::Bmp, image::ImageFormat::Tiff] {
            let prepared = prepare_for_embedding(&encoded(format, 20, 20)).unwrap();
            assert!(
                matches!(prepared.media_type, "image/jpeg" | "image/png"),
                "browser-renderable output required"
            );
        }

        // An in-bounds animation is byte-identical — motion preserved.
        let animation = animated_gif(3);
        let prepared = prepare_for_embedding(&animation).unwrap();
        assert_eq!(prepared.bytes, animation);
        assert!(!prepared.reduced_to_still);

        // Past the bound (supplied, not built at 32 MiB — issue #325): the
        // downscaled first frame, and `reduced_to_still` set so insert_image
        // can say so rather than silently changing what the picture shows.
        let prepared = prepare_within(&animation, animation.len() - 1).unwrap();
        assert!(prepared.reduced_to_still, "the reduction is reported");
        assert_ne!(prepared.bytes, animation, "a still, not the animation");
        assert!(matches!(prepared.media_type, "image/jpeg" | "image/png"));
        assert!(prepared.width.max(prepared.height) <= MAX_STILL_DIMENSION);
        assert!(
            sniff(&prepared.bytes).is_some(),
            "the still is a real picture"
        );
        // Still never a refusal, at any size.
        assert!(prepare_within(&animation, 0).is_ok());
    }

    #[test]
    fn img_fragment_escapes_alt_and_embeds() {
        let prepared = prepare_for_embedding(&png_bytes(8, 8)).unwrap();
        let fragment = img_fragment(&prepared, "a \"quoted\" <alt> & more");
        assert!(fragment.starts_with("<img src=\"data:image/png;base64,"));
        assert!(fragment.contains("alt=\"a &quot;quoted&quot; &lt;alt&gt; &amp; more\""));
    }
}
