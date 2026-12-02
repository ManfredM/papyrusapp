//! REQ-PAP-279 / DET-PAP-274: native-only C ABI. Never expose this API to document JS.
use crate::transport::{ByteSink, Progress, Received};
use crate::*;
use std::{
    ffi::{c_char, CStr, CString},
    io::{Seek, SeekFrom, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

pub struct Mobile {
    runtime: tokio::runtime::Runtime,
    client: Mutex<Client>,
    endpoint: iroh::Endpoint,
    /// Issue #1675: read without the client lock while a document streams.
    progress: Arc<Progress>,
    /// The connected desktop advertised `document_stream_v1`.
    streams: AtomicBool,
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
    let path = value
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|p| p.starts_with('/') && p.len() <= 4096)
        .ok_or(Error("Missing document cache file"))?;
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
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| Error("Cannot store the document on this phone"))?;
    let store = |_| Error("Cannot store the document on this phone");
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

/// # Safety
/// `seed` must point to a valid NUL-terminated UTF-8 string for this call.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_new(seed: *const c_char) -> *mut Mobile {
    catch_unwind(AssertUnwindSafe(|| {
        let seed = unsafe { input(seed) }.ok()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .ok()?;
        let client = runtime.block_on(Client::bind(seed, false)).ok()?;
        let endpoint = client.endpoint();
        Some(Box::into_raw(Box::new(Mobile {
            runtime,
            client: Mutex::new(client),
            endpoint,
            progress: Arc::new(Progress::default()),
            streams: AtomicBool::new(false),
        })))
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// Handle is live and owned by native code; input is a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_execute(
    handle: *mut Mobile,
    text: *const c_char,
) -> *mut c_char {
    let mut failure: Option<serde_json::Value> = None;
    let operation = catch_unwind(AssertUnwindSafe(|| -> Result<serde_json::Value> {
        let mobile = unsafe { handle.as_ref() }.ok_or(Error("Missing native client"))?;
        let value: serde_json::Value = serde_json::from_str(unsafe { input(text) }?)
            .map_err(|_| Error("Invalid native request"))?;
        let mut client = mobile
            .client
            .lock()
            .map_err(|_| Error("Native client is unavailable"))?;
        mobile.runtime.block_on(async {
            match value.get("action").and_then(|v| v.as_str()) {
                Some("connect") => {
                    let host: Host = serde_json::from_value(
                        value
                            .get("host")
                            .cloned()
                            .ok_or(Error("Missing paired desktop"))?,
                    )
                    .map_err(|_| Error("Invalid paired desktop"))?;
                    mobile.streams.store(false, Ordering::SeqCst);
                    client.connect(&host).await?;
                    let response = client.request(&Request::Identities {}).await?;
                    if let Response::Identities { capabilities, .. } = &response {
                        mobile.streams.store(
                            capabilities.iter().any(|c| c == CAPABILITY_DOCUMENT_STREAM),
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
                Some("status") => Ok(
                    serde_json::json!({"connected":client.connected(),"device":client.identity()}),
                ),
                Some("disconnect") => {
                    client.disconnect();
                    Ok(serde_json::json!({"connected":false}))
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

/// Interrupts pending IO without waiting for the client lock. Recreate before reuse.
/// # Safety
/// Handle must remain live for this call, and free must wait for all callers.
#[no_mangle]
pub unsafe extern "C" fn papyrus_mobile_interrupt(handle: *mut Mobile) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(mobile) = unsafe { handle.as_ref() } {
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
        let client =
            OwnedClient(unsafe { papyrus_mobile_new(CString::new(seed).unwrap().as_ptr()) });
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
}
