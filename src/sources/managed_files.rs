//! Managed-file format, naming, digest, and bounded-read primitives.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use base64::Engine;
use sha2::{Digest, Sha256};

use crate::local_sources::{SourceError, MAX_READ_BYTES};

const BINARY_SNIFF_BYTES: usize = 8 * 1024;

pub(crate) fn mime_from_path(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "pdf" => "application/pdf",
        "json" => "application/json",
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" | "cjs" => "text/javascript",
        "xml" => "text/xml",
        "rtf" => "text/rtf",
        "py" => "text/x-python",
        "java" => "text/x-java-source",
        "cc" | "cpp" | "cxx" | "hpp" => "text/x-c++src",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "tif" | "tiff" => "image/tiff",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "aiff" | "aif" => "audio/aiff",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "mpeg" => "video/mpeg",
        "mov" => "video/quicktime",
        "avi" => "video/avi",
        "flv" => "video/x-flv",
        "mpg" => "video/mpg",
        "webm" => "video/webm",
        "wmv" => "video/wmv",
        "3gp" | "3gpp" => "video/3gpp",
        _ => return None,
    })
}

pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        match &bytes[8..12] {
            b"heic" | b"heix" | b"hevc" | b"hevx" => Some("image/heic"),
            b"heif" | b"mif1" | b"msf1" => Some("image/heif"),
            _ => None,
        }
    } else {
        None
    }
}

/// Returns whether a known MIME type represents a binary format that plain-text
/// readers (`file_read`, `line_count`, `search_files`) cannot meaningfully read.
/// Textual types (`text/*`, JSON, XML, YAML, JS, SVG) and unknown types return `false`.
pub(crate) fn is_known_binary_mime(mime: &str) -> bool {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if base.is_empty() {
        return false;
    }
    if base == "application/pdf" {
        return true;
    }
    if base.starts_with("image/") {
        return base != "image/svg+xml";
    }
    if base.starts_with("audio/") || base.starts_with("video/") {
        return true;
    }
    matches!(
        base.as_str(),
        "application/octet-stream"
            | "application/zip"
            | "application/gzip"
            | "application/x-tar"
            | "application/wasm"
            | "application/msword"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-powerpoint"
    ) || base.starts_with("application/vnd.openxmlformats-officedocument.")
}

/// Shared binary-file sniff over the leading 8 KiB window: detects NUL bytes,
/// `%PDF-` headers (including uncompressed PDFs without NUL bytes), and raster
/// image magic headers.
pub(crate) fn is_binary_sniff(first_chunk: bool, bytes: &[u8]) -> bool {
    bytes.contains(&0)
        || (first_chunk && (bytes.starts_with(b"%PDF-") || sniff_image_mime(bytes).is_some()))
}

/// A bounded byte range of whatever the caller opened: a file on disk, or a
/// cursor over a referenced document's projection (REQ-PAP-153). One
/// implementation, so the range, encoding, `eof`, and continuation rules cannot
/// drift between the two.
pub(crate) fn read_bytes<R: Read + Seek>(
    mut source: R,
    display: &str,
    offset: u64,
    count: usize,
) -> Result<(String, String), SourceError> {
    if count == 0 || count > MAX_READ_BYTES {
        return Err(SourceError::InvalidRange(format!(
            "byte_count must be between 1 and {MAX_READ_BYTES}"
        )));
    }
    source.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; count];
    let read = read_filling(&mut source, &mut bytes)?;
    bytes.truncate(read);
    let encoding = if std::str::from_utf8(&bytes).is_ok() {
        "utf-8"
    } else {
        "base64"
    };
    let content = if encoding == "utf-8" {
        String::from_utf8(bytes).expect("validated UTF-8")
    } else {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let actual = if read == 0 {
        format!("0 bytes at offset {offset}")
    } else {
        format!("bytes {offset}–{}", offset + read as u64 - 1)
    };
    let result = serde_json::to_string(&serde_json::json!({
        "path": display,
        "actual": actual,
        "encoding": encoding,
        "content": content,
        "eof": read < count,
        "next_byte_offset": offset + read as u64,
    }))
    .expect("tool result JSON serializes");
    Ok((result, actual))
}

/// Read until the buffer is full or the source ends, so that a short read is
/// evidence of the end rather than of an interrupted syscall — which is what
/// makes `eof` mean what it says.
fn read_filling<R: Read>(source: &mut R, buffer: &mut [u8]) -> Result<usize, SourceError> {
    let mut filled = 0;
    while filled < buffer.len() {
        match source.read(&mut buffer[filled..])? {
            0 => break,
            read => filled += read,
        }
    }
    Ok(filled)
}

pub(crate) fn read_lines<R: Read>(
    mut source: R,
    display: &str,
    start: u64,
    count: usize,
) -> Result<(String, String), SourceError> {
    if start == 0 || count == 0 {
        return Err(SourceError::InvalidRange(
            "start_line and line_count must be positive".into(),
        ));
    }
    let mut buffer = [0u8; 8192];
    let mut line_number = 1u64;
    let end_requested = start.saturating_add(count as u64);
    let mut current = Vec::new();
    let mut output = Vec::new();
    let mut lines_read = 0usize;
    let mut eof = false;
    let mut sniffed = 0usize;
    let mut bytes_seen = 0u64;

    'outer: loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            eof = true;
            if line_number >= start && line_number < end_requested && !current.is_empty() {
                if current.len() > MAX_READ_BYTES {
                    return Err(SourceError::InvalidRange(format!(
                        "line {line_number} exceeds the {MAX_READ_BYTES}-byte result limit; use byte range mode"
                    )));
                }
                if output.len() + current.len() <= MAX_READ_BYTES {
                    output.extend_from_slice(&current);
                    lines_read += 1;
                }
            }
            break;
        }
        if sniffed < BINARY_SNIFF_BYTES {
            let sniff_end = (BINARY_SNIFF_BYTES - sniffed).min(read);
            if is_binary_sniff(bytes_seen == 0, &buffer[..sniff_end]) {
                return Err(SourceError::InvalidRange(
                    "file is binary, not readable text; use upload_file instead of file_read for PDFs, images, and other binary files".into(),
                ));
            }
            sniffed += sniff_end;
        }
        bytes_seen = bytes_seen.saturating_add(read as u64);
        for byte in &buffer[..read] {
            if line_number >= start && line_number < end_requested {
                current.push(*byte);
                if current.len() > MAX_READ_BYTES {
                    return Err(SourceError::InvalidRange(format!(
                        "line {line_number} exceeds the {MAX_READ_BYTES}-byte result limit; use byte range mode"
                    )));
                }
            }
            if *byte == b'\n' {
                if line_number >= start && line_number < end_requested {
                    if output.len() + current.len() > MAX_READ_BYTES {
                        break 'outer;
                    }
                    output.extend_from_slice(&current);
                    current.clear();
                    lines_read += 1;
                }
                line_number += 1;
                if line_number >= end_requested {
                    break 'outer;
                }
            }
        }
    }
    let content = String::from_utf8(output).map_err(|_| {
        SourceError::InvalidRange("requested lines are not UTF-8 text; use byte range mode".into())
    })?;
    let actual_end = start.saturating_add(lines_read as u64).saturating_sub(1);
    let actual = if lines_read == 0 {
        format!("0 lines from line {start}")
    } else {
        format!("lines {start}–{actual_end}")
    };
    let result = serde_json::to_string(&serde_json::json!({
        "path": display,
        "actual": actual,
        "encoding": "utf-8",
        "content": content,
        "eof": eof,
        "next_start_line": start + lines_read as u64,
    }))
    .expect("tool result JSON serializes");
    Ok((result, actual))
}

/// REQ-PAP-083 / DET-PAP-053: count logical lines without retaining or
/// returning the source. This deliberately shares search's text heuristic:
/// a NUL in the first 8 KiB means binary; all other single-byte text remains
/// countable even when it is not UTF-8.
pub(crate) fn count_lines<R: Read>(
    mut source: R,
    display: &str,
) -> Result<(String, String), SourceError> {
    let mut buffer = [0u8; 8192];
    let mut bytes_seen = 0u64;
    let mut newline_count = 0u64;
    let mut last_was_newline = false;
    let mut sniffed = 0usize;
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let sniff_end = (BINARY_SNIFF_BYTES - sniffed).min(read);
        if is_binary_sniff(bytes_seen == 0, &buffer[..sniff_end]) {
            return Err(SourceError::InvalidRange(
                "file is binary, not readable text; use upload_file instead of line_count for PDFs, images, and other binary files".into(),
            ));
        }
        sniffed += sniff_end;
        bytes_seen = bytes_seen
            .checked_add(read as u64)
            .ok_or_else(|| SourceError::InvalidRange("file is too large to count".into()))?;
        newline_count = newline_count
            .checked_add(buffer[..read].iter().filter(|byte| **byte == b'\n').count() as u64)
            .ok_or_else(|| SourceError::InvalidRange("file has too many lines to count".into()))?;
        last_was_newline = buffer[read - 1] == b'\n';
    }
    let line_count = newline_count + u64::from(bytes_seen > 0 && !last_was_newline);
    // The operation label supplies the localized unit; keep this metadata
    // language-neutral so every locale can render the same durable record.
    let actual = line_count.to_string();
    let result = serde_json::to_string(&serde_json::json!({
        "path": display,
        "line_count": line_count,
        "encoding": "text",
    }))
    .expect("tool result JSON serializes");
    Ok((result, actual))
}

pub(crate) fn safe_display_name(value: &str, kind: &str) -> String {
    let cleaned = value
        .chars()
        .filter(|character| !character.is_control())
        .map(|character| {
            if matches!(character, '/' | '\\' | ':') {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    let bounded = cleaned.trim().chars().take(180).collect::<String>();
    if bounded.is_empty() {
        if kind == "image" {
            "Pasted image".into()
        } else {
            "Dropped file".into()
        }
    } else {
        bounded
    }
}

pub(crate) fn hex_digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
