use std::{collections::BTreeSet, fmt};

use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use zeroize::Zeroizing;

use crate::plugins::package::limits::MAX_DIAGNOSTIC_BYTES;

#[derive(Clone)]
pub struct DiagnosticRedactor {
    variants: Vec<Zeroizing<String>>,
    category_only: bool,
}

impl DiagnosticRedactor {
    pub fn new<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut variants = BTreeSet::new();
        let mut category_only = false;
        for value in values {
            if value.is_empty() {
                continue;
            }
            if value.len() < 4 {
                category_only = true;
                continue;
            }
            add_variants(&mut variants, value);
        }
        let mut variants: Vec<_> = variants.into_iter().map(Zeroizing::new).collect();
        variants.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Self {
            variants,
            category_only,
        }
    }

    pub fn redact(&self, category: &str, detail: &str) -> String {
        let mut output = if self.category_only {
            category.to_string()
        } else {
            format!("{category}: {detail}")
        };
        if !self.category_only {
            for value in &self.variants {
                output = output.replace(value.as_str(), "[redacted]");
            }
        }
        truncate_utf8(output)
    }

    pub fn category_only(&self) -> bool {
        self.category_only
    }

    pub fn redact_content(&self, content: &str) -> Option<String> {
        if self.category_only {
            return None;
        }
        let mut output = content.to_string();
        for value in &self.variants {
            // Preserve JSON string delimiters. The inner escaped variant is
            // separately registered and removes the secret without corrupting
            // an otherwise valid structured tool result (DET-PAP-334).
            if value.starts_with('"') && value.ends_with('"') {
                continue;
            }
            output = output.replace(value.as_str(), "[redacted]");
        }
        Some(output)
    }
}

impl fmt::Debug for DiagnosticRedactor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiagnosticRedactor")
            .field("variant_count", &self.variants.len())
            .field("category_only", &self.category_only)
            .finish()
    }
}

fn add_variants(variants: &mut BTreeSet<String>, value: &str) {
    variants.insert(value.to_string());
    variants.insert(STANDARD.encode(value));
    variants.insert(STANDARD_NO_PAD.encode(value));
    variants.insert(URL_SAFE.encode(value));
    variants.insert(URL_SAFE_NO_PAD.encode(value));
    for pad in 0..3usize {
        let mut buf = vec![0u8; pad];
        buf.extend_from_slice(value.as_bytes());
        let total = buf.len();
        let full_blocks = total / 3;
        let rem = total % 3;
        let start = if pad == 0 { 0 } else { pad + 1 };
        let end = full_blocks * 4 + rem;
        if end >= start + 4 {
            let std_enc = STANDARD_NO_PAD.encode(&buf);
            if let Some(slice) = std_enc.get(start..end) {
                variants.insert(slice.to_string());
            }
            let url_enc = URL_SAFE_NO_PAD.encode(&buf);
            if let Some(slice) = url_enc.get(start..end) {
                variants.insert(slice.to_string());
            }
        }
    }
    for uppercase in [true, false] {
        variants.insert(percent_encode(value, false, uppercase));
        variants.insert(percent_encode(value, true, uppercase));
    }
    if let Ok(json) = serde_json::to_string(value) {
        variants.insert(json.clone());
        if let Some(inner) = json
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
        {
            variants.insert(inner.to_string());
        }
    }
}

fn percent_encode(value: &str, plus_for_space: bool, uppercase: bool) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(byte));
        } else if plus_for_space && byte == b' ' {
            output.push('+');
        } else {
            use std::fmt::Write;
            if uppercase {
                write!(&mut output, "%{byte:02X}").expect("writing to String cannot fail");
            } else {
                write!(&mut output, "%{byte:02x}").expect("writing to String cannot fail");
            }
        }
    }
    output
}

fn truncate_utf8(mut value: String) -> String {
    const MARKER: &str = "… [truncated]";
    if value.len() <= MAX_DIAGNOSTIC_BYTES {
        return value;
    }
    let maximum = MAX_DIAGNOSTIC_BYTES.saturating_sub(MARKER.len());
    let mut boundary = maximum;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    value.truncate(boundary);
    value.push_str(MARKER);
    value
}
