//! Document illustration backends and local-writing privacy consent
//! (SYS-PAP-242, DET-PAP-455, issue #1895).

pub mod consent;
pub mod gemini;
pub mod local;

use async_trait::async_trait;

use crate::doc_images::{decode_data_uri, image_map, sniff, Sniffed, PLACEHOLDER_SCHEME};
use crate::tool_controls::IllustrationProvider;

pub const ALLOWED_ASPECT_RATIOS: [&str; 7] = ["1:1", "3:2", "2:3", "4:3", "3:4", "16:9", "9:16"];
pub const MAX_PROMPT_CHARS: usize = 4000;
pub const MAX_REFERENCE_IMAGES: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceImage {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllustrationRequest {
    pub prompt: String,
    pub aspect_ratio: Option<String>,
    pub edit_image: Option<ReferenceImage>,
    pub reference_images: Vec<ReferenceImage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IllustrationResult {
    pub bytes: Vec<u8>,
    pub model_id: String,
    pub(crate) provider: IllustrationProvider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IllustrationError {
    Disabled,
    MissingApiKey,
    NoEligibleModel,
    LocalRuntimeUnavailable,
    InvalidArgument(String),
    ConsentDenied,
    ProviderHttp(String),
    NoImageReturned(String),
    InvalidImage(String),
    InsufficientSpace(String),
    HelperFailed(String),
}

impl std::fmt::Display for IllustrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disabled => f.write_str("document illustrations are turned off in Settings"),
            Self::MissingApiKey => f.write_str(
                "Google Gemini API key is not configured. Add it in Settings or switch Illustrations to Local.",
            ),
            Self::NoEligibleModel => f.write_str(
                "No eligible Google Gemini image model was found in the catalogue. Refresh models in Settings.",
            ),
            Self::LocalRuntimeUnavailable => f.write_str(
                "Local FLUX.2 Klein 4B illustration runtime is not installed yet; switch Illustrations to Google Gemini in Settings.",
            ),
            Self::InvalidArgument(msg) => f.write_str(msg),
            Self::ConsentDenied => f.write_str(
                "user did not approve sending this illustration request to Google Gemini",
            ),
            Self::ProviderHttp(msg)
            | Self::NoImageReturned(msg)
            | Self::InvalidImage(msg)
            | Self::InsufficientSpace(msg)
            | Self::HelperFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for IllustrationError {}

#[async_trait]
pub trait IllustrationBackend: Send + Sync {
    async fn generate(
        &self,
        request: &IllustrationRequest,
    ) -> Result<IllustrationResult, IllustrationError>;
}

/// Normalize a bare 16-hex handle or `papyrus-image:<16-hex>;...` reference.
pub fn normalize_handle(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix(PLACEHOLDER_SCHEME).unwrap_or(value);
    value.split(';').next().unwrap_or(value).trim().to_string()
}

/// Resolve an embedded raster image from `working_html` by its `papyrus-image:`
/// handle before any consent prompt or network request occurs.
pub fn resolve_document_image(working_html: &str, handle: &str) -> Result<ReferenceImage, String> {
    let normalized = normalize_handle(handle);
    if normalized.len() != 16 || !normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("handle must be the 16-character value from a papyrus-image reference".into());
    }
    let normalized_lower = normalized.to_ascii_lowercase();
    let uri = image_map([working_html])
        .remove(&normalized_lower)
        .ok_or_else(|| format!("no image in this document has handle '{normalized}'"))?;
    let (declared_media_type, bytes) = decode_data_uri(&uri)
        .ok_or_else(|| format!("image '{normalized}' is not an encoded data URI"))?;
    let sniffed =
        sniff(&bytes).ok_or_else(|| format!("image '{normalized}' has an unrecognized format"))?;
    if sniffed == Sniffed::Svg {
        return Err(format!(
            "image '{normalized}' is SVG ({declared_media_type}); only raster images can be edited or referenced"
        ));
    }
    Ok(ReferenceImage {
        media_type: sniffed.media_type().to_owned(),
        bytes,
    })
}
