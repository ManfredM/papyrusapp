//! Google Gemini native image generation backend (REQ-PAP-439 / DET-PAP-455).

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use serde_json::{json, Value};

use crate::doc_images::{sniff, Sniffed};
use crate::illustrations::{
    IllustrationBackend, IllustrationError, IllustrationRequest, IllustrationResult,
    ALLOWED_ASPECT_RATIOS, MAX_PROMPT_CHARS, MAX_REFERENCE_IMAGES,
};
use crate::tool_controls::IllustrationProvider;

const REQUEST_TIMEOUT_SECS: u64 = 120;

#[derive(Clone)]
pub struct GeminiIllustrationBackend {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model_id: String,
}

impl GeminiIllustrationBackend {
    pub fn new(base_url: String, api_key: String, model_id: String) -> Self {
        let client = crate::http_client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .build()
            .expect("Gemini illustration HTTP client");
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key,
            model_id,
        }
    }

    pub fn build_payload(request: &IllustrationRequest) -> Result<Value, IllustrationError> {
        let prompt = request.prompt.trim();
        if prompt.is_empty() {
            return Err(IllustrationError::InvalidArgument(
                "prompt must not be empty".into(),
            ));
        }
        if prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(IllustrationError::InvalidArgument(format!(
                "prompt must be at most {MAX_PROMPT_CHARS} characters"
            )));
        }
        if let Some(aspect_ratio) = request.aspect_ratio.as_deref() {
            if !ALLOWED_ASPECT_RATIOS.contains(&aspect_ratio) {
                return Err(IllustrationError::InvalidArgument(format!(
                    "aspect_ratio must be one of {}",
                    ALLOWED_ASPECT_RATIOS.join(", ")
                )));
            }
        }
        if request.reference_images.len() > MAX_REFERENCE_IMAGES {
            return Err(IllustrationError::InvalidArgument(format!(
                "at most {MAX_REFERENCE_IMAGES} reference_handles may be provided"
            )));
        }

        let mut parts = Vec::new();
        if let Some(edit) = &request.edit_image {
            parts.push(json!({
                "text": "Edit the provided illustration according to the instructions below while preserving its subject and composition unless asked to change them."
            }));
            parts.push(json!({
                "inlineData": {
                    "mimeType": edit.media_type,
                    "data": base64::engine::general_purpose::STANDARD.encode(&edit.bytes),
                }
            }));
        }
        if !request.reference_images.is_empty() {
            parts.push(json!({
                "text": "Use the following reference illustration(s) to match visual style, palette, and character appearance."
            }));
            for reference in &request.reference_images {
                parts.push(json!({
                    "inlineData": {
                        "mimeType": reference.media_type,
                        "data": base64::engine::general_purpose::STANDARD.encode(&reference.bytes),
                    }
                }));
            }
        }
        parts.push(json!({ "text": prompt }));

        let mut generation_config = json!({
            "responseModalities": ["IMAGE"]
        });
        if let Some(aspect_ratio) = request.aspect_ratio.as_deref() {
            generation_config["imageConfig"] = json!({ "aspectRatio": aspect_ratio });
        }

        Ok(json!({
            "contents": [{
                "role": "user",
                "parts": parts
            }],
            "generationConfig": generation_config
        }))
    }

    pub fn parse_response_bytes(body: &Value) -> Result<Vec<u8>, IllustrationError> {
        let candidates = body
            .get("candidates")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                let reason = body
                    .pointer("/promptFeedback/blockReason")
                    .and_then(Value::as_str)
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                IllustrationError::NoImageReturned(format!(
                    "Google Gemini returned no illustration candidates{reason}"
                ))
            })?;

        for candidate in candidates {
            let Some(parts) = candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
            else {
                continue;
            };
            for part in parts {
                let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
                let Some(inline) = inline else {
                    continue;
                };
                let mime = inline
                    .get("mimeType")
                    .or_else(|| inline.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !mime.starts_with("image/") {
                    continue;
                }
                let data = inline.get("data").and_then(Value::as_str).ok_or_else(|| {
                    IllustrationError::InvalidImage(
                        "Google Gemini returned an image part with missing data".into(),
                    )
                })?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data.trim())
                    .map_err(|_| {
                        IllustrationError::InvalidImage(
                            "Google Gemini returned invalid base64 image data".into(),
                        )
                    })?;
                let sniffed = sniff(&bytes).ok_or_else(|| {
                    IllustrationError::InvalidImage(
                        "Google Gemini returned unrecognised image bytes".into(),
                    )
                })?;
                if sniffed == Sniffed::Svg {
                    return Err(IllustrationError::InvalidImage(
                        "Google Gemini returned SVG instead of a raster image".into(),
                    ));
                }
                return Ok(bytes);
            }
        }

        let finish = candidates
            .first()
            .and_then(|c| c.get("finishReason"))
            .and_then(Value::as_str)
            .map(|r| format!(" (finishReason: {r})"))
            .unwrap_or_default();
        Err(IllustrationError::NoImageReturned(format!(
            "Google Gemini did not return an image{finish}"
        )))
    }
}

#[async_trait]
impl IllustrationBackend for GeminiIllustrationBackend {
    async fn generate(
        &self,
        request: &IllustrationRequest,
    ) -> Result<IllustrationResult, IllustrationError> {
        let payload = Self::build_payload(request)?;
        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            self.base_url, self.model_id
        );
        let response = self
            .client
            .post(&url)
            .header("x-goog-api-key", &self.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|error| {
                IllustrationError::ProviderHttp(format!(
                    "Google Gemini illustration request failed: {error}"
                ))
            })?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            IllustrationError::ProviderHttp(format!(
                "Google Gemini illustration response could not be read: {error}"
            ))
        })?;
        if !status.is_success() {
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(IllustrationError::ProviderHttp(format!(
                "Google Gemini illustration request was refused: {detail}"
            )));
        }
        let value: Value = serde_json::from_str(&text).map_err(|_| {
            IllustrationError::ProviderHttp(
                "Google Gemini returned non-JSON illustration response".into(),
            )
        })?;
        let bytes = Self::parse_response_bytes(&value)?;
        Ok(IllustrationResult {
            bytes,
            model_id: self.model_id.clone(),
            provider: IllustrationProvider::Gemini,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_images::{img_fragment, prepare_for_embedding};
    use crate::illustrations::{resolve_document_image, ReferenceImage};
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::post,
        Json, Router,
    };
    use std::sync::{Arc, Mutex};

    fn sample_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 120, 220, 255]));
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[tokio::test]
    async fn ut_pap_1127_gemini_backend_payload_parsing_and_handle_resolution() {
        // CONFORMANCE: REQ-PAP-439 / UT-PAP-1127
        // COUNTEREXAMPLE: GeminiIllustrationBackend drops edit_image or reference_handles,
        // omits x-goog-api-key, accepts non-image bytes as valid, or
        // resolve_document_image lets an unknown handle proceed.
        let png = sample_png();
        let prepared = prepare_for_embedding(&png).unwrap();
        let fragment = img_fragment(&prepared, "Test illustration");
        let html = format!("<p id=\"p1\">{fragment}</p>");
        let handle = crate::doc_images::image_map([html.as_str()])
            .into_keys()
            .next()
            .unwrap();

        // Handle resolution succeeds for bare hex and full papyrus-image: token, fails for bad/missing handles.
        let resolved_bare = resolve_document_image(&html, &handle).unwrap();
        assert_eq!(resolved_bare.media_type, "image/png");
        assert!(!resolved_bare.bytes.is_empty());
        let resolved_full =
            resolve_document_image(&html, &format!("papyrus-image:{handle};image/png;4x4"))
                .unwrap();
        assert_eq!(resolved_full.bytes, resolved_bare.bytes);
        assert!(resolve_document_image(&html, "0123456789abcdef").is_err());
        assert!(resolve_document_image(&html, "not-a-handle").is_err());

        // Validation rejects invalid aspect ratios and >4 references.
        assert!(
            GeminiIllustrationBackend::build_payload(&IllustrationRequest {
                prompt: "draw".into(),
                aspect_ratio: Some("5:4".into()),
                edit_image: None,
                reference_images: vec![],
            })
            .is_err()
        );
        assert!(
            GeminiIllustrationBackend::build_payload(&IllustrationRequest {
                prompt: "draw".into(),
                aspect_ratio: None,
                edit_image: None,
                reference_images: vec![
                    ReferenceImage {
                        media_type: "image/png".into(),
                        bytes: png.clone(),
                    };
                    5
                ],
            })
            .is_err()
        );

        // Real HTTP round-trip against mock Gemini endpoint.
        type CapturedGeminiRequests = Arc<Mutex<Vec<(Option<String>, Value)>>>;
        let captured: CapturedGeminiRequests = Arc::new(Mutex::new(Vec::new()));
        let state = captured.clone();
        let response_png = png.clone();
        let app = Router::new()
            .route(
                "/v1beta/models/gemini-3-pro-image:generateContent",
                post(
                    move |State(log): State<CapturedGeminiRequests>,
                          headers: HeaderMap,
                          Json(body): Json<Value>| async move {
                        let key = headers
                            .get("x-goog-api-key")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        log.lock().unwrap().push((key, body));
                        Json(json!({
                            "candidates": [{
                                "content": {
                                    "parts": [{
                                        "inlineData": {
                                            "mimeType": "image/png",
                                            "data": base64::engine::general_purpose::STANDARD.encode(&response_png)
                                        }
                                    }]
                                }
                            }]
                        }))
                    },
                ),
            )
            .route(
                "/v1beta/models/bad-bytes:generateContent",
                post(|| async {
                    Json(json!({
                        "candidates": [{
                            "content": {
                                "parts": [{
                                    "inlineData": {
                                        "mimeType": "image/png",
                                        "data": base64::engine::general_purpose::STANDARD.encode(b"not-a-png")
                                    }
                                }]
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/v1beta/models/no-image:generateContent",
                post(|| async {
                    Json(json!({
                        "candidates": [{
                            "finishReason": "SAFETY",
                            "content": { "parts": [{ "text": "blocked" }] }
                        }]
                    }))
                }),
            )
            .route(
                "/v1beta/models/http-error:generateContent",
                post(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": { "message": "Invalid model" } })),
                    )
                }),
            )
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base_url = format!("http://{addr}");

        let backend = GeminiIllustrationBackend::new(
            base_url.clone(),
            "gem-secret".into(),
            "gemini-3-pro-image".into(),
        );
        let result = backend
            .generate(&IllustrationRequest {
                prompt: "Warm editorial ink wash of a harbor".into(),
                aspect_ratio: Some("16:9".into()),
                edit_image: Some(resolved_bare.clone()),
                reference_images: vec![resolved_bare],
            })
            .await
            .unwrap();
        assert_eq!(result.bytes, png);
        assert_eq!(result.model_id, "gemini-3-pro-image");

        {
            let log = captured.lock().unwrap();
            assert_eq!(log.len(), 1);
            assert_eq!(log[0].0.as_deref(), Some("gem-secret"));
            let sent = &log[0].1;
            assert_eq!(
                sent.pointer("/generationConfig/responseModalities"),
                Some(&json!(["IMAGE"]))
            );
            assert_eq!(
                sent.pointer("/generationConfig/imageConfig/aspectRatio"),
                Some(&json!("16:9"))
            );
            let parts = sent
                .pointer("/contents/0/parts")
                .unwrap()
                .as_array()
                .unwrap();
            let inline_count = parts
                .iter()
                .filter(|part| part.get("inlineData").is_some())
                .count();
            assert_eq!(inline_count, 2);
            assert_eq!(
                parts.last().unwrap().get("text").and_then(Value::as_str),
                Some("Warm editorial ink wash of a harbor")
            );
        }

        // Non-image magic bytes, missing image parts, and HTTP errors all fail cleanly.
        assert!(matches!(
            GeminiIllustrationBackend::new(base_url.clone(), "k".into(), "bad-bytes".into())
                .generate(&IllustrationRequest {
                    prompt: "draw".into(),
                    aspect_ratio: None,
                    edit_image: None,
                    reference_images: vec![],
                })
                .await,
            Err(IllustrationError::InvalidImage(_))
        ));
        assert!(matches!(
            GeminiIllustrationBackend::new(base_url.clone(), "k".into(), "no-image".into())
                .generate(&IllustrationRequest {
                    prompt: "draw".into(),
                    aspect_ratio: None,
                    edit_image: None,
                    reference_images: vec![],
                })
                .await,
            Err(IllustrationError::NoImageReturned(_))
        ));
        assert!(matches!(
            GeminiIllustrationBackend::new(base_url, "k".into(), "http-error".into())
                .generate(&IllustrationRequest {
                    prompt: "draw".into(),
                    aspect_ratio: None,
                    edit_image: None,
                    reference_images: vec![],
                })
                .await,
            Err(IllustrationError::ProviderHttp(_))
        ));
    }
}
