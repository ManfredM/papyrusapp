//! Conditional-write `BlobStore` trait, desktop filesystem backend, in-memory
//! backend, host-bridge adapter, and shared conformance suite
//! (REQ-PAP-442, DET-PAP-459).

use std::collections::BTreeMap;
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum conditional blob size supported by portable stores (64 MiB).
pub const MAX_BLOB_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobObject {
    pub bytes: Vec<u8>,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobError {
    PreconditionFailed { current: Option<String> },
    NotFound,
    InvalidKey(String),
    Io(String),
}

impl core::fmt::Display for BlobError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PreconditionFailed { current } => match current {
                Some(etag) => write!(f, "precondition failed; current version is {etag}"),
                None => write!(f, "precondition failed; blob does not exist"),
            },
            Self::NotFound => write!(f, "blob not found"),
            Self::InvalidKey(reason) => write!(f, "invalid blob key: {reason}"),
            Self::Io(message) => write!(f, "blob I/O error: {message}"),
        }
    }
}

impl std::error::Error for BlobError {}

/// Compute deterministic quoted lowercase SHA-256 hex entity tag (`"\"<64-hex>\""`).
pub fn content_version(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(66);
    out.push('"');
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out.push('"');
    out
}

/// Validate a concrete blob key: normalized relative POSIX segments, no empty
/// key, no leading `/`, no `\`, no `.` or `..`, no empty segments (`//`), and no
/// control bytes.
pub fn validate_blob_key(key: &str) -> Result<&str, BlobError> {
    if key.is_empty() {
        return Err(BlobError::InvalidKey("key must not be empty".into()));
    }
    if key.starts_with('/') || key.ends_with('/') {
        return Err(BlobError::InvalidKey(
            "key must not start or end with '/'".into(),
        ));
    }
    if key.contains('\\') {
        return Err(BlobError::InvalidKey("key must not contain '\\'".into()));
    }
    if key.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(BlobError::InvalidKey(
            "key must not contain control characters".into(),
        ));
    }
    for segment in key.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(BlobError::InvalidKey(format!(
                "invalid path segment in key '{key}'"
            )));
        }
    }
    Ok(key)
}

/// Validate a prefix passed to `list_prefix`: `""` lists everything; otherwise
/// normalized relative segments with optional single trailing `/`.
pub fn validate_blob_prefix(prefix: &str) -> Result<&str, BlobError> {
    if prefix.is_empty() {
        return Ok(prefix);
    }
    if prefix.starts_with('/') {
        return Err(BlobError::InvalidKey(
            "prefix must not start with '/'".into(),
        ));
    }
    if prefix.contains('\\') {
        return Err(BlobError::InvalidKey("prefix must not contain '\\'".into()));
    }
    if prefix.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(BlobError::InvalidKey(
            "prefix must not contain control characters".into(),
        ));
    }
    let body = prefix.strip_suffix('/').unwrap_or(prefix);
    if body.is_empty() {
        return Err(BlobError::InvalidKey("prefix '/' is invalid".into()));
    }
    for segment in body.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(BlobError::InvalidKey(format!(
                "invalid path segment in prefix '{prefix}'"
            )));
        }
    }
    Ok(prefix)
}

#[async_trait::async_trait]
pub trait BlobStore: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<BlobObject>, BlobError>;

    async fn put_if_match(
        &self,
        key: &str,
        expected_version: Option<&str>,
        value: &[u8],
    ) -> Result<String, BlobError>;

    async fn delete_if_match(&self, key: &str, expected_version: &str) -> Result<(), BlobError>;

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, BlobError>;

    async fn put_immutable(&self, key: &str, value: &[u8]) -> Result<String, BlobError>;
}

/// Thread-safe in-memory `BlobStore` with zero process-wide state.
#[derive(Default)]
pub struct MemoryBlobStore {
    entries: Mutex<BTreeMap<String, BlobObject>>,
}

impl MemoryBlobStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait::async_trait]
impl BlobStore for MemoryBlobStore {
    async fn get(&self, key: &str) -> Result<Option<BlobObject>, BlobError> {
        let key = validate_blob_key(key)?;
        let map = self
            .entries
            .lock()
            .map_err(|e| BlobError::Io(e.to_string()))?;
        Ok(map.get(key).cloned())
    }

    async fn put_if_match(
        &self,
        key: &str,
        expected_version: Option<&str>,
        value: &[u8],
    ) -> Result<String, BlobError> {
        let key = validate_blob_key(key)?;
        if value.len() > MAX_BLOB_BYTES {
            return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
        }
        let mut map = self
            .entries
            .lock()
            .map_err(|e| BlobError::Io(e.to_string()))?;
        let current = map.get(key).map(|obj| obj.version.clone());
        match (expected_version, current.as_deref()) {
            (None, None) => {}
            (Some(exp), Some(cur)) if exp == cur => {}
            _ => return Err(BlobError::PreconditionFailed { current }),
        }
        let version = content_version(value);
        map.insert(
            key.to_string(),
            BlobObject {
                bytes: value.to_vec(),
                version: version.clone(),
            },
        );
        Ok(version)
    }

    async fn delete_if_match(&self, key: &str, expected_version: &str) -> Result<(), BlobError> {
        let key = validate_blob_key(key)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|e| BlobError::Io(e.to_string()))?;
        let Some(existing) = map.get(key) else {
            return Err(BlobError::NotFound);
        };
        if existing.version != expected_version {
            return Err(BlobError::PreconditionFailed {
                current: Some(existing.version.clone()),
            });
        }
        map.remove(key);
        Ok(())
    }

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        let prefix = validate_blob_prefix(prefix)?;
        let map = self
            .entries
            .lock()
            .map_err(|e| BlobError::Io(e.to_string()))?;
        Ok(map
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }

    async fn put_immutable(&self, key: &str, value: &[u8]) -> Result<String, BlobError> {
        let key = validate_blob_key(key)?;
        if value.len() > MAX_BLOB_BYTES {
            return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
        }
        let version = content_version(value);
        let mut map = self
            .entries
            .lock()
            .map_err(|e| BlobError::Io(e.to_string()))?;
        if let Some(existing) = map.get(key) {
            if existing.version == version {
                return Ok(version);
            }
            return Err(BlobError::PreconditionFailed {
                current: Some(existing.version.clone()),
            });
        }
        map.insert(
            key.to_string(),
            BlobObject {
                bytes: value.to_vec(),
                version: version.clone(),
            },
        );
        Ok(version)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod fs_backend {
    use super::*;
    use std::collections::HashMap;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    const TEMP_MARKER: &str = ".papyrus-tmp-";

    /// Desktop filesystem `BlobStore` preserving exact on-disk paths and bytes
    /// with zero sidecar metadata files (REQ-PAP-442, DET-PAP-459).
    pub struct FsBlobStore {
        root: PathBuf,
        key_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
        temp_seq: AtomicU64,
    }

    impl FsBlobStore {
        pub fn new(root: impl Into<PathBuf>) -> Self {
            Self {
                root: root.into(),
                key_locks: Mutex::new(HashMap::new()),
                temp_seq: AtomicU64::new(0),
            }
        }

        pub fn root(&self) -> &Path {
            &self.root
        }

        fn lock_for(&self, key: &str) -> Arc<Mutex<()>> {
            let mut map = self
                .key_locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Arc::clone(map.entry(key.to_string()).or_default())
        }

        fn resolve(&self, key: &str) -> PathBuf {
            let mut path = self.root.clone();
            for segment in key.split('/') {
                path.push(segment);
            }
            path
        }

        fn is_temp_file(name: &str) -> bool {
            name.contains(TEMP_MARKER)
        }

        fn write_atomic(&self, path: &Path, value: &[u8]) -> Result<(), BlobError> {
            let parent = path
                .parent()
                .ok_or_else(|| BlobError::Io("target blob has no parent directory".into()))?;
            fs::create_dir_all(parent).map_err(|e| BlobError::Io(e.to_string()))?;
            let seq = self.temp_seq.fetch_add(1, Ordering::Relaxed);
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| BlobError::InvalidKey("invalid file name".into()))?;
            let tmp = parent.join(format!("{file_name}{TEMP_MARKER}{seq}"));
            let write_result = (|| -> std::io::Result<()> {
                let mut opts = OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    opts.mode(0o600);
                }
                let mut file = opts.open(&tmp)?;
                file.write_all(value)?;
                file.sync_all()?;
                fs::rename(&tmp, path)?;
                Ok(())
            })();
            if let Err(err) = write_result {
                let _ = fs::remove_file(&tmp);
                return Err(BlobError::Io(err.to_string()));
            }
            Ok(())
        }

        fn prune_empty_dirs(&self, mut dir: Option<&Path>) {
            while let Some(current) = dir {
                if current == self.root {
                    break;
                }
                if fs::remove_dir(current).is_err() {
                    break;
                }
                dir = current.parent();
            }
        }

        fn collect_keys(dir: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), BlobError> {
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(BlobError::Io(err.to_string())),
            };
            for entry in entries {
                let entry = entry.map_err(|e| BlobError::Io(e.to_string()))?;
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if Self::is_temp_file(name) {
                    continue;
                }
                let key = if rel.is_empty() {
                    name.to_string()
                } else {
                    format!("{rel}/{name}")
                };
                let ft = entry
                    .file_type()
                    .map_err(|e| BlobError::Io(e.to_string()))?;
                if ft.is_dir() {
                    Self::collect_keys(&entry.path(), &key, out)?;
                } else if ft.is_file() {
                    out.push(key);
                }
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl BlobStore for FsBlobStore {
        async fn get(&self, key: &str) -> Result<Option<BlobObject>, BlobError> {
            let key = validate_blob_key(key)?;
            let guard = self.lock_for(key);
            let _lock = guard.lock().unwrap_or_else(PoisonError::into_inner);
            let path = self.resolve(key);
            match fs::read(&path) {
                Ok(bytes) => {
                    let version = content_version(&bytes);
                    Ok(Some(BlobObject { bytes, version }))
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(BlobError::Io(err.to_string())),
            }
        }

        async fn put_if_match(
            &self,
            key: &str,
            expected_version: Option<&str>,
            value: &[u8],
        ) -> Result<String, BlobError> {
            let key = validate_blob_key(key)?;
            if value.len() > MAX_BLOB_BYTES {
                return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
            }
            let guard = self.lock_for(key);
            let _lock = guard.lock().unwrap_or_else(PoisonError::into_inner);
            let path = self.resolve(key);
            let current = match fs::read(&path) {
                Ok(existing) => Some(content_version(&existing)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => return Err(BlobError::Io(err.to_string())),
            };
            match (expected_version, current.as_deref()) {
                (None, None) => {}
                (Some(exp), Some(cur)) if exp == cur => {}
                _ => return Err(BlobError::PreconditionFailed { current }),
            }
            self.write_atomic(&path, value)?;
            Ok(content_version(value))
        }

        async fn delete_if_match(
            &self,
            key: &str,
            expected_version: &str,
        ) -> Result<(), BlobError> {
            let key = validate_blob_key(key)?;
            let guard = self.lock_for(key);
            let _lock = guard.lock().unwrap_or_else(PoisonError::into_inner);
            let path = self.resolve(key);
            let existing = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(BlobError::NotFound);
                }
                Err(err) => return Err(BlobError::Io(err.to_string())),
            };
            let current = content_version(&existing);
            if current != expected_version {
                return Err(BlobError::PreconditionFailed {
                    current: Some(current),
                });
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    self.prune_empty_dirs(path.parent());
                    Ok(())
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(BlobError::NotFound),
                Err(err) => Err(BlobError::Io(err.to_string())),
            }
        }

        async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
            let prefix = validate_blob_prefix(prefix)?;
            let mut all = Vec::new();
            Self::collect_keys(&self.root, "", &mut all)?;
            all.retain(|k| k.starts_with(prefix));
            all.sort();
            Ok(all)
        }

        async fn put_immutable(&self, key: &str, value: &[u8]) -> Result<String, BlobError> {
            let key = validate_blob_key(key)?;
            if value.len() > MAX_BLOB_BYTES {
                return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
            }
            let version = content_version(value);
            let guard = self.lock_for(key);
            let _lock = guard.lock().unwrap_or_else(PoisonError::into_inner);
            let path = self.resolve(key);
            match fs::read(&path) {
                Ok(existing) => {
                    let current = content_version(&existing);
                    if current == version {
                        return Ok(version);
                    }
                    Err(BlobError::PreconditionFailed {
                        current: Some(current),
                    })
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    self.write_atomic(&path, value)?;
                    Ok(version)
                }
                Err(err) => Err(BlobError::Io(err.to_string())),
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use fs_backend::FsBlobStore;

/// Wire request sent from WASM/portable core to the host (OPFS Worker in Slice 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostBlobRequest {
    Get {
        key: String,
    },
    PutIfMatch {
        key: String,
        expected_version: Option<String>,
        data_b64: String,
    },
    DeleteIfMatch {
        key: String,
        expected_version: String,
    },
    ListPrefix {
        prefix: String,
    },
    PutImmutable {
        key: String,
        data_b64: String,
    },
}

/// Wire reply returned by the host OPFS bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBlobResponse {
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[async_trait::async_trait]
pub trait HostBlobTransport: Send + Sync {
    async fn call(&self, request: HostBlobRequest) -> Result<HostBlobResponse, BlobError>;
}

/// Portable adapter connecting `BlobStore` to an external host transport (OPFS).
pub struct HostBlobStore<T: HostBlobTransport> {
    transport: T,
}

impl<T: HostBlobTransport> HostBlobStore<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }
}

#[async_trait::async_trait]
impl<T: HostBlobTransport> BlobStore for HostBlobStore<T> {
    async fn get(&self, key: &str) -> Result<Option<BlobObject>, BlobError> {
        let key = validate_blob_key(key)?.to_string();
        let reply = self.transport.call(HostBlobRequest::Get { key }).await?;
        match reply.status {
            404 => Ok(None),
            200 => {
                let data_b64 = reply.data_b64.ok_or_else(|| {
                    BlobError::Io("host 200 get reply missing data_b64 payload".into())
                })?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data_b64)
                    .map_err(|e| BlobError::Io(e.to_string()))?;
                let version = reply.version.unwrap_or_else(|| content_version(&bytes));
                Ok(Some(BlobObject { bytes, version }))
            }
            _ => Err(BlobError::Io(reply.error.unwrap_or_else(|| {
                format!("host returned status {}", reply.status)
            }))),
        }
    }

    async fn put_if_match(
        &self,
        key: &str,
        expected_version: Option<&str>,
        value: &[u8],
    ) -> Result<String, BlobError> {
        let key = validate_blob_key(key)?.to_string();
        if value.len() > MAX_BLOB_BYTES {
            return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
        }
        let data_b64 = base64::engine::general_purpose::STANDARD.encode(value);
        let reply = self
            .transport
            .call(HostBlobRequest::PutIfMatch {
                key,
                expected_version: expected_version.map(str::to_string),
                data_b64,
            })
            .await?;
        match reply.status {
            200 | 201 => reply
                .version
                .ok_or_else(|| BlobError::Io("host put reply missing version".into())),
            412 => Err(BlobError::PreconditionFailed {
                current: reply.version,
            }),
            _ => Err(BlobError::Io(reply.error.unwrap_or_else(|| {
                format!("host returned status {}", reply.status)
            }))),
        }
    }

    async fn delete_if_match(&self, key: &str, expected_version: &str) -> Result<(), BlobError> {
        let key = validate_blob_key(key)?.to_string();
        let reply = self
            .transport
            .call(HostBlobRequest::DeleteIfMatch {
                key,
                expected_version: expected_version.to_string(),
            })
            .await?;
        match reply.status {
            200 | 204 => Ok(()),
            404 => Err(BlobError::NotFound),
            412 => Err(BlobError::PreconditionFailed {
                current: reply.version,
            }),
            _ => Err(BlobError::Io(reply.error.unwrap_or_else(|| {
                format!("host returned status {}", reply.status)
            }))),
        }
    }

    async fn list_prefix(&self, prefix: &str) -> Result<Vec<String>, BlobError> {
        let prefix = validate_blob_prefix(prefix)?.to_string();
        let reply = self
            .transport
            .call(HostBlobRequest::ListPrefix { prefix })
            .await?;
        if reply.status == 200 {
            let mut keys = reply.keys.unwrap_or_default();
            keys.sort();
            Ok(keys)
        } else {
            Err(BlobError::Io(reply.error.unwrap_or_else(|| {
                format!("host returned status {}", reply.status)
            })))
        }
    }

    async fn put_immutable(&self, key: &str, value: &[u8]) -> Result<String, BlobError> {
        let key = validate_blob_key(key)?.to_string();
        if value.len() > MAX_BLOB_BYTES {
            return Err(BlobError::Io("blob exceeds MAX_BLOB_BYTES".into()));
        }
        let data_b64 = base64::engine::general_purpose::STANDARD.encode(value);
        let reply = self
            .transport
            .call(HostBlobRequest::PutImmutable { key, data_b64 })
            .await?;
        match reply.status {
            200 | 201 => reply
                .version
                .ok_or_else(|| BlobError::Io("host put_immutable reply missing version".into())),
            412 => Err(BlobError::PreconditionFailed {
                current: reply.version,
            }),
            _ => Err(BlobError::Io(reply.error.unwrap_or_else(|| {
                format!("host returned status {}", reply.status)
            }))),
        }
    }
}

/// Shared `BlobStore` conformance harness run against every backend
/// (REQ-PAP-442, UT-PAP-1139).
pub mod conformance {
    use super::*;

    pub async fn verify_blob_store(store: &dyn BlobStore) {
        // 1. Key / prefix validation refuses traversal and empty segments.
        for bad in [
            "",
            "/leading",
            "trailing/",
            "../escape",
            "a/../b",
            r"a\b",
            "a//b",
            "a/./b",
        ] {
            assert!(
                matches!(store.get(bad).await, Err(BlobError::InvalidKey(_))),
                "expected InvalidKey for {bad:?}"
            );
            assert!(
                matches!(
                    store.put_if_match(bad, None, b"x").await,
                    Err(BlobError::InvalidKey(_))
                ),
                "expected InvalidKey for {bad:?}"
            );
        }
        for bad_prefix in ["/", "../a", r"a\b", "a//b"] {
            assert!(
                matches!(
                    store.list_prefix(bad_prefix).await,
                    Err(BlobError::InvalidKey(_))
                ),
                "expected InvalidKey for prefix {bad_prefix:?}"
            );
        }

        // 2. Absent reads return None.
        let doc_key = "documents/doc-1/document.html";
        assert_eq!(store.get(doc_key).await.unwrap(), None);

        // 3. Create with None succeeds and duplicate None create returns PreconditionFailed.
        let v1 = store
            .put_if_match(doc_key, None, b"<h1>Hello</h1>")
            .await
            .unwrap();
        assert_eq!(v1, content_version(b"<h1>Hello</h1>"));
        let dup = store.put_if_match(doc_key, None, b"<h1>Race</h1>").await;
        assert_eq!(
            dup,
            Err(BlobError::PreconditionFailed {
                current: Some(v1.clone())
            })
        );

        // 4. Stale If-Match update fails closed; matching update succeeds.
        let stale = store
            .put_if_match(doc_key, Some("\"0000\""), b"<h1>Stale</h1>")
            .await;
        assert_eq!(
            stale,
            Err(BlobError::PreconditionFailed {
                current: Some(v1.clone())
            })
        );
        let obj1 = store.get(doc_key).await.unwrap().expect("doc present");
        assert_eq!(obj1.bytes, b"<h1>Hello</h1>");
        assert_eq!(obj1.version, v1);

        let v2 = store
            .put_if_match(doc_key, Some(&v1), b"<h1>Updated</h1>")
            .await
            .unwrap();
        assert_ne!(v2, v1);

        // 5. Prefix listing isolates namespaces and sorts keys.
        store
            .put_if_match("documents/doc-1/meta.json", None, br#"{"id":"doc-1"}"#)
            .await
            .unwrap();
        store
            .put_if_match("preferences/ui-preferences.json", None, b"{}")
            .await
            .unwrap();
        let doc_keys = store.list_prefix("documents/doc-1/").await.unwrap();
        assert_eq!(
            doc_keys,
            vec![
                "documents/doc-1/document.html".to_string(),
                "documents/doc-1/meta.json".to_string(),
            ]
        );
        let all_keys = store.list_prefix("").await.unwrap();
        assert_eq!(all_keys.len(), 3);

        // 6. put_immutable is idempotent on identical bytes, fails with 412 on different bytes.
        let imm_key = "library-folders.json.d/abcd";
        let imm_v1 = store.put_immutable(imm_key, b"page-one").await.unwrap();
        let imm_v1_again = store.put_immutable(imm_key, b"page-one").await.unwrap();
        assert_eq!(imm_v1, imm_v1_again);
        let imm_conflict = store.put_immutable(imm_key, b"different-bytes").await;
        assert_eq!(
            imm_conflict,
            Err(BlobError::PreconditionFailed {
                current: Some(imm_v1)
            })
        );

        // 7. delete_if_match rejects stale tag, deletes on match, returns NotFound afterward.
        let bad_del = store.delete_if_match(doc_key, &v1).await;
        assert_eq!(
            bad_del,
            Err(BlobError::PreconditionFailed {
                current: Some(v2.clone())
            })
        );
        store.delete_if_match(doc_key, &v2).await.unwrap();
        assert_eq!(store.get(doc_key).await.unwrap(), None);
        assert_eq!(
            store.delete_if_match(doc_key, &v2).await,
            Err(BlobError::NotFound)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemoryHostTransport {
        inner: MemoryBlobStore,
    }

    #[async_trait::async_trait]
    impl HostBlobTransport for MemoryHostTransport {
        async fn call(&self, request: HostBlobRequest) -> Result<HostBlobResponse, BlobError> {
            match request {
                HostBlobRequest::Get { key } => match self.inner.get(&key).await {
                    Ok(Some(obj)) => Ok(HostBlobResponse {
                        status: 200,
                        version: Some(obj.version),
                        data_b64: Some(
                            base64::engine::general_purpose::STANDARD.encode(&obj.bytes),
                        ),
                        keys: None,
                        error: None,
                    }),
                    Ok(None) => Ok(HostBlobResponse {
                        status: 404,
                        version: None,
                        data_b64: None,
                        keys: None,
                        error: None,
                    }),
                    Err(err) => Err(err),
                },
                HostBlobRequest::PutIfMatch {
                    key,
                    expected_version,
                    data_b64,
                } => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data_b64)
                        .map_err(|e| BlobError::Io(e.to_string()))?;
                    match self
                        .inner
                        .put_if_match(&key, expected_version.as_deref(), &bytes)
                        .await
                    {
                        Ok(version) => Ok(HostBlobResponse {
                            status: 200,
                            version: Some(version),
                            data_b64: None,
                            keys: None,
                            error: None,
                        }),
                        Err(BlobError::PreconditionFailed { current }) => Ok(HostBlobResponse {
                            status: 412,
                            version: current,
                            data_b64: None,
                            keys: None,
                            error: None,
                        }),
                        Err(err) => Err(err),
                    }
                }
                HostBlobRequest::DeleteIfMatch {
                    key,
                    expected_version,
                } => match self.inner.delete_if_match(&key, &expected_version).await {
                    Ok(()) => Ok(HostBlobResponse {
                        status: 204,
                        version: None,
                        data_b64: None,
                        keys: None,
                        error: None,
                    }),
                    Err(BlobError::NotFound) => Ok(HostBlobResponse {
                        status: 404,
                        version: None,
                        data_b64: None,
                        keys: None,
                        error: None,
                    }),
                    Err(BlobError::PreconditionFailed { current }) => Ok(HostBlobResponse {
                        status: 412,
                        version: current,
                        data_b64: None,
                        keys: None,
                        error: None,
                    }),
                    Err(err) => Err(err),
                },
                HostBlobRequest::ListPrefix { prefix } => {
                    match self.inner.list_prefix(&prefix).await {
                        Ok(keys) => Ok(HostBlobResponse {
                            status: 200,
                            version: None,
                            data_b64: None,
                            keys: Some(keys),
                            error: None,
                        }),
                        Err(err) => Err(err),
                    }
                }
                HostBlobRequest::PutImmutable { key, data_b64 } => {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(data_b64)
                        .map_err(|e| BlobError::Io(e.to_string()))?;
                    match self.inner.put_immutable(&key, &bytes).await {
                        Ok(version) => Ok(HostBlobResponse {
                            status: 200,
                            version: Some(version),
                            data_b64: None,
                            keys: None,
                            error: None,
                        }),
                        Err(BlobError::PreconditionFailed { current }) => Ok(HostBlobResponse {
                            status: 412,
                            version: current,
                            data_b64: None,
                            keys: None,
                            error: None,
                        }),
                        Err(err) => Err(err),
                    }
                }
            }
        }
    }

    /// CONFORMANCE: REQ-PAP-442 / UT-PAP-1139
    /// COUNTEREXAMPLE: Any of `MemoryBlobStore`, `FsBlobStore`, or
    /// `HostBlobStore` overwrites on a stale ETag, accepts a path traversal
    /// key (`../escape`), returns conflicting bytes from `put_immutable`, or
    /// leaves sidecar metadata files alongside stored blobs.
    #[test]
    fn ut_pap_1139_blob_store_conformance_across_backends() {
        futures::executor::block_on(async {
            let mem = MemoryBlobStore::new();
            conformance::verify_blob_store(&mem).await;

            let dir = tempfile::tempdir().unwrap();
            let fs_store = FsBlobStore::new(dir.path());
            conformance::verify_blob_store(&fs_store).await;

            // FsBlobStore stores exact on-disk paths without sidecar ETag/version files.
            assert!(dir.path().join("documents/doc-1/meta.json").is_file());
            assert!(!dir.path().join("documents/doc-1/meta.json.etag").exists());
            assert!(
                !dir.path().join("documents/doc-1/document.html").exists(),
                "deleted blob must be removed from disk"
            );

            let host_store = HostBlobStore::new(MemoryHostTransport {
                inner: MemoryBlobStore::new(),
            });
            conformance::verify_blob_store(&host_store).await;
        });
    }
}
