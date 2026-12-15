//! Portable Papyrus core crate (`crates/papyrus-core`, REQ-PAP-442, SYS-PAP-245).
//! Compiles identically for desktop native targets and `wasm32-unknown-unknown`.

pub mod blob_store;
pub mod capabilities;
pub mod drops;
pub mod key_lease_crypto;
pub mod pairing;
pub mod search;
pub mod stores;
pub mod sync;
pub mod turns;
pub mod vault_crypto;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use papyrus_proof::{content_hash, hex_encode, LedgerEntry};

    use crate::blob_store::{BlobError, BlobStore, MemoryBlobStore};
    use crate::search::LexicalIndex;
    use crate::stores::{
        BlobDocumentMeta, BlobDocumentStore, BlobFolderStore, BlobProfileStore,
        BlobShieldChoicesStore, BlobToolSettingsStore, BlobUiPreferencesStore, CoreChatTurn,
        CoreFolderIndex, CoreFolderRecord, CoreShieldChoice, CoreStoreError, CoreToolSettings,
    };
    use crate::vault_crypto::{
        chunk_name, derive_chunk_keys, is_vault_syncable, open_chunk, seal_chunk, VaultCryptoError,
    };

    fn sample_meta(id: &str, title: &str) -> BlobDocumentMeta {
        BlobDocumentMeta {
            id: id.to_string(),
            node: "node-fp-1".to_string(),
            title: title.to_string(),
            design: "plain".to_string(),
            created: "2026-12-01T20:00:00Z".to_string(),
            modified: "2026-12-01T20:00:00Z".to_string(),
            archived: false,
            immutable: false,
            extra: BTreeMap::new(),
        }
    }

    /// CONFORMANCE: REQ-PAP-442 / UT-PAP-1140
    /// COUNTEREXAMPLE: Corrupt JSON silently resets to default settings, a stale
    /// document or profile write succeeds instead of failing closed, two
    /// independent store instances share lock/cache state, a removed document
    /// still matches `LexicalIndex::search`, or a tampered Vault chunk decrypts
    /// cleanly.
    #[test]
    fn ut_pap_1140_portable_core_stores_search_and_vault_crypto() {
        futures::executor::block_on(async {
            let store_a = Arc::new(MemoryBlobStore::new());
            let store_b = Arc::new(MemoryBlobStore::new());

            // 1. Document CRUD, optimistic concurrency, chat, history, assets, and instance isolation.
            let docs_a = BlobDocumentStore::new(store_a.clone(), "documents");
            let docs_b = BlobDocumentStore::new(store_b.clone(), "documents");

            assert!(matches!(
                docs_a
                    .create(&sample_meta("../escape", "Bad"), "<p>bad</p>", "")
                    .await,
                Err(CoreStoreError::InvalidInput(_))
            ));

            let created = docs_a
                .create(
                    &sample_meta("doc-alpha", "Quarterly Report"),
                    "<h1>Draft</h1>",
                    "",
                )
                .await
                .unwrap();
            assert_eq!(docs_a.list().await.unwrap().len(), 1);
            assert!(
                docs_b.list().await.unwrap().is_empty(),
                "stores must stay instance-isolated"
            );

            // Stale update fails closed.
            let stale_update = docs_a
                .update_if_match(
                    &sample_meta("doc-alpha", "Conflict"),
                    "<p>conflict</p>",
                    "",
                    "\"0000\"",
                    &created.html_version,
                )
                .await;
            assert!(matches!(
                stale_update,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));

            let updated = docs_a
                .update_if_match(
                    &sample_meta("doc-alpha", "Quarterly Report Final"),
                    "<p>Updated</p>",
                    "",
                    &created.meta_version,
                    &created.html_version,
                )
                .await
                .unwrap();
            assert_eq!(updated.meta.title, "Quarterly Report Final");

            let chat_v1 = docs_a
                .append_chat_turns(
                    "doc-alpha",
                    None,
                    &[CoreChatTurn {
                        role: "user".into(),
                        text: "Tighten the opening.".into(),
                        timestamp: "2026-12-01T20:01:00Z".into(),
                        notice: None,
                        extra: BTreeMap::new(),
                    }],
                )
                .await
                .unwrap();
            assert_eq!(chat_v1.value.len(), 1);
            assert!(matches!(
                docs_a
                    .append_chat_turns("doc-alpha", None, &chat_v1.value)
                    .await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));

            docs_a
                .record_history(
                    "doc-alpha",
                    &crate::stores::documents::HistoryEntry {
                        sequence: 1,
                        timestamp: "2026-12-01T20:02:00Z".into(),
                        summary: "Tighten opening".into(),
                        document_html: "<p>Updated</p>".into(),
                        meta: updated.meta.clone(),
                    },
                )
                .await
                .unwrap();

            let asset_ver = docs_a
                .put_asset("doc-alpha", "chart.png", None, b"PNGDATA")
                .await
                .unwrap();
            assert!(!asset_ver.is_empty());
            assert_eq!(
                docs_a
                    .get_asset("doc-alpha", "chart.png")
                    .await
                    .unwrap()
                    .as_deref(),
                Some(b"PNGDATA".as_slice())
            );

            // Delete rejects stale tag, succeeds with current tag.
            assert!(matches!(
                docs_a
                    .delete_if_match("doc-alpha", &created.meta_version, &updated.html_version)
                    .await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));
            docs_a
                .delete_if_match("doc-alpha", &updated.meta_version, &updated.html_version)
                .await
                .unwrap();
            assert!(matches!(
                docs_a.read("doc-alpha").await,
                Err(CoreStoreError::NotFound)
            ));

            // 2. Preferences, tools, shield choices, and folder index fail closed on corrupt JSON and stale writes.
            let prefs = BlobUiPreferencesStore::new(store_a.clone());
            let saved_prefs = prefs
                .set(None, "papyrus-library-workspace", Some("cards".into()))
                .await
                .unwrap();
            assert!(matches!(
                prefs
                    .set(None, "papyrus-library-workspace", Some("list".into()))
                    .await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));
            assert!(prefs
                .set(
                    saved_prefs.version.as_deref(),
                    "papyrus-library-workspace",
                    None
                )
                .await
                .is_ok());

            store_a
                .put_if_match("tools.json", None, b"{corrupt json")
                .await
                .unwrap();
            let tools = BlobToolSettingsStore::new(store_a.clone());
            assert!(matches!(tools.get().await, Err(CoreStoreError::Corrupt(_))));

            // Clean store accepts default tool settings cleanly.
            let clean_tools = BlobToolSettingsStore::new(store_b.clone());
            let tool_ver = clean_tools
                .put_if_match(None, &CoreToolSettings::default())
                .await
                .unwrap();
            assert!(!tool_ver.is_empty());

            let shield = BlobShieldChoicesStore::new(store_b.clone());
            let shield_ver = shield
                .set_document_choice(None, "doc-1", Some(CoreShieldChoice::ReplaceAll))
                .await
                .unwrap();
            assert_eq!(
                shield.load_all().await.unwrap().value.get("doc-1"),
                Some(&CoreShieldChoice::ReplaceAll)
            );
            assert!(matches!(
                shield
                    .set_document_choice(None, "doc-1", Some(CoreShieldChoice::KeepNames))
                    .await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));
            assert!(shield_ver.version.is_some());

            let folders = BlobFolderStore::new(store_b.clone());
            let mut folder_index = CoreFolderIndex::default();
            folder_index.folders.push(CoreFolderRecord {
                id: "f1".into(),
                parent_id: None,
                name: "Research".into(),
            });
            folder_index.assignments.insert("doc-1".into(), "f1".into());
            let folder_ver = folders.write_if_match(None, &folder_index).await.unwrap();
            assert_eq!(folders.read().await.unwrap().value, folder_index);
            assert!(!folder_ver.is_empty());

            // 3. Profile stores (authors, peers, consent, shares, deliveries, reviews, ledger, style workspace).
            let profile = BlobProfileStore::new(store_b.clone());
            let v_auth = profile
                .write_authors(None, &serde_json::json!({"alice": {"label": "Alice"}}))
                .await
                .unwrap();
            assert_eq!(
                profile.read_authors().await.unwrap().value["alice"]["label"],
                "Alice"
            );
            assert!(matches!(
                profile.write_authors(None, &serde_json::json!({})).await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));
            assert!(!v_auth.is_empty());
            profile
                .write_peers(None, &serde_json::json!({}))
                .await
                .unwrap();
            profile
                .write_consent(None, &serde_json::json!({}))
                .await
                .unwrap();
            profile
                .write_shares(None, &serde_json::json!({}))
                .await
                .unwrap();
            profile
                .write_deliveries(None, &serde_json::json!({}))
                .await
                .unwrap();
            profile
                .write_review("rev-1", None, &serde_json::json!({"ok": true}))
                .await
                .unwrap();
            profile
                .write_style_workspace("default", None, &serde_json::json!({"owner": "me"}))
                .await
                .unwrap();
            assert!(profile.read_review("rev-1").await.unwrap().is_some());
            assert!(profile
                .read_style_workspace("default")
                .await
                .unwrap()
                .is_some());

            let entry = LedgerEntry {
                index: 0,
                document_version: Some(1),
                document_id: "doc-1".into(),
                prev_hash: "0".repeat(64),
                content_hash: content_hash(b"hello"),
                author: hex_encode(&[7u8; 32]),
                timestamp: "2026-12-01T20:05:00Z".into(),
                peer: None,
                signature: hex_encode(&[9u8; 64]),
                schema: None,
                alg: None,
                pq_author: None,
                pq_signature: None,
            };
            let lv1 = profile.append_ledger(None, &entry).await.unwrap();
            assert_eq!(profile.read_ledger().await.unwrap().value.len(), 1);
            assert!(matches!(
                profile.append_ledger(None, &entry).await,
                Err(CoreStoreError::PreconditionFailed { .. })
            ));
            assert!(!lv1.is_empty());

            // 4. Lexical search upserts, ranks, and deletes cleanly.
            let mut index = LexicalIndex::new();
            index.upsert("doc-1", "Encrypted local-first browser storage with OPFS");
            index.upsert("doc-2", "Baking sourdough bread at weekend mornings");
            let hits = index.search("OPFS storage", 5);
            assert_eq!(hits[0].0, "doc-1");
            assert!(index.remove("doc-1"));
            assert!(index.search("OPFS", 5).is_empty());

            // 5. Vault crypto derives keys, seals/opens, rejects tampered bytes, and gates device-local paths.
            let master = [42u8; 32];
            let keys = derive_chunk_keys(&master, b"vault-salt").unwrap();
            let name_a = chunk_name(&keys.name_key, "documents/doc-1/document.html");
            let name_b = chunk_name(&keys.name_key, "documents/doc-2/document.html");
            assert_ne!(name_a, name_b);
            let nonce = [3u8; 12];
            let mut sealed =
                seal_chunk(&keys.enc_key, &nonce, name_a.as_bytes(), b"secret html").unwrap();
            let opened = open_chunk(&keys.enc_key, &nonce, name_a.as_bytes(), &sealed).unwrap();
            assert_eq!(opened, b"secret html");
            sealed[0] ^= 0xff;
            assert_eq!(
                open_chunk(&keys.enc_key, &nonce, name_a.as_bytes(), &sealed),
                Err(VaultCryptoError::DecryptionFailed)
            );
            assert!(is_vault_syncable("documents/doc-1/document.html"));
            assert!(is_vault_syncable("ui-preferences.json"));
            assert!(!is_vault_syncable("selection.json"));
            assert!(!is_vault_syncable(".local-model-selection.json"));
            assert!(!is_vault_syncable("identities/profiles/alice/sources.json"));
            let _ = BlobError::NotFound;

            // 6. render_standalone escapes meta.design attribute breakout characters (issue #2023).
            // CONFORMANCE: REQ-PAP-442 / UT-PAP-1140
            // COUNTEREXAMPLE: render_standalone writes raw `meta.design` quotes or `<script>` out of `<style data-papyrus-design="...">`.
            let rendered_breakout = crate::stores::documents::render_standalone(
                &BlobDocumentMeta {
                    id: "doc-escape".into(),
                    node: "web".into(),
                    title: "Escape Test".into(),
                    design: r#"plain"><script>alert(1)</script><style x=""#.into(),
                    created: "2026-12-05T10:00:00Z".into(),
                    modified: "2026-12-05T10:00:00Z".into(),
                    archived: false,
                    immutable: false,
                    extra: BTreeMap::new(),
                },
                "<p>Body</p>",
                "",
            );
            assert!(
                !rendered_breakout.contains(r#""><script>"#),
                "meta.design must never break out of data-papyrus-design attribute"
            );
            assert!(rendered_breakout.contains(
                r#"data-papyrus-design="plain&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;&lt;style x=&quot;""#
            ));
        });
    }
}
