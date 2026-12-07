//! Papyrus Web Core Worker WebAssembly module (`crates/papyrus-web-wasm`,
//! REQ-PAP-444, DET-PAP-463). Compiles cleanly to `wasm32-unknown-unknown`
//! without `wasm-bindgen` using linear-memory RPC + synchronous OPFS host imports.

use std::collections::BTreeMap;
use std::sync::Arc;

use papyrus_core::blob_store::{BlobError, BlobStore};
#[cfg(target_arch = "wasm32")]
use papyrus_core::blob_store::{
    HostBlobRequest, HostBlobResponse, HostBlobStore, HostBlobTransport,
};
use papyrus_core::capabilities::{CapabilityManifest, PlatformKind};
use papyrus_core::drops::{
    validate_return_payload, DropEditMode, DropOpenPolicy, DropReturnPayload,
};
use papyrus_core::search::LexicalIndex;
use papyrus_core::stores::{
    BlobDocumentMeta, BlobDocumentStore, BlobFolderStore, BlobProfileStore, BlobShieldChoicesStore,
    BlobToolSettingsStore, BlobUiPreferencesStore, CoreChatTurn, CoreFolderIndex, CoreShieldChoice,
    CoreStoreError, CoreToolSettings,
};
use papyrus_core::turns::{DecisionResolution, DurableTurnStore};
use papyrus_proof::proof::{verify_presented, Verdict};
use serde::{Deserialize, Serialize};

pub const TRUST_BOUNDARY_NOTICE: &str = "Papyrus Web runs locally inside your browser using WebAssembly and OPFS; because its static code is served from app.papyrusapp.net, trusting the hosted web app requires trusting app.papyrusapp.net rather than an offline signed desktop binary.";

// ---------------------------------------------------------------------------
// Custom getrandom backend for zero-wasm-bindgen wasm32-unknown-unknown
// ---------------------------------------------------------------------------

#[cfg(all(target_arch = "wasm32", getrandom_backend = "custom"))]
#[no_mangle]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    let rc = host_random_fill(dest, len);
    if rc == 0 {
        Ok(())
    } else {
        Err(getrandom::Error::UNEXPECTED)
    }
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "env")]
extern "C" {
    fn host_random_fill(dest: *mut u8, len: usize) -> i32;
    fn host_blob_rpc(ptr: *const u8, len: usize) -> *mut u8;
}

// ---------------------------------------------------------------------------
// Linear-memory ABI
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut buffer = Vec::<u8>::with_capacity(len);
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr
}

/// # Safety
/// `ptr` and `len` must match a prior `alloc(len)` or length-prefixed return block.
#[no_mangle]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    drop(Vec::from_raw_parts(ptr, 0, len));
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn decode_host_output_len(len_bytes: [u8; 4]) -> Result<usize, BlobError> {
    let len = u32::from_le_bytes(len_bytes) as usize;
    let total = len
        .checked_add(4)
        .ok_or_else(|| BlobError::Io("host output length overflow".into()))?;
    if len > isize::MAX as usize || total > isize::MAX as usize || total > i32::MAX as usize {
        return Err(BlobError::Io(
            "host output exceeds addressable slice limit".into(),
        ));
    }
    Ok(len)
}

#[cfg(target_arch = "wasm32")]
fn into_boxed_output(bytes: &[u8]) -> *mut u8 {
    let fallback: &[u8] = br#"{"status":500,"headers":{},"body":{"error":"response_too_large"}}"#;
    let slice = match (u32::try_from(bytes.len()), bytes.len().checked_add(4)) {
        (Ok(_), Some(total))
            if bytes.len() <= isize::MAX as usize && total <= isize::MAX as usize =>
        {
            bytes
        }
        _ => fallback,
    };
    let mut out = Vec::with_capacity(4 + slice.len());
    out.extend_from_slice(&(slice.len() as u32).to_le_bytes());
    out.extend_from_slice(slice);
    let mut boxed = out.into_boxed_slice();
    let ptr = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    ptr
}

#[cfg(target_arch = "wasm32")]
unsafe fn take_host_output(ptr: *mut u8) -> Result<Vec<u8>, BlobError> {
    if ptr.is_null() {
        return Err(BlobError::Io("host blob rpc returned null".into()));
    }
    let len_bytes: [u8; 4] = std::slice::from_raw_parts(ptr, 4)
        .try_into()
        .map_err(|_| BlobError::Io("invalid host output header".into()))?;
    let len = decode_host_output_len(len_bytes)?;
    let total = 4 + len;
    let payload = if len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr.add(4), len).to_vec()
    };
    dealloc(ptr, total);
    Ok(payload)
}

#[cfg(target_arch = "wasm32")]
struct WasmOpfsTransport;

#[cfg(target_arch = "wasm32")]
#[async_trait::async_trait]
impl HostBlobTransport for WasmOpfsTransport {
    async fn call(&self, request: HostBlobRequest) -> Result<HostBlobResponse, BlobError> {
        let req_bytes = serde_json::to_vec(&request).map_err(|e| BlobError::Io(e.to_string()))?;
        let raw = unsafe { take_host_output(host_blob_rpc(req_bytes.as_ptr(), req_bytes.len())) }?;
        serde_json::from_slice::<HostBlobResponse>(&raw).map_err(|e| BlobError::Io(e.to_string()))
    }
}

/// Handle one HTTP-shaped JSON request in linear memory (`wasm32` entrypoint).
///
/// # Safety
/// `ptr` must point to `len` initialized UTF-8 bytes allocated via `alloc`.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn handle_http(ptr: *const u8, len: usize) -> *mut u8 {
    if len > isize::MAX as usize || (ptr.is_null() && len > 0) {
        return into_boxed_output(
            br#"{"status":400,"headers":{},"body":{"error":"invalid_request_buffer"}}"#,
        );
    }
    let input = if len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len)
    };
    let store: Arc<dyn BlobStore> = Arc::new(HostBlobStore::new(WasmOpfsTransport));
    let response = match serde_json::from_slice::<HttpRequest>(input) {
        Ok(req) => futures::executor::block_on(dispatch_http(store, req)),
        Err(err) => HttpResponse::json(400, serde_json::json!({ "error": err.to_string() })),
    };
    let out = serde_json::to_vec(&response).unwrap_or_else(|_| {
        br#"{"status":500,"headers":{},"body":{"error":"serialize_failed"}}"#.to_vec()
    });
    into_boxed_output(&out)
}

// ---------------------------------------------------------------------------
// Portable HTTP-shaped dispatcher (shared across WASM worker and native tests)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub body: serde_json::Value,
}

impl HttpResponse {
    fn json(status: u16, body: serde_json::Value) -> Self {
        let mut headers = BTreeMap::new();
        headers.insert("content-type".into(), "application/json".into());
        Self {
            status,
            headers,
            body,
        }
    }

    fn with_header(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.headers.insert(key.into(), val.into());
        self
    }

    fn no_content() -> Self {
        Self {
            status: 204,
            headers: BTreeMap::new(),
            body: serde_json::Value::Null,
        }
    }
}

fn header_ci(headers: &BTreeMap<String, String>, name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    headers
        .iter()
        .find(|(k, _)| k.to_ascii_lowercase() == lower)
        .map(|(_, v)| v.clone())
}

fn encode_doc_etag(meta_ver: &str, html_ver: &str) -> String {
    let m = meta_ver.trim_matches('"');
    let h = html_ver.trim_matches('"');
    format!("\"{m}::{h}\"")
}

fn decode_doc_etag(etag: &str) -> Option<(String, String)> {
    let stripped = etag.trim().trim_matches('"');
    let (m, h) = stripped.split_once("::")?;
    if m.is_empty() || h.is_empty() {
        return None;
    }
    Some((format!("\"{m}\""), format!("\"{h}\"")))
}

fn map_store_error(err: CoreStoreError) -> HttpResponse {
    match err {
        CoreStoreError::InvalidInput(msg) => {
            HttpResponse::json(400, serde_json::json!({ "error": msg }))
        }
        CoreStoreError::NotFound => {
            HttpResponse::json(404, serde_json::json!({ "error": "not_found" }))
        }
        CoreStoreError::PreconditionFailed { current } => HttpResponse::json(
            412,
            serde_json::json!({
                "error": "stale_document",
                "message": "The item changed elsewhere before this save.",
                "current": current,
            }),
        ),
        CoreStoreError::Immutable(msg) => HttpResponse::json(
            409,
            serde_json::json!({ "error": "immutable", "message": msg }),
        ),
        CoreStoreError::Corrupt(msg) => {
            HttpResponse::json(500, serde_json::json!({ "error": msg }))
        }
        CoreStoreError::Blob(BlobError::PreconditionFailed { current }) => HttpResponse::json(
            412,
            serde_json::json!({ "error": "stale_document", "current": current }),
        ),
        CoreStoreError::Blob(BlobError::NotFound) => {
            HttpResponse::json(404, serde_json::json!({ "error": "not_found" }))
        }
        CoreStoreError::Blob(BlobError::InvalidKey(msg)) => {
            HttpResponse::json(400, serde_json::json!({ "error": msg }))
        }
        CoreStoreError::Blob(err) => {
            HttpResponse::json(500, serde_json::json!({ "error": err.to_string() }))
        }
    }
}

fn mint_id_with<E>(
    prefix: &str,
    fill: impl FnOnce(&mut [u8]) -> Result<(), E>,
) -> Result<String, E> {
    let mut buf = [0u8; 8];
    fill(&mut buf)?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(16);
    for b in buf {
        hex.push(HEX[(b >> 4) as usize] as char);
        hex.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(format!("{prefix}-{hex}"))
}

fn mint_id(prefix: &str) -> Result<String, getrandom::Error> {
    mint_id_with(prefix, |buf| getrandom::fill(buf))
}

fn query_param(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == name {
                return Some(v.replace('+', " "));
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_local_only_provider(provider: &str) -> bool {
    matches!(
        provider.trim().to_ascii_lowercase().as_str(),
        "local" | "llama" | "llamacpp" | "mistralrs"
    )
}

fn hosted_provider(_provider: &str) -> bool {
    true
}

pub async fn dispatch_http(store: Arc<dyn BlobStore>, req: HttpRequest) -> HttpResponse {
    let method = req.method.to_ascii_uppercase();
    let raw_path = req.path.strip_prefix("/api").unwrap_or(&req.path);
    let (path, query) = raw_path.split_once('?').unwrap_or((raw_path, ""));
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    match (method.as_str(), segments.as_slice()) {
        ("GET", ["capabilities"]) => {
            let caps = CapabilityManifest::for_host(PlatformKind::Web, false, false, false);
            HttpResponse::json(200, serde_json::to_value(caps).unwrap())
        }

        ("GET", ["node"]) => {
            let caps = CapabilityManifest::for_host(PlatformKind::Web, false, false, false);
            let profile = BlobProfileStore::new(store.clone());
            let fingerprint = profile
                .read_identity()
                .await
                .ok()
                .flatten()
                .map(|v| v.value.fingerprint)
                .unwrap_or_else(|| "web-ephemeral-identity".to_string());
            HttpResponse::json(
                200,
                serde_json::json!({
                    "version": env!("PAPYRUS_APP_VERSION"),
                    "build_kind": "web",
                    "platform": "web",
                    "secure_store": "browser-subtle-crypto",
                    "dictation_available": false,
                    "ambient_listening": false,
                    "capabilities": caps,
                    "fingerprint": fingerprint,
                    "algorithm": "ed25519",
                    "trust_boundary_notice": TRUST_BOUNDARY_NOTICE,
                }),
            )
        }

        ("GET", ["documents"]) => {
            let docs = BlobDocumentStore::new(store, "documents");
            match docs.list().await {
                Ok(list) => HttpResponse::json(200, serde_json::to_value(list).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("POST", ["documents"]) => {
            let title = req
                .body
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Untitled document")
                .to_string();
            let design = req
                .body
                .get("design")
                .and_then(|v| v.as_str())
                .unwrap_or("plain")
                .to_string();
            let body_html = req
                .body
                .get("body_html")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let id = match req
                .body
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            {
                Some(id) => id,
                None => match mint_id("web") {
                    Ok(id) => id,
                    Err(_) => {
                        return HttpResponse::json(
                            500,
                            serde_json::json!({ "error": "rng_failed" }),
                        );
                    }
                },
            };
            let now = req
                .body
                .get("timestamp")
                .and_then(|v| v.as_str())
                .unwrap_or("2026-12-01T20:00:00Z")
                .to_string();
            let meta = BlobDocumentMeta {
                id: id.clone(),
                node: "web".into(),
                title,
                design,
                created: now.clone(),
                modified: now,
                archived: false,
                immutable: false,
                extra: BTreeMap::new(),
            };
            let docs = BlobDocumentStore::new(store, "documents");
            match docs.create(&meta, &body_html, "").await {
                Ok(created) => {
                    let etag = encode_doc_etag(&created.meta_version, &created.html_version);
                    HttpResponse::json(
                        201,
                        serde_json::json!({
                            "id": created.meta.id,
                            "title": created.meta.title,
                            "design": created.meta.design,
                            "created": created.meta.created,
                            "modified": created.meta.modified,
                            "archived": created.meta.archived,
                            "immutable": created.meta.immutable,
                            "body_html": created.body_html,
                        }),
                    )
                    .with_header("ETag", etag)
                }
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["documents", id]) => {
            let docs = BlobDocumentStore::new(store, "documents");
            match docs.read(id).await {
                Ok(doc) => {
                    let etag = encode_doc_etag(&doc.meta_version, &doc.html_version);
                    HttpResponse::json(
                        200,
                        serde_json::json!({
                            "id": doc.meta.id,
                            "node": doc.meta.node,
                            "title": doc.meta.title,
                            "design": doc.meta.design,
                            "created": doc.meta.created,
                            "modified": doc.meta.modified,
                            "archived": doc.meta.archived,
                            "immutable": doc.meta.immutable,
                            "body_html": doc.body_html,
                        }),
                    )
                    .with_header("ETag", etag)
                }
                Err(err) => map_store_error(err),
            }
        }

        ("PUT", ["documents", id]) => {
            let Some(if_match) = header_ci(&req.headers, "If-Match") else {
                return HttpResponse::json(
                    412,
                    serde_json::json!({ "error": "stale_document", "message": "If-Match header required" }),
                );
            };
            let Some((expected_meta_ver, expected_html_ver)) = decode_doc_etag(&if_match) else {
                return HttpResponse::json(
                    412,
                    serde_json::json!({ "error": "stale_document", "message": "Malformed If-Match ETag" }),
                );
            };
            let docs = BlobDocumentStore::new(store, "documents");
            let current = match docs.read(id).await {
                Ok(doc) => doc,
                Err(err) => return map_store_error(err),
            };
            let mut next_meta = current.meta.clone();
            if let Some(title) = req.body.get("title").and_then(|v| v.as_str()) {
                next_meta.title = title.to_string();
            }
            if let Some(design) = req.body.get("design").and_then(|v| v.as_str()) {
                next_meta.design = design.to_string();
            }
            if let Some(archived) = req.body.get("archived").and_then(|v| v.as_bool()) {
                next_meta.archived = archived;
            }
            if let Some(modified) = req.body.get("modified").and_then(|v| v.as_str()) {
                next_meta.modified = modified.to_string();
            }
            let next_body = req
                .body
                .get("body_html")
                .and_then(|v| v.as_str())
                .unwrap_or(&current.body_html)
                .to_string();
            match docs
                .update_if_match(
                    &next_meta,
                    &next_body,
                    "",
                    &expected_meta_ver,
                    &expected_html_ver,
                )
                .await
            {
                Ok(updated) => {
                    let etag = encode_doc_etag(&updated.meta_version, &updated.html_version);
                    HttpResponse::json(
                        200,
                        serde_json::json!({
                            "id": updated.meta.id,
                            "title": updated.meta.title,
                            "design": updated.meta.design,
                            "archived": updated.meta.archived,
                            "body_html": updated.body_html,
                        }),
                    )
                    .with_header("ETag", etag)
                }
                Err(err) => map_store_error(err),
            }
        }

        ("DELETE", ["documents", id]) => {
            let docs = BlobDocumentStore::new(store, "documents");
            let current = match docs.read(id).await {
                Ok(doc) => doc,
                Err(err) => return map_store_error(err),
            };
            let (meta_ver, html_ver) = if let Some(if_match) = header_ci(&req.headers, "If-Match") {
                let Some(pair) = decode_doc_etag(&if_match) else {
                    return HttpResponse::json(
                        412,
                        serde_json::json!({ "error": "stale_document" }),
                    );
                };
                pair
            } else {
                (current.meta_version, current.html_version)
            };
            match docs.delete_if_match(id, &meta_ver, &html_ver).await {
                Ok(()) => HttpResponse::no_content(),
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["documents", id, "chat"]) => {
            let docs = BlobDocumentStore::new(store, "documents");
            match docs.read_chat(id).await {
                Ok(chat) => HttpResponse::json(200, serde_json::to_value(chat.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("POST", ["documents", id, "chat"]) => {
            let role = req
                .body
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("user");
            if !matches!(role, "user" | "assistant") {
                return HttpResponse::json(
                    400,
                    serde_json::json!({ "error": "role must be user or assistant" }),
                );
            }
            let provider = req
                .body
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("openai");
            let acknowledged = req
                .body
                .get("acknowledge_shield_downgrade")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if role == "user" && is_local_only_provider(provider) {
                return HttpResponse::json(
                    400,
                    serde_json::json!({
                        "type": "error",
                        "code": "local_provider_unavailable_on_web",
                        "message": "Local model providers are unavailable in Papyrus Web.",
                    }),
                );
            }
            if role == "user" {
                let shield = BlobShieldChoicesStore::new(store.clone());
                match shield.load_all().await {
                    Ok(choices) => {
                        if let Some(choice) = choices.value.get(*id) {
                            if !acknowledged
                                && hosted_provider(provider)
                                && matches!(
                                    choice,
                                    CoreShieldChoice::ReplaceAll | CoreShieldChoice::KeepNames
                                )
                            {
                                return HttpResponse::json(
                                    409,
                                    serde_json::json!({
                                        "type": "error",
                                        "code": "privacy_shield_downgrade_required",
                                        "choice": choice,
                                        "message": "This conversation used Privacy Shield on desktop, which is unavailable in Papyrus Web. Acknowledge sending unshielded text to continue.",
                                    }),
                                );
                            }
                        }
                    }
                    Err(err) => return map_store_error(err),
                }
            }
            let message = req
                .body
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let now = req
                .body
                .get("timestamp")
                .and_then(|v| v.as_str())
                .unwrap_or("2026-12-01T20:00:00Z")
                .to_string();
            let mut extra = BTreeMap::new();
            if let Some(changed) = req.body.get("changed").and_then(|v| v.as_bool()) {
                extra.insert("changed".into(), serde_json::json!(changed));
            }
            let docs = BlobDocumentStore::new(store, "documents");
            let existing = match docs.read_chat(id).await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            let turn = CoreChatTurn {
                role: role.into(),
                text: message,
                timestamp: now,
                notice: None,
                extra,
            };
            match docs
                .append_chat_turns(id, existing.version.as_deref(), &[turn])
                .await
            {
                Ok(updated) => {
                    HttpResponse::json(200, serde_json::json!({ "turns": updated.value }))
                }
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["documents", id, "turns", "active"]) => {
            let turns = DurableTurnStore::new(store);
            match turns.get_active(id).await {
                Ok(active) => HttpResponse::json(200, serde_json::to_value(active.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["documents", id, "turns", turn_id]) => {
            let turns = DurableTurnStore::new(store);
            match turns.get_state(id, turn_id).await {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["documents", id, "turns", turn_id, "events"]) => {
            let cursor = query_param(query, "cursor")
                .and_then(|raw| raw.parse::<u64>().ok())
                .unwrap_or(0);
            let turns = DurableTurnStore::new(store);
            match turns.tail_events(id, turn_id, cursor).await {
                Ok(tail) => HttpResponse::json(200, serde_json::to_value(tail).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("POST", ["documents", id, "turns", turn_id, "stop"]) => {
            let now = req
                .body
                .get("timestamp")
                .and_then(|v| v.as_str())
                .unwrap_or("2026-12-01T20:00:00Z");
            let turns = DurableTurnStore::new(store);
            match turns.request_stop(id, turn_id, now).await {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("POST", ["documents", id, "turns", turn_id, "decision"]) => {
            let decision_id = req
                .body
                .get("decision_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let choice = req
                .body
                .get("choice")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if decision_id.is_empty() || choice.is_empty() {
                return HttpResponse::json(
                    400,
                    serde_json::json!({ "error": "decision_id and choice must not be empty" }),
                );
            }
            let now = req
                .body
                .get("timestamp")
                .and_then(|v| v.as_str())
                .unwrap_or("2026-12-01T20:00:00Z");
            let note = req
                .body
                .get("note")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let turns = DurableTurnStore::new(store);
            match turns
                .submit_decision(
                    id,
                    turn_id,
                    decision_id,
                    DecisionResolution {
                        choice: choice.to_string(),
                        note,
                        recorded_at: now.to_string(),
                    },
                    now,
                )
                .await
            {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => match err {
                    CoreStoreError::PreconditionFailed { current } => HttpResponse::json(
                        409,
                        serde_json::json!({ "error": "decision_conflict", "current": current }),
                    ),
                    other => map_store_error(other),
                },
            }
        }

        ("GET", ["preferences"]) => {
            let prefs = BlobUiPreferencesStore::new(store);
            match prefs.read_all().await {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("PUT", ["preferences"]) => {
            let Some(key) = req
                .body
                .get("key")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                return HttpResponse::json(
                    400,
                    serde_json::json!({ "error": "bad_request", "message": "key required" }),
                );
            };
            let val = req
                .body
                .get("value")
                .and_then(|v| if v.is_null() { None } else { v.as_str() })
                .map(str::to_string);
            let prefs = BlobUiPreferencesStore::new(store);
            let cur = match prefs.read_all().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            match prefs.set(cur.version.as_deref(), &key, val).await {
                Ok(updated) => {
                    HttpResponse::json(200, serde_json::to_value(updated.value).unwrap())
                }
                Err(err) => map_store_error(err),
            }
        }

        ("PUT", ["preferences", key]) => {
            let decoded_key = percent_decode(key);
            let val = req
                .body
                .get("value")
                .and_then(|v| if v.is_null() { None } else { v.as_str() })
                .map(str::to_string);
            let prefs = BlobUiPreferencesStore::new(store);
            let cur = match prefs.read_all().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            match prefs.set(cur.version.as_deref(), &decoded_key, val).await {
                Ok(updated) => {
                    HttpResponse::json(200, serde_json::to_value(updated.value).unwrap())
                }
                Err(err) => map_store_error(err),
            }
        }

        ("DELETE", ["preferences", key]) => {
            let decoded_key = percent_decode(key);
            let prefs = BlobUiPreferencesStore::new(store);
            let cur = match prefs.read_all().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            match prefs.set(cur.version.as_deref(), &decoded_key, None).await {
                Ok(updated) => {
                    HttpResponse::json(200, serde_json::to_value(updated.value).unwrap())
                }
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["tools"]) => {
            let tools = BlobToolSettingsStore::new(store);
            match tools.get().await {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("PUT", ["tools"]) => {
            let parsed: CoreToolSettings = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let tools = BlobToolSettingsStore::new(store);
            let cur = match tools.get().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            match tools.put_if_match(cur.version.as_deref(), &parsed).await {
                Ok(_) => HttpResponse::json(200, serde_json::to_value(parsed).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["folders"]) => {
            let folders = BlobFolderStore::new(store);
            match folders.read().await {
                Ok(snap) => HttpResponse::json(200, serde_json::to_value(snap.value).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("PUT", ["folders"]) => {
            let parsed: CoreFolderIndex = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let folders = BlobFolderStore::new(store);
            let cur = match folders.read().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            match folders
                .write_if_match(cur.version.as_deref(), &parsed)
                .await
            {
                Ok(_) => HttpResponse::json(200, serde_json::to_value(parsed).unwrap()),
                Err(err) => map_store_error(err),
            }
        }

        ("GET", ["search"]) => {
            let q = query_param(query, "q").unwrap_or_default();
            let docs = BlobDocumentStore::new(store, "documents");
            let list = match docs.list().await {
                Ok(v) => v,
                Err(err) => return map_store_error(err),
            };
            let mut index = LexicalIndex::new();
            let mut titles = BTreeMap::new();
            for meta in list {
                titles.insert(meta.id.clone(), meta.title.clone());
                if let Ok(full) = docs.read(&meta.id).await {
                    index.upsert(meta.id, format!("{} {}", meta.title, full.body_html));
                }
            }
            let hits: Vec<_> = index
                .search(&q, 20)
                .into_iter()
                .map(|(id, score)| {
                    serde_json::json!({
                        "id": id,
                        "title": titles.get(&id).cloned().unwrap_or_default(),
                        "score": score,
                    })
                })
                .collect();
            HttpResponse::json(200, serde_json::json!({ "results": hits }))
        }

        ("POST", ["verify"]) => {
            let html = req.body.get("html").and_then(|v| v.as_str()).unwrap_or("");
            let presented = verify_presented(html.as_bytes());
            let verdict = match presented.verdict {
                Verdict::Verified => "verified",
                Verdict::Tampered => "tampered",
                Verdict::BadSignature => "bad_signature",
                Verdict::Unsigned => "unsigned",
                Verdict::Malformed => "malformed",
            };
            HttpResponse::json(
                200,
                serde_json::json!({
                    "verdict": verdict,
                    "detail": presented.detail,
                }),
            )
        }

        ("POST", ["drops", "validate-return"]) => {
            #[derive(Deserialize)]
            struct ValidateReturnRequest {
                expected_mode: DropEditMode,
                open_policy: DropOpenPolicy,
                payload: DropReturnPayload,
            }
            let parsed: ValidateReturnRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "invalid_return_payload", "message": err.to_string() }),
                    )
                }
            };
            match validate_return_payload(
                parsed.expected_mode,
                &parsed.open_policy,
                &parsed.payload,
            ) {
                Ok(()) => HttpResponse::json(200, serde_json::json!({ "valid": true })),
                Err(err) => HttpResponse::json(
                    422,
                    serde_json::json!({ "error": "validation_failed", "message": err.to_string() }),
                ),
            }
        }

        ("GET", ["shield-choices"]) => {
            let shield = BlobShieldChoicesStore::new(store);
            match shield.load_all().await {
                Ok(choices) => {
                    HttpResponse::json(200, serde_json::to_value(choices.value).unwrap())
                }
                Err(err) => map_store_error(err),
            }
        }

        _ => HttpResponse::json(
            404,
            serde_json::json!({ "error": "route_not_found", "method": method, "path": path }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use papyrus_core::blob_store::MemoryBlobStore;

    /// CONFORMANCE: REQ-PAP-444 / UT-PAP-1145
    /// COUNTEREXAMPLE: `dispatch_http` returns `host_kind != "web"`, overwrites
    /// a document on stale `If-Match`, or allows an unacknowledged `replace_all`
    /// hosted chat request.
    #[test]
    fn ut_pap_1145_web_wasm_http_dispatch_routes_and_guards() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());

            // 1. Capabilities and node disclosure.
            let caps = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/capabilities".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(caps.status, 200);
            assert_eq!(caps.body["host_kind"], "web");
            assert_eq!(caps.body["secret_store"], "browser-subtle-crypto");
            assert_eq!(caps.body["local_models"]["available"], false);
            assert_eq!(caps.body["privacy_shield"]["available"], false);

            let node = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/node".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(node.status, 200);
            let root_cargo = std::fs::read_to_string(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml"),
            )
            .expect("read root Cargo.toml");
            let desktop_version = root_cargo
                .lines()
                .skip_while(|line| line.trim() != "[package]")
                .skip(1)
                .take_while(|line| !line.trim_start().starts_with('['))
                .find_map(|line| {
                    let (key, val) = line.split_once('=')?;
                    (key.trim() == "version").then(|| val.trim().trim_matches('"').to_string())
                })
                .expect("root Cargo.toml [package].version");
            assert_eq!(node.body["version"], desktop_version);
            assert!(node.body["trust_boundary_notice"]
                .as_str()
                .unwrap()
                .contains("app.papyrusapp.net"));

            // 2. Document CRUD + If-Match 412 + lexical search.
            let created = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "id": "doc-web-1",
                        "title": "Browser Architecture",
                        "body_html": "<p>OPFS WebAssembly Worker</p>"
                    }),
                },
            )
            .await;
            assert_eq!(created.status, 201);
            let etag1 = created.headers.get("ETag").unwrap().clone();

            let stale_put = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "PUT".into(),
                    path: "/api/documents/doc-web-1".into(),
                    headers: BTreeMap::from([("If-Match".into(), "\"dead::beef\"".into())]),
                    body: serde_json::json!({ "title": "Stale" }),
                },
            )
            .await;
            assert_eq!(stale_put.status, 412);

            let ok_put = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "PUT".into(),
                    path: "/api/documents/doc-web-1".into(),
                    headers: BTreeMap::from([("If-Match".into(), etag1.clone())]),
                    body: serde_json::json!({ "title": "Updated Title", "body_html": "<p>WebAssembly Search</p>" }),
                },
            )
            .await;
            assert_eq!(ok_put.status, 200);
            assert_ne!(ok_put.headers.get("ETag").unwrap(), &etag1);

            let search = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/search?q=WebAssembly".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(search.status, 200);
            assert_eq!(search.body["results"][0]["id"], "doc-web-1");

            // 3. Privacy Shield downgrade refusal and acknowledgement on Web host.
            let shield = BlobShieldChoicesStore::new(store.clone());
            shield
                .set_document_choice(None, "doc-web-1", Some(CoreShieldChoice::ReplaceAll))
                .await
                .unwrap();
            let blocked_chat = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents/doc-web-1/chat".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "provider": "openai", "message": "Hello" }),
                },
            )
            .await;
            assert_eq!(blocked_chat.status, 409);
            assert_eq!(
                blocked_chat.body["code"],
                "privacy_shield_downgrade_required"
            );

            let ack_chat = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents/doc-web-1/chat".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "provider": "openai",
                        "message": "Hello",
                        "acknowledge_shield_downgrade": true
                    }),
                },
            )
            .await;
            assert_eq!(ack_chat.status, 200);

            let assistant_chat = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents/doc-web-1/chat".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "role": "assistant",
                        "message": "Updated draft.",
                        "changed": true
                    }),
                },
            )
            .await;
            assert_eq!(assistant_chat.status, 200);
            assert_eq!(assistant_chat.body["turns"].as_array().unwrap().len(), 2);
            assert_eq!(assistant_chat.body["turns"][1]["role"], "assistant");
            assert_eq!(assistant_chat.body["turns"][1]["changed"], true);

            // 4. Durable turn endpoints over HTTP dispatch.
            let turns = DurableTurnStore::new(store.clone());
            turns
                .start_turn(
                    "doc-web-1",
                    "t-1",
                    "openai",
                    "gpt-5",
                    "Polish",
                    4,
                    "2026-12-01T20:00:00Z",
                )
                .await
                .unwrap();
            let ev = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/documents/doc-web-1/turns/t-1/events?cursor=0".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(ev.status, 200);
            assert_eq!(ev.body["next_cursor"], 1);

            let stop = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents/doc-web-1/turns/t-1/stop".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(stop.status, 200);
            assert_eq!(stop.body["stop_requested"], true);

            // 5. Proof verification route.
            let verify = dispatch_http(
                store,
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/verify".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "html": "<p>unsigned</p>" }),
                },
            )
            .await;
            assert_eq!(verify.status, 200);
            assert_eq!(verify.body["verdict"], "unsigned");
        });
    }

    // CONFORMANCE: REQ-PAP-447 / UT-PAP-1155
    // COUNTEREXAMPLE: /api/preferences/{key} fails to percent-decode `%3A` and
    // stores or leaves `papyrus-workspace%3Afp-1` instead of `papyrus-workspace:fp-1`.
    #[test]
    fn preferences_percent_decodes_colon_keys() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
            let put_res = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "PUT".into(),
                    path: "/api/preferences/papyrus-workspace%3Afp-1".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "value": "{\"version\":1}" }),
                },
            )
            .await;
            assert_eq!(put_res.status, 200);
            assert_eq!(put_res.body["papyrus-workspace:fp-1"], "{\"version\":1}");
            assert!(put_res.body.get("papyrus-workspace%3Afp-1").is_none());

            let get_res = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/preferences".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(get_res.status, 200);
            assert_eq!(get_res.body["papyrus-workspace:fp-1"], "{\"version\":1}");
            assert!(get_res.body.get("papyrus-workspace%3Afp-1").is_none());

            let del_res = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "DELETE".into(),
                    path: "/api/preferences/papyrus-workspace%3Afp-1".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(del_res.status, 200);
            assert!(del_res.body.get("papyrus-workspace:fp-1").is_none());

            let body_put = dispatch_http(
                store,
                HttpRequest {
                    method: "PUT".into(),
                    path: "/api/preferences".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "key": "papyrus-workspace:fp-2", "value": "v2" }),
                },
            )
            .await;
            assert_eq!(body_put.status, 200);
            assert_eq!(body_put.body["papyrus-workspace:fp-2"], "v2");
        });
    }

    #[test]
    fn ut_pap_1178_wasm_drop_validation() {
        // CONFORMANCE: REQ-PAP-452 / UT-PAP-1178
        // COUNTEREXAMPLE: `/api/drops/validate-return` admits an unknown `ai_chat`
        // field or a write to a locked slice in `fill_open_parts` mode.
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
            let ok = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/validate-return".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "expected_mode": "fill_open_parts",
                        "open_policy": {
                            "default_all_slices": false,
                            "slices": ["patient_name"],
                            "text_anchors": ["0123456789abcdef"]
                        },
                        "payload": {
                            "schema": 1,
                            "drop_id": "DropVectorId0000000001",
                            "edit_mode": "fill_open_parts",
                            "state": { "patient_name": "Jane" },
                            "deleted": [],
                            "text": { "0123456789abcdef": "None" },
                            "body_html": null,
                            "note": "Ready",
                            "returned_at": "2026-12-04T20:00:00Z"
                        }
                    }),
                },
            )
            .await;
            assert_eq!(ok.status, 200);
            assert_eq!(ok.body["valid"], true);

            let locked = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/validate-return".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "expected_mode": "fill_open_parts",
                        "open_policy": {
                            "default_all_slices": false,
                            "slices": ["patient_name"],
                            "text_anchors": []
                        },
                        "payload": {
                            "schema": 1,
                            "drop_id": "DropVectorId0000000001",
                            "edit_mode": "fill_open_parts",
                            "state": { "locked_terms": "tamper" },
                            "deleted": [],
                            "text": {},
                            "body_html": null,
                            "note": null,
                            "returned_at": "2026-12-04T20:00:00Z"
                        }
                    }),
                },
            )
            .await;
            assert_eq!(locked.status, 422);

            let chat_leak = dispatch_http(
                store,
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/validate-return".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "expected_mode": "fill_open_parts",
                        "open_policy": {
                            "default_all_slices": true,
                            "slices": [],
                            "text_anchors": []
                        },
                        "payload": {
                            "schema": 1,
                            "drop_id": "DropVectorId0000000001",
                            "edit_mode": "fill_open_parts",
                            "state": {},
                            "deleted": [],
                            "text": {},
                            "body_html": null,
                            "note": null,
                            "returned_at": "2026-12-04T20:00:00Z",
                            "ai_chat": ["should be rejected"]
                        }
                    }),
                },
            )
            .await;
            assert_eq!(chat_leak.status, 400);
        });
    }

    /// CONFORMANCE: REQ-PAP-447 / UT-PAP-1145
    /// COUNTEREXAMPLE: `GET /api/shield-choices` omits stored Privacy Shield
    /// choices or `POST /api/documents/{id}/chat` allows `"local"` / `"llama"` /
    /// `"llamacpp"` / `"mistralrs"` to bypass Privacy Shield downgrade confirmation.
    #[test]
    fn ut_pap_1145_web_shield_choices_and_no_local_provider_bypass() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
            let docs = BlobDocumentStore::new(store.clone(), "documents");
            docs.create(
                &BlobDocumentMeta {
                    id: "doc-s1".into(),
                    node: "web".into(),
                    title: "Shielded Spec".into(),
                    design: "plain".into(),
                    created: "2026-12-05T10:00:00Z".into(),
                    modified: "2026-12-05T10:00:00Z".into(),
                    archived: false,
                    immutable: false,
                    extra: BTreeMap::new(),
                },
                "<p>Secret notes</p>",
                "",
            )
            .await
            .unwrap();
            let shield = BlobShieldChoicesStore::new(store.clone());
            shield
                .set_document_choice(None, "doc-s1", Some(CoreShieldChoice::ReplaceAll))
                .await
                .unwrap();

            let listed = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "GET".into(),
                    path: "/api/shield-choices".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(listed.status, 200);
            assert_eq!(listed.body["doc-s1"], "replace_all");

            for local_provider in ["local", "llama", "llamacpp", "mistralrs"] {
                let res = dispatch_http(
                    store.clone(),
                    HttpRequest {
                        method: "POST".into(),
                        path: "/api/documents/doc-s1/chat".into(),
                        headers: BTreeMap::new(),
                        body: serde_json::json!({
                            "provider": local_provider,
                            "message": "Read secret"
                        }),
                    },
                )
                .await;
                assert_eq!(
                    res.status, 400,
                    "provider {local_provider} must be rejected on Web"
                );
                assert_eq!(res.body["code"], "local_provider_unavailable_on_web");
            }
        });
    }

    /// CONFORMANCE: REQ-PAP-444 / UT-PAP-1145
    /// COUNTEREXAMPLE: `mint_id_with` returns zeroed IDs on RNG failure instead of `Err`,
    /// `decode_host_output_len` wraps `4 + u32::MAX`, or `dealloc(null, 16)` triggers UB.
    #[test]
    fn ut_pap_1145_mint_id_and_ffi_bounds_fail_closed() {
        let failed = mint_id_with::<&'static str>("web", |_| Err("host_random_fill_failed"));
        assert_eq!(failed, Err("host_random_fill_failed"));
        let minted = mint_id_with::<()>("web", |buf| {
            buf.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            Ok(())
        })
        .unwrap();
        assert_eq!(minted, "web-0102030405060708");

        assert!(decode_host_output_len(u32::MAX.to_le_bytes()).is_err());
        assert!(decode_host_output_len((i32::MAX as u32).to_le_bytes()).is_err());
        assert_eq!(decode_host_output_len(42u32.to_le_bytes()).unwrap(), 42);

        unsafe {
            dealloc(std::ptr::null_mut(), 0);
            dealloc(std::ptr::null_mut(), 16);
        }
    }
}
