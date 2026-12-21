//! REQ-PAP-279 / DET-PAP-274: native-only C ABI. Never expose this API to document JS.
use crate::transport::{ByteSink, Progress, Received};
use crate::*;
use std::{
    ffi::{c_char, CStr, CString},
    io::{Seek, SeekFrom, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};

struct ActiveWatch {
    key: (String, Source, String),
    conn_stable_id: usize,
    _send: iroh::endpoint::SendStream,
    recv: tokio::io::BufReader<iroh::endpoint::RecvStream>,
}

pub struct Mobile {
    runtime: tokio::runtime::Runtime,
    client: Mutex<Client>,
    endpoint: iroh::Endpoint,
    /// Issue #1675: read without the client lock while a document streams.
    progress: Arc<Progress>,
    /// The connected desktop advertised `document_stream_v1`.
    streams: AtomicBool,
    /// Issue #1739: the connected desktop advertised `document_state_v1`.
    document_state: AtomicBool,
    /// Issue #1740: the connected desktop advertised `document_conversation_v1`.
    document_conversation: AtomicBool,
    /// Issue #1959: the connected desktop advertised `document_events_v1`.
    document_events: AtomicBool,
    /// Issue #2414: the connected desktop advertised `conversation_attachments_v1`.
    conversation_attachments: AtomicBool,
    /// Issue #2414: the connected desktop advertised `model_selection_v1`.
    model_selection: AtomicBool,
    /// Issue #2414: the connected desktop advertised `conversation_sources_v1`.
    conversation_sources: AtomicBool,
    shared_connection: Arc<Mutex<Option<iroh::endpoint::Connection>>>,
    watch_epoch: tokio::sync::watch::Sender<u64>,
    watch_state: tokio::sync::Mutex<Option<ActiveWatch>>,
    /// Issue #2014: immutable canonical directory confining `read_document`.
    cache_dir: OnceLock<PathBuf>,
}

#[cfg(unix)]
const fn no_follow_flag() -> i32 {
    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64"
        )
    ))]
    {
        1 << 15
    }
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        not(any(
            target_arch = "arm",
            target_arch = "aarch64",
            target_arch = "powerpc",
            target_arch = "powerpc64"
        ))
    ))]
    {
        0x20000
    }
}

fn pin_cache_dir(mobile: &Mobile, raw: *const c_char) -> bool {
    if raw.is_null() {
        return false;
    }
    let Ok(text) = (unsafe { CStr::from_ptr(raw) }).to_str() else {
        return false;
    };
    if text.is_empty() || text.len() > 4096 || text.contains('\0') {
        return false;
    }
    let Ok(canonical) = std::fs::canonicalize(text) else {
        return false;
    };
    if !canonical.is_dir() {
        return false;
    }
    mobile.cache_dir.set(canonical).is_ok()
}

fn resolve_cache_path(cache_dir: &Path, raw: &str) -> Result<PathBuf> {
    if raw.is_empty()
        || raw.len() > 4096
        || raw.contains('\0')
        || raw.ends_with('/')
        || raw.ends_with('\\')
    {
        return Err(Error("Invalid document cache file"));
    }
    let path = Path::new(raw);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(Error("Invalid document cache file"));
    }
    if path.is_absolute() {
        let Some(parent) = path.parent() else {
            return Err(Error("Invalid document cache file"));
        };
        let Some(file_name) = path.file_name() else {
            return Err(Error("Invalid document cache file"));
        };
        let canonical_parent =
            std::fs::canonicalize(parent).map_err(|_| Error("Invalid document cache file"))?;
        if canonical_parent != cache_dir {
            return Err(Error("Invalid document cache file"));
        }
        return Ok(cache_dir.join(file_name));
    }
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) => Ok(cache_dir.join(name)),
        _ => Err(Error("Invalid document cache file")),
    }
}

struct FileSink(std::fs::File);
#[async_trait::async_trait]
impl ByteSink for FileSink {
    async fn append(&mut self, bytes: &[u8]) -> Result<()> {
        self.0
            .write_all(bytes)
            .map_err(|_| Error("Cannot store the document on this phone"))
    }
}

fn partial(received: &Received<FileSink>) -> Option<serde_json::Value> {
    match (&received.sha256, received.length) {
        (Some(sha256), Some(length)) if received.len > 0 => {
            Some(serde_json::json!({"offset":received.len,"length":length,"sha256":sha256}))
        }
        _ => None,
    }
}

/// DET-PAP-274 (issue #1675): stream one document into `path`, continuing a
/// kept partial file, reconnecting while attempts still deliver bytes.
async fn read_document(
    mobile: &Mobile,
    client: &mut Client,
    value: &serde_json::Value,
    failure: &mut Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    let bytes = serde_json::to_vec(
        value
            .get("request")
            .ok_or(Error("Missing library request"))?,
    )
    .map_err(|_| Error("Invalid library request"))?;
    let read = decode_request(&bytes)?;
    if !matches!(read, Request::Read { .. }) {
        return Err(Error("Invalid document request"));
    }
    let cache_dir = mobile
        .cache_dir
        .get()
        .ok_or(Error("Missing document cache directory"))?;
    let raw_path = value
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty() && p.len() <= 4096)
        .ok_or(Error("Missing document cache file"))?;
    let target = resolve_cache_path(cache_dir, raw_path)?;
    let resume = match value.get("resume") {
        None | Some(serde_json::Value::Null) => None,
        Some(resume) => Some((
            resume
                .get("offset")
                .and_then(|v| v.as_u64())
                .ok_or(Error("Invalid document resume"))?,
            resume
                .get("sha256")
                .and_then(|v| v.as_str())
                .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or(Error("Invalid document resume"))?
                .to_string(),
        )),
    };
    match std::fs::symlink_metadata(&target) {
        Ok(meta) if !meta.file_type().is_file() => {
            return Err(Error("Invalid document cache file"));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Error("Cannot store the document on this phone")),
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(no_follow_flag());
    }
    let mut file = options
        .open(&target)
        .map_err(|_| Error("Cannot store the document on this phone"))?;
    let store = |_| Error("Cannot store the document on this phone");
    if !file.metadata().map_err(store)?.is_file() {
        return Err(Error("Invalid document cache file"));
    }
    if !mobile.streams.load(Ordering::SeqCst) {
        // An older desktop: one JSON response, written to the same file.
        file.set_len(0).map_err(store)?;
        let response = client.request(&read).await?;
        let Response::Content { document, html } = response else {
            return serde_json::to_value(response)
                .map_err(|_| Error("Cannot encode library response"));
        };
        file.write_all(html.as_bytes()).map_err(store)?;
        use sha2::Digest;
        let sha256 = sha256_hex(&sha2::Sha256::digest(html.as_bytes()));
        return Ok(
            serde_json::json!({"result":"document","document":document,"length":html.len(),"sha256":sha256}),
        );
    }
    let mut received = match resume {
        Some((offset, sha256)) if file.metadata().map(|m| m.len()).unwrap_or(0) >= offset => {
            file.seek(SeekFrom::Start(0)).map_err(store)?;
            let mut received = Received::resume(
                FileSink(file.try_clone().map_err(store)?),
                &mut file,
                offset,
                sha256,
            )?;
            received.sink.0.set_len(offset).map_err(store)?;
            received
                .sink
                .0
                .seek(SeekFrom::Start(offset))
                .map_err(store)?;
            received
        }
        _ => {
            file.set_len(0).map_err(store)?;
            Received::new(FileSink(file))
        }
    };
    let progress = &mobile.progress;
    progress.received.store(received.len, Ordering::SeqCst);
    progress.total.store(0, Ordering::SeqCst);
    progress.active.store(true, Ordering::SeqCst);
    let result = loop {
        let before = received.len;
        match client.read_document(&read, &mut received, progress).await {
            Ok(response) => break Ok(response),
            // Resume while attempts still move bytes; stop after one that did not.
            Err(error) if received.len > before && received.sha256.is_some() => {
                if client.reconnect().await.is_err() {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    progress.active.store(false, Ordering::SeqCst);
    match result {
        Ok(Response::ContentStream {
            document,
            length,
            sha256,
            ..
        }) => {
            received.sink.0.flush().map_err(store)?;
            Ok(
                serde_json::json!({"result":"document","document":document,"length":length,"sha256":sha256}),
            )
        }
        Ok(response) => {
            serde_json::to_value(response).map_err(|_| Error("Cannot encode library response"))
        }
        Err(error) => {
            if error.0 != "Document did not arrive intact" {
                *failure = partial(&received);
            }
            Err(error)
        }
    }
}
fn output(value: serde_json::Value) -> *mut c_char {
    CString::new(value.to_string())
        .expect("JSON escapes NUL")
        .into_raw()
}
unsafe fn input<'a>(text: *const c_char) -> Result<&'a str> {
    if text.is_null() {
        return Err(Error("Missing native input"));
    }
    let text = unsafe { CStr::from_ptr(text) }
        .to_str()
        .map_err(|_| Error("Invalid native UTF-8"))?;
    if text.len() > MAX_REQUEST {
        return Err(Error("Native input is too large"));
    }
    Ok(text)
}

unsafe fn execute_input<'a>(text: *const c_char) -> Result<&'a str> {
    if text.is_null() {
        return Err(Error("Missing native input"));
    }
    let text = unsafe { CStr::from_ptr(text) }
        .to_str()
        .map_err(|_| Error("Invalid native UTF-8"))?;
    if text.len() > (MAX_DOCUMENT as usize) + MAX_REQUEST {
        return Err(Error("Native input is too large"));
    }
    if text.len() > MAX_REQUEST && !text.trim_start().starts_with('{') {
        return Err(Error("Native input is too large"));
    }
    Ok(text)
}

/// # Safety
/// `seed` must point to a valid NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_new(seed: *const c_char) -> *mut Mobile {
    crate::transport::install_default_crypto_provider();
    catch_unwind(AssertUnwindSafe(|| {
        let seed = unsafe { input(seed) }.ok()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .ok()?;
        let client = runtime.block_on(Client::bind(seed, false)).ok()?;
        let endpoint = client.endpoint();
        let shared_connection = client.shared_connection();
        let (watch_epoch, _) = tokio::sync::watch::channel(0u64);
        Some(Box::into_raw(Box::new(Mobile {
            runtime,
            client: Mutex::new(client),
            endpoint,
            progress: Arc::new(Progress::default()),
            streams: AtomicBool::new(false),
            document_state: AtomicBool::new(false),
            document_conversation: AtomicBool::new(false),
            document_events: AtomicBool::new(false),
            conversation_attachments: AtomicBool::new(false),
            model_selection: AtomicBool::new(false),
            conversation_sources: AtomicBool::new(false),
            shared_connection,
            watch_epoch,
            watch_state: tokio::sync::Mutex::new(None),
            cache_dir: OnceLock::new(),
        })))
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// `seed` and `cache_dir` must point to valid NUL-terminated UTF-8 strings for this call.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_new_with_cache(
    seed: *const c_char,
    cache_dir: *const c_char,
) -> *mut Mobile {
    let handle = unsafe { papyrus_mobile_new(seed) };
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    if unsafe { papyrus_mobile_set_cache_dir(handle, cache_dir) } {
        handle
    } else {
        unsafe { papyrus_mobile_free(handle) };
        std::ptr::null_mut()
    }
}

/// # Safety
/// `handle` must be a live `Mobile` pointer returned by `papyrus_mobile_new`;
/// `cache_dir` must point to a valid NUL-terminated UTF-8 path for this call.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_set_cache_dir(
    handle: *mut Mobile,
    cache_dir: *const c_char,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(mobile) = (unsafe { handle.as_ref() }) else {
            return false;
        };
        pin_cache_dir(mobile, cache_dir)
    }))
    .unwrap_or(false)
}

/// # Safety
/// Handle is live and owned by native code; input is a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_execute(
    handle: *mut Mobile,
    text: *const c_char,
) -> *mut c_char {
    let mut failure: Option<serde_json::Value> = None;
    let operation =
        catch_unwind(AssertUnwindSafe(|| -> Result<serde_json::Value> {
            let mobile = unsafe { handle.as_ref() }.ok_or(Error("Missing native client"))?;
            let raw = unsafe { execute_input(text) }?;
            let value: serde_json::Value =
                serde_json::from_str(raw).map_err(|_| Error("Invalid native request"))?;
            let action = value.get("action").and_then(|v| v.as_str());
            if raw.len() > MAX_REQUEST
                && !matches!(action, Some("write_state" | "conversation_send"))
            {
                return Err(Error("Native input is too large"));
            }
            let mut client = mobile
                .client
                .lock()
                .map_err(|_| Error("Native client is unavailable"))?;
            mobile.runtime.block_on(async {
            match action {
                Some("connect") => {
                    let host: Host = serde_json::from_value(
                        value
                            .get("host")
                            .cloned()
                            .ok_or(Error("Missing paired desktop"))?,
                    )
                    .map_err(|_| Error("Invalid paired desktop"))?;
                    mobile.streams.store(false, Ordering::SeqCst);
                    mobile.document_state.store(false, Ordering::SeqCst);
                    mobile.document_conversation.store(false, Ordering::SeqCst);
                    mobile.document_events.store(false, Ordering::SeqCst);
                    mobile.conversation_attachments.store(false, Ordering::SeqCst);
                    mobile.model_selection.store(false, Ordering::SeqCst);
                    mobile.conversation_sources.store(false, Ordering::SeqCst);
                    mobile.watch_epoch.send_modify(|v| *v = v.saturating_add(1));
                    client.connect(&host).await?;
                    let response = client.request(&Request::Identities {}).await?;
                    if let Response::Identities { capabilities, .. } = &response {
                        mobile.streams.store(
                            capabilities.iter().any(|c| c == CAPABILITY_DOCUMENT_STREAM),
                            Ordering::SeqCst,
                        );
                        mobile.document_state.store(
                            capabilities.iter().any(|c| c == CAPABILITY_DOCUMENT_STATE),
                            Ordering::SeqCst,
                        );
                        mobile.document_conversation.store(
                            capabilities
                                .iter()
                                .any(|c| c == CAPABILITY_DOCUMENT_CONVERSATION),
                            Ordering::SeqCst,
                        );
                        mobile.document_events.store(
                            capabilities.iter().any(|c| c == CAPABILITY_DOCUMENT_EVENTS),
                            Ordering::SeqCst,
                        );
                        mobile.conversation_attachments.store(
                            capabilities
                                .iter()
                                .any(|c| c == CAPABILITY_CONVERSATION_ATTACHMENTS),
                            Ordering::SeqCst,
                        );
                        mobile.model_selection.store(
                            capabilities.iter().any(|c| c == CAPABILITY_MODEL_SELECTION),
                            Ordering::SeqCst,
                        );
                        mobile.conversation_sources.store(
                            capabilities
                                .iter()
                                .any(|c| c == CAPABILITY_CONVERSATION_SOURCES),
                            Ordering::SeqCst,
                        );
                    }
                    serde_json::to_value(response).map_err(|_| Error("Cannot encode identities"))
                }
                Some("pair") => {
                    let code = PairingCode::parse(
                        value
                            .get("qr")
                            .and_then(|v| v.as_str())
                            .ok_or(Error("Missing scanned code"))?,
                    )?;
                    let name = value
                        .get("name")
                        .and_then(|v| v.as_str())
                        .ok_or(Error("Missing phone name"))?;
                    serde_json::to_value(client.pair(&code, name).await?)
                        .map_err(|_| Error("Cannot encode pairing result"))
                }
                Some("request") => {
                    let bytes = serde_json::to_vec(
                        value
                            .get("request")
                            .ok_or(Error("Missing library request"))?,
                    )
                    .map_err(|_| Error("Invalid library request"))?;
                    let request = decode_request(&bytes)?;
                    if matches!(request, Request::Pair { .. }) {
                        return Err(Error("Pairing requires the native camera"));
                    }
                    serde_json::to_value(client.request(&request).await?)
                        .map_err(|_| Error("Cannot encode library response"))
                }
                Some("read_document") => {
                    read_document(mobile, &mut client, &value, &mut failure).await
                }
                Some("write_state") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct WriteStateCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        operations: Vec<WriteOperation>,
                    }
                    if !mobile.document_state.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support saving entries"));
                    }
                    let req: WriteStateCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing entry write request"))?,
                    )
                    .map_err(|_| Error("Invalid entry write request"))?;
                    serde_json::to_value(
                        client
                            .write_state(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                req.operations,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode entry write response"))
                }
                Some("reader_state") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct ReaderStateCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                    }
                    if !mobile.document_state.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support saving entries"));
                    }
                    let req: ReaderStateCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing reader state request"))?,
                    )
                    .map_err(|_| Error("Invalid reader state request"))?;
                    serde_json::to_value(
                        client
                            .reader_state(&req.identity, req.source, &req.document_id)
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode reader state response"))
                }
                Some("read_conversation") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct ReadConversationCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        offset: usize,
                        #[serde(default)]
                        limit: Option<usize>,
                    }
                    if !mobile.document_conversation.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support document conversations"));
                    }
                    let req: ReadConversationCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing conversation request"))?,
                    )
                    .map_err(|_| Error("Invalid conversation request"))?;
                    serde_json::to_value(
                        client
                            .read_conversation(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                req.offset,
                                req.limit,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode conversation response"))
                }
                Some("conversation_status") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct StatusConversationCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        #[serde(default)]
                        after_seq: u64,
                    }
                    if !mobile.document_conversation.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support document conversations"));
                    }
                    let req: StatusConversationCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing conversation status request"))?,
                    )
                    .map_err(|_| Error("Invalid conversation status request"))?;
                    serde_json::to_value(
                        client
                            .conversation_status(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                req.after_seq,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode conversation status response"))
                }
                Some("conversation_send") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct SendConversationCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        client_message_id: String,
                        origin: ConversationSendOrigin,
                        text: String,
                    }
                    if !mobile.document_conversation.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support document conversations"));
                    }
                    let req: SendConversationCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing conversation send request"))?,
                    )
                    .map_err(|_| Error("Invalid conversation send request"))?;
                    serde_json::to_value(
                        client
                            .send_conversation(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                &req.client_message_id,
                                req.origin,
                                &req.text,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode conversation send response"))
                }
                Some("conversation_stop") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct StopConversationCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                    }
                    if !mobile.document_conversation.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support document conversations"));
                    }
                    let req: StopConversationCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing conversation stop request"))?,
                    )
                    .map_err(|_| Error("Invalid conversation stop request"))?;
                    serde_json::to_value(
                        client
                            .stop_conversation(&req.identity, req.source, &req.document_id)
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode conversation stop response"))
                }
                Some("conversation_attach_image") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct AttachImageCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        name: String,
                        mime_type: String,
                        ingestion_key: String,
                        path: String,
                    }
                    if !mobile.conversation_attachments.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support photo attachments"));
                    }
                    let req: AttachImageCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing attachment request"))?,
                    )
                    .map_err(|_| Error("Invalid attachment request"))?;
                    let cache_dir = mobile
                        .cache_dir
                        .get()
                        .ok_or(Error("Missing document cache directory"))?;
                    let target = resolve_cache_path(cache_dir, &req.path)?;
                    match std::fs::symlink_metadata(&target) {
                        Ok(meta) if meta.file_type().is_file() => {}
                        _ => return Err(Error("Invalid attachment cache file")),
                    }
                    let mut options = std::fs::OpenOptions::new();
                    options.read(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.custom_flags(no_follow_flag());
                    }
                    let mut file = options
                        .open(&target)
                        .map_err(|_| Error("Cannot read staged photo"))?;
                    let meta = file
                        .metadata()
                        .map_err(|_| Error("Cannot read staged photo"))?;
                    if !meta.is_file()
                        || meta.len() == 0
                        || meta.len() > MAX_CONVERSATION_ATTACHMENT_BYTES
                    {
                        return Err(Error("Attached image exceeds the supported size"));
                    }
                    use std::io::Read;
                    let mut bytes = Vec::with_capacity(meta.len() as usize);
                    file.read_to_end(&mut bytes)
                        .map_err(|_| Error("Cannot read staged photo"))?;
                    if bytes.is_empty() || (bytes.len() as u64) > MAX_CONVERSATION_ATTACHMENT_BYTES
                    {
                        return Err(Error("Attached image exceeds the supported size"));
                    }
                    serde_json::to_value(
                        client
                            .attach_image(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                &req.name,
                                &req.mime_type,
                                &req.ingestion_key,
                                &bytes,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode attachment response"))
                }
                Some("models_list") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct ModelsListCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                    }
                    if !mobile.model_selection.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support model selection"));
                    }
                    let req: ModelsListCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing models request"))?,
                    )
                    .map_err(|_| Error("Invalid models request"))?;
                    serde_json::to_value(
                        client
                            .models_list(&req.identity, req.source, &req.document_id)
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode models response"))
                }
                Some("set_document_model") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct SetDocumentModelCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        model: String,
                        #[serde(default)]
                        route: Option<String>,
                        #[serde(default)]
                        thinking: Option<String>,
                    }
                    if !mobile.model_selection.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support model selection"));
                    }
                    let req: SetDocumentModelCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing model selection request"))?,
                    )
                    .map_err(|_| Error("Invalid model selection request"))?;
                    serde_json::to_value(
                        client
                            .set_document_model(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                CompanionModelChoice {
                                    model: req.model,
                                    route: req.route,
                                    thinking: req.thinking,
                                },
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode model selection response"))
                }
                Some("conversation_manage_source") => {
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct ManageSourceCommand {
                        identity: String,
                        source: Source,
                        document_id: String,
                        source_id: String,
                        action: ConversationSourceAction,
                    }
                    if !mobile.conversation_sources.load(Ordering::SeqCst) {
                        return Err(Error("Desktop does not support source management"));
                    }
                    let req: ManageSourceCommand = serde_json::from_value(
                        value
                            .get("request")
                            .cloned()
                            .ok_or(Error("Missing source management request"))?,
                    )
                    .map_err(|_| Error("Invalid source management request"))?;
                    serde_json::to_value(
                        client
                            .manage_source(
                                &req.identity,
                                req.source,
                                &req.document_id,
                                &req.source_id,
                                req.action,
                            )
                            .await?,
                    )
                    .map_err(|_| Error("Cannot encode source management response"))
                }
                Some("status") => Ok(
                    serde_json::json!({"connected":client.connected(),"device":client.identity()}),
                ),
                Some("disconnect") => {
                    mobile.streams.store(false, Ordering::SeqCst);
                    mobile.document_state.store(false, Ordering::SeqCst);
                    mobile.document_conversation.store(false, Ordering::SeqCst);
                    mobile.document_events.store(false, Ordering::SeqCst);
                    mobile.conversation_attachments.store(false, Ordering::SeqCst);
                    mobile.model_selection.store(false, Ordering::SeqCst);
                    mobile.conversation_sources.store(false, Ordering::SeqCst);
                    mobile.watch_epoch.send_modify(|v| *v = v.saturating_add(1));
                    client.disconnect();
                    Ok(serde_json::json!({"connected":false}))
                }
                Some("parse_vault_pairing") => {
                    let uri = value
                        .get("uri")
                        .and_then(|v| v.as_str())
                        .ok_or(Error("Missing Vault pairing URI"))?;
                    let parsed =
                        crate::vault_pairing::VaultPairingUri::parse(uri).map_err(Error)?;
                    serde_json::to_value(parsed)
                        .map_err(|_| Error("Cannot encode Vault pairing URI"))
                }
                _ => Err(Error("Unsupported native operation")),
            }
        })
        }));
    match operation {
        Ok(Ok(value)) => output(serde_json::json!({"ok":true,"value":value})),
        Ok(Err(error)) => match failure {
            Some(partial) => {
                output(serde_json::json!({"ok":false,"error":error.to_string(),"partial":partial}))
            }
            None => output(serde_json::json!({"ok":false,"error":error.to_string()})),
        },
        Err(_) => output(serde_json::json!({"ok":false,"error":"Native client failed"})),
    }
}

/// Issue #1675: bytes received and announced for the document being read,
/// without taking the client lock. Returns whether a read is active.
/// # Safety
/// Handle is live; `received` and `total` are valid for writes or null.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_progress(
    handle: *mut Mobile,
    received: *mut u64,
    total: *mut u64,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(mobile) = (unsafe { handle.as_ref() }) else {
            return false;
        };
        if let Some(received) = unsafe { received.as_mut() } {
            *received = mobile.progress.received.load(Ordering::SeqCst);
        }
        if let Some(total) = unsafe { total.as_mut() } {
            *total = mobile.progress.total.load(Ordering::SeqCst);
        }
        mobile.progress.active.load(Ordering::SeqCst)
    }))
    .unwrap_or(false)
}

/// Issue #1959: wait on a `0x02` push stream for the next document event without
/// taking the RPC client lock. Returns `{"ok":true,"value":...}` or `{"ok":false,"error":...}`.
/// # Safety
/// Handle is live and owned by native code; input is a valid NUL-terminated JSON object.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_watch_next(
    handle: *mut Mobile,
    text: *const c_char,
) -> *mut c_char {
    let operation = catch_unwind(AssertUnwindSafe(|| -> Result<serde_json::Value> {
        let mobile = unsafe { handle.as_ref() }.ok_or(Error("Missing native client"))?;
        let raw = unsafe { input(text) }?;
        let req: SubscribeDocumentRequest =
            serde_json::from_str(raw).map_err(|_| Error("Invalid document watch request"))?;
        if !mobile.document_events.load(Ordering::SeqCst) {
            return Err(Error("Desktop does not support live document updates"));
        }
        mobile.runtime.block_on(async {
            let mut epoch_rx = mobile.watch_epoch.subscribe();
            let _ = *epoch_rx.borrow_and_update();
            let mut guard = tokio::select! {
                g = mobile.watch_state.lock() => g,
                _ = epoch_rx.changed() => {
                    return Ok(serde_json::json!({
                        "event": "stopped",
                        "identity": req.identity,
                        "source": req.source,
                        "document_id": req.document_id,
                    }));
                }
            };
            let conn = mobile
                .shared_connection
                .lock()
                .ok()
                .and_then(|c| c.clone())
                .filter(|c| c.close_reason().is_none())
                .ok_or(Error("Phone is not connected"))?;
            let key = (
                req.identity.clone(),
                req.source.clone(),
                req.document_id.clone(),
            );
            let stale = guard.as_ref().is_some_and(|active| {
                active.key != key || active.conn_stable_id != conn.stable_id()
            });
            if stale {
                *guard = None;
            }
            if guard.is_none() {
                let opened = tokio::select! {
                    res = Client::open_document_events(&conn, &req) => res?,
                    _ = epoch_rx.changed() => {
                        return Ok(serde_json::json!({
                            "event": "stopped",
                            "identity": req.identity,
                            "source": req.source,
                            "document_id": req.document_id,
                        }));
                    }
                };
                *guard = Some(ActiveWatch {
                    key,
                    conn_stable_id: conn.stable_id(),
                    _send: opened.0,
                    recv: opened.1,
                });
            }
            let active = guard.as_mut().expect("active watch set");
            loop {
                let read = tokio::select! {
                    res = Client::read_bounded_event_line(
                        &mut active.recv,
                        crate::transport::MAX_EVENT_LINE_BYTES,
                    ) => res,
                    _ = epoch_rx.changed() => {
                        *guard = None;
                        return Ok(serde_json::json!({
                            "event": "stopped",
                            "identity": req.identity,
                            "source": req.source,
                            "document_id": req.document_id,
                        }));
                    }
                };
                match read {
                    Ok(None) => {
                        *guard = None;
                        return Err(Error("Document watch stream ended"));
                    }
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let frame: DocumentEventFrame = serde_json::from_str(trimmed)
                            .map_err(|_| Error("Invalid document watch frame"))?;
                        if matches!(frame.event.as_str(), "refused" | "deleted") {
                            *guard = None;
                        }
                        return serde_json::to_value(frame)
                            .map_err(|_| Error("Cannot encode document watch frame"));
                    }
                    Err(err) => {
                        *guard = None;
                        return Err(err);
                    }
                }
            }
        })
    }));
    match operation {
        Ok(Ok(value)) => output(serde_json::json!({"ok": true, "value": value})),
        Ok(Err(error)) => output(serde_json::json!({"ok": false, "error": error.to_string()})),
        Err(_) => output(serde_json::json!({"ok": false, "error": "Native watch failed"})),
    }
}

/// Interrupt an active document watch stream without blocking on locks.
/// # Safety
/// Handle is live or null.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_watch_stop(handle: *mut Mobile) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(mobile) = unsafe { handle.as_ref() } {
            mobile.watch_epoch.send_modify(|v| *v = v.saturating_add(1));
        }
    }));
}

/// Interrupts pending IO without waiting for the client lock. Recreate before reuse.
/// # Safety
/// Handle must remain live for this call, and free must wait for all callers.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_interrupt(handle: *mut Mobile) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(mobile) = unsafe { handle.as_ref() } {
            mobile.watch_epoch.send_modify(|v| *v = v.saturating_add(1));
            mobile.runtime.block_on(mobile.endpoint.close());
        }
    }));
}
/// # Safety
/// Handle was returned by new; no other calls are running; call exactly once.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_free(handle: *mut Mobile) {
    if !handle.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let mobile = unsafe { Box::from_raw(handle) };
            mobile.runtime.block_on(mobile.endpoint.close());
            drop(mobile);
        }));
    }
}
/// # Safety
/// Text was returned by execute; call exactly once, after copying it.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_string_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct OwnedClient(*mut Mobile);
    impl Drop for OwnedClient {
        fn drop(&mut self) {
            unsafe { papyrus_mobile_free(self.0) }
        }
    }
    impl OwnedClient {
        fn call(&self, input: *const c_char) -> serde_json::Value {
            unsafe {
                let raw = papyrus_mobile_execute(self.0, input);
                assert!(!raw.is_null());
                let copied = CStr::from_ptr(raw).to_bytes().to_vec();
                papyrus_mobile_string_free(raw);
                serde_json::from_slice(&copied).unwrap()
            }
        }
        fn command(&self, text: &str) -> serde_json::Value {
            self.call(CString::new(text).unwrap().as_ptr())
        }
        fn assert_status(&self, identity: &str) {
            let result = self.command(r#"{"action":"status"}"#);
            assert_eq!(result.as_object().unwrap().len(), 2);
            assert_eq!(result["ok"], true);
            assert_eq!(result["value"].as_object().unwrap().len(), 2);
            assert_eq!(result["value"]["connected"], false);
            assert_eq!(result["value"]["device"], identity);
        }
    }

    #[test]
    fn ut_pap_505_live_native_ffi_refusals_preserve_identity() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-505
        // COUNTEREXAMPLE: malformed native commands succeed, echo private input,
        // rotate the endpoint key, or admit pairing through the library operation.
        let seed = CString::new("42".repeat(32)).unwrap();
        let identity = iroh::SecretKey::from_bytes(&[0x42; 32])
            .public()
            .to_string();
        let client = OwnedClient(unsafe { papyrus_mobile_new(seed.as_ptr()) });
        assert!(!client.0.is_null());
        client.assert_status(&identity);
        let invalid_utf8 = CString::new(vec![0xff]).unwrap();
        let oversized = CString::new("x".repeat(MAX_REQUEST + 1)).unwrap();
        for (input, expected) in [
            (std::ptr::null(), "Missing native input"),
            (invalid_utf8.as_ptr(), "Invalid native UTF-8"),
            (oversized.as_ptr(), "Native input is too large"),
        ] {
            assert_eq!(
                client.call(input),
                serde_json::json!({"ok":false,"error":expected})
            );
            client.assert_status(&identity);
        }
        for (command, expected) in [
            ("{private-sentinel", "Invalid native request"),
            (r#"{}"#, "Unsupported native operation"),
            (
                r#"{"action":"erase","secret":"private-sentinel"}"#,
                "Unsupported native operation",
            ),
            (r#"{"action":"connect"}"#, "Missing paired desktop"),
            (
                r#"{"action":"connect","host":false}"#,
                "Invalid paired desktop",
            ),
            (r#"{"action":"pair"}"#, "Missing scanned code"),
            (
                r#"{"action":"pair","qr":"private-sentinel"}"#,
                "Invalid Papyrus pairing code",
            ),
            (r#"{"action":"request"}"#, "Missing library request"),
            (
                r#"{"action":"request","request":{"op":"erase"}}"#,
                "Invalid companion request",
            ),
            (
                r#"{"action":"request","request":{"op":"pair","capability":"private-sentinel","device_name":"phone"}}"#,
                "Pairing requires the native camera",
            ),
            (
                r#"{"action":"request","request":{"op":"identities"}}"#,
                "Phone is not connected",
            ),
        ] {
            let result = client.command(command);
            assert_eq!(result, serde_json::json!({"ok":false,"error":expected}));
            assert!(!result.to_string().contains("private-sentinel"));
            client.assert_status(&identity);
        }
        assert_eq!(
            client.command(r#"{"action":"disconnect"}"#),
            serde_json::json!({"ok":true,"value":{"connected":false}})
        );
        client.assert_status(&identity);
        unsafe { papyrus_mobile_interrupt(client.0) };
        client.assert_status(&identity);
        drop(client);
        let reopened = OwnedClient(unsafe { papyrus_mobile_new(seed.as_ptr()) });
        assert!(!reopened.0.is_null());
        reopened.assert_status(&identity);
        for invalid in ["", "not-a-seed", &"0".repeat(63), &"z".repeat(64)] {
            let input = CString::new(invalid).unwrap();
            assert!(unsafe { papyrus_mobile_new(input.as_ptr()) }.is_null());
        }
    }

    #[test]
    fn ut_pap_505_native_ffi_refuses_invalid_input() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-505
        // COUNTEREXAMPLE: null/invalid native input panics across the C boundary.
        unsafe {
            assert!(papyrus_mobile_new(std::ptr::null()).is_null());
            let text = papyrus_mobile_execute(std::ptr::null_mut(), std::ptr::null());
            let result: serde_json::Value =
                serde_json::from_str(CStr::from_ptr(text).to_str().unwrap()).unwrap();
            assert_eq!(result["ok"], false);
            assert_eq!(result["error"], "Missing native client");
            papyrus_mobile_string_free(text);
            papyrus_mobile_string_free(std::ptr::null_mut());
            papyrus_mobile_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn ut_pap_1008_native_read_document_writes_file_reports_progress_and_resumes() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-1008
        // COUNTEREXAMPLE: the native command returns the HTML instead of a
        // file, reports no progress, restarts a resume from byte 0, or keeps a
        // partial file for a document that changed on the desktop.
        use sha2::Digest;
        struct Twin(std::sync::Mutex<String>);
        #[async_trait::async_trait]
        impl Library for Twin {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: vec![CAPABILITY_DOCUMENT_STREAM.into()],
                    }),
                    Request::Read { .. } => Ok(Response::Content {
                        document: Document {
                            identity: "owner".into(),
                            source: Source::Local,
                            document_id: "twin".into(),
                            version: None,
                            title: "Twin".into(),
                            modified: "2026-11-21".into(),
                            archived: false,
                            immutable: false,
                        },
                        html: self.0.lock().unwrap().clone(),
                    }),
                    _ => Err(Error("Unsupported read")),
                }
            }
        }
        let html: String = (0..20_000).map(|i| format!("<p>\"{i}\"</p>\n")).collect();
        let hash = sha256_hex(&sha2::Sha256::digest(html.as_bytes()));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let library = Arc::new(Twin(std::sync::Mutex::new(html.clone())));
        let server = runtime
            .block_on(Server::bind(
                &dir.path().join("host"),
                library.clone(),
                true,
            ))
            .unwrap();
        let seed = "42".repeat(32);
        let client = OwnedClient(unsafe {
            papyrus_mobile_new_with_cache(
                CString::new(seed).unwrap().as_ptr(),
                CString::new(dir.path().to_str().unwrap()).unwrap().as_ptr(),
            )
        });
        assert!(!client.0.is_null());
        let code = runtime.block_on(server.pairing()).unwrap();
        let qr = serde_json::to_string(&code).unwrap();
        let paired = client
            .command(&serde_json::json!({"action":"pair","qr":qr,"name":"Phone"}).to_string());
        assert_eq!(paired["value"]["result"], "paired", "{paired}");
        let host = serde_json::to_value(&code.host).unwrap();
        let connected =
            client.command(&serde_json::json!({"action":"connect","host":host}).to_string());
        assert_eq!(
            connected["value"]["capabilities"][0],
            CAPABILITY_DOCUMENT_STREAM
        );
        let file = dir.path().join("document.html");
        let request = serde_json::json!({"op":"read","identity":"owner","source":"local","document_id":"twin","version":null});
        let read = |resume: serde_json::Value| {
            client.command(&serde_json::json!({"action":"read_document","request":request,"path":file.to_str().unwrap(),"resume":resume}).to_string())
        };
        let (mut received, mut total) = (7u64, 7u64);
        assert!(!unsafe { papyrus_mobile_progress(client.0, &mut received, &mut total) });
        assert_eq!((received, total), (0, 0));

        let result = read(serde_json::Value::Null);
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["value"]["result"], "document");
        assert_eq!(result["value"]["document"]["document_id"], "twin");
        assert_eq!(result["value"]["length"], html.len());
        assert_eq!(result["value"]["sha256"], hash);
        assert!(result["value"].get("html").is_none());
        assert_eq!(std::fs::read(&file).unwrap(), html.as_bytes());
        assert!(!unsafe { papyrus_mobile_progress(client.0, &mut received, &mut total) });
        assert_eq!((received, total), (html.len() as u64, html.len() as u64));

        // Resume: the file keeps its first half plus garbage beyond; only the
        // second half is requested and the result is the whole document.
        let half = html.len() / 2;
        let mut partial = html.as_bytes()[..half].to_vec();
        partial.extend_from_slice(b"garbage beyond the offset");
        std::fs::write(&file, &partial).unwrap();
        let result = read(serde_json::json!({"offset":half,"sha256":hash}));
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(std::fs::read(&file).unwrap(), html.as_bytes());

        // The document changed: the desktop's error comes back as a result.
        std::fs::write(&file, &html.as_bytes()[..half]).unwrap();
        let result = read(serde_json::json!({"offset":half,"sha256":"cd".repeat(32)}));
        assert_eq!(
            result,
            serde_json::json!({"ok":true,"value":{"result":"error","message":"Document changed on the desktop"}})
        );

        // Malformed resume and request input fail before any transfer.
        for (resume, expected) in [
            (serde_json::json!({"offset":1}), "Invalid document resume"),
            (
                serde_json::json!({"offset":1,"sha256":"short"}),
                "Invalid document resume",
            ),
        ] {
            assert_eq!(
                read(resume),
                serde_json::json!({"ok":false,"error":expected})
            );
        }
        assert_eq!(
            client.command(
                &serde_json::json!({"action":"read_document","request":request}).to_string()
            ),
            serde_json::json!({"ok":false,"error":"Missing document cache file"})
        );
        assert_eq!(
            client.command(&serde_json::json!({"action":"read_document","request":{"op":"identities"},"path":file.to_str().unwrap()}).to_string()),
            serde_json::json!({"ok":false,"error":"Invalid document request"})
        );

        // A transfer that dies keeps its bytes and reports them as partial.
        runtime.block_on(server.close());
        let result = read(serde_json::Value::Null);
        assert_eq!(result["ok"], false);
        assert!(
            result.get("partial").is_none(),
            "nothing arrived, nothing kept: {result}"
        );
        drop(client);
        drop(runtime);
    }

    #[test]
    fn ut_pap_1106_native_ffi_write_and_reader_state() {
        // CONFORMANCE: REQ-PAP-432 / UT-PAP-1106
        // COUNTEREXAMPLE: FFI succeeds without document_state_v1, drops outcomes,
        // or rejects valid write_state commands over MAX_REQUEST.
        struct StateLib(bool);
        #[async_trait::async_trait]
        impl Library for StateLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: if self.0 {
                            vec![CAPABILITY_DOCUMENT_STATE.into()]
                        } else {
                            vec![]
                        },
                    }),
                    Request::ReaderState {
                        identity,
                        source,
                        document_id,
                    } => Ok(Response::ReaderState {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        state: Some(serde_json::json!({"ok": true})),
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn write(&self, request: WriteRequest) -> Result<Response> {
                Ok(Response::StateWritten {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    outcomes: request
                        .operations
                        .iter()
                        .map(|op| WriteOutcome::saved(&op.id))
                        .collect(),
                })
            }
        }
        for capable in [false, true] {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let server = runtime
                .block_on(Server::bind(dir.path(), Arc::new(StateLib(capable)), true))
                .unwrap();
            let client = OwnedClient(unsafe {
                papyrus_mobile_new(CString::new("42".repeat(32)).unwrap().as_ptr())
            });
            let code = runtime.block_on(server.pairing()).unwrap();
            client.command(
                &serde_json::json!({
                    "action": "pair",
                    "qr": serde_json::to_string(&code).unwrap(),
                    "name": "Phone",
                })
                .to_string(),
            );
            let connected = client.command(
                &serde_json::json!({
                    "action": "connect",
                    "host": code.host,
                })
                .to_string(),
            );
            assert_eq!(connected["ok"], true);
            let big_value = "a".repeat(MAX_REQUEST + 128);
            let write_cmd = serde_json::json!({
                "action": "write_state",
                "request": {
                    "identity": "owner",
                    "source": "local",
                    "document_id": "doc-1",
                    "operations": [{
                        "id": "op-1",
                        "op": "set",
                        "path": ["big"],
                        "value": big_value,
                        "entered_ms": 1000,
                    }],
                },
            })
            .to_string();
            let write_res = client.command(&write_cmd);
            let reader_res = client.command(
                &serde_json::json!({
                    "action": "reader_state",
                    "request": {
                        "identity": "owner",
                        "source": "inbox",
                        "document_id": "doc-1",
                    },
                })
                .to_string(),
            );
            if capable {
                assert_eq!(
                    write_res,
                    serde_json::json!({
                        "ok": true,
                        "value": {
                            "result": "state_written",
                            "document": {"identity": "owner", "source": "local", "document_id": "doc-1"},
                            "outcomes": [{"id": "op-1", "outcome": "saved"}],
                        }
                    })
                );
                assert_eq!(
                    reader_res,
                    serde_json::json!({
                        "ok": true,
                        "value": {
                            "result": "reader_state",
                            "document": {"identity": "owner", "source": "inbox", "document_id": "doc-1"},
                            "state": {"ok": true},
                        }
                    })
                );
            } else {
                assert_eq!(
                    write_res,
                    serde_json::json!({"ok": false, "error": "Desktop does not support saving entries"})
                );
                assert_eq!(
                    reader_res,
                    serde_json::json!({"ok": false, "error": "Desktop does not support saving entries"})
                );
            }
            drop(client);
            runtime.block_on(server.close());
        }
    }

    #[test]
    fn ut_pap_1156_ffi_conversation_commands_follow_capability() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: FFI accepts conversation commands on a desktop without document_conversation_v1 or truncates oversized sends.
        struct ConvFfiLib(bool);
        #[async_trait::async_trait]
        impl Library for ConvFfiLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: if self.0 {
                            vec![CAPABILITY_DOCUMENT_CONVERSATION.into()]
                        } else {
                            vec![]
                        },
                    }),
                    Request::ConversationRead {
                        identity,
                        source,
                        document_id,
                        ..
                    } => Ok(Response::Conversation {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        entries: vec![],
                        total_entries: 0,
                        next_offset: None,
                        sources: vec![],
                        reviews: vec![],
                        live: None,
                        writable: true,
                        read_only_reason: None,
                        model_ready: true,
                        model_label: None,
                        active_thinking: None,
                        model_unavailable_reason: None,
                        document_modified: "2026-12-02".into(),
                        document_etag: None,
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn send_conversation(
                &self,
                request: ConversationSendRequest,
            ) -> Result<Response> {
                Ok(Response::ConversationSent {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    accepted: true,
                    turn_id: Some("t-1".into()),
                    client_message_id: request.client_message_id,
                    reason: None,
                    detail: None,
                })
            }
            async fn stop_conversation(
                &self,
                request: ConversationStopRequest,
            ) -> Result<Response> {
                Ok(Response::ConversationStopped {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    stopped: true,
                })
            }
        }
        for capable in [false, true] {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let server = runtime
                .block_on(Server::bind(
                    dir.path(),
                    Arc::new(ConvFfiLib(capable)),
                    true,
                ))
                .unwrap();
            let client = OwnedClient(unsafe {
                papyrus_mobile_new(CString::new("42".repeat(32)).unwrap().as_ptr())
            });
            let code = runtime.block_on(server.pairing()).unwrap();
            client.command(
                &serde_json::json!({
                    "action": "pair",
                    "qr": serde_json::to_string(&code).unwrap(),
                    "name": "Phone",
                })
                .to_string(),
            );
            client
                .command(&serde_json::json!({"action": "connect", "host": code.host}).to_string());
            let read_res = client.command(
                &serde_json::json!({
                    "action": "read_conversation",
                    "request": {"identity": "id", "source": "local", "document_id": "doc", "offset": 0}
                })
                .to_string(),
            );
            let big_msg = "x".repeat(MAX_REQUEST + 100);
            let send_res = client.command(
                &serde_json::json!({
                    "action": "conversation_send",
                    "request": {
                        "identity": "id",
                        "source": "local",
                        "document_id": "doc",
                        "client_message_id": "msg-big",
                        "origin": "composer",
                        "text": big_msg,
                    }
                })
                .to_string(),
            );
            let stop_res = client.command(
                &serde_json::json!({
                    "action": "conversation_stop",
                    "request": {"identity": "id", "source": "local", "document_id": "doc"}
                })
                .to_string(),
            );
            if capable {
                assert_eq!(read_res["ok"], true);
                assert_eq!(send_res["ok"], true);
                assert_eq!(send_res["value"]["accepted"], true);
                assert_eq!(stop_res["ok"], true);
                assert_eq!(stop_res["value"]["stopped"], true);
            } else {
                for res in [&read_res, &send_res, &stop_res] {
                    assert_eq!(
                        *res,
                        serde_json::json!({"ok": false, "error": "Desktop does not support document conversations"})
                    );
                }
            }
            drop(client);
            runtime.block_on(server.close());
        }
    }

    #[test]
    fn ut_pap_1156_watch_next_rejects_oversized_event_line() {
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: papyrus_mobile_watch_next accepts an unbounded >16 KiB NDJSON push event line.
        struct BigEventLib;
        #[async_trait::async_trait]
        impl Library for BigEventLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: vec![CAPABILITY_DOCUMENT_EVENTS.into()],
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn subscribe_document(
                &self,
                request: SubscribeDocumentRequest,
            ) -> Result<tokio::sync::mpsc::Receiver<DocumentEventFrame>> {
                let (tx, rx) = tokio::sync::mpsc::channel(4);
                let _ = tx
                    .send(DocumentEventFrame {
                        event: "document_changed".into(),
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                        sha256: Some("a".repeat(17 * 1024)),
                        modified: None,
                    })
                    .await;
                Ok(rx)
            }
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let server = runtime
            .block_on(Server::bind(dir.path(), Arc::new(BigEventLib), true))
            .unwrap();
        let client = OwnedClient(unsafe {
            papyrus_mobile_new(CString::new("42".repeat(32)).unwrap().as_ptr())
        });
        let code = runtime.block_on(server.pairing()).unwrap();
        client.command(
            &serde_json::json!({
                "action": "pair",
                "qr": serde_json::to_string(&code).unwrap(),
                "name": "Phone",
            })
            .to_string(),
        );
        client.command(&serde_json::json!({"action": "connect", "host": code.host}).to_string());
        let cmd = CString::new(
            serde_json::json!({
                "identity": "id",
                "source": "local",
                "document_id": "doc",
                "known_sha256": null,
            })
            .to_string(),
        )
        .unwrap();
        let raw = unsafe { papyrus_mobile_watch_next(client.0, cmd.as_ptr()) };
        let text = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
        unsafe { papyrus_mobile_string_free(raw) };
        let res: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            res["ok"], false,
            "oversized >16 KiB watch frame must fail: {res}"
        );
        drop(client);
        runtime.block_on(server.close());
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_1156_read_document_refuses_symlinks_without_truncating_target() {
        // CONFORMANCE: REQ-PAP-279 / UT-PAP-1156
        // COUNTEREXAMPLE: read_document follows a symlink or accepts a path when cache_dir is unpinned, truncating the target.
        struct SimpleDocLib;
        #[async_trait::async_trait]
        impl Library for SimpleDocLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: vec![],
                    }),
                    Request::Read { .. } => Ok(Response::Content {
                        document: Document {
                            identity: "owner".into(),
                            source: Source::Local,
                            document_id: "doc".into(),
                            version: None,
                            title: "Doc".into(),
                            modified: "2026-12-05".into(),
                            archived: false,
                            immutable: false,
                        },
                        html: "<p>new</p>".into(),
                    }),
                    _ => Ok(Response::Refused),
                }
            }
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let outside = dir.path().join("outside-secret.txt");
        std::fs::write(&outside, "sentinel").unwrap();
        let symlink_path = cache.join("evil.html");
        std::os::unix::fs::symlink(&outside, &symlink_path).unwrap();

        let server = runtime
            .block_on(Server::bind(
                &dir.path().join("host"),
                Arc::new(SimpleDocLib),
                true,
            ))
            .unwrap();
        let client = OwnedClient(unsafe {
            papyrus_mobile_new(CString::new("42".repeat(32)).unwrap().as_ptr())
        });
        let code = runtime.block_on(server.pairing()).unwrap();
        client.command(
            &serde_json::json!({
                "action": "pair",
                "qr": serde_json::to_string(&code).unwrap(),
                "name": "Phone",
            })
            .to_string(),
        );
        client.command(&serde_json::json!({"action": "connect", "host": code.host}).to_string());
        let unpinned_res = client.command(
            &serde_json::json!({
                "action": "read_document",
                "request": {"op": "read", "identity": "owner", "source": "local", "document_id": "doc", "version": null},
                "path": symlink_path.to_str().unwrap(),
            })
            .to_string(),
        );
        assert_eq!(
            unpinned_res,
            serde_json::json!({"ok": false, "error": "Missing document cache directory"})
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "sentinel");

        // Pin cache_dir once; any attempt to re-pin is rejected.
        assert!(unsafe {
            papyrus_mobile_set_cache_dir(
                client.0,
                CString::new(cache.to_str().unwrap()).unwrap().as_ptr(),
            )
        });
        assert!(!unsafe {
            papyrus_mobile_set_cache_dir(
                client.0,
                CString::new(dir.path().to_str().unwrap()).unwrap().as_ptr(),
            )
        });

        let read_at = |target: &str| {
            client.command(
                &serde_json::json!({
                    "action": "read_document",
                    "request": {"op": "read", "identity": "owner", "source": "local", "document_id": "doc", "version": null},
                    "path": target,
                })
                .to_string(),
            )
        };
        let parent_escape = cache.join("../outside-secret.txt");
        for bad in [
            symlink_path.to_str().unwrap(),
            outside.to_str().unwrap(),
            parent_escape.to_str().unwrap(),
            cache.to_str().unwrap(),
        ] {
            let res = read_at(bad);
            assert_eq!(res["ok"], false, "path {bad} must be rejected: {res}");
            assert_eq!(
                std::fs::read_to_string(&outside).unwrap(),
                "sentinel",
                "target file must never be truncated or modified for {bad}"
            );
        }

        let valid_abs = cache.join("ok.html");
        let ok_abs = read_at(valid_abs.to_str().unwrap());
        assert_eq!(ok_abs["ok"], true, "{ok_abs}");
        assert_eq!(std::fs::read_to_string(&valid_abs).unwrap(), "<p>new</p>");

        let ok_rel = read_at("rel.html");
        assert_eq!(ok_rel["ok"], true, "{ok_rel}");
        assert_eq!(
            std::fs::read_to_string(cache.join("rel.html")).unwrap(),
            "<p>new</p>"
        );
        drop(client);
        runtime.block_on(server.close());
    }

    #[cfg(unix)]
    #[test]
    fn ut_pap_1156_ffi_attachments_and_model_selection_capability_and_cache_pin() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1156
        // CONFORMANCE: REQ-PAP-449 / UT-PAP-1156
        // COUNTEREXAMPLE: conversation_attach_image/models_list/set_document_model run without desktop capability, or attach_image follows a symlink or escapes cache_dir.
        struct AttModelLib(bool);
        #[async_trait::async_trait]
        impl Library for AttModelLib {
            async fn read(&self, request: Request) -> Result<Response> {
                match request {
                    Request::Identities {} => Ok(Response::Identities {
                        identities: vec![],
                        capabilities: if self.0 {
                            vec![
                                CAPABILITY_DOCUMENT_CONVERSATION.into(),
                                CAPABILITY_CONVERSATION_ATTACHMENTS.into(),
                                CAPABILITY_MODEL_SELECTION.into(),
                                CAPABILITY_CONVERSATION_SOURCES.into(),
                            ]
                        } else {
                            vec![CAPABILITY_DOCUMENT_CONVERSATION.into()]
                        },
                    }),
                    Request::ModelsList {
                        identity,
                        source,
                        document_id,
                    } => Ok(Response::ModelsListed {
                        document: DocumentRef {
                            identity,
                            source,
                            document_id,
                        },
                        active: Some(CompanionModelChoice {
                            model: "google/gemini-4".into(),
                            route: None,
                            thinking: Some("medium".into()),
                        }),
                        active_label: Some("Gemini 4".into()),
                        models: vec![],
                    }),
                    _ => Ok(Response::Refused),
                }
            }
            async fn attach_image(
                &self,
                request: ConversationAttachImageRequest,
            ) -> Result<Response> {
                Ok(Response::ConversationImageAttached {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    source_id: "src-1".into(),
                    name: request.name,
                    mime_type: request.mime_type,
                    size: request.bytes.len() as u64,
                })
            }
            async fn set_document_model(
                &self,
                request: SetDocumentModelRequest,
            ) -> Result<Response> {
                Ok(Response::DocumentModelSet {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    active: request.choice,
                    model_label: "Gemini 4".into(),
                    model_ready: true,
                })
            }
            async fn manage_source(
                &self,
                request: ConversationManageSourceRequest,
            ) -> Result<Response> {
                Ok(Response::ConversationSourcesUpdated {
                    document: DocumentRef {
                        identity: request.identity,
                        source: request.source,
                        document_id: request.document_id,
                    },
                    sources: vec![ConversationSource {
                        id: request.source_id,
                        kind: "image".into(),
                        label: "ok.png".into(),
                        path: None,
                        in_context: matches!(
                            request.action,
                            ConversationSourceAction::MoveToContext
                        ),
                        reference_document_id: None,
                        reference_title: None,
                        reference_design: None,
                        reference_status: None,
                        thumbnail_data_url: None,
                    }],
                })
            }
        }

        for capable in [false, true] {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let server_dir = tempfile::tempdir().unwrap();
            let cache = dir.path().join("cache");
            std::fs::create_dir_all(&cache).unwrap();
            let outside = dir.path().join("outside.png");
            std::fs::write(&outside, b"outside-secret").unwrap();
            let valid = cache.join("ok.png");
            std::fs::write(&valid, b"\x89PNG\r\n\x1a\n1234").unwrap();
            let symlink_path = cache.join("sym.png");
            std::os::unix::fs::symlink(&outside, &symlink_path).unwrap();

            let server = runtime
                .block_on(Server::bind(
                    server_dir.path(),
                    Arc::new(AttModelLib(capable)),
                    true,
                ))
                .unwrap();
            let client = OwnedClient(unsafe {
                papyrus_mobile_new_with_cache(
                    CString::new("49".repeat(32)).unwrap().as_ptr(),
                    CString::new(cache.to_str().unwrap()).unwrap().as_ptr(),
                )
            });
            let code = runtime.block_on(server.pairing()).unwrap();
            client.command(
                &serde_json::json!({
                    "action": "pair",
                    "qr": serde_json::to_string(&code).unwrap(),
                    "name": "Phone",
                })
                .to_string(),
            );
            client
                .command(&serde_json::json!({"action": "connect", "host": code.host}).to_string());

            let attach = |path: &str| {
                client.command(
                    &serde_json::json!({
                        "action": "conversation_attach_image",
                        "request": {
                            "identity": "id",
                            "source": "local",
                            "document_id": "doc",
                            "name": "ok.png",
                            "mime_type": "image/png",
                            "ingestion_key": "msg-1:0",
                            "path": path,
                        }
                    })
                    .to_string(),
                )
            };
            let list_res = client.command(
                &serde_json::json!({
                    "action": "models_list",
                    "request": {"identity": "id", "source": "local", "document_id": "doc"}
                })
                .to_string(),
            );
            let set_res = client.command(
                &serde_json::json!({
                    "action": "set_document_model",
                    "request": {"identity": "id", "source": "local", "document_id": "doc", "model": "google/gemini-4", "thinking": "high"}
                })
                .to_string(),
            );
            let manage_res = client.command(
                &serde_json::json!({
                    "action": "conversation_manage_source",
                    "request": {"identity": "id", "source": "local", "document_id": "doc", "source_id": "src-1", "action": "move_to_parking"}
                })
                .to_string(),
            );

            if capable {
                assert_eq!(attach("ok.png")["ok"], true);
                assert_eq!(attach("../outside.png")["ok"], false);
                assert_eq!(attach(symlink_path.to_str().unwrap())["ok"], false);
                assert_eq!(list_res["ok"], true);
                assert_eq!(list_res["value"]["result"], "models_listed");
                assert_eq!(set_res["ok"], true);
                assert_eq!(set_res["value"]["active"]["thinking"], "high");
                assert_eq!(manage_res["ok"], true);
                assert_eq!(
                    manage_res["value"]["result"],
                    "conversation_sources_updated"
                );
                assert_eq!(manage_res["value"]["sources"][0]["in_context"], false);
            } else {
                assert_eq!(
                    attach("ok.png"),
                    serde_json::json!({"ok": false, "error": "Desktop does not support photo attachments"})
                );
                assert_eq!(
                    list_res,
                    serde_json::json!({"ok": false, "error": "Desktop does not support model selection"})
                );
                assert_eq!(
                    set_res,
                    serde_json::json!({"ok": false, "error": "Desktop does not support model selection"})
                );
                assert_eq!(
                    manage_res,
                    serde_json::json!({"ok": false, "error": "Desktop does not support source management"})
                );
            }
            drop(client);
            runtime.block_on(server.close());
        }
    }
}
