//! Portable `BlobStore`-backed UI preferences, tool settings, Privacy Shield
//! choices, and library folder stores (REQ-PAP-442, DET-PAP-460).

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::blob_store::BlobStore;
use crate::stores::json_blob::{CoreStoreError, JsonBlob, Versioned};

pub const UI_PREFERENCES_KEY: &str = "ui-preferences.json";
pub const TOOL_SETTINGS_KEY: &str = "tools.json";
pub const SHIELD_CHOICES_KEY: &str = "privacy-shield/choices.json";
pub const LIBRARY_FOLDERS_KEY: &str = "library-folders.json";

const LIBRARY_FOLDERS_RECORDS_DIR: &str = "library-folders.records";
const RECORD_INDEX_FORMAT: &str = "papyrus-record-index-v1";
const RECORD_INDEX_PAGE_SIZE: usize = 32;

pub struct BlobUiPreferencesStore {
    store: Arc<dyn BlobStore>,
}

impl BlobUiPreferencesStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    pub async fn read_all(&self) -> Result<Versioned<BTreeMap<String, String>>, CoreStoreError> {
        JsonBlob::read_or_default(self.store.as_ref(), UI_PREFERENCES_KEY).await
    }

    pub async fn write_all(
        &self,
        expected_version: Option<&str>,
        prefs: &BTreeMap<String, String>,
    ) -> Result<String, CoreStoreError> {
        JsonBlob::write_compact_if_match(
            self.store.as_ref(),
            UI_PREFERENCES_KEY,
            expected_version,
            prefs,
        )
        .await
    }

    pub async fn set(
        &self,
        expected_version: Option<&str>,
        key: &str,
        value: Option<String>,
    ) -> Result<Versioned<BTreeMap<String, String>>, CoreStoreError> {
        let current = self.read_all().await?;
        if current.version.as_deref() != expected_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        match value {
            Some(v) => {
                next.insert(key.to_string(), v);
            }
            None => {
                next.remove(key);
            }
        }
        let version = self.write_all(expected_version, &next).await?;
        Ok(Versioned {
            value: next,
            version: Some(version),
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoreSearchScope {
    Active,
    All,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoreLibrarySearchSettings {
    pub enabled: bool,
    pub default_scope: CoreSearchScope,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CoreIllustrationProvider {
    #[default]
    Gemini,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct CoreIllustrationSettings {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub provider: CoreIllustrationProvider,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoreCloudUploadSettings {
    #[serde(default = "default_true")]
    pub auto_approve: bool,
}

impl Default for CoreCloudUploadSettings {
    fn default() -> Self {
        Self { auto_approve: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoreToolSettings {
    pub library_search: CoreLibrarySearchSettings,
    #[serde(default)]
    pub illustrations: CoreIllustrationSettings,
    #[serde(default)]
    pub cloud_uploads: CoreCloudUploadSettings,
}

impl Default for CoreToolSettings {
    fn default() -> Self {
        Self {
            library_search: CoreLibrarySearchSettings {
                enabled: true,
                default_scope: CoreSearchScope::Active,
            },
            illustrations: CoreIllustrationSettings::default(),
            cloud_uploads: CoreCloudUploadSettings::default(),
        }
    }
}

pub struct BlobToolSettingsStore {
    store: Arc<dyn BlobStore>,
}

impl BlobToolSettingsStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    pub async fn get(&self) -> Result<Versioned<CoreToolSettings>, CoreStoreError> {
        JsonBlob::read_or_default(self.store.as_ref(), TOOL_SETTINGS_KEY).await
    }

    pub async fn put_if_match(
        &self,
        expected_version: Option<&str>,
        settings: &CoreToolSettings,
    ) -> Result<String, CoreStoreError> {
        JsonBlob::write_if_match(
            self.store.as_ref(),
            TOOL_SETTINGS_KEY,
            expected_version,
            settings,
        )
        .await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreShieldChoice {
    ReplaceAll,
    KeepNames,
    AsWritten,
}

pub struct BlobShieldChoicesStore {
    store: Arc<dyn BlobStore>,
}

impl BlobShieldChoicesStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    pub async fn load_all(
        &self,
    ) -> Result<Versioned<BTreeMap<String, CoreShieldChoice>>, CoreStoreError> {
        JsonBlob::read_or_default(self.store.as_ref(), SHIELD_CHOICES_KEY).await
    }

    pub async fn set_document_choice(
        &self,
        expected_version: Option<&str>,
        document_id: &str,
        choice: Option<CoreShieldChoice>,
    ) -> Result<Versioned<BTreeMap<String, CoreShieldChoice>>, CoreStoreError> {
        let current = self.load_all().await?;
        if current.version.as_deref() != expected_version {
            return Err(CoreStoreError::PreconditionFailed {
                current: current.version,
            });
        }
        let mut next = current.value;
        match choice {
            Some(c) => {
                next.insert(document_id.to_string(), c);
            }
            None => {
                next.remove(document_id);
            }
        }
        let version = JsonBlob::write_if_match(
            self.store.as_ref(),
            SHIELD_CHOICES_KEY,
            expected_version,
            &next,
        )
        .await?;
        Ok(Versioned {
            value: next,
            version: Some(version),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreFolderRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreFolderIndex {
    pub schema: u32,
    pub folders: Vec<CoreFolderRecord>,
    #[serde(default)]
    pub assignments: BTreeMap<String, String>,
}

impl Default for CoreFolderIndex {
    fn default() -> Self {
        Self {
            schema: 1,
            folders: Vec::new(),
            assignments: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordIndexChild {
    min: String,
    max: String,
    count: u64,
    digest: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    content = "items",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum RecordIndexNode {
    Leaf(Vec<(String, serde_json::Value)>),
    Branch(Vec<RecordIndexChild>),
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RecordIndexHead {
    format: String,
    root: Option<RecordIndexChild>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_encode_key(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(raw.len() * 2);
    for b in raw.as_bytes() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode_key(hex: &str) -> Option<String> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    let raw = hex.as_bytes();
    for pair in raw.as_chunks::<2>().0 {
        let hi = match pair[0] {
            b'0'..=b'9' => pair[0] - b'0',
            b'a'..=b'f' => pair[0] - b'a' + 10,
            _ => return None,
        };
        let lo = match pair[1] {
            b'0'..=b'9' => pair[1] - b'0',
            b'a'..=b'f' => pair[1] - b'a' + 10,
            _ => return None,
        };
        bytes.push((hi << 4) | lo);
    }
    String::from_utf8(bytes).ok()
}

pub struct BlobFolderStore {
    store: Arc<dyn BlobStore>,
}

impl BlobFolderStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    async fn read_record_page(
        &self,
        child: &RecordIndexChild,
        depth: usize,
        entries: &mut Vec<(String, serde_json::Value)>,
    ) -> Result<(), CoreStoreError> {
        if depth > 64 {
            return Err(CoreStoreError::Corrupt(
                "record index depth exceeded".into(),
            ));
        }
        let page_key = format!("{LIBRARY_FOLDERS_RECORDS_DIR}/{}", child.digest);
        let obj =
            self.store.get(&page_key).await?.ok_or_else(|| {
                CoreStoreError::Corrupt(format!("missing record page {page_key}"))
            })?;
        if sha256_hex(&obj.bytes) != child.digest {
            return Err(CoreStoreError::Corrupt(format!(
                "record page {page_key} digest mismatch"
            )));
        }
        let node: RecordIndexNode = serde_json::from_slice(&obj.bytes)
            .map_err(|e| CoreStoreError::Corrupt(format!("{page_key}: {e}")))?;
        match node {
            RecordIndexNode::Leaf(items) => entries.extend(items),
            RecordIndexNode::Branch(children) => {
                for next in children {
                    Box::pin(self.read_record_page(&next, depth + 1, entries)).await?;
                }
            }
        }
        Ok(())
    }

    pub async fn read(&self) -> Result<Versioned<CoreFolderIndex>, CoreStoreError> {
        let Some(obj) = self.store.get(LIBRARY_FOLDERS_KEY).await? else {
            return Ok(Versioned {
                value: CoreFolderIndex::default(),
                version: None,
            });
        };
        let raw_val: serde_json::Value = serde_json::from_slice(&obj.bytes)
            .map_err(|e| CoreStoreError::Corrupt(format!("{LIBRARY_FOLDERS_KEY}: {e}")))?;
        if raw_val.get("format").and_then(|v| v.as_str()) == Some(RECORD_INDEX_FORMAT) {
            let head: RecordIndexHead = serde_json::from_value(raw_val)
                .map_err(|e| CoreStoreError::Corrupt(format!("{LIBRARY_FOLDERS_KEY} head: {e}")))?;
            let mut flat = Vec::new();
            if let Some(root) = &head.root {
                self.read_record_page(root, 0, &mut flat).await?;
            }
            let mut folders = Vec::new();
            let mut assignments = BTreeMap::new();
            for (k, v) in flat {
                if k.starts_with("f/") {
                    let folder: CoreFolderRecord = serde_json::from_value(v)
                        .map_err(|e| CoreStoreError::Corrupt(format!("folder entry: {e}")))?;
                    folders.push(folder);
                } else if let Some(encoded_doc) = k.strip_prefix("a/") {
                    let doc_id = hex_decode_key(encoded_doc).ok_or_else(|| {
                        CoreStoreError::Corrupt(format!("invalid folder assignment key '{k}'"))
                    })?;
                    let folder_id: String = serde_json::from_value(v)
                        .map_err(|e| CoreStoreError::Corrupt(format!("assignment entry: {e}")))?;
                    assignments.insert(doc_id, folder_id);
                }
            }
            return Ok(Versioned {
                value: CoreFolderIndex {
                    schema: 1,
                    folders,
                    assignments,
                },
                version: Some(obj.version),
            });
        }
        let legacy: CoreFolderIndex = serde_json::from_value(raw_val)
            .map_err(|e| CoreStoreError::Corrupt(format!("{LIBRARY_FOLDERS_KEY}: {e}")))?;
        Ok(Versioned {
            value: legacy,
            version: Some(obj.version),
        })
    }

    /// Writes either `papyrus-record-index-v1` (preserving existing desktop
    /// `FolderIndex` layout) or JSON `CoreFolderIndex` for new libraries.
    pub async fn write_if_match(
        &self,
        expected_version: Option<&str>,
        index: &CoreFolderIndex,
    ) -> Result<String, CoreStoreError> {
        let current = self.store.get(LIBRARY_FOLDERS_KEY).await?;
        let use_record_index = current
            .as_ref()
            .and_then(|obj| serde_json::from_slice::<serde_json::Value>(&obj.bytes).ok())
            .is_some_and(|val| {
                val.get("format").and_then(|f| f.as_str()) == Some(RECORD_INDEX_FORMAT)
            });

        if !use_record_index {
            return JsonBlob::write_if_match(
                self.store.as_ref(),
                LIBRARY_FOLDERS_KEY,
                expected_version,
                index,
            )
            .await;
        }

        let mut records: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for folder in &index.folders {
            records.insert(
                format!("f/{}", hex_encode_key(&folder.id)),
                serde_json::to_value(folder).map_err(|e| CoreStoreError::Corrupt(e.to_string()))?,
            );
            records.insert(
                format!(
                    "n/{}/{}",
                    hex_encode_key(folder.parent_id.as_deref().unwrap_or_default()),
                    hex_encode_key(&folder.name.to_lowercase())
                ),
                serde_json::to_value(&folder.id)
                    .map_err(|e| CoreStoreError::Corrupt(e.to_string()))?,
            );
            records.insert(
                format!(
                    "c/{}/{}",
                    hex_encode_key(folder.parent_id.as_deref().unwrap_or_default()),
                    hex_encode_key(&folder.id)
                ),
                serde_json::to_value(folder).map_err(|e| CoreStoreError::Corrupt(e.to_string()))?,
            );
        }
        for (doc, folder_id) in &index.assignments {
            records.insert(
                format!("a/{}", hex_encode_key(doc)),
                serde_json::to_value(folder_id)
                    .map_err(|e| CoreStoreError::Corrupt(e.to_string()))?,
            );
            records.insert(
                format!("m/{}/{}", hex_encode_key(folder_id), hex_encode_key(doc)),
                serde_json::to_value(doc).map_err(|e| CoreStoreError::Corrupt(e.to_string()))?,
            );
        }

        let items: Vec<(String, serde_json::Value)> = records.into_iter().collect();
        let root = if items.is_empty() {
            None
        } else {
            let mut level_children = Vec::new();
            for chunk in items.chunks(RECORD_INDEX_PAGE_SIZE) {
                let node = RecordIndexNode::Leaf(chunk.to_vec());
                let bytes = serde_json::to_vec(&node)
                    .map_err(|e| CoreStoreError::Corrupt(e.to_string()))?;
                let digest = sha256_hex(&bytes);
                let page_key = format!("{LIBRARY_FOLDERS_RECORDS_DIR}/{digest}");
                self.store.put_immutable(&page_key, &bytes).await?;
                level_children.push(RecordIndexChild {
                    min: chunk.first().expect("non-empty chunk").0.clone(),
                    max: chunk.last().expect("non-empty chunk").0.clone(),
                    count: chunk.len() as u64,
                    digest,
                });
            }
            while level_children.len() > 1 {
                let mut next_level = Vec::new();
                for chunk in level_children.chunks(RECORD_INDEX_PAGE_SIZE) {
                    let count = chunk.iter().map(|c| c.count).sum();
                    let min = chunk.first().expect("non-empty branch").min.clone();
                    let max = chunk.last().expect("non-empty branch").max.clone();
                    let node = RecordIndexNode::Branch(chunk.to_vec());
                    let bytes = serde_json::to_vec(&node)
                        .map_err(|e| CoreStoreError::Corrupt(e.to_string()))?;
                    let digest = sha256_hex(&bytes);
                    let page_key = format!("{LIBRARY_FOLDERS_KEY}.d/{digest}");
                    self.store.put_immutable(&page_key, &bytes).await?;
                    next_level.push(RecordIndexChild {
                        min,
                        max,
                        count,
                        digest,
                    });
                }
                level_children = next_level;
            }
            level_children.into_iter().next()
        };

        let head = RecordIndexHead {
            format: RECORD_INDEX_FORMAT.to_string(),
            root,
        };
        JsonBlob::write_compact_if_match(
            self.store.as_ref(),
            LIBRARY_FOLDERS_KEY,
            expected_version,
            &head,
        )
        .await
    }
}
