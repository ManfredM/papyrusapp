//! Conditional-write JSON and JSONL helpers over `BlobStore` (REQ-PAP-442, DET-PAP-460).

use std::marker::PhantomData;

use serde::{de::DeserializeOwned, Serialize};

use crate::blob_store::{BlobError, BlobStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreStoreError {
    Blob(BlobError),
    PreconditionFailed { current: Option<String> },
    Corrupt(String),
    InvalidInput(String),
    NotFound,
    Immutable(String),
}

impl core::fmt::Display for CoreStoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Blob(err) => write!(f, "{err}"),
            Self::PreconditionFailed { current } => match current {
                Some(etag) => write!(f, "concurrent modification detected (current {etag})"),
                None => write!(f, "concurrent modification detected"),
            },
            Self::Corrupt(msg) => write!(f, "corrupt stored data: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::NotFound => write!(f, "not found"),
            Self::Immutable(id) => write!(f, "{id} is immutable"),
        }
    }
}

impl std::error::Error for CoreStoreError {}

impl From<BlobError> for CoreStoreError {
    fn from(err: BlobError) -> Self {
        match err {
            BlobError::PreconditionFailed { current } => Self::PreconditionFailed { current },
            BlobError::NotFound => Self::NotFound,
            BlobError::InvalidKey(msg) => Self::InvalidInput(msg),
            other => Self::Blob(other),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versioned<T> {
    pub value: T,
    pub version: Option<String>,
}

/// Stateless, instance-scoped helper for typed JSON / JSONL blobs.
pub struct JsonBlob<T>(PhantomData<fn() -> T>);

impl<T: Serialize + DeserializeOwned> JsonBlob<T> {
    pub async fn read_optional(
        store: &dyn BlobStore,
        key: &str,
    ) -> Result<Option<Versioned<T>>, CoreStoreError> {
        let Some(obj) = store.get(key).await? else {
            return Ok(None);
        };
        let value = serde_json::from_slice::<T>(&obj.bytes)
            .map_err(|e| CoreStoreError::Corrupt(format!("{key}: {e}")))?;
        Ok(Some(Versioned {
            value,
            version: Some(obj.version),
        }))
    }

    pub async fn read_or_default(
        store: &dyn BlobStore,
        key: &str,
    ) -> Result<Versioned<T>, CoreStoreError>
    where
        T: Default,
    {
        match Self::read_optional(store, key).await? {
            Some(found) => Ok(found),
            None => Ok(Versioned {
                value: T::default(),
                version: None,
            }),
        }
    }

    pub async fn write_if_match(
        store: &dyn BlobStore,
        key: &str,
        expected_version: Option<&str>,
        value: &T,
    ) -> Result<String, CoreStoreError> {
        let bytes = serde_json::to_vec_pretty(value)
            .map_err(|e| CoreStoreError::Corrupt(format!("{key} encode: {e}")))?;
        Ok(store.put_if_match(key, expected_version, &bytes).await?)
    }

    pub async fn write_compact_if_match(
        store: &dyn BlobStore,
        key: &str,
        expected_version: Option<&str>,
        value: &T,
    ) -> Result<String, CoreStoreError> {
        let bytes = serde_json::to_vec(value)
            .map_err(|e| CoreStoreError::Corrupt(format!("{key} encode: {e}")))?;
        Ok(store.put_if_match(key, expected_version, &bytes).await?)
    }

    pub async fn read_jsonl(
        store: &dyn BlobStore,
        key: &str,
    ) -> Result<Versioned<Vec<T>>, CoreStoreError> {
        let Some(obj) = store.get(key).await? else {
            return Ok(Versioned {
                value: Vec::new(),
                version: None,
            });
        };
        let text = core::str::from_utf8(&obj.bytes)
            .map_err(|e| CoreStoreError::Corrupt(format!("{key} utf8: {e}")))?;
        let mut entries = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let item = serde_json::from_str::<T>(line)
                .map_err(|e| CoreStoreError::Corrupt(format!("{key} line {}: {e}", idx + 1)))?;
            entries.push(item);
        }
        Ok(Versioned {
            value: entries,
            version: Some(obj.version),
        })
    }

    pub async fn append_jsonl_if_match(
        store: &dyn BlobStore,
        key: &str,
        expected_version: Option<&str>,
        item: &T,
    ) -> Result<String, CoreStoreError> {
        let existing = match store.get(key).await? {
            Some(obj) => {
                if expected_version != Some(obj.version.as_str()) {
                    return Err(CoreStoreError::PreconditionFailed {
                        current: Some(obj.version),
                    });
                }
                obj
            }
            None => {
                if expected_version.is_some() {
                    return Err(CoreStoreError::PreconditionFailed { current: None });
                }
                crate::blob_store::BlobObject {
                    bytes: Vec::new(),
                    version: String::new(),
                }
            }
        };
        let mut bytes = existing.bytes;
        let line = serde_json::to_vec(item)
            .map_err(|e| CoreStoreError::Corrupt(format!("{key} encode: {e}")))?;
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(&line);
        bytes.push(b'\n');
        Ok(store.put_if_match(key, expected_version, &bytes).await?)
    }
}
