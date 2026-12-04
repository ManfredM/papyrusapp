//! Issue #1959: central push notification bus for document and conversation changes.
//! Feeds both Desktop NDJSON streams (`GET /api/documents/{id}/events`) and paired
//! PapyrusMobile QUIC push streams (`document_events_v1`) without polling.

use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::broadcast;

const BUS_CAPACITY: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentEventKind {
    DocumentChanged,
    StateChanged,
    ConversationUpdated,
    Deleted,
}

impl DocumentEventKind {
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::DocumentChanged => "document_changed",
            Self::StateChanged => "state_changed",
            Self::ConversationUpdated => "conversation_updated",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DocumentEvent {
    pub identity: String,
    pub source: String,
    pub document_id: String,
    pub kind: DocumentEventKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_token: Option<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub struct DocumentEventBus {
    tx: broadcast::Sender<DocumentEvent>,
}

impl Default for DocumentEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentEventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(BUS_CAPACITY);
        Self { tx }
    }

    pub fn shared() -> Arc<Self> {
        Arc::new(Self::new())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DocumentEvent> {
        self.tx.subscribe()
    }

    pub fn publish(&self, event: DocumentEvent) {
        let _ = self.tx.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ut_pap_1156_document_event_bus_delivers_events_to_subscribers() {
        let bus = DocumentEventBus::shared();
        let mut rx = bus.subscribe();
        bus.publish(DocumentEvent {
            identity: "id-a".into(),
            source: "local".into(),
            document_id: "doc-1".into(),
            kind: DocumentEventKind::DocumentChanged,
            sha256: Some(sha256_hex(b"<p>hello</p>")),
            modified: Some("2026-12-02T12:00:00Z".into()),
            entry_token: None,
            conversation_token: None,
        });
        let received = rx.recv().await.expect("event delivered");
        assert_eq!(received.identity, "id-a");
        assert_eq!(received.document_id, "doc-1");
        assert_eq!(received.kind, DocumentEventKind::DocumentChanged);
        assert_eq!(received.sha256, Some(sha256_hex(b"<p>hello</p>")));
    }
}
