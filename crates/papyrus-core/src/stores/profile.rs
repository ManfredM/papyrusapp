//! Portable `BlobStore`-backed profile stores for identities, authors, peers,
//! consent, shares, deliveries, reviews, ledger, and style workspaces
//! (REQ-PAP-442, DET-PAP-460).

use std::collections::BTreeMap;
use std::sync::Arc;

use papyrus_proof::LedgerEntry;
use serde::{Deserialize, Serialize};

use crate::blob_store::{validate_blob_key, BlobStore};
use crate::stores::json_blob::{CoreStoreError, JsonBlob, Versioned};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreProfileRecord {
    pub fingerprint: String,
    pub name: String,
    #[serde(default)]
    pub background_reception: bool,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CoreIdentityIndex {
    pub version: u8,
    pub active_fingerprint: String,
    #[serde(default)]
    pub profiles: Vec<CoreProfileRecord>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoreIdentityRecord {
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Typed, instance-scoped profile store accessor backed by `Arc<dyn BlobStore>`.
pub struct BlobProfileStore {
    store: Arc<dyn BlobStore>,
}

impl BlobProfileStore {
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    pub async fn read_identity_index(
        &self,
    ) -> Result<Option<Versioned<CoreIdentityIndex>>, CoreStoreError> {
        JsonBlob::read_optional(self.store.as_ref(), "identities/index.json").await
    }

    pub async fn write_identity_index(
        &self,
        expected_version: Option<&str>,
        index: &CoreIdentityIndex,
    ) -> Result<String, CoreStoreError> {
        JsonBlob::write_if_match(
            self.store.as_ref(),
            "identities/index.json",
            expected_version,
            index,
        )
        .await
    }

    pub async fn read_identity(
        &self,
    ) -> Result<Option<Versioned<CoreIdentityRecord>>, CoreStoreError> {
        JsonBlob::read_optional(self.store.as_ref(), "identity.json").await
    }

    pub async fn write_identity(
        &self,
        expected_version: Option<&str>,
        identity: &CoreIdentityRecord,
    ) -> Result<String, CoreStoreError> {
        JsonBlob::write_if_match(
            self.store.as_ref(),
            "identity.json",
            expected_version,
            identity,
        )
        .await
    }

    pub async fn read_json_map(
        &self,
        key: &str,
    ) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        validate_blob_key(key)?;
        match self.store.get(key).await? {
            Some(obj) => {
                let value = serde_json::from_slice(&obj.bytes)
                    .map_err(|e| CoreStoreError::Corrupt(format!("{key}: {e}")))?;
                Ok(Versioned {
                    value,
                    version: Some(obj.version),
                })
            }
            None => Ok(Versioned {
                value: serde_json::json!({}),
                version: None,
            }),
        }
    }

    pub async fn write_json_map(
        &self,
        key: &str,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        validate_blob_key(key)?;
        JsonBlob::write_if_match(self.store.as_ref(), key, expected_version, value).await
    }

    pub async fn read_authors(&self) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        self.read_json_map("authors.json").await
    }

    pub async fn write_authors(
        &self,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        self.write_json_map("authors.json", expected_version, value)
            .await
    }

    pub async fn read_peers(&self) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        self.read_json_map("peers.json").await
    }

    pub async fn write_peers(
        &self,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        self.write_json_map("peers.json", expected_version, value)
            .await
    }

    pub async fn read_consent(&self) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        self.read_json_map("consent.json").await
    }

    pub async fn write_consent(
        &self,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        self.write_json_map("consent.json", expected_version, value)
            .await
    }

    pub async fn read_shares(&self) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        self.read_json_map("shares.json").await
    }

    pub async fn write_shares(
        &self,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        self.write_json_map("shares.json", expected_version, value)
            .await
    }

    pub async fn read_deliveries(&self) -> Result<Versioned<serde_json::Value>, CoreStoreError> {
        self.read_json_map("deliveries.json").await
    }

    pub async fn write_deliveries(
        &self,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        self.write_json_map("deliveries.json", expected_version, value)
            .await
    }

    pub async fn read_review(
        &self,
        review_id: &str,
    ) -> Result<Option<Versioned<serde_json::Value>>, CoreStoreError> {
        let key = format!("reviews/{review_id}.json");
        JsonBlob::read_optional(self.store.as_ref(), &key).await
    }

    pub async fn write_review(
        &self,
        review_id: &str,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        let key = format!("reviews/{review_id}.json");
        JsonBlob::write_if_match(self.store.as_ref(), &key, expected_version, value).await
    }

    pub async fn read_ledger(&self) -> Result<Versioned<Vec<LedgerEntry>>, CoreStoreError> {
        JsonBlob::read_jsonl(self.store.as_ref(), "ledger.jsonl").await
    }

    pub async fn append_ledger(
        &self,
        expected_version: Option<&str>,
        entry: &LedgerEntry,
    ) -> Result<String, CoreStoreError> {
        JsonBlob::append_jsonl_if_match(
            self.store.as_ref(),
            "ledger.jsonl",
            expected_version,
            entry,
        )
        .await
    }

    pub async fn read_style_workspace(
        &self,
        workspace: &str,
    ) -> Result<Option<Versioned<serde_json::Value>>, CoreStoreError> {
        let key = format!("style-workspaces/{workspace}/owner.json");
        JsonBlob::read_optional(self.store.as_ref(), &key).await
    }

    pub async fn write_style_workspace(
        &self,
        workspace: &str,
        expected_version: Option<&str>,
        value: &serde_json::Value,
    ) -> Result<String, CoreStoreError> {
        let key = format!("style-workspaces/{workspace}/owner.json");
        JsonBlob::write_if_match(self.store.as_ref(), &key, expected_version, value).await
    }
}
