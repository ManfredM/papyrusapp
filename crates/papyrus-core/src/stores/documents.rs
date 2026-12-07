//! Portable `BlobStore`-backed document repository (REQ-PAP-442, DET-PAP-460).
//! Preserves exact desktop package layout (`<prefix>/<id>/document.html`,
//! `meta.json`, `chat.json`, `history/<seq>.json`, `assets/<name>`).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::blob_store::{validate_blob_key, BlobStore};
use crate::stores::json_blob::{CoreStoreError, JsonBlob, Versioned};

pub const BODY_OPEN: &str = "<body data-papyrus-body>";
pub const BODY_CLOSE: &str = "</body>";
const IMPORTED_MARK: &str = "data-papyrus-imported";
const DESIGN_LAYER: &str = "papyrus-design";
const SELF_STYLED_RESET: &str = ":where([data-papyrus-body]){max-width:none;margin:0;padding:0}";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlobDocumentMeta {
    pub id: String,
    pub node: String,
    pub title: String,
    pub design: String,
    pub created: String,
    pub modified: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub immutable: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CoreChatTurn {
    pub role: String,
    pub text: String,
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlobDocument {
    pub meta: BlobDocumentMeta,
    pub body_html: String,
    pub meta_version: String,
    pub html_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub sequence: u64,
    pub timestamp: String,
    pub summary: String,
    pub document_html: String,
    pub meta: BlobDocumentMeta,
}

pub fn valid_doc_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn html_attr_escape(text: &str) -> String {
    html_escape(text)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn is_self_styled(body_html: &str) -> bool {
    body_html.match_indices("<style").any(|(i, _)| {
        body_html[i..]
            .find('>')
            .map(|end| body_html[i..i + end].contains(IMPORTED_MARK))
            .unwrap_or(false)
    })
}

fn layer_wrap(design_css: &str) -> String {
    let mut rest = design_css;
    let mut lead = String::new();
    loop {
        let trimmed = rest.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("@charset") || lower.starts_with("@import") {
            if let Some(semi) = trimmed.find(';') {
                lead.push_str(&rest[..rest.len() - trimmed.len()]);
                lead.push_str(&trimmed[..=semi]);
                rest = &trimmed[semi + 1..];
                continue;
            }
        }
        break;
    }
    format!("{lead}@layer {DESIGN_LAYER} {{\n{rest}\n}}")
}

pub fn render_standalone(meta: &BlobDocumentMeta, body_html: &str, design_css: &str) -> String {
    let css_block = if is_self_styled(body_html) && !design_css.trim().is_empty() {
        format!("{}\n{SELF_STYLED_RESET}", layer_wrap(design_css))
    } else {
        design_css.to_string()
    };
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<style data-papyrus-design=\"{design}\">\n{css}\n</style>\n</head>\n{open}{body}{close}\n</html>\n",
        title = html_escape(&meta.title),
        design = html_attr_escape(&meta.design),
        css = css_block,
        open = BODY_OPEN,
        body = body_html,
        close = BODY_CLOSE,
    )
}

pub fn extract_body(standalone: &str) -> Result<&str, CoreStoreError> {
    let start = standalone
        .find(BODY_OPEN)
        .ok_or_else(|| CoreStoreError::Corrupt("missing papyrus body marker".into()))?
        + BODY_OPEN.len();
    let end = standalone
        .rfind(BODY_CLOSE)
        .ok_or_else(|| CoreStoreError::Corrupt("missing closing body tag".into()))?;
    if end < start {
        return Err(CoreStoreError::Corrupt("malformed body markers".into()));
    }
    Ok(&standalone[start..end])
}

/// Deterministic SHA-256 content token over `(title, body, design, archived)`.
pub fn field_version_token(meta: &BlobDocumentMeta, body_html: &str) -> String {
    fn digest(s: &str) -> String {
        let bytes = Sha256::digest(s.as_bytes());
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }
    format!(
        "v1:{}:{}:{}:{}",
        digest(&meta.title),
        digest(body_html),
        digest(&meta.design),
        digest(if meta.archived { "true" } else { "false" }),
    )
}

/// Conditional-write document repository over `Arc<dyn BlobStore>`.
pub struct BlobDocumentStore {
    store: Arc<dyn BlobStore>,
    prefix: String,
}

impl BlobDocumentStore {
    pub fn new(store: Arc<dyn BlobStore>, prefix: impl Into<String>) -> Self {
        let raw = prefix.into();
        let trimmed = raw.trim_matches('/').to_string();
        Self {
            store,
            prefix: trimmed,
        }
    }

    fn doc_rel(&self, id: &str, tail: &str) -> Result<String, CoreStoreError> {
        if !valid_doc_id(id) {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid document id '{id}'"
            )));
        }
        let key = if self.prefix.is_empty() {
            format!("{id}/{tail}")
        } else {
            format!("{}/{id}/{tail}", self.prefix)
        };
        validate_blob_key(&key)?;
        Ok(key)
    }

    fn list_root_prefix(&self) -> String {
        if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        }
    }

    pub async fn create(
        &self,
        meta: &BlobDocumentMeta,
        body_html: &str,
        design_css: &str,
    ) -> Result<BlobDocument, CoreStoreError> {
        let html_key = self.doc_rel(&meta.id, "document.html")?;
        let meta_key = self.doc_rel(&meta.id, "meta.json")?;
        let html = render_standalone(meta, body_html, design_css);
        let html_version = self
            .store
            .put_if_match(&html_key, None, html.as_bytes())
            .await?;
        let meta_version =
            match JsonBlob::write_if_match(self.store.as_ref(), &meta_key, None, meta).await {
                Ok(ver) => ver,
                Err(err) => {
                    let _ = self.store.delete_if_match(&html_key, &html_version).await;
                    return Err(err);
                }
            };
        Ok(BlobDocument {
            meta: meta.clone(),
            body_html: body_html.to_string(),
            meta_version,
            html_version,
        })
    }

    pub async fn read(&self, id: &str) -> Result<BlobDocument, CoreStoreError> {
        let html_key = self.doc_rel(id, "document.html")?;
        let meta_key = self.doc_rel(id, "meta.json")?;
        let meta_obj = self.store.get(&meta_key).await?;
        let html_obj = self.store.get(&html_key).await?;
        match (meta_obj, html_obj) {
            (None, None) => Err(CoreStoreError::NotFound),
            (None, Some(_)) => Err(CoreStoreError::Corrupt(format!(
                "document '{id}' has document.html without meta.json"
            ))),
            (Some(_), None) => Err(CoreStoreError::Corrupt(format!(
                "document '{id}' has meta.json without document.html"
            ))),
            (Some(meta_blob), Some(html_blob)) => {
                let meta: BlobDocumentMeta = serde_json::from_slice(&meta_blob.bytes)
                    .map_err(|e| CoreStoreError::Corrupt(format!("{meta_key}: {e}")))?;
                let standalone = core::str::from_utf8(&html_blob.bytes)
                    .map_err(|e| CoreStoreError::Corrupt(format!("{html_key} utf8: {e}")))?;
                let body_html = extract_body(standalone)?.to_string();
                Ok(BlobDocument {
                    meta,
                    body_html,
                    meta_version: meta_blob.version,
                    html_version: html_blob.version,
                })
            }
        }
    }

    pub async fn update_if_match(
        &self,
        meta: &BlobDocumentMeta,
        body_html: &str,
        design_css: &str,
        expected_meta_version: &str,
        expected_html_version: &str,
    ) -> Result<BlobDocument, CoreStoreError> {
        let html_key = self.doc_rel(&meta.id, "document.html")?;
        let meta_key = self.doc_rel(&meta.id, "meta.json")?;
        let meta_blob = self
            .store
            .get(&meta_key)
            .await?
            .ok_or(CoreStoreError::NotFound)?;
        let html_blob = self.store.get(&html_key).await?.ok_or_else(|| {
            CoreStoreError::Corrupt(format!(
                "document '{}' has meta.json without document.html",
                meta.id
            ))
        })?;
        let current_meta: BlobDocumentMeta = serde_json::from_slice(&meta_blob.bytes)
            .map_err(|e| CoreStoreError::Corrupt(format!("{meta_key}: {e}")))?;
        if current_meta.immutable {
            return Err(CoreStoreError::Immutable(meta.id.clone()));
        }
        if meta_blob.version != expected_meta_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: Some(meta_blob.version),
            });
        }
        if html_blob.version != expected_html_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: Some(html_blob.version),
            });
        }
        let html = render_standalone(meta, body_html, design_css);
        let html_version = self
            .store
            .put_if_match(&html_key, Some(expected_html_version), html.as_bytes())
            .await?;
        let meta_version = match JsonBlob::write_if_match(
            self.store.as_ref(),
            &meta_key,
            Some(expected_meta_version),
            meta,
        )
        .await
        {
            Ok(ver) => ver,
            Err(err) => {
                let _ = self
                    .store
                    .put_if_match(&html_key, Some(&html_version), &html_blob.bytes)
                    .await;
                return Err(err);
            }
        };
        Ok(BlobDocument {
            meta: meta.clone(),
            body_html: body_html.to_string(),
            meta_version,
            html_version,
        })
    }

    pub async fn delete_if_match(
        &self,
        id: &str,
        expected_meta_version: &str,
        expected_html_version: &str,
    ) -> Result<(), CoreStoreError> {
        let meta_key = self.doc_rel(id, "meta.json")?;
        let html_key = self.doc_rel(id, "document.html")?;
        let meta_blob = self
            .store
            .get(&meta_key)
            .await?
            .ok_or(CoreStoreError::NotFound)?;
        let html_blob = self
            .store
            .get(&html_key)
            .await?
            .ok_or(CoreStoreError::NotFound)?;
        if meta_blob.version != expected_meta_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: Some(meta_blob.version),
            });
        }
        if html_blob.version != expected_html_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: Some(html_blob.version),
            });
        }
        self.store
            .delete_if_match(&meta_key, expected_meta_version)
            .await?;
        if let Err(err) = self
            .store
            .delete_if_match(&html_key, expected_html_version)
            .await
        {
            let _ = self
                .store
                .put_if_match(&meta_key, None, &meta_blob.bytes)
                .await;
            return Err(err.into());
        }
        let doc_prefix = self.doc_rel(id, "chat.json")?;
        if let Some(chat) = self.store.get(&doc_prefix).await? {
            let _ = self.store.delete_if_match(&doc_prefix, &chat.version).await;
        }
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<BlobDocumentMeta>, CoreStoreError> {
        let root_prefix = self.list_root_prefix();
        let keys = self.store.list_prefix(&root_prefix).await?;
        let mut ids = Vec::new();
        for key in keys {
            let rel = key.strip_prefix(&root_prefix).unwrap_or(&key);
            if let Some(id) = rel.strip_suffix("/meta.json") {
                if !id.contains('/') && valid_doc_id(id) {
                    ids.push(id.to_string());
                }
            }
        }
        let mut metas = Vec::with_capacity(ids.len());
        for id in ids {
            let key = self.doc_rel(&id, "meta.json")?;
            if let Some(found) =
                JsonBlob::<BlobDocumentMeta>::read_optional(self.store.as_ref(), &key).await?
            {
                metas.push(found.value);
            }
        }
        Ok(metas)
    }

    pub async fn read_chat(
        &self,
        id: &str,
    ) -> Result<Versioned<Vec<CoreChatTurn>>, CoreStoreError> {
        let key = self.doc_rel(id, "chat.json")?;
        JsonBlob::read_or_default(self.store.as_ref(), &key).await
    }

    pub async fn append_chat_turns(
        &self,
        id: &str,
        expected_version: Option<&str>,
        turns_to_append: &[CoreChatTurn],
    ) -> Result<Versioned<Vec<CoreChatTurn>>, CoreStoreError> {
        let key = self.doc_rel(id, "chat.json")?;
        let current =
            JsonBlob::<Vec<CoreChatTurn>>::read_or_default(self.store.as_ref(), &key).await?;
        if current.version.as_deref() != expected_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        next.extend_from_slice(turns_to_append);
        let version =
            JsonBlob::write_if_match(self.store.as_ref(), &key, expected_version, &next).await?;
        Ok(Versioned {
            value: next,
            version: Some(version),
        })
    }

    pub async fn record_history(
        &self,
        id: &str,
        entry: &HistoryEntry,
    ) -> Result<String, CoreStoreError> {
        let key = self.doc_rel(id, &format!("history/{:06}.json", entry.sequence))?;
        JsonBlob::write_if_match(self.store.as_ref(), &key, None, entry).await
    }

    pub async fn put_asset(
        &self,
        id: &str,
        asset_name: &str,
        expected_version: Option<&str>,
        bytes: &[u8],
    ) -> Result<String, CoreStoreError> {
        if asset_name.is_empty()
            || asset_name.contains('/')
            || asset_name.contains('\\')
            || asset_name == "."
            || asset_name == ".."
        {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid asset name '{asset_name}'"
            )));
        }
        let key = self.doc_rel(id, &format!("assets/{asset_name}"))?;
        Ok(self
            .store
            .put_if_match(&key, expected_version, bytes)
            .await?)
    }

    pub async fn get_asset(
        &self,
        id: &str,
        asset_name: &str,
    ) -> Result<Option<Vec<u8>>, CoreStoreError> {
        if asset_name.is_empty()
            || asset_name.contains('/')
            || asset_name.contains('\\')
            || asset_name == "."
            || asset_name == ".."
        {
            return Err(CoreStoreError::InvalidInput(format!(
                "invalid asset name '{asset_name}'"
            )));
        }
        let key = self.doc_rel(id, &format!("assets/{asset_name}"))?;
        Ok(self.store.get(&key).await?.map(|obj| obj.bytes))
    }
}
