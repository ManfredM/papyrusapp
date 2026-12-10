//! Papyrus Web Core Worker WebAssembly module (`crates/papyrus-web-wasm`,
//! REQ-PAP-444, DET-PAP-463). Compiles cleanly to `wasm32-unknown-unknown`
//! without `wasm-bindgen` using linear-memory RPC + synchronous OPFS host imports.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use papyrus_core::blob_store::{BlobError, BlobStore};
#[cfg(target_arch = "wasm32")]
use papyrus_core::blob_store::{
    HostBlobRequest, HostBlobResponse, HostBlobStore, HostBlobTransport,
};
use papyrus_core::capabilities::{CapabilityManifest, PlatformKind};
use papyrus_core::drops::{
    open_return_payload_v2, return_public_key_v2, seal_return_payload_v2, validate_return_payload,
    DropEditMode, DropOpenPolicy, DropReturnPayload, SealedReturnEnvelope, DROP_OUTBOUND_SCHEMA_V2,
    DROP_RETURN_ENCAPS_SEED_BYTES, DROP_RETURN_PK_V2_BYTES, DROP_RETURN_SEED_V2_BYTES,
    DROP_RETURN_SUITE_XWING_V1,
};
use papyrus_core::pairing::{
    decode_b64u_exact, encapsulate_requester_key, generate_requester_keypair, open_pairing_v2,
    seal_pairing_v2_with_encapsulation, HybridEncapsulation, ENCAPS_SEED_BYTES,
    HYBRID_SHARED_SECRET_BYTES, PAIRING_ENVELOPE_V2, PAIRING_IV_BYTES, PAIRING_SUITE_XWING_V1,
    REQUESTER_SEED_BYTES,
};
use papyrus_core::search::LexicalIndex;
use papyrus_core::stores::{
    BlobDocumentMeta, BlobDocumentStore, BlobFolderStore, BlobProfileStore, BlobShieldChoicesStore,
    BlobToolSettingsStore, BlobUiPreferencesStore, CoreChatTurn, CoreFolderIndex, CoreShieldChoice,
    CoreStoreError, CoreToolSettings,
};
use papyrus_core::turns::{DecisionResolution, DurableTurnStore};
use papyrus_core::vault_crypto::{
    derive_recovery_access_public_key_v2, sign_recovery_device_v2, sign_vault_restore_v2,
    VAULT_RECOVERY_ALG_V2,
};
use papyrus_proof::proof::{verify_presented, Verdict};
use papyrus_proof::{
    hex_encode, ml_dsa_65_signing_key_from_seed, ml_dsa_65_verifying_key_bytes_for,
    sign_ml_dsa_65_with_key,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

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
            if let Some(comment_ref) = req.body.get("comment_reference").filter(|v| v.is_object()) {
                extra.insert("comment_reference".into(), comment_ref.clone());
            }
            if let Some(mentions) = req.body.get("mentions").filter(|v| v.is_array()) {
                extra.insert("mentions".into(), mentions.clone());
            }
            if let Some(skills) = req.body.get("skills").filter(|v| v.is_array()) {
                extra.insert("skills".into(), skills.clone());
            }
            if let Some(skill) = req
                .body
                .get("skill")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                extra.insert("skill".into(), serde_json::json!(skill));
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
            let entry = presented.entry.as_ref();
            HttpResponse::json(
                200,
                serde_json::json!({
                    "verdict": verdict,
                    "detail": presented.detail,
                    "proof_schema": entry.map(|e| e.proof_schema()),
                    "proof_algorithm": entry.map(|e| e.proof_algorithm()),
                    "proof_strength": entry.map(|e| e.proof_strength()),
                    "pq_fingerprint": entry.and_then(|e| e.pq_fingerprint()),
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

        ("POST", ["drops", "return", "v2", "keygen"]) => {
            let mut seed = Zeroizing::new([0u8; DROP_RETURN_SEED_V2_BYTES]);
            if let Err(err) = getrandom::fill(&mut *seed) {
                return HttpResponse::json(
                    500,
                    serde_json::json!({ "error": format!("rng_failed: {err}") }),
                );
            }
            let pk = return_public_key_v2(&seed);
            HttpResponse::json(
                200,
                serde_json::json!({
                    "schema": DROP_OUTBOUND_SCHEMA_V2,
                    "suite": DROP_RETURN_SUITE_XWING_V1,
                    "sender_return_pub_b64url": URL_SAFE_NO_PAD.encode(pk),
                    "sender_return_seed_b64url": URL_SAFE_NO_PAD.encode(&*seed),
                }),
            )
        }

        ("POST", ["drops", "return", "v2", "seal"]) => {
            #[derive(Deserialize)]
            struct SealDropReturnRequest {
                drop_id: String,
                sender_return_pub_b64url: String,
                payload: DropReturnPayload,
                #[serde(default)]
                encaps_seed_b64url: Option<String>,
                #[serde(default)]
                nonce_b64url: Option<String>,
            }
            let parsed: SealDropReturnRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "invalid_seal_request", "message": err.to_string() }),
                    )
                }
            };
            let sender_pub = match decode_b64u_exact::<DROP_RETURN_PK_V2_BYTES>(
                &parsed.sender_return_pub_b64url,
                "sender_return_pub_b64url",
            ) {
                Ok(pk) => pk,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let encaps_seed = match parsed.encaps_seed_b64url {
                Some(raw) => match decode_b64u_exact::<DROP_RETURN_ENCAPS_SEED_BYTES>(
                    &raw,
                    "encaps_seed_b64url",
                ) {
                    Ok(s) => Zeroizing::new(s),
                    Err(err) => {
                        return HttpResponse::json(
                            400,
                            serde_json::json!({ "error": err.to_string() }),
                        )
                    }
                },
                None => {
                    let mut s = Zeroizing::new([0u8; DROP_RETURN_ENCAPS_SEED_BYTES]);
                    if let Err(err) = getrandom::fill(&mut *s) {
                        return HttpResponse::json(
                            500,
                            serde_json::json!({ "error": format!("rng_failed: {err}") }),
                        );
                    }
                    s
                }
            };
            let nonce = match parsed.nonce_b64url {
                Some(raw) => match decode_b64u_exact::<12>(&raw, "nonce_b64url") {
                    Ok(n) => n,
                    Err(err) => {
                        return HttpResponse::json(
                            400,
                            serde_json::json!({ "error": err.to_string() }),
                        )
                    }
                },
                None => {
                    let mut n = [0u8; 12];
                    if let Err(err) = getrandom::fill(&mut n) {
                        return HttpResponse::json(
                            500,
                            serde_json::json!({ "error": format!("rng_failed: {err}") }),
                        );
                    }
                    n
                }
            };
            match seal_return_payload_v2(
                &parsed.drop_id,
                &sender_pub,
                &encaps_seed,
                &nonce,
                &parsed.payload,
            ) {
                Ok(envelope) => HttpResponse::json(200, serde_json::to_value(envelope).unwrap()),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["drops", "return", "v2", "open"]) => {
            #[derive(Deserialize)]
            struct OpenDropReturnRequest {
                drop_id: String,
                sender_return_seed_b64url: String,
                envelope: SealedReturnEnvelope,
            }
            let parsed: OpenDropReturnRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "invalid_open_request", "message": err.to_string() }),
                    )
                }
            };
            let sender_seed = match decode_b64u_exact::<DROP_RETURN_SEED_V2_BYTES>(
                &parsed.sender_return_seed_b64url,
                "sender_return_seed_b64url",
            ) {
                Ok(s) => Zeroizing::new(s),
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            match open_return_payload_v2(&parsed.drop_id, &sender_seed, &parsed.envelope) {
                Ok(payload) => HttpResponse::json(200, serde_json::to_value(payload).unwrap()),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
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

        ("POST", ["vault", "pairing", "v2", "keygen"]) => {
            let mut seed = Zeroizing::new([0u8; REQUESTER_SEED_BYTES]);
            if let Err(err) = getrandom::fill(&mut *seed) {
                return HttpResponse::json(
                    500,
                    serde_json::json!({ "error": format!("rng_failed: {err}") }),
                );
            }
            match generate_requester_keypair(*seed) {
                Ok((public_key, stored_seed)) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "v": PAIRING_ENVELOPE_V2,
                        "suite": PAIRING_SUITE_XWING_V1,
                        "public_key": public_key,
                        "secret_seed": URL_SAFE_NO_PAD.encode(&*stored_seed),
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["vault", "pairing", "v2", "encapsulate"]) => {
            #[derive(Deserialize)]
            struct EncapsulateRequest {
                requester_public_key: String,
            }
            let parsed: EncapsulateRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let mut seed = Zeroizing::new([0u8; ENCAPS_SEED_BYTES]);
            if let Err(err) = getrandom::fill(&mut *seed) {
                return HttpResponse::json(
                    500,
                    serde_json::json!({ "error": format!("rng_failed: {err}") }),
                );
            }
            match encapsulate_requester_key(&parsed.requester_public_key, *seed) {
                Ok(encap) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "v": PAIRING_ENVELOPE_V2,
                        "suite": PAIRING_SUITE_XWING_V1,
                        "approver_public_key": encap.approver_public_key_b64u,
                        "epk": encap.epk_b64u,
                        "kem_ct": encap.kem_ct_b64u,
                        "shared_secret": URL_SAFE_NO_PAD.encode(&*encap.shared_secret),
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["vault", "pairing", "v2", "seal"]) => {
            #[derive(Deserialize)]
            struct SealRequest {
                pair_id: String,
                short_code: String,
                requester_public_key: String,
                payload_b64: String,
                #[serde(default)]
                approver_public_key: Option<String>,
                #[serde(default)]
                epk: Option<String>,
                #[serde(default)]
                kem_ct: Option<String>,
                #[serde(default)]
                shared_secret: Option<String>,
            }
            let parsed: SealRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let payload = match STANDARD.decode(parsed.payload_b64.trim()) {
                Ok(bytes) => Zeroizing::new(bytes),
                Err(_) => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "payload_b64 must be standard base64" }),
                    )
                }
            };
            let encap = match (
                parsed.approver_public_key,
                parsed.epk,
                parsed.kem_ct,
                parsed.shared_secret,
            ) {
                (Some(app_pk), Some(epk), Some(kem_ct), Some(ss_b64u)) => {
                    let ss_bytes = match decode_b64u_exact::<HYBRID_SHARED_SECRET_BYTES>(
                        &ss_b64u,
                        "shared_secret",
                    ) {
                        Ok(b) => Zeroizing::new(b),
                        Err(err) => {
                            return HttpResponse::json(
                                400,
                                serde_json::json!({ "error": err.to_string() }),
                            )
                        }
                    };
                    HybridEncapsulation {
                        approver_public_key_b64u: app_pk,
                        epk_b64u: epk,
                        kem_ct_b64u: kem_ct,
                        shared_secret: ss_bytes,
                    }
                }
                (None, None, None, None) => {
                    let mut seed = Zeroizing::new([0u8; ENCAPS_SEED_BYTES]);
                    if let Err(err) = getrandom::fill(&mut *seed) {
                        return HttpResponse::json(
                            500,
                            serde_json::json!({ "error": format!("rng_failed: {err}") }),
                        );
                    }
                    match encapsulate_requester_key(&parsed.requester_public_key, *seed) {
                        Ok(v) => v,
                        Err(err) => {
                            return HttpResponse::json(
                                400,
                                serde_json::json!({ "error": err.to_string() }),
                            )
                        }
                    }
                }
                _ => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "incomplete encapsulation parameters" }),
                    )
                }
            };
            let mut iv = [0u8; PAIRING_IV_BYTES];
            if let Err(err) = getrandom::fill(&mut iv) {
                return HttpResponse::json(
                    500,
                    serde_json::json!({ "error": format!("rng_failed: {err}") }),
                );
            }
            match seal_pairing_v2_with_encapsulation(
                &encap,
                &parsed.pair_id,
                &parsed.short_code,
                &parsed.requester_public_key,
                &payload,
                iv,
            ) {
                Ok(envelope) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "approver_public_key": encap.approver_public_key_b64u,
                        "envelope": envelope,
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["vault", "pairing", "v2", "open"]) => {
            #[derive(Deserialize)]
            struct OpenRequest {
                pair_id: String,
                short_code: String,
                secret_seed: String,
                approver_public_key: String,
                envelope: String,
            }
            let parsed: OpenRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let seed =
                match decode_b64u_exact::<REQUESTER_SEED_BYTES>(&parsed.secret_seed, "secret_seed")
                {
                    Ok(b) => Zeroizing::new(b),
                    Err(err) => {
                        return HttpResponse::json(
                            400,
                            serde_json::json!({ "error": err.to_string() }),
                        )
                    }
                };
            match open_pairing_v2(
                &seed,
                &parsed.pair_id,
                &parsed.short_code,
                &parsed.approver_public_key,
                &parsed.envelope,
            ) {
                Ok(plain) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "payload_b64": STANDARD.encode(&*plain),
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["vault", "recovery", "v2", "access-key"]) => {
            #[derive(Deserialize)]
            struct AccessKeyRequest {
                recovery_secret_b64url: String,
            }
            let parsed: AccessKeyRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let secret = match decode_b64u_exact::<32>(
                &parsed.recovery_secret_b64url,
                "recovery_secret_b64url",
            ) {
                Ok(b) => Zeroizing::new(b),
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            HttpResponse::json(
                200,
                serde_json::json!({
                    "alg": VAULT_RECOVERY_ALG_V2,
                    "access_public_key": derive_recovery_access_public_key_v2(&secret),
                }),
            )
        }

        ("POST", ["vault", "recovery", "v2", "sign-restore"]) => {
            #[derive(Deserialize)]
            struct SignRestoreRequest {
                recovery_secret_b64url: String,
                account_id: String,
                nonce: String,
            }
            let parsed: SignRestoreRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let secret = match decode_b64u_exact::<32>(
                &parsed.recovery_secret_b64url,
                "recovery_secret_b64url",
            ) {
                Ok(b) => Zeroizing::new(b),
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            match sign_vault_restore_v2(&secret, &parsed.account_id, &parsed.nonce) {
                Ok((signature, pq_signature)) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "alg": VAULT_RECOVERY_ALG_V2,
                        "signature": signature,
                        "pq_signature": pq_signature,
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["vault", "recovery", "v2", "sign-device"]) => {
            #[derive(Deserialize)]
            struct SignDeviceRequest {
                recovery_secret_b64url: String,
                origin: String,
                account_id: String,
                nonce: String,
            }
            let parsed: SignDeviceRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let secret = match decode_b64u_exact::<32>(
                &parsed.recovery_secret_b64url,
                "recovery_secret_b64url",
            ) {
                Ok(b) => Zeroizing::new(b),
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            match sign_recovery_device_v2(
                &secret,
                &parsed.origin,
                &parsed.account_id,
                &parsed.nonce,
            ) {
                Ok((signature, pq_signature)) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "alg": VAULT_RECOVERY_ALG_V2,
                        "signature": signature,
                        "pq_signature": pq_signature,
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            }
        }

        ("POST", ["pqc", "ml-dsa-65", "sign"]) => {
            #[derive(Deserialize)]
            struct MlDsaSignRequest {
                seed_b64url: String,
                message_b64url: String,
                context_b64url: String,
            }
            let parsed: MlDsaSignRequest = match serde_json::from_value(req.body) {
                Ok(v) => v,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let seed = match decode_b64u_exact::<32>(&parsed.seed_b64url, "seed_b64url") {
                Ok(b) => Zeroizing::new(b),
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let msg = match URL_SAFE_NO_PAD.decode(&parsed.message_b64url) {
                Ok(b) => b,
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let ctx = match URL_SAFE_NO_PAD.decode(&parsed.context_b64url) {
                Ok(b) if b.len() <= 255 => b,
                Ok(_) => {
                    return HttpResponse::json(
                        400,
                        serde_json::json!({ "error": "context exceeds 255 bytes" }),
                    )
                }
                Err(err) => {
                    return HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
            };
            let sk = ml_dsa_65_signing_key_from_seed(&seed);
            let pk = ml_dsa_65_verifying_key_bytes_for(&sk);
            match sign_ml_dsa_65_with_key(&sk, &msg, &ctx) {
                Ok(sig) => HttpResponse::json(
                    200,
                    serde_json::json!({
                        "alg": VAULT_RECOVERY_ALG_V2,
                        "public_key_b64url": URL_SAFE_NO_PAD.encode(&pk),
                        "public_key_hex": hex_encode(&pk),
                        "signature_b64url": URL_SAFE_NO_PAD.encode(&sig),
                        "signature_hex": hex_encode(&sig),
                    }),
                ),
                Err(err) => {
                    HttpResponse::json(400, serde_json::json!({ "error": err.to_string() }))
                }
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

    /// CONFORMANCE: REQ-PAP-447 / UT-PAP-1213
    /// COUNTEREXAMPLE: `POST /api/documents/{id}/chat` drops inline-comment
    /// `comment_reference`, `mentions`, `skills`, or `skill` metadata before persistence.
    #[test]
    fn ut_pap_1213_chat_preserves_inline_comment_metadata() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
            let created = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/documents".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "title": "Web comment parity" }),
                },
            )
            .await;
            assert_eq!(created.status, 201);
            let doc_id = created.body["id"].as_str().unwrap().to_string();

            let posted = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: format!("/api/documents/{doc_id}/chat"),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "role": "user",
                        "provider": "openai",
                        "message": "/ste Tighten @Brief",
                        "timestamp": "2026-12-10T05:35:00Z",
                        "comment_reference": { "quote": "Old text", "anchor": "a1b2c3d4e5f60708", "tag": "p" },
                        "mentions": [{ "id": "doc-2", "title": "Brief", "kind": "document" }],
                        "skills": [{ "plugin_name": "ste-plugin", "skill_name": "ste", "command": "/ste" }],
                        "skill": "ste"
                    }),
                },
            )
            .await;
            assert_eq!(posted.status, 200);
            let turn = &posted.body["turns"][0];
            assert_eq!(turn["comment_reference"]["anchor"], "a1b2c3d4e5f60708");
            assert_eq!(turn["mentions"][0]["id"], "doc-2");
            assert_eq!(turn["skills"][0]["command"], "/ste");
            assert_eq!(turn["skill"], "ste");

            let fetched = dispatch_http(
                store,
                HttpRequest {
                    method: "GET".into(),
                    path: format!("/api/documents/{doc_id}/chat"),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(fetched.status, 200);
            assert_eq!(fetched.body[0], *turn);
        });
    }

    /// CONFORMANCE: REQ-PAP-446 / UT-PAP-1215
    /// COUNTEREXAMPLE: `/api/vault/pairing/v2/{keygen,encapsulate,seal,open}` fails
    /// round-trip across 1-step or 2-step flows or accepts a tampered `kem_ct` or wrong AAD.
    #[test]
    fn ut_pap_1215_wasm_pairing_v2_routes_round_trip_and_reject_tamper() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());

            let keygen = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/keygen".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(keygen.status, 200);
            assert_eq!(keygen.body["v"], 2);
            assert_eq!(keygen.body["suite"], PAIRING_SUITE_XWING_V1);
            let req_pub = keygen.body["public_key"].as_str().unwrap().to_string();
            let secret_seed = keygen.body["secret_seed"].as_str().unwrap().to_string();

            // 1. Direct 1-step seal + open
            let payload_b64 = STANDARD.encode(br#"{"vaultMasterKeyB64":"TEST","providerKeys":{}}"#);
            let sealed_1step = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/seal".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wasm-1",
                        "short_code": "ABCD-EFGH",
                        "requester_public_key": req_pub,
                        "payload_b64": payload_b64,
                    }),
                },
            )
            .await;
            assert_eq!(sealed_1step.status, 200);
            let app_pk_1 = sealed_1step.body["approver_public_key"].as_str().unwrap();
            let env_1 = sealed_1step.body["envelope"].as_str().unwrap();

            let opened_1step = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wasm-1",
                        "short_code": "ABCD-EFGH",
                        "secret_seed": secret_seed,
                        "approver_public_key": app_pk_1,
                        "envelope": env_1,
                    }),
                },
            )
            .await;
            assert_eq!(opened_1step.status, 200);
            assert_eq!(opened_1step.body["payload_b64"], payload_b64);

            // 2. 2-step SAS encapsulate -> seal -> open
            let encap = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/encapsulate".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "requester_public_key": req_pub }),
                },
            )
            .await;
            assert_eq!(encap.status, 200);
            let app_pk_2 = encap.body["approver_public_key"].as_str().unwrap();

            let sealed_2step = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/seal".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wasm-2",
                        "short_code": "WXYZ-2345",
                        "requester_public_key": req_pub,
                        "payload_b64": payload_b64,
                        "approver_public_key": app_pk_2,
                        "epk": encap.body["epk"],
                        "kem_ct": encap.body["kem_ct"],
                        "shared_secret": encap.body["shared_secret"],
                    }),
                },
            )
            .await;
            assert_eq!(sealed_2step.status, 200);
            assert_eq!(sealed_2step.body["approver_public_key"], app_pk_2);

            let env_2 = sealed_2step.body["envelope"].as_str().unwrap();
            let opened_2step = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wasm-2",
                        "short_code": "WXYZ-2345",
                        "secret_seed": secret_seed,
                        "approver_public_key": app_pk_2,
                        "envelope": env_2,
                    }),
                },
            )
            .await;
            assert_eq!(opened_2step.status, 200);
            assert_eq!(opened_2step.body["payload_b64"], payload_b64);

            // Counterexample: wrong pair_id or tampered kem_ct rejected (400)
            let bad_aad = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wrong",
                        "short_code": "WXYZ-2345",
                        "secret_seed": secret_seed,
                        "approver_public_key": app_pk_2,
                        "envelope": env_2,
                    }),
                },
            )
            .await;
            assert_eq!(bad_aad.status, 400);

            let mut env_obj: serde_json::Value = serde_json::from_str(env_2).unwrap();
            let mut kem_ct_bytes = URL_SAFE_NO_PAD
                .decode(env_obj["kem_ct"].as_str().unwrap())
                .unwrap();
            kem_ct_bytes[0] ^= 0x80;
            env_obj["kem_ct"] = serde_json::json!(URL_SAFE_NO_PAD.encode(kem_ct_bytes));
            let bad_kem = dispatch_http(
                store,
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/pairing/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "pair_id": "pair-wasm-2",
                        "short_code": "WXYZ-2345",
                        "secret_seed": secret_seed,
                        "approver_public_key": app_pk_2,
                        "envelope": serde_json::to_string(&env_obj).unwrap(),
                    }),
                },
            )
            .await;
            assert_eq!(bad_kem.status, 400);
        });
    }

    /// CONFORMANCE: REQ-PAP-452 / UT-PAP-1216
    /// COUNTEREXAMPLE: `/api/drops/return/v2/{keygen,seal,open}` fails round-trip or accepts a
    /// tampered `kem_ct`, downgraded `v: 1` envelope, or mismatched `drop_id`.
    #[test]
    fn ut_pap_1216_wasm_drop_return_v2_routes_and_rejections() {
        futures::executor::block_on(async {
            let store: Arc<dyn BlobStore> = Arc::new(MemoryBlobStore::new());
            let keygen = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/keygen".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::Value::Null,
                },
            )
            .await;
            assert_eq!(keygen.status, 200);
            assert_eq!(keygen.body["schema"], 2);
            assert_eq!(keygen.body["suite"], DROP_RETURN_SUITE_XWING_V1);
            let pub_b64 = keygen.body["sender_return_pub_b64url"].as_str().unwrap();
            let seed_b64 = keygen.body["sender_return_seed_b64url"].as_str().unwrap();

            let payload = serde_json::json!({
                "schema": 1,
                "drop_id": "DropWasmV2000000000001",
                "edit_mode": "fill_open_parts",
                "state": { "patient": "Safari Guest" },
                "deleted": [],
                "text": {},
                "body_html": null,
                "note": "WASM sealed",
                "returned_at": "2026-12-10T09:00:00Z"
            });
            let sealed = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/seal".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "drop_id": "DropWasmV2000000000001",
                        "sender_return_pub_b64url": pub_b64,
                        "payload": payload,
                    }),
                },
            )
            .await;
            assert_eq!(sealed.status, 200);
            assert_eq!(sealed.body["v"], 2);
            assert_eq!(sealed.body["suite"], DROP_RETURN_SUITE_XWING_V1);

            let opened = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "drop_id": "DropWasmV2000000000001",
                        "sender_return_seed_b64url": seed_b64,
                        "envelope": sealed.body,
                    }),
                },
            )
            .await;
            assert_eq!(opened.status, 200);
            assert_eq!(opened.body["state"]["patient"], "Safari Guest");

            // Counterexamples: wrong drop_id, v: 1 downgrade, tampered kem_ct rejected (400)
            let wrong_id = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "drop_id": "DropWrongId00000000009",
                        "sender_return_seed_b64url": seed_b64,
                        "envelope": sealed.body,
                    }),
                },
            )
            .await;
            assert_eq!(wrong_id.status, 400);

            let mut downgraded = sealed.body.clone();
            downgraded["v"] = serde_json::json!(1);
            let bad_downgrade = dispatch_http(
                store.clone(),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "drop_id": "DropWasmV2000000000001",
                        "sender_return_seed_b64url": seed_b64,
                        "envelope": downgraded,
                    }),
                },
            )
            .await;
            assert_eq!(bad_downgrade.status, 400);

            let mut tampered = sealed.body.clone();
            let mut kem_raw = URL_SAFE_NO_PAD
                .decode(tampered["kem_ct"].as_str().unwrap())
                .unwrap();
            kem_raw[0] ^= 0xff;
            tampered["kem_ct"] = serde_json::json!(URL_SAFE_NO_PAD.encode(kem_raw));
            let bad_kem = dispatch_http(
                store,
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/drops/return/v2/open".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "drop_id": "DropWasmV2000000000001",
                        "sender_return_seed_b64url": seed_b64,
                        "envelope": tampered,
                    }),
                },
            )
            .await;
            assert_eq!(bad_kem.status, 400);

            // Vault recovery v2 access-key + sign-restore + sign-device.
            let recovery_secret_b64 = URL_SAFE_NO_PAD.encode([0x77_u8; 32]);
            let access_res = dispatch_http(
                Arc::new(MemoryBlobStore::new()),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/recovery/v2/access-key".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({ "recovery_secret_b64url": recovery_secret_b64 }),
                },
            )
            .await;
            assert_eq!(access_res.status, 200);
            assert_eq!(access_res.body["alg"], "ed25519+ml-dsa-65");
            let pk_raw = URL_SAFE_NO_PAD
                .decode(access_res.body["access_public_key"].as_str().unwrap())
                .unwrap();
            assert_eq!(pk_raw.len(), 1984);

            let restore_res = dispatch_http(
                Arc::new(MemoryBlobStore::new()),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/recovery/v2/sign-restore".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "recovery_secret_b64url": recovery_secret_b64,
                        "account_id": "acct-wasm",
                        "nonce": "nonce-wasm-1",
                    }),
                },
            )
            .await;
            assert_eq!(restore_res.status, 200);
            assert_eq!(restore_res.body["alg"], "ed25519+ml-dsa-65");
            assert_eq!(
                URL_SAFE_NO_PAD
                    .decode(restore_res.body["pq_signature"].as_str().unwrap())
                    .unwrap()
                    .len(),
                3309
            );

            let device_res = dispatch_http(
                Arc::new(MemoryBlobStore::new()),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/vault/recovery/v2/sign-device".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "recovery_secret_b64url": recovery_secret_b64,
                        "origin": "https://store.example",
                        "account_id": "acct-wasm",
                        "nonce": "nonce-wasm-2",
                    }),
                },
            )
            .await;
            assert_eq!(device_res.status, 200);
            assert_eq!(device_res.body["alg"], "ed25519+ml-dsa-65");
            assert_eq!(
                URL_SAFE_NO_PAD
                    .decode(device_res.body["pq_signature"].as_str().unwrap())
                    .unwrap()
                    .len(),
                3309
            );

            let pqc_sign_res = dispatch_http(
                Arc::new(MemoryBlobStore::new()),
                HttpRequest {
                    method: "POST".into(),
                    path: "/api/pqc/ml-dsa-65/sign".into(),
                    headers: BTreeMap::new(),
                    body: serde_json::json!({
                        "seed_b64url": URL_SAFE_NO_PAD.encode([0x88_u8; 32]),
                        "message_b64url": URL_SAFE_NO_PAD.encode(b"hello-pq"),
                        "context_b64url": URL_SAFE_NO_PAD.encode(b"papyrus-store-connect-v2"),
                    }),
                },
            )
            .await;
            assert_eq!(pqc_sign_res.status, 200);
            assert_eq!(
                pqc_sign_res.body["public_key_hex"].as_str().unwrap().len(),
                3904
            );
            assert_eq!(
                pqc_sign_res.body["signature_hex"].as_str().unwrap().len(),
                6618
            );
        });
    }
}
