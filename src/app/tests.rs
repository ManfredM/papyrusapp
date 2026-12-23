//! Application bootstrap and state unit evidence.

use std::net::{Ipv4Addr, SocketAddr};

use papyrus::security::SessionToken;
use papyrus::store::DocumentStore;

use super::bootstrap::*;
use super::state::*;

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod bundled_document_tests {
    use super::*;

    const TEST_NODE: &str = "4a24b7a6586c7223eff4cee5dbfd1a1608ef1fe58c73ef9490c8d2d06e37453f";
    const PLAIN_CSS: &str = "body { font-family: sans-serif; }";

    fn seed_test_documents(store: &DocumentStore, data_dir: &std::path::Path) {
        let provider = render_llm_provider_guide();
        seed_bundled_document(
            store,
            data_dir,
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &provider,
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS,
            true,
        )
        .unwrap();
        seed_bundled_document(
            store,
            data_dir,
            PLAIN_CSS,
            PEER_INVITATION_GUIDE_SEED,
            "Connect with a peer",
            &render_peer_invitation_guide(),
            PEER_INVITATION_GUIDE_MARKER,
            &PEER_INVITATION_GUIDE_PREVIOUS_MARKERS,
            &PEER_INVITATION_GUIDE_PREVIOUS_SEEDS,
            true,
        )
        .unwrap();
    }

    fn mark_immutable(store_root: &std::path::Path, id: &str, modified: &str) {
        let meta_path = store_root.join(id).join("meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
        meta["immutable"] = serde_json::Value::Bool(true);
        meta["modified"] = serde_json::Value::String(modified.to_string());
        std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    }

    /// UT-PAP-045: each bundled onboarding document is independently seeded,
    /// adopted, and then left under the user's lifecycle control.
    #[test]
    fn ut_pap_045_bundled_onboarding_documents_seed_once() {
        let temp = tempfile::TempDir::new().unwrap();
        let store =
            DocumentStore::new(temp.path().join("documents"), TEST_NODE.to_string()).unwrap();

        seed_test_documents(&store, temp.path());
        let documents = store.list().unwrap();
        assert_eq!(documents.len(), 2);
        let provider_id = documents
            .iter()
            .find(|meta| meta.title == "Configure AI providers")
            .unwrap()
            .id
            .clone();
        let invitation_id = documents
            .iter()
            .find(|meta| meta.title == "Connect with a peer")
            .unwrap()
            .id
            .clone();

        // CONFORMANCE: REQ-PAP-290 / UT-PAP-792
        // COUNTEREXAMPLE: the seed record names only the document, so an
        // unchanged guide cannot be told from authored content and a fresh
        // Mac is asked instead of joining its iCloud library.
        for (seed, id) in [
            (LLM_PROVIDER_GUIDE_SEED, &provider_id),
            (PEER_INVITATION_GUIDE_SEED, &invitation_id),
        ] {
            assert_eq!(
                std::fs::read(temp.path().join(format!("{seed}.sha256"))).unwrap(),
                papyrus::protected_library::seed_record(id, &store.package_dir(id)).unwrap()
            );
        }

        let provider = store.read(&provider_id).unwrap().body_html;
        assert!(provider.contains(LLM_PROVIDER_GUIDE_MARKER));
        assert_eq!(provider.matches("data:image/png;base64,").count(), 2);
        assert!(!provider.contains("{{MODEL_PREPARATION_PNG}}"));
        assert!(!provider.contains("{{PROVIDER_KEYS_PNG}}"));
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-045
        // COUNTEREXAMPLE: a company has no key-creation link, or the guide
        // links to GitHub.
        for required in [
            // Issue #1228: keys live on the Settings API keys page.
            "Settings",
            "API keys",
            "Add credential",
            "Save",
            "Stop",
            "Loading the model",
            "Needs key",
            "OpenAI",
            "Anthropic",
            "xAI",
            "Google Gemini",
            "Moonshot",
            "DeepSeek",
            "Ollama Cloud",
            "Keychain",
            "20 GB",
            "64 GB",
            "model on this Mac",
        ] {
            assert!(
                provider.contains(required),
                "missing provider copy: {required}"
            );
        }
        for stale in [
            "papyrus.yaml",
            "PAPYRUS_",
            "mistral.rs",
            "huggingface",
            "github.com",
            "ollama pull",
            "api_key_env",
            "key dialog",
        ] {
            assert!(
                !provider.contains(stale),
                "the provider guide still teaches a developer path: {stale}"
            );
        }
        let key_pages = [
            "https://platform.openai.com/api-keys",
            "https://console.anthropic.com/settings/keys",
            "https://console.x.ai",
            "https://aistudio.google.com/apikey",
            "https://platform.kimi.ai/console/api-keys",
            "https://platform.deepseek.com/api_keys",
            "https://ollama.com/settings/keys",
        ];
        assert_eq!(
            LLM_PROVIDER_GUIDE.matches(" href=").count(),
            key_pages.len(),
            "only the official key-creation pages may be linked"
        );
        for url in key_pages {
            assert!(
                LLM_PROVIDER_GUIDE.contains(&format!("href=\"{url}\"")),
                "missing key-creation link: {url}"
            );
            assert!(
                provider.contains(url),
                "seeded guide dropped key-creation link: {url}"
            );
        }
        for forbidden in ["<script", "url("] {
            assert!(
                !provider.contains(forbidden),
                "provider guide must not fetch assets: {forbidden}"
            );
        }

        let invitation = store.read(&invitation_id).unwrap().body_html;
        assert!(invitation.contains(PEER_INVITATION_GUIDE_MARKER));
        // Both dialogs are inlined, so the guide renders with no network at
        // all — and the placeholders are substituted, not shipped.
        assert_eq!(invitation.matches("data:image/png;base64,").count(), 3);
        assert!(!invitation.contains("{{INVITE_HANDOFF_PNG}}"));
        assert!(!invitation.contains("{{INVITE_REDEEM_PNG}}"));
        assert!(!invitation.contains("{{PEOPLE_TAB_PNG}}"));
        // CONFORMANCE: REQ-PAP-069 / UT-PAP-045
        // COUNTEREXAMPLE: the seeded HTML still names Connect both ways or
        // Peer-to-peer as the People control.
        // Markup-sensitive labels are checked on the bundled source: the store
        // may add anchors inside tags, so `<strong>Accept</strong>` would not
        // survive a contains() on the stored body.
        for required in [
            "<strong>Accept</strong>",
            "<strong>Waiting</strong>",
            "<strong>Take back invitation</strong>",
            "<strong>Receive</strong>",
            "<strong>Send</strong>",
            "<strong>Block</strong>",
        ] {
            assert!(
                PEER_INVITATION_GUIDE.contains(required),
                "missing invitation markup: {required}"
            );
        }
        // The substance the guide must carry, in the user's own vocabulary
        // (issue #244, #565). v1's "save the identity from the document and reply"
        // wording is gone because that is no longer how contact begins.
        for required in [
            "Invite someone",
            "Create invitation",
            "Accept invite",
            "People",
            "Write the email",
            "Copy the message",
            "does not keep the address",
            "Let people I have not met ask to connect",
            "Take back invitation",
            "only for your device",
            "person or organisation",
            "both online",
            "@media (max-width: 720px)",
            "--invite-signal",
        ] {
            assert!(
                invitation.contains(required),
                "missing invitation copy: {required}"
            );
        }
        // The superseded promise must be gone, not merely deprioritised: a
        // guide that still told the user a saved identity may reply would be
        // teaching a thing the gate now refuses.
        for stale in [
            "Add peer from document",
            "Send by email",
            "to reply directly",
            "Connect both ways",
            "Only let me send to them",
            "Use an invitation I was given",
            "Peer-to-peer",
            "Invitations you sent",
            "Disconnect",
        ] {
            assert!(
                !invitation.contains(stale),
                "the guide still teaches the superseded flow: {stale}"
            );
        }
        // Self-contained means it fetches nothing, not that it shows nothing.
        // An inline data: URI is content the document already carries, so the
        // screenshots are allowed exactly as the provider guide's are; a
        // reference that would resolve to a host is not. Scripts, links, and
        // CSS resource loads stay forbidden outright.
        for forbidden in ["<script", " href=", "url("] {
            assert!(
                !invitation.contains(forbidden),
                "invitation must be self-contained: {forbidden}"
            );
        }
        assert_eq!(
            invitation.matches(" src=").count(),
            invitation.matches(" src=\"data:image/png;base64,").count(),
            "every src in the invitation guide must be an inlined image"
        );

        seed_test_documents(&store, temp.path());
        assert_eq!(store.list().unwrap().len(), 2, "restart must not duplicate");

        // Missing durable marker adopts the already-marked invitation.
        store
            .update(&invitation_id, Some("My invitation"), None, PLAIN_CSS, None)
            .unwrap();
        std::fs::remove_file(temp.path().join(PEER_INVITATION_GUIDE_SEED)).unwrap();
        seed_test_documents(&store, temp.path());
        assert_eq!(store.list().unwrap().len(), 2);
        let adopted_invitation = store.read(&invitation_id).unwrap();
        assert_eq!(adopted_invitation.meta.title, "My invitation");
        assert!(adopted_invitation
            .body_html
            .contains(PEER_INVITATION_GUIDE_MARKER));

        // Previous provider versions update under the same document id.
        store
            .update(
                &provider_id,
                None,
                Some(&{
                    // The newest superseded version is the realistic upgrade
                    // source; the older one is covered by the array itself.
                    let previous_provider_marker = LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS[0];
                    format!("<article {previous_provider_marker}>old</article>")
                }),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        std::fs::remove_file(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap();
        seed_test_documents(&store, temp.path());
        assert!(store
            .read(&provider_id)
            .unwrap()
            .body_html
            .contains(LLM_PROVIDER_GUIDE_MARKER));
        let upgraded_provider = store.read(&provider_id).unwrap().body_html;
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-045
        // COUNTEREXAMPLE: a mutable v6 guide keeps stale prose or screenshot
        // bytes after Papyrus starts with the v7 bundle.
        assert!(upgraded_provider
            .contains("Stop</strong> to close the preparation window; preparation continues"));
        assert!(upgraded_provider.contains("Loading the model"));
        assert!(upgraded_provider.contains(&base64_encode(MODEL_PREPARATION_PNG)));
        assert!(upgraded_provider.contains(&base64_encode(PROVIDER_KEYS_PNG)));

        // The same for the invitation guide: an existing v4 copy must receive
        // v5's refreshed pictures under its own id, keeping the user's title.
        let kept_title = store.read(&invitation_id).unwrap().meta.title;
        let previous_invitation_marker = PEER_INVITATION_GUIDE_PREVIOUS_MARKERS[0];
        store
            .update(
                &invitation_id,
                None,
                Some(&format!(
                    "<article {previous_invitation_marker}>old</article>"
                )),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        std::fs::remove_file(temp.path().join(PEER_INVITATION_GUIDE_SEED)).unwrap();
        seed_test_documents(&store, temp.path());
        let upgraded = store.read(&invitation_id).unwrap();
        assert!(
            upgraded.body_html.contains(PEER_INVITATION_GUIDE_MARKER),
            "a v4 copy must upgrade in place rather than be left showing old screens"
        );
        assert!(!upgraded.body_html.contains(previous_invitation_marker));
        assert_eq!(upgraded.meta.title, kept_title, "the user's title survives");
        assert!(
            upgraded.body_html.contains("Accept invite"),
            "the upgrade must carry v5's substance, not just its marker"
        );
        assert_eq!(
            upgraded.body_html.matches("data:image/png;base64,").count(),
            3,
            "the upgraded copy carries the dialogs, inlined"
        );
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-045
        // COUNTEREXAMPLE: invitation v4 is marked upgraded while retaining any
        // of the three stale release captures.
        for current_png in [PEOPLE_TAB_PNG, INVITE_HANDOFF_PNG, INVITE_REDEEM_PNG] {
            assert!(upgraded.body_html.contains(&base64_encode(current_png)));
        }
        assert_eq!(
            store.list().unwrap().len(),
            2,
            "no duplicate guide appeared"
        );

        // Once seeded, explicit user deletion is respected on later starts.
        store.set_archived(&invitation_id, true, None).unwrap();
        store.delete(&invitation_id).unwrap();
        seed_test_documents(&store, temp.path());
        assert_eq!(store.list().unwrap().len(), 1);
        assert!(store
            .list()
            .unwrap()
            .iter()
            .all(|meta| meta.id != invitation_id));

        // CONFORMANCE: REQ-PAP-069 / UT-PAP-045
        // COUNTEREXAMPLE: bumping the seed filename recreates a guide the user
        // deleted while the previous seed file is still present.
        std::fs::remove_file(temp.path().join(PEER_INVITATION_GUIDE_SEED)).unwrap();
        std::fs::write(
            temp.path().join(PEER_INVITATION_GUIDE_PREVIOUS_SEEDS[0]),
            invitation_id.as_bytes(),
        )
        .unwrap();
        seed_test_documents(&store, temp.path());
        assert_eq!(
            store.list().unwrap().len(),
            1,
            "a previous seed file must not recreate a deleted invitation guide"
        );
        assert_eq!(
            std::fs::read(temp.path().join(PEER_INVITATION_GUIDE_SEED)).unwrap(),
            invitation_id.as_bytes(),
            "the current invitation seed must be written from the previous seed"
        );

        // Same contract for the provider guide: bumping to v7 must not
        // recreate a copy the user already deleted under v6.
        let remaining = store.list().unwrap();
        assert_eq!(remaining.len(), 1);
        store.set_archived(&remaining[0].id, true, None).unwrap();
        store.delete(&remaining[0].id).unwrap();
        std::fs::remove_file(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap();
        std::fs::write(
            temp.path().join(LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS[0]),
            remaining[0].id.as_bytes(),
        )
        .unwrap();
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-045
        // COUNTEREXAMPLE: bumping the provider seed filename recreates a
        // guide the user deleted while the previous seed file is still present.
        seed_test_documents(&store, temp.path());
        assert_eq!(
            store.list().unwrap().len(),
            0,
            "a previous provider seed file must not recreate a deleted provider guide"
        );
        assert_eq!(
            std::fs::read(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap(),
            remaining[0].id.as_bytes(),
            "the current provider seed must be written from the previous seed"
        );
    }

    /// UT-PAP-045: a guide-version upgrade that still has the previous seed
    /// file must not list the library or read unrelated documents.
    #[test]
    fn ut_pap_045_previous_seed_file_does_not_scan_the_library() {
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-045
        // COUNTEREXAMPLE: startup lists every document and reads an unrelated
        // body before noticing the previous durable seed file.
        let temp = tempfile::TempDir::new().unwrap();
        let documents_root = temp.path().join("documents");
        let store = DocumentStore::new(documents_root.clone(), TEST_NODE.to_string()).unwrap();
        let guide = store
            .create("My provider notes", "plain", PLAIN_CSS)
            .unwrap();
        store
            .update(
                &guide.id,
                None,
                Some(&format!(
                    "<article {}>old provider capture</article>",
                    LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS[0]
                )),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let unrelated = store.create("Ordinary note", "plain", PLAIN_CSS).unwrap();
        store
            .update(
                &unrelated.id,
                None,
                Some("<p>leave me</p>"),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let unreadable = store.create("Unreadable note", "plain", PLAIN_CSS).unwrap();
        std::fs::write(documents_root.join(&unreadable.id).join("meta.json"), b"{").unwrap();
        std::fs::write(
            temp.path().join(LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS[0]),
            guide.id.as_bytes(),
        )
        .unwrap();

        seed_bundled_document(
            &store,
            temp.path(),
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &render_llm_provider_guide(),
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS,
            true,
        )
        .unwrap();

        let upgraded = store.read(&guide.id).unwrap();
        assert_eq!(upgraded.meta.title, "My provider notes");
        assert!(upgraded.body_html.contains(LLM_PROVIDER_GUIDE_MARKER));
        let unrelated_body = store.read(&unrelated.id).unwrap().body_html;
        assert!(
            unrelated_body.contains("leave me"),
            "unrelated document changed: {unrelated_body}"
        );
        assert!(store.read(&unreadable.id).is_err());
        assert_eq!(
            std::fs::read(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap(),
            guide.id.as_bytes()
        );
    }

    /// UT-PAP-362: release capture refreshes migrate both existing mutable
    /// bundled guides without changing their identity or user-owned title.
    #[test]
    fn ut_pap_362_refreshed_bundled_guides_upgrade_in_place() {
        let temp = tempfile::TempDir::new().unwrap();
        let store =
            DocumentStore::new(temp.path().join("documents"), TEST_NODE.to_string()).unwrap();

        let provider = store
            .create("My provider notes", "plain", PLAIN_CSS)
            .unwrap();
        store
            .update(
                &provider.id,
                None,
                Some(&format!(
                    "<article {}>old provider capture</article>",
                    LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS[0]
                )),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let invitation = store
            .create("My connection notes", "plain", PLAIN_CSS)
            .unwrap();
        store
            .update(
                &invitation.id,
                None,
                Some(&format!(
                    "<article {}>old invitation captures</article>",
                    PEER_INVITATION_GUIDE_PREVIOUS_MARKERS[0]
                )),
                PLAIN_CSS,
                None,
            )
            .unwrap();

        seed_test_documents(&store, temp.path());

        let documents = store.list().unwrap();
        assert_eq!(documents.len(), 2, "upgrading must not duplicate a guide");
        let upgraded_provider = store.read(&provider.id).unwrap();
        let upgraded_invitation = store.read(&invitation.id).unwrap();

        // CONFORMANCE: REQ-PAP-062 / UT-PAP-362
        // COUNTEREXAMPLE: startup leaves a v6/v4 guide on stale capture bytes,
        // duplicates it, changes its identity/title, or says Stop cancels work.
        assert_eq!(upgraded_provider.meta.id, provider.id);
        assert_eq!(upgraded_provider.meta.title, "My provider notes");
        assert!(upgraded_provider
            .body_html
            .contains(LLM_PROVIDER_GUIDE_MARKER));
        assert!(upgraded_provider
            .body_html
            .contains("Stop</strong> to close the preparation window; preparation continues"));
        assert!(upgraded_provider.body_html.contains("Loading the model"));
        for current_png in [MODEL_PREPARATION_PNG, PROVIDER_KEYS_PNG] {
            assert!(upgraded_provider
                .body_html
                .contains(&base64_encode(current_png)));
        }

        assert_eq!(upgraded_invitation.meta.id, invitation.id);
        assert_eq!(upgraded_invitation.meta.title, "My connection notes");
        assert!(upgraded_invitation
            .body_html
            .contains(PEER_INVITATION_GUIDE_MARKER));
        for current_png in [PEOPLE_TAB_PNG, INVITE_HANDOFF_PNG, INVITE_REDEEM_PNG] {
            assert!(upgraded_invitation
                .body_html
                .contains(&base64_encode(current_png)));
        }

        // Issue #1228: the guides lead through the workspace rail, not the
        // header controls that 0.15.0 retired.
        // CONFORMANCE: REQ-PAP-062 / UT-PAP-362
        // COUNTEREXAMPLE: an upgraded provider guide still says to click the
        // key button in the Papyrus header or names the API credentials dialog.
        // Stored documents carry passage anchors on every element.
        let without_anchors = |html: &str| {
            let mut out = String::new();
            let mut rest = html;
            while let Some(at) = rest.find(" data-papyrus-anchor=\"") {
                out.push_str(&rest[..at]);
                let tail = &rest[at + " data-papyrus-anchor=\"".len()..];
                rest = &tail[tail.find('"').map_or(tail.len(), |end| end + 1)..];
            }
            out.push_str(rest);
            out
        };
        assert!(without_anchors(&upgraded_provider.body_html).contains(
            "Open <strong>Settings</strong> at the foot of the rail at the left and choose <strong>Accounts and API keys</strong>."
        ));
        assert!(!upgraded_provider.body_html.contains("Papyrus header"));
        assert!(!upgraded_provider
            .body_html
            .contains("<strong>API credentials</strong> dialog"));
        // CONFORMANCE: REQ-PAP-069 / UT-PAP-362
        // COUNTEREXAMPLE: an upgraded invitation guide still sends the reader
        // to People in the Papyrus header.
        assert_eq!(
            without_anchors(&upgraded_invitation.body_html)
                .matches("Open <strong>People</strong> on the Papyrus rail at the left.")
                .count(),
            2
        );
        assert!(!upgraded_invitation.body_html.contains("Papyrus header"));
        assert!(!upgraded_invitation
            .body_html
            .contains("<strong>People</strong> in the header"));
    }

    /// UT-PAP-045 regression: a downloaded/mailed guide imported back into
    /// Papyrus carries the same marker but must never become a mutable seed.
    #[test]
    fn ut_pap_045_immutable_guide_copy_is_not_a_seed_target() {
        let temp = tempfile::TempDir::new().unwrap();
        let documents_root = temp.path().join("documents");
        let store = DocumentStore::new(documents_root.clone(), TEST_NODE.to_string()).unwrap();
        let provider = render_llm_provider_guide();

        let received = store
            .create("Received provider guide", "plain", PLAIN_CSS)
            .unwrap();
        store
            .update(&received.id, None, Some(&provider), PLAIN_CSS, None)
            .unwrap();
        mark_immutable(&documents_root, &received.id, "9998-01-01T00:00:00Z");
        let received_html_path = documents_root.join(&received.id).join("document.html");
        let received_before = std::fs::read(&received_html_path).unwrap();

        seed_bundled_document(
            &store,
            temp.path(),
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &provider,
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &[],
            true,
        )
        .unwrap();
        let mutable_id =
            std::fs::read_to_string(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap();
        assert_ne!(mutable_id, received.id);
        assert!(!store.read(&mutable_id).unwrap().meta.immutable);
        assert_eq!(std::fs::read(&received_html_path).unwrap(), received_before);

        store
            .update(
                &mutable_id,
                None,
                Some(&{
                    // The newest superseded version is the realistic upgrade
                    // source; the older one is covered by the array itself.
                    let previous_provider_marker = LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS[0];
                    format!("<article {previous_provider_marker}>old</article>")
                }),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let second_received = store
            .create("Newer received guide", "plain", PLAIN_CSS)
            .unwrap();
        store
            .update(&second_received.id, None, Some(&provider), PLAIN_CSS, None)
            .unwrap();
        mark_immutable(&documents_root, &second_received.id, "9999-01-01T00:00:00Z");
        let second_path = documents_root
            .join(&second_received.id)
            .join("document.html");
        let second_before = std::fs::read(&second_path).unwrap();
        std::fs::remove_file(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap();

        seed_bundled_document(
            &store,
            temp.path(),
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &provider,
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &[],
            true,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(temp.path().join(LLM_PROVIDER_GUIDE_SEED)).unwrap(),
            mutable_id
        );
        assert!(store
            .read(&mutable_id)
            .unwrap()
            .body_html
            .contains(LLM_PROVIDER_GUIDE_MARKER));
        assert_eq!(std::fs::read(&second_path).unwrap(), second_before);
        assert_eq!(store.list().unwrap().len(), 3);
    }
}
#[cfg(test)]
mod always_on_update_tests {
    use super::*;

    /// UT-PAP-130: only a well-shaped token is carried across a relaunch, the
    /// carried-vs-generated selection carries when possible and generates
    /// otherwise, and a packaged app launch never opens the default browser.
    #[test]
    fn ut_pap_130_carried_token_and_open_decision() {
        // from_carried validates exactly as the runtime session validates.
        assert!(SessionToken::from_carried("ab".repeat(32)).is_some());
        assert!(SessionToken::from_carried("ab".repeat(31)).is_none()); // wrong length
        assert!(SessionToken::from_carried("AB".repeat(32)).is_none()); // uppercase
        assert!(SessionToken::from_carried(format!("{}z", "a".repeat(63))).is_none()); // non-hex

        // Selection: a valid carried token is used verbatim; an absent one
        // yields a fresh, well-shaped, distinct token.
        let carried = "cd".repeat(32);
        let selected = Some(carried.clone())
            .and_then(SessionToken::from_carried)
            .unwrap_or_else(SessionToken::generate);
        assert_eq!(selected.as_str(), carried);
        let generated = None
            .and_then(SessionToken::from_carried)
            .unwrap_or_else(SessionToken::generate);
        assert_eq!(generated.as_str().len(), 64);
        assert_ne!(generated.as_str(), carried);

        // CONFORMANCE: REQ-PAP-059 / UT-PAP-130
        // COUNTEREXAMPLE: a packaged app launch still calls `/usr/bin/open`
        // and a Dock click produces another Safari or Chrome tab.
        // should_open_browser truth table: an app launch never opens the
        // default browser; `--open-browser` opens regardless of app/handoff;
        // a non-app launch without the flag does not.
        assert!(!should_open_browser(true, true, false)); // app, suppressed -> none
        assert!(!should_open_browser(true, false, false)); // app, cold -> host presents
        assert!(should_open_browser(true, true, true)); // flag forces open
        assert!(should_open_browser(false, false, true)); // dev flag opens
        assert!(!should_open_browser(false, false, false)); // dev, no flag -> none

        let bootstrap = std::fs::read_to_string("src/app/bootstrap.rs").expect("bootstrap");
        let live = bootstrap
            .split("if session.is_live().await")
            .nth(1)
            .and_then(|rest| rest.split("let _data_dir_lock").next())
            .expect("live-session early return");
        assert!(
            !live.contains("open_browser_url"),
            "a live duplicate PapyrusServer must not open the default browser"
        );
    }

    /// UT-PAP-136: the bundle-declared Application Support name is honoured
    /// only when it is a plain folder name; everything else — absent, empty,
    /// path-like, traversal — falls back to the production `Papyrus`, so a
    /// hostile or malformed declaration can never redirect support files
    /// outside ~/Library/Application Support.
    #[test]
    fn ut_pap_136_support_directory_name_is_sanitized() {
        assert_eq!(resolved_support_directory_name(None), "Papyrus");
        assert_eq!(
            resolved_support_directory_name(Some("Papyrus-Rehearsal")),
            "Papyrus-Rehearsal"
        );
        for rejected in ["", ".", "..", "a/b", "a\\b", "/abs", "x\0y"] {
            assert_eq!(
                resolved_support_directory_name(Some(rejected)),
                "Papyrus",
                "{rejected:?} must fall back to the production name"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ut_pap_540_candidate_support_root_is_temporary_and_explicit() {
        // CONFORMANCE: REQ-PAP-081 / UT-PAP-540
        // COUNTEREXAMPLE: release automation falls back to, or can redirect
        // through a symlink into, the production Application Support folder.
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("candidate").join("support");
        assert_eq!(
            resolve_automation_support_root(true, Some(root.as_os_str()), temporary.path())
                .unwrap(),
            Some(root.canonicalize().unwrap())
        );
        assert_eq!(
            resolve_automation_support_root(false, Some(root.as_os_str()), temporary.path())
                .unwrap(),
            None
        );
        for rejected in [
            std::path::PathBuf::from("relative"),
            temporary.path().join("candidate/../escape"),
            temporary.path().to_path_buf(),
        ] {
            assert!(
                resolve_automation_support_root(true, Some(rejected.as_os_str()), temporary.path())
                    .is_err(),
                "{} must be rejected",
                rejected.display()
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", temporary.path().join("link")).unwrap();
            let escaped = temporary.path().join("link/tmp");
            assert!(resolve_automation_support_root(
                true,
                Some(escaped.as_os_str()),
                temporary.path()
            )
            .is_err());
        }
    }

    #[test]
    fn ut_pap_550_automation_never_opens_startup_alert() {
        // CONFORMANCE: REQ-PAP-059 / UT-PAP-550
        // COUNTEREXAMPLE: a failed signed-candidate test displays a modal
        // alert over the installed application and waits for user input.
        assert!(!startup_error_dialog_allowed(&[
            "PapyrusServer".to_string(),
            "--test-provider-environment".to_string(),
        ]));
        assert!(startup_error_dialog_allowed(&["PapyrusServer".to_string()]));
    }

    /// UT-PAP-1027 (traces to DET-PAP-234, DET-PAP-236, REQ-PAP-250; issue #1159)
    #[test]
    fn ut_pap_1027_the_server_records_why_it_could_not_start() {
        // CONFORMANCE: REQ-PAP-250 / UT-PAP-1027
        // COUNTEREXAMPLE: the recovery dialog shows a reason left over from an earlier launch, or a token.
        let temp = tempfile::tempdir().unwrap();
        let logs = temp.path().join("logs");
        let message = format!("cannot open the library: {}", "é".repeat(300));
        write_startup_error(&logs, 4242, &message).unwrap();
        let path = logs.join("startup-error.json");
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(record["pid"], 4242);
        let reason = record["reason"].as_str().unwrap();
        assert_eq!(
            reason.chars().count(),
            240,
            "cut at 240 characters, on a character boundary"
        );
        assert!(reason.starts_with("cannot open the library: é"));
        assert!(
            papyrus::private_fs::is_owner_only(&path).unwrap(),
            "the record is private"
        );
        assert!(!logs.join("startup-error.json.tmp").exists());
        // A later launch replaces the record; the host matches its pid.
        write_startup_error(&logs, 4243, "second launch").unwrap();
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(record["pid"], 4243);
        assert_eq!(record["reason"], "second launch");
    }

    // CONFORMANCE: REQ-PAP-004 / UT-PAP-048
    // COUNTEREXAMPLE: packaged app launch writes the live bearer token to
    // stdout/Papyrus.log, or omits the launch URL on direct CLI runs.
    #[test]
    fn ut_pap_048_startup_log_line_redacts_token_for_app_launch() {
        let token = "ab".repeat(32);
        let app_line = startup_log_line(7407, &token, true);
        assert_eq!(app_line, "Papyrus running: http://127.0.0.1:7407/");
        assert!(!app_line.contains("#token="));
        assert!(!app_line.contains(&token));

        let cli_line = startup_log_line(7407, &token, false);
        assert_eq!(
            cli_line,
            format!("Papyrus running: http://127.0.0.1:7407/#token={token}")
        );
    }

    /// UT-PAP-131: the graceful-shutdown transport drain is a no-op without a
    /// bound transport and completes well within its bounded window with one —
    /// exercised through the supervised registry drain that `shutdown_signal`
    /// actually calls (DET-PAP-113), so every bound profile's endpoint gets
    /// the orderly close, not only the active one.
    #[tokio::test]
    async fn ut_pap_131_bounded_transport_drain() {
        // 1. no bound transport (Transport::Disabled) -> returns promptly.
        let dir = tempfile::TempDir::new().unwrap();
        let registry = papyrus::identities::IdentityRegistry::start(
            dir.path(),
            papyrus::identities::Transport::Disabled,
        )
        .await
        .unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            registry.drain_transports(DRAIN_WINDOW),
        )
        .await
        .expect("draining with no bound transport returns immediately");

        // 2. bound local endpoints — the active profile's and an opted-in
        //    non-active profile's — drain within the window, driving close to
        //    completion (the wrapper below would elapse if it hung).
        let dir = tempfile::TempDir::new().unwrap();
        let registry = papyrus::identities::IdentityRegistry::start(
            dir.path(),
            papyrus::identities::Transport::LocalOnly,
        )
        .await
        .unwrap();
        let second = registry.create("B").await.unwrap().fingerprint;
        registry
            .set_background_reception(&second, true)
            .await
            .unwrap();
        assert_eq!(registry.bound_fingerprints().len(), 2);
        tokio::time::timeout(
            DRAIN_WINDOW + std::time::Duration::from_secs(2),
            registry.drain_transports(DRAIN_WINDOW),
        )
        .await
        .expect("draining every bound transport completes within the bounded window");
    }

    /// CONFORMANCE: REQ-PAP-135 / UT-PAP-131
    /// COUNTEREXAMPLE: a second Ctrl-C is ignored while drain or Axum waits
    /// out the 7 s hard-shutdown deadline.
    #[tokio::test]
    async fn ut_pap_131_second_signal_force_exits() {
        let forced = race_shutdown(std::future::pending::<()>(), std::future::ready(())).await;
        assert_eq!(forced, ShutdownKind::Forced);

        let graceful = race_shutdown(std::future::ready(()), std::future::pending::<()>()).await;
        assert_eq!(graceful, ShutdownKind::Graceful);
    }

    /// CONFORMANCE: REQ-PAP-135 / UT-PAP-131
    /// COUNTEREXAMPLE: the async server future returns after SIGTERM, but an
    /// in-process blocking model worker makes the implicit Tokio runtime drop
    /// wait forever and leaves the server holding its data-directory lock.
    #[test]
    fn ut_pap_131_runtime_shutdown_does_not_wait_for_blocking_worker() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc};

        let runtime = build_runtime().expect("production Tokio runtime builds");
        let release = Arc::new(AtomicBool::new(false));
        let worker_release = Arc::clone(&release);
        let (started_tx, started_rx) = mpsc::channel();
        runtime.spawn_blocking(move || {
            started_tx.send(()).unwrap();
            while !worker_release.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("blocking worker started");

        let before = std::time::Instant::now();
        shutdown_runtime(runtime);
        let elapsed = before.elapsed();
        release.store(true, Ordering::Release);
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "runtime shutdown exceeded its production bound: {elapsed:?}"
        );

        let main_source = include_str!("../main.rs");
        assert!(!main_source.contains("#[tokio::main]"));
        assert!(main_source.contains("app::bootstrap::run_main()"));
    }
}

#[cfg(test)]
mod support_config_tests {
    use super::*;

    fn identities(alternatives: &[serde_yaml::Value]) -> Vec<(String, String)> {
        alternatives
            .iter()
            .map(|entry| {
                let (provider, model) = papyrus::config::model_config_identity(entry).unwrap();
                (provider.to_owned(), model.to_owned())
            })
            .collect()
    }

    /// A minimal complete head for synthetic bundled/installed fixtures.
    const MINIMAL_HEAD: &str = "schema_version: 4\nserver:\n  port: 1\n  data_dir: ./d\nllm:\n  label: L\n  provider: ollama\n  model: local\n";

    /// TEST-EVIDENCE: UT-PAP-127
    /// UT-PAP-127: the ledger is what derives retirement, so every identity
    /// the current registry ships must hold a row — adding a model without
    /// extending the ledger fails here rather than as zombie entries on
    /// installed machines.
    #[test]
    fn shipped_ledger_covers_every_current_alternative() {
        let shipped: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let ledger = identities(shipped["llm"]["shipped"].as_sequence().unwrap());
        for identity in identities(shipped["llm"]["alternatives"].as_sequence().unwrap()) {
            assert!(
                ledger.contains(&identity),
                "llm.alternatives entry {identity:?} is missing from the llm.shipped ledger"
            );
        }
    }

    /// UT-PAP-127 steps 1–5: a legacy installed registry adopts the shipped
    /// order, labels, and blurbs, drops the retired entry, keeps the
    /// user-added entry and user-edited operational values, backfills absent
    /// keys, leaves user-owned sections alone, and is an idempotent atomic
    /// replacement.
    #[test]
    fn legacy_registry_reconciles_to_shipped_presentation_and_is_idempotent() {
        // CONFORMANCE: REQ-PAP-023 / UT-PAP-127
        // COUNTEREXAMPLE: an upgraded installation retains grok-4.6 or
        // gemini-3.7-flash, omits grok-4.7, loses user values, or rewrites
        // a second time.
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        std::fs::write(
            &installed,
            r#"schema_version: 2
server:
  port: 8123
  data_dir: ./my-data
llm:
  label: My local model
  provider: ollama
  model: llama3.2
  url: http://127.0.0.1:11434
  web_search: false
  tool_loop:
    max_iterations: 9
    max_identical_calls: 2
    max_stale_reads: 3
    max_no_progress_writes: 4
  alternatives:
    - label: Gemini 3.5 Flash · cloud
      provider: gemini
      model: gemini-3.5-flash
      url: https://generativelanguage.googleapis.com
      api_key_env: PAPYRUS_GEMINI_API_KEY
      web_search: true
    - label: Gemini 3.6 Flash · cloud
      provider: gemini
      model: gemini-3.6-flash
      url: https://generativelanguage.googleapis.com
      api_key_env: PAPYRUS_GEMINI_API_KEY
      web_search: true
    - label: Gemini 3.7 Flash · cloud
      provider: gemini
      model: gemini-3.7-flash
      url: https://generativelanguage.googleapis.com
      api_key_env: PAPYRUS_GEMINI_API_KEY
      web_search: true
    - label: Grok 4.5 · cloud
      provider: xai
      model: grok-4.5
      url: https://api.x.ai
      api_key_env: PAPYRUS_XAI_API_KEY
      web_search: true
    - label: Grok 4.6 · cloud
      provider: xai
      model: grok-4.6
      url: https://api.x.ai
      api_key_env: PAPYRUS_XAI_API_KEY
      web_search: true
    - label: Kimi K3 · cloud
      provider: moonshot
      model: kimi-k3
      url: https://api.moonshot.ai
      api_key_env: PAPYRUS_MOONSHOT_API_KEY
      web_search: true
      tool_loop:
        max_iterations: 7
        max_identical_calls: 2
        max_stale_reads: 3
        max_no_progress_writes: 4
    - label: My private endpoint
      provider: ollama
      model: private-model
      url: http://127.0.0.1:9999
      web_search: false
editing:
  strict_html: true
"#,
        )
        .unwrap();

        assert!(reconcile_support_config(&installed, &bundled).unwrap());
        let first = std::fs::read(&installed).unwrap();
        let value: serde_yaml::Value = serde_yaml::from_slice(&first).unwrap();
        let shipped: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();

        // Order: the shipped registry exactly, then the user-added entry.
        let mut expected = identities(shipped["llm"]["alternatives"].as_sequence().unwrap());
        expected.extend([
            ("gemini".into(), "gemini-3.5-flash".into()),
            ("gemini".into(), "gemini-3.6-flash".into()),
            ("gemini".into(), "gemini-3.7-flash".into()),
            ("xai".into(), "grok-4.5".into()),
            ("xai".into(), "grok-4.6".into()),
            ("ollama".into(), "private-model".into()),
        ]);
        let alternatives = value["llm"]["alternatives"].as_sequence().unwrap();
        assert_eq!(identities(alternatives), expected);

        // Discovery providers no longer ship a concrete retirement list.
        // Their current declaration is model-free; legacy/custom rows may stay
        // in support data and are excluded by the hosted catalogue projection.
        for provider in ["gemini", "xai"] {
            let current = alternatives
                .iter()
                .find(|entry| entry["provider"] == provider && entry.get("discovery").is_some())
                .unwrap();
            assert!(current.get("model").is_none());
        }

        // Presentation follows the bundle; operational edits survive.
        let kimi = alternatives
            .iter()
            .find(|entry| entry["provider"] == "moonshot" && entry["model"] == "kimi-k3")
            .unwrap();
        let shipped_kimi = shipped["llm"]["alternatives"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|entry| entry["provider"] == "moonshot" && entry["model"] == "kimi-k3")
            .unwrap();
        assert_eq!(kimi["label"], shipped_kimi["label"]);
        assert_eq!(kimi["blurb"], shipped_kimi["blurb"]);
        assert_eq!(kimi["tool_loop"]["max_iterations"].as_u64(), Some(7));
        // A key the legacy entry lacked is backfilled from the bundle.
        assert!(kimi["capabilities"]["file_upload"]["mime_types"]
            .as_sequence()
            .is_some_and(|types| !types.is_empty()));
        // The replacement identity arrives from the bundle.
        assert!(
            identities(alternatives).contains(&("xai".to_string(), "xai-catalogue".to_string()))
        );
        assert!(identities(alternatives)
            .contains(&("gemini".to_string(), "gemini-auto-router".to_string())));

        // User-owned values: primary, server, editing are untouched.
        assert_eq!(value["llm"]["label"].as_str(), Some("My local model"));
        assert_eq!(value["llm"]["model"].as_str(), Some("llama3.2"));
        assert_eq!(value["server"]["port"].as_u64(), Some(8123));
        assert_eq!(value["editing"]["strict_html"].as_bool(), Some(true));
        assert_eq!(
            value["schema_version"].as_u64(),
            shipped["schema_version"].as_u64()
        );

        // The ledger is migration data: never materialized into the user's file.
        assert!(value["llm"].as_mapping().unwrap().get("shipped").is_none());
        assert!(value["llm"].as_mapping().unwrap().get("retired").is_none());

        // Idempotence: the second run changes nothing and writes nothing.
        assert!(!reconcile_support_config(&installed, &bundled).unwrap());
        assert_eq!(std::fs::read(&installed).unwrap(), first);
    }

    /// UT-PAP-127 step 6: the gate is content, not schema version — a registry
    /// reorder shipped without a version bump (the #188/#211 regression) still
    /// reaches the installed file.
    #[test]
    fn registry_reorder_without_schema_bump_still_reconciles() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        let entry_a = "    - label: Model A\n      provider: xai\n      model: a\n";
        let entry_b = "    - label: Model B\n      provider: moonshot\n      model: b\n";
        std::fs::write(
            &bundled,
            format!("{MINIMAL_HEAD}  alternatives:\n{entry_a}{entry_b}"),
        )
        .unwrap();
        std::fs::write(
            &installed,
            format!("{MINIMAL_HEAD}  alternatives:\n{entry_b}{entry_a}"),
        )
        .unwrap();

        assert!(reconcile_support_config(&installed, &bundled).unwrap());
        let value: serde_yaml::Value =
            serde_yaml::from_slice(&std::fs::read(&installed).unwrap()).unwrap();
        assert_eq!(
            identities(value["llm"]["alternatives"].as_sequence().unwrap()),
            vec![
                ("xai".to_string(), "a".to_string()),
                ("moonshot".to_string(), "b".to_string()),
            ]
        );
    }

    /// UT-PAP-127 step 7: a primary still pointing at the bundled primary's
    /// identity adopts its presentation and backfills — while a user-set
    /// operational value on it survives. (The opposite branch — a primary
    /// pointed elsewhere stays untouched — is proven above.)
    #[test]
    fn matching_primary_adopts_bundled_presentation() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        let shipped: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let provider = shipped["llm"]["provider"].as_str().unwrap();
        let model = shipped["llm"]["model"].as_str().unwrap();
        std::fs::write(
            &installed,
            format!(
                r#"schema_version: 3
server:
  port: 1
  data_dir: ./d
llm:
  label: Stale local label
  provider: {provider}
  model: {model}
  max_tokens: 2048
editing:
  strict_html: false
"#
            ),
        )
        .unwrap();

        assert!(reconcile_support_config(&installed, &bundled).unwrap());
        let value: serde_yaml::Value =
            serde_yaml::from_slice(&std::fs::read(&installed).unwrap()).unwrap();
        assert_eq!(value["llm"]["label"], shipped["llm"]["label"]);
        assert_eq!(value["llm"]["blurb"], shipped["llm"]["blurb"]);
        // Backfilled from the bundle because the installed primary lacked it.
        assert_eq!(value["llm"]["revision"], shipped["llm"]["revision"]);
        // The user-set value wins over the bundled one.
        assert_eq!(value["llm"]["max_tokens"].as_u64(), Some(2048));
    }

    /// DET-PAP-106 (issue #346): a nested block both sides carry gains the
    /// sub-keys the installed entry lacks — the path a newly introduced
    /// `tool_loop.max_request_chars` takes into an installed file whose
    /// `tool_loop` predates it — while a user-edited sub-key survives.
    #[test]
    fn nested_tool_loop_gains_missing_sub_keys_but_keeps_edited_ones() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        let shipped: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let provider = shipped["llm"]["provider"].as_str().unwrap();
        let model = shipped["llm"]["model"].as_str().unwrap();
        std::fs::write(
            &installed,
            format!(
                r#"schema_version: 3
server:
  port: 1
  data_dir: ./d
llm:
  label: Stale local label
  provider: {provider}
  model: {model}
  tool_loop:
    max_iterations: 999
editing:
  strict_html: false
"#
            ),
        )
        .unwrap();

        assert!(reconcile_support_config(&installed, &bundled).unwrap());
        let value: serde_yaml::Value =
            serde_yaml::from_slice(&std::fs::read(&installed).unwrap()).unwrap();
        // The user-edited sub-key survives...
        assert_eq!(
            value["llm"]["tool_loop"]["max_iterations"].as_u64(),
            Some(999)
        );
        // ...while the sub-keys the installed block lacked arrive from the
        // bundle, including the newly introduced request bound.
        assert_eq!(
            value["llm"]["tool_loop"]["max_request_chars"],
            shipped["llm"]["tool_loop"]["max_request_chars"]
        );
        assert_eq!(
            value["llm"]["tool_loop"]["max_stale_reads"],
            shipped["llm"]["tool_loop"]["max_stale_reads"]
        );
        assert_eq!(
            value["llm"]["tool_loop"]["max_request_chars"].as_u64(),
            Some(0)
        );
    }

    /// UT-PAP-127 step 5: a fresh first-launch copy of the bundle already
    /// says everything the reconciliation would write, so the semantic
    /// no-write gate leaves it byte-untouched — comments and all — until a
    /// release actually changes the registry.
    #[test]
    fn fresh_bundle_copy_stays_untouched_with_its_comments() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        std::fs::write(&installed, include_str!("../../papyrus.yaml")).unwrap();

        assert!(!reconcile_support_config(&installed, &bundled).unwrap());
        let bytes = std::fs::read(&installed).unwrap();
        assert_eq!(bytes, include_str!("../../papyrus.yaml").as_bytes());
        assert!(String::from_utf8(bytes)
            .unwrap()
            .contains("# Papyrus configuration"));
    }

    /// UT-PAP-127: an installed `llm.alternatives` that is neither absent,
    /// null, nor a sequence is an explicit error — the reconciliation never
    /// silently replaces content it cannot classify.
    #[test]
    fn non_sequence_alternatives_is_an_explicit_error() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(&bundled, format!("{MINIMAL_HEAD}  alternatives: []\n")).unwrap();
        let original = format!("{MINIMAL_HEAD}  alternatives: oops\n");
        std::fs::write(&installed, &original).unwrap();

        let error = reconcile_support_config(&installed, &bundled).unwrap_err();
        assert!(error
            .to_string()
            .contains("llm.alternatives must be a sequence"));
        assert_eq!(std::fs::read(&installed).unwrap(), original.as_bytes());
    }

    /// UT-PAP-127 step 8: a malformed ledger row is an explicit error and the
    /// installed file is left unwritten — it must never silently classify a
    /// shipped entry as user-added.
    #[test]
    fn malformed_ledger_row_is_an_explicit_error() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        std::fs::write(
            &bundled,
            format!("{MINIMAL_HEAD}  alternatives: []\n  shipped:\n    - provider: gemini\n"),
        )
        .unwrap();
        std::fs::write(&installed, MINIMAL_HEAD).unwrap();

        let error = reconcile_support_config(&installed, &bundled).unwrap_err();
        assert!(error.to_string().contains("llm.shipped"));
        assert_eq!(std::fs::read(&installed).unwrap(), MINIMAL_HEAD.as_bytes());
    }
}

#[cfg(test)]
mod port_fallback_tests {
    use super::*;

    /// UT-PAP-102: the data-directory lock is exclusive — a second acquisition
    /// on the same directory fails with a clear message after the bounded wait,
    /// the lock is reacquirable once released (so a crashed instance never
    /// wedges startup), and a relaunch that races a draining server's still-held
    /// lock waits for its release rather than aborting (issue #217).
    #[tokio::test]
    async fn ut_pap_102_data_dir_lock_is_exclusive() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let first = acquire_data_dir_lock_within(dir.path(), Duration::from_millis(300))
            .await
            .expect("first instance takes the lock");

        // A second instance aimed at the same data directory is refused after
        // the bounded wait (the holder never releases within the window).
        let second = acquire_data_dir_lock_within(dir.path(), Duration::from_millis(300)).await;
        assert!(
            second.is_err(),
            "a second instance must not lock a data directory already in use"
        );
        let message = format!("{:#}", second.unwrap_err());
        assert!(
            message.contains("data directory"),
            "the error must name the data directory, got: {message}"
        );

        // Releasing the first frees the lock for a later instance — an advisory
        // lock is not left stale after the holder goes away.
        drop(first);
        let third = acquire_data_dir_lock_within(dir.path(), Duration::from_millis(300)).await;
        assert!(
            third.is_ok(),
            "the lock must be reacquirable after the holder releases it"
        );

        // A graceful update relaunch (issue #217) that starts while the previous
        // server still holds the lock during its drain waits for the release
        // rather than failing: hold the lock, drop it shortly after, and confirm
        // acquisition succeeds within a window that covers the release.
        let holder = third.unwrap();
        let releaser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            drop(holder);
        });
        let waited = acquire_data_dir_lock_within(dir.path(), Duration::from_secs(2)).await;
        assert!(
            waited.is_ok(),
            "a relaunch must wait for the draining server to release the lock"
        );
        releaser.await.unwrap();
    }

    /// UT-PAP-100: a free preferred port is used as-is; an *occupied* preferred
    /// port is never reused — the helper binds a different free port in the
    /// window, or (if the whole window is momentarily busy under parallel tests)
    /// fails cleanly. Asserting a specific in-window port would be flaky because
    /// an OS-assigned neighbour may already be held; the exhaustion path itself
    /// is pinned by UT-PAP-101.
    #[tokio::test]
    async fn ut_pap_100_scan_selects_next_free_loopback_port() {
        // (1) A free preferred port is used as-is. Retry to absorb the rare gap
        //     where a concurrent test grabs the just-released port before the
        //     helper rebinds it; a freed loopback port is almost always
        //     immediately re-bindable, so a couple of tries suffice.
        let mut held = None;
        let mut free_port = 0;
        for _ in 0..16 {
            let probe = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let candidate = probe.local_addr().unwrap().port();
            drop(probe);
            if let Ok(listener) = bind_loopback_with_fallback(candidate).await {
                if listener.local_addr().unwrap().port() == candidate {
                    free_port = candidate;
                    held = Some(listener);
                    break;
                }
                // The candidate was taken in the gap — release and retry.
            }
        }
        let bound = held.expect("a free preferred port must be usable as-is within a few tries");
        assert!(
            bound.local_addr().unwrap().ip().is_loopback(),
            "bind must be loopback"
        );

        // (2) With that port now held by `bound`, the helper must never hand back
        //     the same occupied port: it either binds a different free loopback
        //     port, or — with no ephemeral tail — fails with the clear range
        //     error if the whole window is momentarily busy.
        match bind_loopback_with_fallback(free_port).await {
            Ok(next) => {
                let next_addr = next.local_addr().unwrap();
                assert!(
                    next_addr.ip().is_loopback(),
                    "fallback bind must be loopback"
                );
                assert_ne!(
                    next_addr.port(),
                    free_port,
                    "the occupied preferred port must be skipped"
                );
            }
            Err(error) => {
                let message = format!("{error:#}");
                assert!(
                    message.contains("already in use"),
                    "a busy window must fail with the clear range error, got: {message}"
                );
            }
        }
    }

    /// UT-PAP-101: when every port in the window is occupied, the helper fails
    /// with a clear error naming the range rather than binding an out-of-window
    /// port (the ephemeral tail was removed for predictability).
    #[tokio::test]
    async fn ut_pap_101_exhausted_window_fails_clearly() {
        // Fill the whole window [base_port, base_port + PORT_FALLBACK_WINDOW).
        // If a contiguous run cannot be reserved in a racy environment, skip the
        // exhaustion assertion rather than flake.
        let base = bind_loopback_with_fallback(0).await.unwrap();
        let base_port = base.local_addr().unwrap().port();

        let mut held = vec![base];
        let mut full = true;
        for offset in 1..PORT_FALLBACK_WINDOW {
            let Some(port) = base_port.checked_add(offset) else {
                full = false;
                break;
            };
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => held.push(listener),
                Err(_) => {
                    full = false;
                    break;
                }
            }
        }

        if full {
            // Every port in the window is held → the helper must fail, not fall
            // back to an out-of-window port.
            let result = bind_loopback_with_fallback(base_port).await;
            assert!(
                result.is_err(),
                "a fully occupied window must fail rather than fall back"
            );
            let message = format!("{:#}", result.unwrap_err());
            assert!(
                message.contains("already in use"),
                "the error must explain the collision, got: {message}"
            );
        }
        drop(held);
    }
}

/// CONFORMANCE: REQ-PAP-341 / UT-PAP-615
/// COUNTEREXAMPLE: an unsupported host advertises a usable Prism client, eligibility redirects its provider, or local image/profile fields disappear.
// Local models are not part of the first Windows release (REQ-PAP-255,
// issue #1172); there every local entry reports the Windows reason.
#[cfg(not(windows))]
#[test]
fn ut_pap_615_prism_host_availability_projection_is_complete() {
    use papyrus::config::{FileUploadCapability, LlmConfig, ToolLoopConfig};
    let config = LlmConfig {
        provider: "prism".into(),
        model: papyrus::llm::gguf_pin::PRISM_MODEL.into(),
        url: String::new(),
        inference_geo: None,
        api_key_env: None,
        api_key: None,
        web_search: false,
        thinking_level: None,
        chaining: false,
        context_window: None,
        native: None,
        file_upload: Some(FileUploadCapability {
            mime_types: vec![
                "image/png".into(),
                "image/jpeg".into(),
                "image/webp".into(),
                "image/gif".into(),
            ],
        }),
        tool_loop: ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 100000,
        },
    };
    for supported in [false, true] {
        let entry = model_entry_for_host(
            "bonsai",
            "Bonsai 2 27B",
            Some("qualification pending"),
            &config,
            supported,
        )
        .unwrap();
        assert_eq!(entry.id, "bonsai");
        assert_eq!(entry.label, "Bonsai 2 27B");
        assert_eq!(entry.provider, "prism");
        assert_eq!(entry.blurb.as_deref(), Some("qualification pending"));
        assert_eq!(entry.tool_loop, config.tool_loop);
        assert_eq!(entry.file_upload, config.file_upload);
        assert!(!entry.web_search);
        assert_eq!(
            entry.unavailable_reason.as_deref(),
            if supported {
                None
            } else {
                Some("Bonsai 2 currently requires an Apple Silicon Mac.")
            }
        );
        assert_eq!(entry.client.is_some(), supported);
        if let Some(client) = entry.client {
            assert_eq!(client.name(), "prism/prism-ml/Ternary-Bonsai-2-27B-gguf");
            assert_eq!(client.context_window(), None);
        }
    }
    let actual = model_entry("bonsai", "Bonsai 2 27B", None, &config).unwrap();
    assert_eq!(
        actual.client.is_some(),
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
    );
    let mut other = config;
    other.provider = "ollama".into();
    other.model = "test".into();
    other.url = "http://127.0.0.1:11434".into();
    other.file_upload = None;
    let unaffected = model_entry_for_host("other", "Other local", None, &other, false).unwrap();
    assert!(unaffected.client.is_some());
    assert!(unaffected.unavailable_reason.is_none());
    assert_eq!(unaffected.provider, "ollama");
}

#[cfg(test)]
mod model_selection_957 {
    // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
    // COUNTEREXAMPLE: an installed profile retains either shipped local Ollama entry, loses its custom model, or keeps the obsolete static cloud guide.
    #[test]
    fn ut_pap_650_upgrade_retires_only_shipped_local_ollama_and_updates_guide() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("installed.yaml");
        let bundled = dir.path().join("bundled.yaml");
        let mut legacy: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let alternatives = legacy["llm"]["alternatives"].as_sequence_mut().unwrap();
        for (label, model) in [
            ("Llama 3.2", "llama3.2"),
            ("Gemma 4 31B (Ollama)", "gemma4:31b"),
            ("My custom local", "my-custom-model"),
        ] {
            alternatives.push(serde_yaml::from_str(&format!("label: {label}\nprovider: ollama\nmodel: {model}\nurl: http://127.0.0.1:11434\n")).unwrap());
        }
        std::fs::write(&installed, serde_yaml::to_string(&legacy).unwrap()).unwrap();
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        assert!(crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        let after: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&installed).unwrap()).unwrap();
        let alternatives = after["llm"]["alternatives"].as_sequence().unwrap();
        for retired in ["llama3.2", "gemma4:31b"] {
            assert!(!alternatives
                .iter()
                .any(|entry| entry["provider"].as_str() == Some("ollama")
                    && entry["model"].as_str() == Some(retired)));
        }
        assert!(alternatives
            .iter()
            .any(|entry| entry["model"].as_str() == Some("my-custom-model")));
        assert!(!crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        let guide = crate::app::state::LLM_PROVIDER_GUIDE;
        assert!(guide.contains("Model providers"));
        assert!(guide.contains("Refresh models"));
        assert!(guide.contains("directly from Ollama Cloud"));
        assert!(!guide.contains("offers Kimi K2.7 Code and GLM"));
        assert!(guide.contains(crate::app::state::LLM_PROVIDER_GUIDE_MARKER));
        assert!(crate::app::state::LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS
            .iter()
            .any(|marker| marker.contains("setup-v9")));
        assert!(crate::app::state::LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS
            .contains(&".llm-provider-guide-v8-seeded"));
    }
}

#[cfg(test)]
mod provider_discovery_upgrade_tests {
    const GEMINI_MIME_TYPES: [&str; 4] =
        ["application/pdf", "image/png", "image/jpeg", "image/webp"];

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-127
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: a retained old/custom Gemini entry aborts real bootstrap,
    // drops declared fields, fabricates a client, or hides unrelated fatal errors.
    // Local models are not part of the first Windows release (REQ-PAP-255,
    // issue #1172); there every local entry reports the Windows reason.
    #[cfg(not(windows))]
    #[test]
    fn ut_pap_127_gemini_floor_bootstrap_retains_unavailable_models() {
        use papyrus::config::{FileUploadCapability, LlmConfig, ToolLoopConfig};
        const POLICY_REASON: &str = "Gemini authoring models require Gemini 4 or newer.";
        let config = |id: &str, rich: bool| LlmConfig {
            provider: "gemini".into(),
            model: id.into(),
            url: "http://127.0.0.1:1".into(),
            inference_geo: None,
            api_key_env: Some("PAPYRUS_TEST_971_BOOTSTRAP_KEY".into()),
            api_key: Some("synthetic".into()),
            web_search: rich,
            thinking_level: None,
            chaining: rich,
            context_window: rich.then_some(12345),
            file_upload: rich.then(|| FileUploadCapability {
                mime_types: vec!["application/pdf".into(), "image/png".into()],
            }),
            native: None,
            tool_loop: ToolLoopConfig {
                max_iterations: 60,
                max_identical_calls: 4,
                max_stale_reads: 8,
                max_no_progress_writes: 5,
                max_request_chars: 0,
            },
        };
        let temp = tempfile::tempdir().unwrap();
        let persisted = temp.path().join("papyrus.yaml");
        let assert_entry = |cfg: &LlmConfig, eligible: bool, reason: Option<&str>, rich: bool| {
            let before = cfg.clone();
            // A retained declaration's raw bytes remain independent of the
            // runtime availability projection, including opaque owner data.
            let raw = format!(
                "model: {}\nprovider: {}\nurl: {}\nowner_extension: [retained, exact]\n",
                cfg.model, cfg.provider, cfg.url
            );
            std::fs::write(&persisted, raw.as_bytes()).unwrap();
            for supported in [false, true] {
                let blurb = rich.then_some("Owner saved description");
                let entry = super::model_entry_for_host(
                    "saved-choice",
                    "Owner saved label",
                    blurb,
                    cfg,
                    supported,
                )
                .expect("factory eligibility is availability, not an application startup error");
                assert_eq!(entry.id, "saved-choice");
                assert_eq!(entry.label, "Owner saved label");
                assert_eq!(entry.provider, cfg.provider);
                assert_eq!(entry.blurb.as_deref(), blurb);
                assert_eq!(entry.tool_loop, cfg.tool_loop);
                assert_eq!(entry.file_upload, cfg.file_upload);
                assert_eq!(entry.web_search, cfg.web_search);
                assert_eq!(entry.unavailable_reason.as_deref(), reason);
                assert_eq!(entry.client.is_some(), eligible);
                if let Some(client) = entry.client {
                    assert_eq!(
                        client.name(),
                        if cfg.model == "gemini-auto-router" {
                            "gemini/automatic".into()
                        } else {
                            format!("{}/{}", cfg.provider, cfg.model)
                        }
                    );
                }
                assert_eq!(*cfg, before);
                assert_eq!(std::fs::read(&persisted).unwrap(), raw.as_bytes());
            }
        };
        for family in ["flash-lite", "flash", "pro", "argon"] {
            for (version, eligible) in [
                ("2.5", false),
                ("3", false),
                ("3.1", false),
                ("3.4", false),
                ("3.5", false),
                ("3.10", false),
                ("4.1", true),
                ("4", true),
                ("3.x", false),
                ("3.5.1", false),
                ("999999999999999999999999999999", false),
            ] {
                for suffix in ["", "-preview", "-preview-2026-10-14", "-image"] {
                    let id = format!("gemini-{version}-{family}{suffix}");
                    let eligible = eligible && suffix != "-image";
                    for rich in [false, true] {
                        assert_entry(
                            &config(&id, rich),
                            eligible,
                            (!eligible).then_some(POLICY_REASON),
                            rich,
                        );
                    }
                }
            }
            assert_entry(
                &config(&format!("gemini-{family}-latest"), true),
                false,
                Some(POLICY_REASON),
                true,
            );
        }
        assert_entry(&config("gemini-auto-router", true), true, None, true);
        for id in [
            "gemini-3.1-pro-preview",
            "gemini-4-argon",
            "gemini-auto-router",
        ] {
            let mut missing = config(id, false);
            missing.api_key = None;
            assert_entry(
                &missing,
                false,
                Some("API key missing: PAPYRUS_TEST_971_BOOTSTRAP_KEY"),
                false,
            );
        }
        assert_entry(
            &config("gemini-catalogue", false),
            false,
            Some("Provider catalogue declaration; choose a discovered model."),
            false,
        );
        let mut other = config("grok-3.1", false);
        other.provider = "xai".into();
        assert_entry(&other, true, None, false);
        other.provider = "ollama".into();
        other.model = "local-test".into();
        other.api_key = None;
        assert_entry(&other, true, None, false);
        let mut unsupported = config("future-model", false);
        unsupported.provider = "unsupported-provider".into();
        let before = unsupported.clone();
        let error =
            super::model_entry_for_host("bad", "Fatal unsupported", None, &unsupported, true)
                .err()
                .expect("non-Gemini provider errors remain fatal");
        assert_eq!(
            error.to_string(),
            "unsupported llm.provider 'unsupported-provider'"
        );
        assert_eq!(unsupported, before);
    }

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-127
    // COUNTEREXAMPLE: the Gemini availability fix changes the established
    // unsupported-local-engine reason/fields or changes another test's engine.
    // Local models are not part of the first Windows release (REQ-PAP-255,
    // issue #1172); there every local entry reports the Windows reason.
    #[cfg(not(windows))]
    #[test]
    fn ut_pap_127_gemini_floor_bootstrap_preserves_local_engine_gate() {
        use papyrus::config::{FileUploadCapability, LlmConfig, ToolLoopConfig};
        use papyrus::native_engine::{self, NativeEngineKind};
        const CHILD: &str = "PAPYRUS_TEST_971_BOOTSTRAP_ENGINE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // Use the actual product selector in a subprocess, rather than
            // introducing a host/engine seam or mutating parallel tests.
            let before = native_engine::selected();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "app::tests::provider_discovery_upgrade_tests::ut_pap_127_gemini_floor_bootstrap_preserves_local_engine_gate", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1").output().unwrap();
            assert!(
                result.status.success(),
                "isolated actual-engine case failed: {}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(native_engine::selected(), before);
            return;
        }
        struct RestoreEngine(NativeEngineKind);
        impl Drop for RestoreEngine {
            fn drop(&mut self) {
                native_engine::install(self.0);
            }
        }
        let original = native_engine::selected();
        let restore = RestoreEngine(original);
        native_engine::install(NativeEngineKind::MistralRs);
        assert_eq!(native_engine::selected(), NativeEngineKind::MistralRs);
        let config = LlmConfig {
            provider: "mistralrs".into(),
            model: "ggml-org/Qwen3.8-27B-GGUF".into(),
            url: String::new(),
            inference_geo: None,
            api_key_env: None,
            api_key: None,
            web_search: false,
            thinking_level: None,
            chaining: false,
            context_window: Some(32768),
            native: None,
            file_upload: Some(FileUploadCapability {
                mime_types: vec!["image/png".into()],
            }),
            tool_loop: ToolLoopConfig {
                max_iterations: 60,
                max_identical_calls: 4,
                max_stale_reads: 8,
                max_no_progress_writes: 5,
                max_request_chars: 0,
            },
        };
        let before = config.clone();
        assert!(papyrus::llm::gguf_pin::GgufPin::gguf_only(&config.model));
        for supported in [false, true] {
            let entry = super::model_entry_for_host(
                "saved-gguf",
                "Owner local label",
                Some("Owner local description"),
                &config,
                supported,
            )
            .unwrap();
            assert_eq!(entry.id, "saved-gguf");
            assert_eq!(entry.label, "Owner local label");
            assert_eq!(entry.provider, "mistralrs");
            assert_eq!(entry.blurb.as_deref(), Some("Owner local description"));
            assert_eq!(entry.tool_loop, config.tool_loop);
            assert_eq!(entry.file_upload, config.file_upload);
            assert_eq!(entry.web_search, config.web_search);
            assert_eq!(
                entry.unavailable_reason.as_deref(),
                Some("This model works with the newer local writing engine.")
            );
            assert!(entry.client.is_none());
            assert_eq!(config, before);
        }
        drop(restore);
        assert_eq!(native_engine::selected(), original);
    }

    fn google_entry(config: &mut serde_yaml::Value) -> &mut serde_yaml::Value {
        config["llm"]["alternatives"]
            .as_sequence_mut()
            .unwrap()
            .iter_mut()
            .find(|entry| entry["label"] == "Google Gemini")
            .unwrap()
    }

    // CONFORMANCE: REQ-PAP-088 / UT-PAP-127
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: a fresh shipped Auto copy has no readable MIME types,
    // gains additional types, rewrites on launch, or touches a saved document.
    #[test]
    fn ut_pap_127_gemini_upload_contract_fresh_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        let source = temp.path().join("saved-document.html");
        let source_bytes = b"<main><h1>Existing document</h1><p>Keep every saved byte.</p></main>";
        let bundle_bytes = include_str!("../../papyrus.yaml").as_bytes();
        std::fs::write(&source, source_bytes).unwrap();
        std::fs::write(&installed, bundle_bytes).unwrap();
        std::fs::write(&bundled, bundle_bytes).unwrap();
        let mut fresh: serde_yaml::Value = serde_yaml::from_slice(bundle_bytes).unwrap();
        assert_eq!(
            google_entry(&mut fresh)["capabilities"]["file_upload"]["mime_types"],
            serde_yaml::to_value(GEMINI_MIME_TYPES).unwrap()
        );
        for _ in 0..2 {
            assert!(
                !crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap()
            );
            assert_eq!(std::fs::read(&installed).unwrap(), bundle_bytes);
            assert_eq!(std::fs::read(&bundled).unwrap(), bundle_bytes);
            assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        }
    }

    // CONFORMANCE: REQ-PAP-088 / UT-PAP-127
    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: old shipped Auto/latest never gains its missing contract,
    // an explicit subset/null or custom entry is widened, unrelated settings or
    // saved content change, the old seed duplicates, or relaunch rewrites bytes.
    #[test]
    fn ut_pap_127_gemini_upload_contract_upgrade_matrix() {
        use serde_yaml::Value;
        let shipped: Value = serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let types = serde_yaml::to_value(GEMINI_MIME_TYPES).unwrap();
        for discovery in ["automatic", "latest"] {
            for declaration in [
                "absent",
                "empty",
                "subset",
                "null-upload",
                "null-capabilities",
            ] {
                let temp = tempfile::tempdir().unwrap();
                let installed = temp.path().join("installed.yaml");
                let bundled = temp.path().join("bundled.yaml");
                let source = temp.path().join("saved-document.html");
                let history = temp.path().join("saved-history.json");
                let source_bytes =
                    b"<main><h1>Existing document</h1><p>Unchanged source.</p></main>";
                let history_bytes =
                    b"[{\"role\":\"user\",\"text\":\"Keep my prior conversation.\"}]";
                std::fs::write(&source, source_bytes).unwrap();
                std::fs::write(&history, history_bytes).unwrap();
                let mut previous = shipped.clone();
                previous["server"]["port"] = Value::Number(8129.into());
                previous["server"]["data_dir"] = Value::String("./owner-data".into());
                previous["editing"]["strict_html"] = Value::Bool(true);
                previous["operator_extension"] =
                    serde_yaml::from_str("owner: preserved\nsettings: [one, two]\n").unwrap();
                // A custom primary is deliberately not the shipped primary:
                // missing capability here must not grant a provider-wide contract.
                for name in [
                    "model",
                    "capabilities",
                    "context_window",
                    "thinking_level",
                    "native",
                    "quantization",
                    "revision",
                    "device",
                    "max_tokens",
                ] {
                    previous["llm"].as_mapping_mut().unwrap().remove(name);
                }
                previous["llm"]["provider"] = Value::String("gemini".into());
                previous["llm"]["label"] = Value::String("My Google primary".into());
                previous["llm"]["discovery"] = Value::String("automatic".into());
                previous["llm"]["url"] = Value::String("http://primary.invalid".into());
                previous["llm"]["api_key_env"] = Value::String("PRIVATE_PRIMARY_KEY".into());
                let google = google_entry(&mut previous);
                google["discovery"] = Value::String(discovery.into());
                google["url"] = Value::String("http://operator-origin.invalid".into());
                google["api_key_env"] = Value::String("PRIVATE_GOOGLE_KEY".into());
                google["web_search"] = Value::Bool(true);
                google["chaining"] = Value::Bool(true);
                google["tool_loop"]["max_iterations"] = Value::Number(777.into());
                google["operational_extension"] = Value::String("preserve this field".into());
                google.as_mapping_mut().unwrap().remove("capabilities");
                match declaration {
                    "absent" => {}
                    "empty" => google["capabilities"] = Value::Mapping(Default::default()),
                    "subset" => {
                        google["capabilities"] = serde_yaml::from_str(
                            "file_upload:\n  mime_types: [image/png]\noperator_note: preserve\n",
                        )
                        .unwrap()
                    }
                    "null-upload" => {
                        google["capabilities"] =
                            serde_yaml::from_str("file_upload: null\noperator_note: preserve\n")
                                .unwrap()
                    }
                    "null-capabilities" => google["capabilities"] = Value::Null,
                    _ => unreachable!(),
                }
                let custom_latest: Value = serde_yaml::from_str("label: Custom Google discovery\nprovider: gemini\ndiscovery: latest\nurl: http://custom.invalid\napi_key_env: PRIVATE_CUSTOM_KEY\nweb_search: false\n").unwrap();
                let custom_fixed: Value = serde_yaml::from_str("label: Custom Google fixed\nprovider: gemini\nmodel: private-model\nurl: http://fixed.invalid\napi_key_env: PRIVATE_FIXED_KEY\nweb_search: false\ncapabilities:\n  file_upload:\n    mime_types: [image/jpeg]\n").unwrap();
                previous["llm"]["alternatives"]
                    .as_sequence_mut()
                    .unwrap()
                    .extend([custom_latest.clone(), custom_fixed.clone()]);
                let mut expected = previous.clone();
                let expected_google = google_entry(&mut expected);
                expected_google["discovery"] = Value::String("automatic".into());
                if matches!(declaration, "absent" | "empty") {
                    expected_google["capabilities"]["file_upload"]["mime_types"] = types.clone();
                }
                let changed = discovery == "latest" || matches!(declaration, "absent" | "empty");
                if changed {
                    expected["llm"].as_mapping_mut().unwrap().remove("shipped");
                }
                let previous_bytes = serde_yaml::to_string(&previous).unwrap().into_bytes();
                std::fs::write(&installed, &previous_bytes).unwrap();
                std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
                assert_eq!(
                    crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap(),
                    changed,
                    "{discovery}/{declaration}: rewrite only for a real change"
                );
                let bytes = std::fs::read(&installed).unwrap();
                if !changed {
                    assert_eq!(
                        bytes, previous_bytes,
                        "explicit Auto declaration stays byte-identical"
                    );
                }
                let mut current: Value = serde_yaml::from_slice(&bytes).unwrap();
                assert_eq!(
                    current, expected,
                    "{discovery}/{declaration}: complete configuration"
                );
                let entries = current["llm"]["alternatives"].as_sequence().unwrap();
                assert_eq!(
                    entries
                        .iter()
                        .filter(|entry| entry["label"] == "Google Gemini")
                        .count(),
                    1
                );
                assert!(entries.contains(&custom_latest));
                assert!(entries.contains(&custom_fixed));
                let google = google_entry(&mut current);
                match declaration {
                    "absent" | "empty" => {
                        assert_eq!(google["capabilities"]["file_upload"]["mime_types"], types)
                    }
                    "subset" => assert_eq!(
                        google["capabilities"]["file_upload"]["mime_types"],
                        serde_yaml::to_value(["image/png"]).unwrap()
                    ),
                    "null-upload" => assert!(google["capabilities"]["file_upload"].is_null()),
                    "null-capabilities" => assert!(google["capabilities"].is_null()),
                    _ => unreachable!(),
                }
                assert!(
                    !crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap()
                );
                assert_eq!(std::fs::read(&installed).unwrap(), bytes);
                assert_eq!(
                    std::fs::read(&bundled).unwrap(),
                    include_str!("../../papyrus.yaml").as_bytes()
                );
                assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
                assert_eq!(std::fs::read(&history).unwrap(), history_bytes);
            }
        }
    }

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    // COUNTEREXAMPLE: the shipped latest-to-Auto transition resets origin/key/tool settings, duplicates the old seed, retires custom Google discovery or rewrites every launch.
    #[test]
    fn ut_pap_651_gemini_latest_to_auto_upgrade() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        let mut previous: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        let google = previous["llm"]["alternatives"]
            .as_sequence_mut()
            .unwrap()
            .iter_mut()
            .find(|entry| entry["provider"] == "gemini")
            .unwrap();
        google["discovery"] = serde_yaml::Value::String("latest".into());
        google["url"] = serde_yaml::Value::String("http://operator-origin.invalid".into());
        google["api_key_env"] = serde_yaml::Value::String("CUSTOM_GOOGLE_KEY".into());
        google["web_search"] = serde_yaml::Value::Bool(true);
        google["tool_loop"]["max_iterations"] = serde_yaml::Value::Number(777.into());
        let custom:serde_yaml::Value=serde_yaml::from_str("label: Custom Google discovery\nprovider: gemini\ndiscovery: latest\nurl: http://custom.invalid\napi_key_env: PRIVATE_GOOGLE_KEY\nweb_search: false\n").unwrap();
        let custom_fixed:serde_yaml::Value=serde_yaml::from_str("label: Custom Google fixed\nprovider: gemini\nmodel: private-model\nurl: http://private.invalid\napi_key_env: PRIVATE_GOOGLE_KEY\nweb_search: false\n").unwrap();
        previous["llm"]["alternatives"]
            .as_sequence_mut()
            .unwrap()
            .extend([custom.clone(), custom_fixed.clone()]);
        std::fs::write(&installed, serde_yaml::to_string(&previous).unwrap()).unwrap();
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        assert!(crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        let bytes = std::fs::read(&installed).unwrap();
        let current: serde_yaml::Value = serde_yaml::from_slice(&bytes).unwrap();
        let entries = current["llm"]["alternatives"].as_sequence().unwrap();
        let google = entries
            .iter()
            .find(|entry| entry["label"] == "Google Gemini")
            .unwrap();
        let mut expected = previous["llm"]["alternatives"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|entry| entry["label"] == "Google Gemini")
            .unwrap()
            .clone();
        expected["discovery"] = serde_yaml::Value::String("automatic".into());
        assert_eq!(*google, expected);
        assert!(entries.contains(&custom));
        assert!(entries.contains(&custom_fixed));
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry["label"] == "Google Gemini")
                .count(),
            1
        );
        let mut current_primary = current["llm"].clone();
        let mut previous_primary = previous["llm"].clone();
        for value in [&mut current_primary, &mut previous_primary] {
            let map = value.as_mapping_mut().unwrap();
            map.remove("alternatives");
            map.remove("shipped");
        }
        assert_eq!(current_primary, previous_primary);
        assert_eq!(current["server"], previous["server"]);
        assert_eq!(current["editing"], previous["editing"]);
        assert!(!crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        assert_eq!(std::fs::read(installed).unwrap(), bytes);
    }
    /// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
    /// COUNTEREXAMPLE: an installed Auto entry gains both discovery and model, loses operational customization, leaves a shipped concrete seed, or is rewritten on every relaunch.
    #[test]
    fn ut_pap_651_provider_discovery_upgrade() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("installed.yaml");
        let bundled = temp.path().join("bundled.yaml");
        let mut previous: serde_yaml::Value =
            serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
        for entry in previous["llm"]["alternatives"].as_sequence_mut().unwrap() {
            if let Some((provider, policy)) = entry
                .get("discovery")
                .and_then(serde_yaml::Value::as_str)
                .map(|policy| {
                    (
                        entry["provider"].as_str().unwrap().to_owned(),
                        policy.to_owned(),
                    )
                })
            {
                entry.as_mapping_mut().unwrap().remove("discovery");
                let model = match provider.as_str() {
                    "gemini" => "gemini-3.8-flash",
                    "xai" => "grok-4.7",
                    _ => papyrus::config::discovery_model(&provider, &policy).unwrap(),
                };
                entry["model"] = serde_yaml::Value::String(model.into());
                entry["tool_loop"]["max_iterations"] = serde_yaml::Value::Number(123.into());
            }
        }
        previous["llm"]["alternatives"].as_sequence_mut().unwrap().push(serde_yaml::from_str("label: Custom Google\nprovider: gemini\nmodel: my-private-1\nurl: https://private.invalid\napi_key_env: CUSTOM_KEY\nweb_search: false\ntool_loop:\n  max_iterations: 9\n  max_identical_calls: 2\n  max_stale_reads: 3\n  max_no_progress_writes: 4\n").unwrap());
        std::fs::write(&installed, serde_yaml::to_string(&previous).unwrap()).unwrap();
        std::fs::write(&bundled, include_str!("../../papyrus.yaml")).unwrap();
        assert!(crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        let first = std::fs::read(&installed).unwrap();
        let current: serde_yaml::Value = serde_yaml::from_slice(&first).unwrap();
        let alternatives = current["llm"]["alternatives"].as_sequence().unwrap();
        for provider in ["openai", "anthropic", "gemini", "xai"] {
            let entry = alternatives
                .iter()
                .find(|e| e["provider"] == provider)
                .unwrap();
            assert!(entry.get("discovery").is_some());
            assert!(entry.get("model").is_none());
            if matches!(provider, "openai" | "anthropic") {
                assert_eq!(entry["tool_loop"]["max_iterations"].as_u64(), Some(123));
            }
        }
        assert!(alternatives.iter().any(|e| e["model"] == "my-private-1"));
        assert_eq!(current["llm"]["model"], previous["llm"]["model"]);
        assert!(!crate::app::bootstrap::reconcile_support_config(&installed, &bundled).unwrap());
        assert_eq!(std::fs::read(&installed).unwrap(), first);
    }
}

// CONFORMANCE: REQ-PAP-135 / UT-PAP-788
// COUNTEREXAMPLE: a server whose macOS host died keeps serving, and the next
// launch reuses it although its helpers can no longer reach the login session (#1307).
#[tokio::test]
async fn ut_pap_788_a_host_started_server_stops_when_its_host_is_gone() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let poll = std::time::Duration::from_millis(5);
    // No host: a terminal or harness launch never stops on its own.
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(100),
        wait_for_host_exit(None, || Some(1), poll)
    )
    .await
    .is_err());
    // The host still runs: keep serving.
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(100),
        wait_for_host_exit(Some(4303), || Some(4303), poll)
    )
    .await
    .is_err());
    // The host is gone and the server was re-parented: stop.
    let parent = std::sync::Arc::new(AtomicU32::new(4303));
    let watched = {
        let parent = parent.clone();
        tokio::spawn(wait_for_host_exit(
            Some(4303),
            move || Some(parent.load(Ordering::SeqCst)),
            poll,
        ))
    };
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(!watched.is_finished());
    parent.store(1, Ordering::SeqCst);
    tokio::time::timeout(std::time::Duration::from_secs(1), watched)
        .await
        .expect("the watch ends once the host is gone")
        .unwrap();
    #[cfg(unix)]
    assert_eq!(parent_process(), Some(std::os::unix::process::parent_id()));
}

/// Issue #1587: the bundled tutorial set.
#[cfg(test)]
mod tutorial_tests {
    use papyrus::designs::DesignCatalog;
    use papyrus::library_folders::FolderIndex;
    use papyrus::store::DocumentStore;

    use super::super::state::*;
    use super::super::tutorials::*;

    const TEST_NODE: &str = "4a24b7a6586c7223eff4cee5dbfd1a1608ef1fe58c73ef9490c8d2d06e37453f";
    const PLAIN_CSS: &str = "body { font-family: sans-serif; }";

    struct Library {
        temp: tempfile::TempDir,
        store: DocumentStore,
        folders: FolderIndex,
    }

    fn library() -> Library {
        let temp = tempfile::TempDir::new().unwrap();
        let profile = temp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let store = DocumentStore::new(profile.join("documents"), TEST_NODE.to_string()).unwrap();
        let folders = FolderIndex::new(&profile).unwrap();
        Library {
            temp,
            store,
            folders,
        }
    }

    fn seed(library: &Library, tutorials: &[Tutorial]) {
        seed_tutorials(
            &library.store,
            &library.folders,
            library.temp.path(),
            PLAIN_CSS,
            tutorials,
        )
        .unwrap();
    }

    fn seed_guides(library: &Library) {
        seed_bundled_document(
            &library.store,
            library.temp.path(),
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_SEED,
            "Configure AI providers",
            &render_llm_provider_guide(),
            LLM_PROVIDER_GUIDE_MARKER,
            &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS,
            &LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS,
            true,
        )
        .unwrap();
        seed_bundled_document(
            &library.store,
            library.temp.path(),
            PLAIN_CSS,
            PEER_INVITATION_GUIDE_SEED,
            "Connect with a peer",
            &render_peer_invitation_guide(),
            PEER_INVITATION_GUIDE_MARKER,
            &PEER_INVITATION_GUIDE_PREVIOUS_MARKERS,
            &PEER_INVITATION_GUIDE_PREVIOUS_SEEDS,
            true,
        )
        .unwrap();
    }

    fn top_level_folders(library: &Library) -> Vec<papyrus::library_folders::FolderRecord> {
        library.folders.children(None).unwrap()
    }

    /// The documents in the group folders of a tutorials folder (issue #1602).
    fn filed_in_groups(library: &Library, tutorials_folder: &str) -> Vec<String> {
        library
            .folders
            .children(Some(tutorials_folder))
            .unwrap()
            .iter()
            .flat_map(|group| library.folders.documents_in(&group.id).unwrap())
            .collect()
    }

    /// The folder that holds the folder a document is in.
    fn folder_above(library: &Library, document: &str) -> Option<String> {
        let folder = library.folders.folder_for(document).unwrap()?;
        library.folders.folder(&folder).unwrap()?.parent_id
    }

    type PackageFiles = Vec<(String, Vec<u8>)>;

    /// Every file of a document package, by name.
    fn package_bytes(library: &Library, id: &str) -> PackageFiles {
        let mut files: PackageFiles = std::fs::read_dir(library.store.package_dir(id))
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn seeded_id(library: &Library, tutorial: &Tutorial) -> String {
        std::fs::read_to_string(
            library
                .temp
                .path()
                .join(tutorial.seed_for(tutorial.version)),
        )
        .unwrap()
    }

    /// UT-PAP-1114: the guides seeded on Windows describe Windows.
    #[test]
    fn ut_pap_1114_the_guides_seeded_on_windows_describe_windows() {
        // CONFORMANCE: REQ-PAP-435 / UT-PAP-1114
        // COUNTEREXAMPLE: a Windows author is told the key is in the macOS
        // Keychain, is sent to a Papyrus menu at the top of the screen, or is
        // taught dictation that Windows does not offer.
        let mac = platform_tutorials(false);
        assert_eq!(
            mac.iter().map(|t| t.slug).collect::<Vec<_>>(),
            TUTORIALS.iter().map(|t| t.slug).collect::<Vec<_>>()
        );
        let windows = platform_tutorials(true);
        assert_eq!(windows.len(), 28);
        let expected: Vec<String> = TUTORIALS
            .iter()
            .filter(|t| !["dictation", "listening"].contains(&t.slug))
            .map(|t| match t.slug {
                "choose-a-model" | "move-computer" | "updates" => format!("{}-windows", t.slug),
                slug => slug.to_string(),
            })
            .collect();
        assert_eq!(
            windows
                .iter()
                .map(|t| t.slug.to_string())
                .collect::<Vec<_>>(),
            expected
        );
        for edition in &WINDOWS_EDITIONS {
            let base = edition.slug.strip_suffix("-windows").unwrap();
            let original = TUTORIALS.iter().find(|t| t.slug == base).unwrap();
            assert_eq!(
                (edition.group, edition.title),
                (original.group, original.title)
            );
            assert!(edition.html.contains(&edition.marker_for(edition.version)));
        }

        // The sources, before pictures are inlined (base64 may hold any text).
        let guide = LLM_PROVIDER_GUIDE_WINDOWS;
        for (name, source) in std::iter::once(("provider guide", guide))
            .chain(windows.iter().map(|t| (t.slug, t.html)))
        {
            for forbidden in [
                "Mac",
                "macOS",
                "\u{2318}",
                "Finder",
                "Keychain",
                "iCloud",
                "this machine",
                "Local models",
                "<strong>Local</strong>",
            ] {
                assert!(!source.contains(forbidden), "{name} names {forbidden}");
            }
        }
        assert!(guide.contains(LLM_PROVIDER_GUIDE_WINDOWS_MARKER));
        assert!(guide.contains("Windows Credential Manager"));
        for link in [
            "https://platform.openai.com/api-keys",
            "https://console.anthropic.com/settings/keys",
            "https://console.x.ai",
            "https://aistudio.google.com/apikey",
            "https://platform.kimi.ai/console/api-keys",
            "https://platform.deepseek.com/api_keys",
            "https://ollama.com/settings/keys",
        ] {
            assert!(guide.contains(&format!("href=\"{link}\"")), "{link}");
        }
        let rendered = render_llm_provider_guide_windows();
        assert_eq!(rendered.matches("data:image/png;base64,").count(), 1);
        assert!(!rendered.contains("{{"));
        for tutorial in &windows {
            let stored = render_tutorial(tutorial);
            assert!(!stored.contains("{{"), "{}", tutorial.slug);
            assert!(
                stored.contains("data:image/webp;base64,"),
                "{} has no picture",
                tutorial.slug
            );
        }

        // Seeded into a fresh library under their own markers.
        let library = library();
        seed_bundled_document(
            &library.store,
            library.temp.path(),
            PLAIN_CSS,
            LLM_PROVIDER_GUIDE_WINDOWS_SEED,
            "Configure AI providers",
            &rendered,
            LLM_PROVIDER_GUIDE_WINDOWS_MARKER,
            &[],
            &[],
            true,
        )
        .unwrap();
        seed(&library, &windows);
        assert_eq!(library.store.list().unwrap().len(), 29);
        for tutorial in &windows {
            let body = library
                .store
                .read(&seeded_id(&library, tutorial))
                .unwrap()
                .body_html;
            assert!(body.contains(&tutorial.marker_for(1)), "{}", tutorial.slug);
        }
    }

    /// UT-PAP-961: the set seeds once, into one folder, beside the guides.
    #[test]
    fn ut_pap_961_tutorials_seed_once_into_their_folder() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-961
        // COUNTEREXAMPLE: tutorials land at the top level, a second Tutorials
        // folder appears, a guide is moved, or a second start duplicates one.
        let library = library();
        seed_guides(&library);
        let guide_ids: Vec<String> = library
            .store
            .list()
            .unwrap()
            .into_iter()
            .map(|meta| meta.id)
            .collect();
        assert_eq!(guide_ids.len(), 2);

        seed(&library, &TUTORIALS);
        let documents = library.store.list().unwrap();
        assert_eq!(documents.len(), 32);
        let folders = top_level_folders(&library);
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "Tutorials");
        assert_eq!(
            std::fs::read_to_string(library.temp.path().join(TUTORIALS_FOLDER_RECORD)).unwrap(),
            folders[0].id
        );
        assert_eq!(filed_in_groups(&library, &folders[0].id).len(), 30);
        for id in &guide_ids {
            assert_eq!(library.folders.folder_for(id).unwrap(), None);
        }
        for tutorial in TUTORIALS.iter() {
            let id = seeded_id(&library, tutorial);
            let document = library.store.read(&id).unwrap();
            assert_eq!(document.meta.title, tutorial.title);
            assert!(document
                .body_html
                .contains(&tutorial.marker_for(tutorial.version)));
            assert_eq!(
                folder_above(&library, &id).as_deref(),
                Some(folders[0].id.as_str())
            );
            assert_eq!(
                std::fs::read(
                    library
                        .temp
                        .path()
                        .join(format!("{}.sha256", tutorial.seed_for(tutorial.version)))
                )
                .unwrap(),
                papyrus::protected_library::seed_record(&id, &library.store.package_dir(&id))
                    .unwrap()
            );
        }

        let before: Vec<(String, String)> = documents
            .iter()
            .map(|meta| (meta.id.clone(), meta.modified.clone()))
            .collect();
        seed(&library, &TUTORIALS);
        let after: Vec<(String, String)> = library
            .store
            .list()
            .unwrap()
            .iter()
            .map(|meta| (meta.id.clone(), meta.modified.clone()))
            .collect();
        assert_eq!(before, after);
        assert_eq!(top_level_folders(&library).len(), 1);
    }

    /// UT-PAP-961: what the person deleted, renamed or already had is respected.
    #[test]
    fn ut_pap_961_tutorials_respect_deletion_and_the_folder() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-961
        // COUNTEREXAMPLE: a deleted tutorial or folder returns, a renamed
        // folder is ignored, or an existing Tutorials folder is duplicated.
        let library = library();
        // An existing top-level folder of that name is used.
        let existing = library.folders.create(None, "Tutorials").unwrap();
        seed(&library, &TUTORIALS[..2]);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(filed_in_groups(&library, &existing.id).len(), 2);

        // A deleted tutorial stays deleted.
        let first = seeded_id(&library, &TUTORIALS[0]);
        library.folders.remove_document(&first).unwrap();
        library.store.set_archived(&first, true, None).unwrap();
        library.store.delete(&first).unwrap();
        seed(&library, &TUTORIALS[..2]);
        assert_eq!(library.store.list().unwrap().len(), 1);

        // A renamed folder keeps receiving tutorials the library never had.
        library.folders.rename(&existing.id, "Help").unwrap();
        seed(&library, &TUTORIALS[..3]);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(top_level_folders(&library)[0].name, "Help");
        assert_eq!(
            folder_above(&library, &seeded_id(&library, &TUTORIALS[2])).as_deref(),
            Some(existing.id.as_str())
        );

        // With the folder deleted, nothing recorded comes back; a tutorial
        // the library never had goes into a new Tutorials folder.
        for tutorial in &TUTORIALS[1..3] {
            let id = seeded_id(&library, tutorial);
            library.folders.remove_document(&id).unwrap();
            library.store.set_archived(&id, true, None).unwrap();
            library.store.delete(&id).unwrap();
        }
        for group in library.folders.children(Some(&existing.id)).unwrap() {
            library
                .folders
                .remove_empty(&group.id, |_| Ok(false))
                .unwrap();
        }
        library
            .folders
            .remove_empty(&existing.id, |_| Ok(false))
            .unwrap();
        seed(&library, &TUTORIALS[..3]);
        assert!(library.store.list().unwrap().is_empty());
        assert!(top_level_folders(&library).is_empty());
        seed(&library, &TUTORIALS[..4]);
        let folders = top_level_folders(&library);
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, "Tutorials");
        assert_ne!(folders[0].id, existing.id);
        assert_eq!(library.store.list().unwrap().len(), 1);
    }

    /// UT-PAP-961: a newer version refreshes the recorded document in place.
    #[test]
    fn ut_pap_961_a_newer_tutorial_upgrades_in_place() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-961
        // COUNTEREXAMPLE: an upgrade creates a duplicate, resets a renamed
        // title, moves the document, or changes an immutable received copy.
        let library = library();
        seed(&library, &TUTORIALS[..1]);
        let id = seeded_id(&library, &TUTORIALS[0]);
        library
            .store
            .update(&id, Some("My notes on starting"), None, PLAIN_CSS, None)
            .unwrap();
        let folder = library.folders.create(None, "Kept").unwrap();
        library.folders.assign(&id, Some(&folder.id)).unwrap();

        // A received copy that carries the marker is not an upgrade target.
        let received = library
            .store
            .create("Received tutorial", "plain", PLAIN_CSS)
            .unwrap();
        let received_body = render_tutorial(&TUTORIALS[0]);
        library
            .store
            .update(&received.id, None, Some(&received_body), PLAIN_CSS, None)
            .unwrap();
        let meta_path = library.store.package_dir(&received.id).join("meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
        meta["immutable"] = serde_json::Value::Bool(true);
        std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
        let received_before = package_bytes(&library, &received.id);

        let newer = [Tutorial {
            group: TUTORIALS[0].group,
            slug: TUTORIALS[0].slug,
            title: TUTORIALS[0].title,
            version: 2,
            html: "<article data-papyrus-bundled-guide=\"tutorial-first-document-v2\"><h1>Your first document</h1><p>Refreshed.</p></article>",
        }];
        seed(&library, &newer);
        assert_eq!(library.store.list().unwrap().len(), 2);
        let upgraded = library.store.read(&id).unwrap();
        assert_eq!(upgraded.meta.title, "My notes on starting");
        assert!(upgraded.body_html.contains("Refreshed."));
        assert!(upgraded.body_html.contains(&newer[0].marker_for(2)));
        assert_eq!(
            library.folders.folder_for(&id).unwrap().as_deref(),
            Some(folder.id.as_str())
        );
        assert_eq!(seeded_id(&library, &newer[0]), id);
        assert!(library.temp.path().join(TUTORIALS[0].seed_for(1)).exists());
        assert_eq!(package_bytes(&library, &received.id), received_before);

        // Deleted before the next version: only the record moves on.
        library.folders.remove_document(&id).unwrap();
        library.store.set_archived(&id, true, None).unwrap();
        library.store.delete(&id).unwrap();
        let newest = [Tutorial {
            group: TUTORIALS[0].group,
            slug: TUTORIALS[0].slug,
            title: TUTORIALS[0].title,
            version: 3,
            html: "<article data-papyrus-bundled-guide=\"tutorial-first-document-v3\"></article>",
        }];
        seed(&library, &newest);
        assert_eq!(library.store.list().unwrap().len(), 1);
        assert!(library.temp.path().join(newest[0].seed_for(3)).exists());
    }

    /// UT-PAP-962: every rendered tutorial is complete without a network.
    #[test]
    fn ut_pap_962_rendered_tutorials_are_self_contained() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-962
        // COUNTEREXAMPLE: a tutorial keeps an unresolved picture placeholder,
        // has no picture, links to the network, or embeds something that is
        // not a WebP picture.
        assert_eq!(TUTORIALS.len(), 30);
        for (name, bytes) in IMAGES {
            assert_eq!(&bytes[..4], b"RIFF", "{name}");
            assert_eq!(&bytes[8..12], b"WEBP", "{name}");
        }
        for tutorial in TUTORIALS.iter() {
            let body = render_tutorial(tutorial);
            let marker = tutorial.marker_for(tutorial.version);
            assert_eq!(body.matches(&marker).count(), 1, "{}", tutorial.slug);
            assert!(
                body.contains(&format!("<h1>{}</h1>", tutorial.title)),
                "{}",
                tutorial.slug
            );
            let pictures = body.matches(" src=\"").count();
            assert!(pictures >= 1, "{} has no picture", tutorial.slug);
            assert_eq!(
                body.matches(" src=\"data:image/webp;base64,").count(),
                pictures,
                "{}",
                tutorial.slug
            );
            for forbidden in [
                "{{", "href=", "<script", "<style", "<link", "http://", "https://",
            ] {
                assert!(
                    !body.contains(forbidden),
                    "{} contains {forbidden}",
                    tutorial.slug
                );
            }
        }
        // The Plain design every tutorial is created in exists.
        let designs =
            DesignCatalog::load_for_launch(None, std::path::Path::new("designs")).unwrap();
        assert!(designs.css("plain").is_ok());
    }

    /// IT-PAP-341: the startup seeding step over an existing library.
    #[test]
    fn it_pap_341_an_existing_library_receives_the_tutorials() {
        // CONFORMANCE: REQ-PAP-401 / IT-PAP-341
        // COUNTEREXAMPLE: an existing library receives nothing, an authored
        // document or a guide moves or changes, or a deleted tutorial returns.
        let library = library();
        let designs =
            DesignCatalog::load_for_launch(None, std::path::Path::new("designs")).unwrap();
        // The library as a release before the tutorials left it.
        seed_guides(&library);
        let authored = library
            .store
            .create("Budget 2027", "plain", PLAIN_CSS)
            .unwrap();
        library
            .store
            .update(
                &authored.id,
                None,
                Some("<h1>Budget 2027</h1>"),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let own_folder = library.folders.create(None, "Finance").unwrap();
        library
            .folders
            .assign(&authored.id, Some(&own_folder.id))
            .unwrap();
        let before: Vec<(String, PackageFiles)> = library
            .store
            .list()
            .unwrap()
            .into_iter()
            .map(|meta| (meta.id.clone(), package_bytes(&library, &meta.id)))
            .collect();
        assert_eq!(before.len(), 3);

        let start = || {
            seed_bundled_documents(
                &library.store,
                &library.folders,
                &designs,
                library.temp.path(),
            )
            .unwrap()
        };
        start();
        // REQ-PAP-435 (issue #1703): Windows seeds its own set and its own
        // provider guide beside the one this library already holds.
        let windows = cfg!(target_os = "windows");
        let set = crate::app::tutorials::platform_tutorials(windows);
        let total =
            3 + usize::from(windows) + set.len() + crate::app::white_papers::WHITE_PAPERS.len();
        // Issue #1614 / #2092: all bundled white papers arrive beside the tutorials.
        assert_eq!(library.store.list().unwrap().len(), total);
        for (id, bytes) in &before {
            assert_eq!(&package_bytes(&library, id), bytes, "{id} changed");
        }
        assert_eq!(
            library.folders.folder_for(&authored.id).unwrap().as_deref(),
            Some(own_folder.id.as_str())
        );
        let mut names: Vec<String> = top_level_folders(&library)
            .into_iter()
            .map(|folder| folder.name)
            .collect();
        names.sort();
        assert_eq!(names, ["Finance", "Tutorials", "White papers"]);
        let tutorials_folder = library
            .folders
            .child_named(None, "Tutorials")
            .unwrap()
            .unwrap();
        assert!(library
            .folders
            .documents_in(&tutorials_folder.id)
            .unwrap()
            .is_empty());
        assert_eq!(
            library
                .folders
                .children(Some(&tutorials_folder.id))
                .unwrap()
                .len(),
            6
        );
        let filed = filed_in_groups(&library, &tutorials_folder.id);
        assert_eq!(filed.len(), set.len());
        for tutorial in set.iter() {
            let id = seeded_id(&library, tutorial);
            assert!(filed.contains(&id));
            let document = library.store.read(&id).unwrap();
            assert_eq!(document.meta.title, tutorial.title);
            assert!(!document.meta.immutable);
            assert!(!document.body_html.contains("{{IMG:"));
        }

        // A second start changes no listing.
        let listing = |library: &Library| -> Vec<(String, String)> {
            library
                .store
                .list()
                .unwrap()
                .into_iter()
                .map(|meta| (meta.id, meta.modified))
                .collect()
        };
        let settled = listing(&library);
        start();
        assert_eq!(listing(&library), settled);

        // A deleted tutorial stays deleted at the next start.
        let gone = seeded_id(&library, &set[4]);
        library.folders.remove_document(&gone).unwrap();
        library.store.set_archived(&gone, true, None).unwrap();
        library.store.delete(&gone).unwrap();
        start();
        assert_eq!(library.store.list().unwrap().len(), total - 1);
        assert_eq!(
            filed_in_groups(&library, &tutorials_folder.id).len(),
            set.len() - 1
        );
    }

    /// UT-PAP-961: a library that already holds the tutorials, added by
    /// another Mac whose records stay on that Mac, gains no second copy.
    #[test]
    fn ut_pap_961_tutorials_another_mac_added_are_not_added_again() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-961
        // COUNTEREXAMPLE: a second Mac sharing the library seeds thirty
        // duplicates, or leaves an older copy unrefreshed.
        let library = library();
        seed(&library, &TUTORIALS);
        let first = seeded_id(&library, &TUTORIALS[0]);
        // This Mac has none of the records; one tutorial is an older version.
        for tutorial in TUTORIALS.iter() {
            let seed = tutorial.seed_for(tutorial.version);
            for name in [format!("{seed}.sha256"), seed] {
                std::fs::remove_file(library.temp.path().join(name)).unwrap();
            }
        }
        std::fs::remove_file(library.temp.path().join(TUTORIALS_FOLDER_RECORD)).unwrap();
        let older = format!(
            "<article {}><h1>Your first document</h1><p>Older.</p></article>",
            TUTORIALS[0].marker_for(0)
        );
        library
            .store
            .update(&first, None, Some(&older), PLAIN_CSS, None)
            .unwrap();

        seed(&library, &TUTORIALS);
        assert_eq!(library.store.list().unwrap().len(), 30);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(seeded_id(&library, &TUTORIALS[0]), first);
        let refreshed = library.store.read(&first).unwrap().body_html;
        assert!(refreshed.contains(&TUTORIALS[0].marker_for(TUTORIALS[0].version)));
        assert!(!refreshed.contains("Older."));
        for tutorial in TUTORIALS.iter() {
            assert!(library
                .temp
                .path()
                .join(format!("{}.sha256", tutorial.seed_for(tutorial.version)))
                .exists());
        }
    }

    /// UT-PAP-973: six folders inside Tutorials, from first steps to advanced.
    #[test]
    fn ut_pap_973_tutorials_are_sorted_into_group_folders() {
        // CONFORMANCE: REQ-PAP-401 / UT-PAP-973
        // COUNTEREXAMPLE: the thirty tutorials lie flat in Tutorials, a
        // tutorial sits in another group's folder, an empty group folder is
        // created, a second folder of the same name appears, a moved tutorial
        // is put back, or seeding fails at the folder depth limit.
        assert_eq!(
            TUTORIAL_GROUPS,
            [
                "1 First steps",
                "2 More in a document",
                "3 Styles and settings",
                "4 Your library",
                "5 Sharing and review",
                "6 Advanced",
            ]
        );
        // Contiguous runs in reading order: 3, 7, 4, 5, 6 and 5.
        let mut runs: Vec<(&str, usize)> = Vec::new();
        for tutorial in TUTORIALS.iter() {
            match runs.last_mut() {
                Some((group, count)) if *group == tutorial.group => *count += 1,
                _ => runs.push((tutorial.group, 1)),
            }
        }
        assert_eq!(
            runs,
            TUTORIAL_GROUPS
                .into_iter()
                .zip([3, 7, 4, 5, 6, 5])
                .collect::<Vec<_>>()
        );
        assert_eq!(TUTORIALS[2].slug, "choose-a-model");
        assert_eq!(TUTORIALS[9].slug, "documents-that-calculate");
        assert_eq!(TUTORIALS[13].slug, "make-papyrus-yours");
        assert_eq!(TUTORIALS[18].slug, "folder-copy");
        assert_eq!(TUTORIALS[24].slug, "email-and-print");

        // (2) An empty library: six children, nothing directly in Tutorials.
        let library = library();
        seed(&library, &TUTORIALS);
        let tutorials_folder = top_level_folders(&library).remove(0);
        let names = |library: &Library, parent: &str| -> Vec<String> {
            library
                .folders
                .children(Some(parent))
                .unwrap()
                .into_iter()
                .map(|folder| folder.name)
                .collect()
        };
        assert_eq!(names(&library, &tutorials_folder.id), TUTORIAL_GROUPS);
        assert!(library
            .folders
            .documents_in(&tutorials_folder.id)
            .unwrap()
            .is_empty());
        for tutorial in TUTORIALS.iter() {
            let folder = library
                .folders
                .folder_for(&seeded_id(&library, tutorial))
                .unwrap()
                .unwrap();
            let folder = library.folders.folder(&folder).unwrap().unwrap();
            assert_eq!(folder.name, tutorial.group, "{}", tutorial.slug);
            assert_eq!(
                folder.parent_id.as_deref(),
                Some(tutorials_folder.id.as_str())
            );
        }
        // (7) A second start creates no folder and puts nothing back.
        let moved = seeded_id(&library, &TUTORIALS[0]);
        library.folders.assign(&moved, None).unwrap();
        seed(&library, &TUTORIALS);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(names(&library, &tutorials_folder.id), TUTORIAL_GROUPS);
        assert_eq!(library.folders.folder_for(&moved).unwrap(), None);
        assert_eq!(library.store.list().unwrap().len(), 30);

        // (3) Only the groups of created tutorials get a folder; (4) an
        // existing folder of a group's name is used.
        let library = self::library();
        let parent = library.folders.create(None, "Tutorials").unwrap();
        let existing = library
            .folders
            .create(Some(&parent.id), "1 First steps")
            .unwrap();
        seed(&library, &TUTORIALS[..2]);
        assert_eq!(names(&library, &parent.id), ["1 First steps"]);
        assert_eq!(library.folders.documents_in(&existing.id).unwrap().len(), 2);

        // (5) A renamed group folder keeps its tutorials; a tutorial of that
        // group the library never had gets a folder with the group's name.
        library.folders.rename(&existing.id, "Start here").unwrap();
        seed(&library, &TUTORIALS[..4]);
        assert_eq!(
            names(&library, &parent.id),
            ["1 First steps", "2 More in a document", "Start here"]
        );
        assert_eq!(library.folders.documents_in(&existing.id).unwrap().len(), 2);
        let third = library
            .folders
            .folder_for(&seeded_id(&library, &TUTORIALS[2]))
            .unwrap()
            .unwrap();
        assert_ne!(third, existing.id);
        assert_eq!(
            library.folders.folder(&third).unwrap().unwrap().name,
            "1 First steps"
        );

        // (6) Tutorials at the deepest level holds the tutorial itself.
        let library = self::library();
        let mut parent: Option<String> = None;
        for level in 1..papyrus::library_folders::MAX_FOLDER_DEPTH {
            parent = Some(
                library
                    .folders
                    .create(parent.as_deref(), &format!("Level {level}"))
                    .unwrap()
                    .id,
            );
        }
        let deep = library
            .folders
            .create(parent.as_deref(), "Tutorials")
            .unwrap();
        std::fs::write(library.temp.path().join(TUTORIALS_FOLDER_RECORD), &deep.id).unwrap();
        seed(&library, &TUTORIALS[..1]);
        assert_eq!(
            library
                .folders
                .folder_for(&seeded_id(&library, &TUTORIALS[0]))
                .unwrap()
                .as_deref(),
            Some(deep.id.as_str())
        );
        assert!(library.folders.children(Some(&deep.id)).unwrap().is_empty());
    }
}

/// Issue #1614: the bundled white paper set.
#[cfg(test)]
mod white_paper_tests {
    use papyrus::designs::DesignCatalog;
    use papyrus::library_folders::FolderIndex;
    use papyrus::store::DocumentStore;

    use super::super::state::*;
    use super::super::tutorials::{seed_tutorials, TUTORIALS, TUTORIALS_FOLDER_RECORD};
    use super::super::white_papers::*;

    const TEST_NODE: &str = "4a24b7a6586c7223eff4cee5dbfd1a1608ef1fe58c73ef9490c8d2d06e37453f";
    const PLAIN_CSS: &str = "body { font-family: sans-serif; }";

    struct Library {
        temp: tempfile::TempDir,
        store: DocumentStore,
        folders: FolderIndex,
    }

    fn library() -> Library {
        let temp = tempfile::TempDir::new().unwrap();
        let profile = temp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let store = DocumentStore::new(profile.join("documents"), TEST_NODE.to_string()).unwrap();
        let folders = FolderIndex::new(&profile).unwrap();
        Library {
            temp,
            store,
            folders,
        }
    }

    fn seed(library: &Library, papers: &[WhitePaper]) {
        seed_white_papers(
            &library.store,
            &library.folders,
            library.temp.path(),
            PLAIN_CSS,
            papers,
        )
        .unwrap();
    }

    fn seed_earlier_sets(library: &Library) {
        for (seed, title, body, marker, markers, seeds) in [
            (
                LLM_PROVIDER_GUIDE_SEED,
                "Configure AI providers",
                render_llm_provider_guide(),
                LLM_PROVIDER_GUIDE_MARKER,
                &LLM_PROVIDER_GUIDE_PREVIOUS_MARKERS[..],
                &LLM_PROVIDER_GUIDE_PREVIOUS_SEEDS[..],
            ),
            (
                PEER_INVITATION_GUIDE_SEED,
                "Connect with a peer",
                render_peer_invitation_guide(),
                PEER_INVITATION_GUIDE_MARKER,
                &PEER_INVITATION_GUIDE_PREVIOUS_MARKERS[..],
                &PEER_INVITATION_GUIDE_PREVIOUS_SEEDS[..],
            ),
        ] {
            seed_bundled_document(
                &library.store,
                library.temp.path(),
                PLAIN_CSS,
                seed,
                title,
                &body,
                marker,
                markers,
                seeds,
                true,
            )
            .unwrap();
        }
        seed_tutorials(
            &library.store,
            &library.folders,
            library.temp.path(),
            PLAIN_CSS,
            &TUTORIALS,
        )
        .unwrap();
    }

    fn top_level_folders(library: &Library) -> Vec<papyrus::library_folders::FolderRecord> {
        library.folders.children(None).unwrap()
    }

    fn seeded_id(library: &Library, paper: &WhitePaper) -> String {
        std::fs::read_to_string(library.temp.path().join(paper.seed_for(paper.version))).unwrap()
    }

    /// The stored body without the `data-papyrus-anchor` attributes the store
    /// adds to every element (DET-PAP-405): what remains is the source.
    fn without_anchors(body: &str) -> String {
        let mut out = String::with_capacity(body.len());
        let mut rest = body;
        while let Some(at) = rest.find(" data-papyrus-anchor=\"") {
            out.push_str(&rest[..at]);
            let after = &rest[at + " data-papyrus-anchor=\"".len()..];
            rest = &after[after.find('"').map_or(after.len(), |end| end + 1)..];
        }
        out.push_str(rest);
        out
    }

    fn delete(library: &Library, id: &str) {
        library.folders.remove_document(id).unwrap();
        library.store.set_archived(id, true, None).unwrap();
        library.store.delete(id).unwrap();
    }

    type PackageFiles = Vec<(String, Vec<u8>)>;

    fn package_bytes(library: &Library, id: &str) -> PackageFiles {
        let mut files: PackageFiles = std::fs::read_dir(library.store.package_dir(id))
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    fn snapshot(library: &Library) -> Vec<(String, Option<String>, PackageFiles)> {
        library
            .store
            .list()
            .unwrap()
            .into_iter()
            .map(|meta| {
                (
                    meta.id.clone(),
                    library.folders.folder_for(&meta.id).unwrap(),
                    package_bytes(library, &meta.id),
                )
            })
            .collect()
    }

    /// UT-PAP-978: thirteen papers, once, in one flat folder beside the earlier sets.
    #[test]
    fn ut_pap_978_white_papers_seed_once_into_their_folder() {
        // CONFORMANCE: REQ-PAP-403 / UT-PAP-978
        // COUNTEREXAMPLE: white papers land at the top level or in Tutorials,
        // a folder appears inside White papers, a tutorial or guide changes,
        // or a second start duplicates a paper.
        let library = library();
        seed_earlier_sets(&library);
        let earlier = snapshot(&library);
        assert_eq!(earlier.len(), 32);

        seed(&library, &WHITE_PAPERS);
        assert_eq!(library.store.list().unwrap().len(), 45);
        let folder = library
            .folders
            .child_named(None, WHITE_PAPERS_FOLDER)
            .unwrap()
            .expect("a White papers folder");
        assert_eq!(
            std::fs::read_to_string(library.temp.path().join(WHITE_PAPERS_FOLDER_RECORD)).unwrap(),
            folder.id
        );
        assert!(library
            .folders
            .children(Some(&folder.id))
            .unwrap()
            .is_empty());
        assert_eq!(library.folders.documents_in(&folder.id).unwrap().len(), 13);
        // (3) Every guide and tutorial keeps its id, body and folder.
        for entry in &earlier {
            assert!(snapshot(&library).contains(entry), "{} changed", entry.0);
        }
        for paper in WHITE_PAPERS.iter() {
            let id = seeded_id(&library, paper);
            let document = library.store.read(&id).unwrap();
            assert_eq!(document.meta.title, paper.title);
            assert!(!document.meta.immutable);
            assert_eq!(
                document
                    .body_html
                    .matches(&paper.marker_for(paper.version))
                    .count(),
                1
            );
            assert_eq!(
                library.folders.folder_for(&id).unwrap().as_deref(),
                Some(folder.id.as_str())
            );
            assert_eq!(
                std::fs::read(
                    library
                        .temp
                        .path()
                        .join(format!("{}.sha256", paper.seed_for(paper.version)))
                )
                .unwrap(),
                papyrus::protected_library::seed_record(&id, &library.store.package_dir(&id))
                    .unwrap()
            );
        }
        // (2) A second start changes nothing.
        let settled = snapshot(&library);
        seed(&library, &WHITE_PAPERS);
        assert_eq!(snapshot(&library), settled);
        assert_eq!(top_level_folders(&library).len(), 2);
    }

    /// UT-PAP-978: deletion, the renamed or deleted folder, an existing folder.
    #[test]
    fn ut_pap_978_white_papers_respect_deletion_and_the_folder() {
        // CONFORMANCE: REQ-PAP-403 / UT-PAP-978
        // COUNTEREXAMPLE: a deleted white paper or folder returns, a renamed
        // folder is ignored, or an existing White papers folder is duplicated.
        let library = library();
        let existing = library.folders.create(None, WHITE_PAPERS_FOLDER).unwrap();
        seed(&library, &WHITE_PAPERS[..2]);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(library.folders.documents_in(&existing.id).unwrap().len(), 2);

        // (4) A deleted paper stays deleted.
        delete(&library, &seeded_id(&library, &WHITE_PAPERS[0]));
        seed(&library, &WHITE_PAPERS[..2]);
        assert_eq!(library.store.list().unwrap().len(), 1);

        // A renamed folder keeps receiving papers the library never had.
        library.folders.rename(&existing.id, "Reading").unwrap();
        seed(&library, &WHITE_PAPERS[..3]);
        assert_eq!(top_level_folders(&library).len(), 1);
        assert_eq!(
            library
                .folders
                .folder_for(&seeded_id(&library, &WHITE_PAPERS[2]))
                .unwrap()
                .as_deref(),
            Some(existing.id.as_str())
        );

        // (4) The deleted folder does not return for recorded papers.
        for paper in &WHITE_PAPERS[1..3] {
            delete(&library, &seeded_id(&library, paper));
        }
        library
            .folders
            .remove_empty(&existing.id, |_| Ok(false))
            .unwrap();
        seed(&library, &WHITE_PAPERS[..3]);
        assert!(library.store.list().unwrap().is_empty());
        assert!(top_level_folders(&library).is_empty());
        seed(&library, &WHITE_PAPERS[..4]);
        let folders = top_level_folders(&library);
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].name, WHITE_PAPERS_FOLDER);
        assert_ne!(folders[0].id, existing.id);
    }

    /// UT-PAP-978: upgrade in place; markers of the two sets never cross.
    #[test]
    fn ut_pap_978_a_newer_white_paper_upgrades_in_place() {
        // CONFORMANCE: REQ-PAP-403 / UT-PAP-978
        // COUNTEREXAMPLE: an upgrade creates a duplicate or resets a title, a
        // tutorial is taken for a white paper or the reverse, or an immutable
        // copy changes.
        let library = library();
        seed(&library, &WHITE_PAPERS[..1]);
        let id = seeded_id(&library, &WHITE_PAPERS[0]);
        library
            .store
            .update(&id, Some("Our review notes"), None, PLAIN_CSS, None)
            .unwrap();
        let kept = library.folders.create(None, "Kept").unwrap();
        library.folders.assign(&id, Some(&kept.id)).unwrap();

        // (7) An immutable copy carrying a white paper marker is left alone.
        let received = library
            .store
            .create("Received paper", "plain", PLAIN_CSS)
            .unwrap();
        library
            .store
            .update(
                &received.id,
                None,
                Some(WHITE_PAPERS[0].html),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let meta_path = library.store.package_dir(&received.id).join("meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&meta_path).unwrap()).unwrap();
        meta["immutable"] = serde_json::Value::Bool(true);
        std::fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
        let received_before = package_bytes(&library, &received.id);

        // (5) A newer version refreshes the recorded document in place.
        let newer = [WhitePaper {
            slug: WHITE_PAPERS[0].slug,
            title: WHITE_PAPERS[0].title,
            version: 2,
            html: "<article data-papyrus-bundled-guide=\"white-paper-local-first-v2\"><h1>Local-first by design</h1><p>Refreshed.</p></article>",
        }];
        seed(&library, &newer);
        assert_eq!(library.store.list().unwrap().len(), 2);
        let upgraded = library.store.read(&id).unwrap();
        assert_eq!(upgraded.meta.title, "Our review notes");
        assert!(upgraded.body_html.contains("Refreshed."));
        assert_eq!(
            library.folders.folder_for(&id).unwrap().as_deref(),
            Some(kept.id.as_str())
        );
        assert_eq!(seeded_id(&library, &newer[0]), id);
        assert_eq!(package_bytes(&library, &received.id), received_before);

        // (6) Neither set is read as the other: a library holding the
        // tutorials, with no records on this computer, gets every paper, and
        // seeding the papers changes no tutorial; a paper is not a tutorial.
        let other = self::library();
        seed_tutorials(
            &other.store,
            &other.folders,
            other.temp.path(),
            PLAIN_CSS,
            &TUTORIALS,
        )
        .unwrap();
        for tutorial in TUTORIALS.iter() {
            let seed = tutorial.seed_for(tutorial.version);
            for name in [format!("{seed}.sha256"), seed] {
                std::fs::remove_file(other.temp.path().join(name)).unwrap();
            }
        }
        let tutorials_before = snapshot(&other);
        seed(&other, &WHITE_PAPERS);
        assert_eq!(other.store.list().unwrap().len(), 43);
        for entry in &tutorials_before {
            assert!(snapshot(&other).contains(entry));
        }
        std::fs::remove_file(other.temp.path().join(TUTORIALS_FOLDER_RECORD)).unwrap();
        seed_tutorials(
            &other.store,
            &other.folders,
            other.temp.path(),
            PLAIN_CSS,
            &TUTORIALS,
        )
        .unwrap();
        assert_eq!(other.store.list().unwrap().len(), 43);
        for paper in WHITE_PAPERS.iter() {
            let id = seeded_id(&other, paper);
            assert!(!other
                .store
                .read(&id)
                .unwrap()
                .body_html
                .contains("tutorial-"));
        }
    }

    /// UT-PAP-979: the stored paper is the source, self-contained.
    #[test]
    fn ut_pap_979_stored_white_papers_are_their_sources() {
        // CONFORMANCE: REQ-PAP-403 / UT-PAP-979
        // COUNTEREXAMPLE: a stored paper differs from its source, loads
        // something from the network, embeds a picture or a script, or lacks
        // its header.
        let titles = [
            ("local-first", "Local-first by design"),
            ("document-format", "The Papyrus document format"),
            ("provenance", "Versions, provenance and proof"),
            (
                "privacy",
                "Privacy and data protection in the EU, Switzerland and Asia",
            ),
            ("security", "Security architecture and threat model"),
            (
                "post-quantum-cryptography",
                "Post-quantum cryptography and crypto-agility",
            ),
            (
                "post-quantum-explained",
                "Post-quantum encryption explained in plain language",
            ),
            ("ai-you-control", "AI you control"),
            (
                "model-comparison",
                "Choosing a model: local and cloud comparison",
            ),
            ("peer-to-peer", "Peer-to-peer sharing without a cloud"),
            ("vault", "The Papyrus Vault"),
            ("design-systems", "Design systems for documents"),
            ("built-and-verified", "How Papyrus is built and verified"),
        ];
        assert_eq!(
            WHITE_PAPERS
                .iter()
                .map(|paper| (paper.slug, paper.title))
                .collect::<Vec<_>>(),
            titles
        );
        let library = library();
        seed(&library, &WHITE_PAPERS);
        for paper in WHITE_PAPERS.iter() {
            let stored = library
                .store
                .read(&seeded_id(&library, paper))
                .unwrap()
                .body_html;
            assert!(
                !paper.html.contains("data-papyrus-anchor"),
                "{}",
                paper.slug
            );
            assert_eq!(
                without_anchors(&stored),
                paper.html,
                "{} is not its source",
                paper.slug
            );
            let stored = without_anchors(&stored);
            assert_eq!(stored.matches(&paper.marker_for(paper.version)).count(), 1);
            let header = [
                "<p><strong>Papyrus white paper</strong></p>".to_string(),
                format!("<h1>{}</h1>", paper.title),
                "<p class=\"papyrus-current-as-of\">Current as of <time datetime=\"".to_string(),
            ];
            let mut from = 0;
            for part in &header {
                let at = stored[from..]
                    .find(part.as_str())
                    .unwrap_or_else(|| panic!("{} lacks {part}", paper.slug));
                from += at + part.len();
            }
            for forbidden in [
                "<img", "src=", "href", "<script", "<style", "<link", "{{", "http://", "https://",
            ] {
                assert!(
                    !stored.contains(forbidden),
                    "{} contains {forbidden}",
                    paper.slug
                );
            }
        }
        let designs =
            DesignCatalog::load_for_launch(None, std::path::Path::new("designs")).unwrap();
        assert!(designs.css("plain").is_ok());
    }

    /// IT-PAP-343: the startup seeding step over a library the previous
    /// release left.
    #[test]
    fn it_pap_343_an_existing_library_receives_the_white_papers() {
        // CONFORMANCE: REQ-PAP-403 / IT-PAP-343
        // COUNTEREXAMPLE: an existing library receives nothing, a tutorial or
        // authored document moves, or a deleted white paper returns.
        let library = library();
        let designs =
            DesignCatalog::load_for_launch(None, std::path::Path::new("designs")).unwrap();
        seed_earlier_sets(&library);
        let authored = library
            .store
            .create("Budget 2027", "plain", PLAIN_CSS)
            .unwrap();
        library
            .store
            .update(
                &authored.id,
                None,
                Some("<h1>Budget 2027</h1>"),
                PLAIN_CSS,
                None,
            )
            .unwrap();
        let own = library.folders.create(None, "Finance").unwrap();
        library.folders.assign(&authored.id, Some(&own.id)).unwrap();
        let before = snapshot(&library);
        assert_eq!(before.len(), 33);

        let start = || {
            seed_bundled_documents(
                &library.store,
                &library.folders,
                &designs,
                library.temp.path(),
            )
            .unwrap()
        };
        start();
        // REQ-PAP-435 (issue #1703): on Windows the Windows provider guide
        // and the three Windows editions join the Mac set this library holds.
        let total = 46 + if cfg!(target_os = "windows") { 4 } else { 0 };
        // (1)
        assert_eq!(library.store.list().unwrap().len(), total);
        let after = snapshot(&library);
        for entry in &before {
            assert!(after.contains(entry), "{} changed or moved", entry.0);
        }
        let mut names: Vec<String> = top_level_folders(&library)
            .into_iter()
            .map(|folder| folder.name)
            .collect();
        names.sort();
        assert_eq!(names, ["Finance", "Tutorials", "White papers"]);
        let folder = library
            .folders
            .child_named(None, WHITE_PAPERS_FOLDER)
            .unwrap()
            .unwrap();
        assert_eq!(library.folders.documents_in(&folder.id).unwrap().len(), 13);
        // (2)
        for paper in WHITE_PAPERS.iter() {
            let document = library.store.read(&seeded_id(&library, paper)).unwrap();
            assert_eq!(document.meta.title, paper.title);
            assert!(!document.meta.immutable);
            assert_eq!(without_anchors(&document.body_html), paper.html);
        }
        // (3)
        let settled = snapshot(&library);
        start();
        assert_eq!(snapshot(&library), settled);
        // (4)
        delete(&library, &seeded_id(&library, &WHITE_PAPERS[3]));
        start();
        assert_eq!(library.folders.documents_in(&folder.id).unwrap().len(), 12);
        assert_eq!(library.store.list().unwrap().len(), total - 1);
    }
}

/// CONFORMANCE: REQ-PAP-255 / UT-PAP-377
/// COUNTEREXAMPLE: Windows offers Gemma 4 31B as the default model and starts
/// a multi-gigabyte download that can never run.
#[test]
fn ut_pap_377_windows_offers_company_models_only() {
    use papyrus::config::{LlmConfig, ToolLoopConfig};
    use serde_yaml::Value;

    let shipped_text = std::fs::read_to_string("papyrus.yaml").unwrap();
    let shipped: Value = serde_yaml::from_str(&shipped_text).unwrap();
    let windows_text = papyrus::platform::company_models_only_config(&shipped_text).unwrap();
    let windows: Value = serde_yaml::from_str(&windows_text).unwrap();
    let provider = |entry: &Value| entry["provider"].as_str().unwrap().to_string();
    let local = |entry: &Value| {
        papyrus::config::serving_origin_for(
            &provider(entry),
            papyrus::native_engine::NativeEngineKind::LlamaCpp,
        )
        .unwrap()
        .local
    };
    let company: Vec<Value> = shipped["llm"]["alternatives"]
        .as_sequence()
        .unwrap()
        .iter()
        .filter(|entry| !local(entry))
        .cloned()
        .collect();
    assert!(
        local(&shipped["llm"]),
        "the shipped default is a local model"
    );

    // Google Gemini becomes the default (owner, 2026-10-22); the other
    // company models follow in shipped order.
    let gemini = company
        .iter()
        .position(|entry| provider(entry) == "gemini")
        .expect("the shipped file offers Google Gemini");
    let primary = &windows["llm"];
    assert!(!local(primary));
    assert_eq!(primary["provider"], Value::from("gemini"));
    assert_eq!(primary["label"], company[gemini]["label"]);
    let mut rest = company.clone();
    rest.remove(gemini);
    let alternatives = primary["alternatives"].as_sequence().unwrap();
    assert_eq!(alternatives.as_slice(), rest.as_slice());
    assert!(alternatives.iter().all(|entry| !local(entry)));
    for name in ["mistralrs", "prism", "ollama"] {
        assert!(
            alternatives.iter().all(|entry| provider(entry) != name),
            "{name} offered"
        );
    }
    let mut ledger = shipped["llm"]["shipped"].as_sequence().unwrap().clone();
    ledger.push(
        serde_yaml::from_str(&format!(
            "{{provider: {}, model: {}}}",
            shipped["llm"]["provider"].as_str().unwrap(),
            shipped["llm"]["model"].as_str().unwrap()
        ))
        .unwrap(),
    );
    assert_eq!(
        primary["shipped"].as_sequence().unwrap(),
        &ledger,
        "the ledger stays complete and names the replaced default"
    );
    assert_eq!(windows["dictation"]["enabled"], Value::Bool(false));
    assert!(papyrus::platform::company_models_only_config(
        "llm:\n  provider: mistralrs\n  model: m\n  alternatives: []\n"
    )
    .is_err());

    // An installed profile that still offers Gemma 4 and Bonsai loses them;
    // a company model the author added stays.
    let temp = tempfile::TempDir::new().unwrap();
    let bundled = temp.path().join("bundled-papyrus.yaml");
    std::fs::write(&bundled, &windows_text).unwrap();
    let mut installed: Value = serde_yaml::from_str(&windows_text).unwrap();
    let offered = installed["llm"]["alternatives"].as_sequence_mut().unwrap();
    for entry in shipped["llm"]["alternatives"].as_sequence().unwrap() {
        if provider(entry) == "prism" {
            offered.push(entry.clone());
        }
    }
    let mut gemma = shipped["llm"].clone();
    gemma.as_mapping_mut().unwrap().remove("alternatives");
    gemma.as_mapping_mut().unwrap().remove("shipped");
    offered.push(gemma);
    offered.push(serde_yaml::from_str("{label: Mine, provider: xai, model: grok-mine-1}").unwrap());
    let installed_path = temp.path().join("papyrus.yaml");
    std::fs::write(&installed_path, serde_yaml::to_string(&installed).unwrap()).unwrap();
    reconcile_support_config(&installed_path, &bundled).unwrap();
    let reconciled: Value =
        serde_yaml::from_str(&std::fs::read_to_string(&installed_path).unwrap()).unwrap();
    let kept = reconciled["llm"]["alternatives"].as_sequence().unwrap();
    assert!(
        kept.iter().all(|entry| !local(entry)),
        "a local entry survived on Windows"
    );
    assert!(kept.iter().any(|entry| entry["model"] == "grok-mine-1"));

    // Windows lists no local entry at all, so the picker and Settings hide
    // them; every company provider stays listed.
    for name in ["mistralrs", "prism", "ollama"] {
        assert!(
            !papyrus::platform::listed_on_platform(name, false),
            "{name} listed"
        );
        assert!(papyrus::platform::listed_on_platform(name, true));
    }
    for name in [
        "openai",
        "anthropic",
        "gemini",
        "xai",
        "moonshot",
        "deepseek",
        "ollama-cloud",
    ] {
        assert!(
            papyrus::platform::listed_on_platform(name, false),
            "{name} hidden"
        );
    }

    // At runtime a local entry is unavailable with no client; company
    // entries and the macOS behaviour are unchanged.
    let base = LlmConfig {
        provider: String::new(),
        model: "test".into(),
        url: "http://127.0.0.1:11434".into(),
        inference_geo: None,
        api_key_env: None,
        api_key: None,
        web_search: false,
        thinking_level: None,
        chaining: false,
        context_window: None,
        native: None,
        file_upload: None,
        tool_loop: ToolLoopConfig {
            max_iterations: 60,
            max_identical_calls: 3,
            max_stale_reads: 6,
            max_no_progress_writes: 3,
            max_request_chars: 100000,
        },
    };
    for name in ["mistralrs", "prism", "ollama"] {
        let config = LlmConfig {
            provider: name.into(),
            ..base.clone()
        };
        let entry = model_entry_for_platform("local", "Local", None, &config, true, false).unwrap();
        assert_eq!(
            entry.unavailable_reason.as_deref(),
            Some("Models that run on this computer are not available on Windows yet."),
            "{name}"
        );
        assert!(entry.client.is_none(), "{name} got a client");
    }
    let ollama = LlmConfig {
        provider: "ollama".into(),
        ..base.clone()
    };
    let mac = model_entry_for_platform("local", "Local", None, &ollama, true, true).unwrap();
    assert!(mac.client.is_some() && mac.unavailable_reason.is_none());
    let xai = LlmConfig {
        provider: "xai".into(),
        model: "grok-4".into(),
        url: "https://api.x.ai/v1".into(),
        api_key_env: Some("PAPYRUS_XAI_API_KEY".into()),
        api_key: Some("test-key".into()),
        ..base
    };
    let company_entry = model_entry_for_platform("xai", "xAI", None, &xai, true, false).unwrap();
    assert!(company_entry.unavailable_reason.is_none());
    assert!(company_entry.client.is_some());
}
