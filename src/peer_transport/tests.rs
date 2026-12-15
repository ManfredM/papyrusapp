//! Peer protocol and transport unit evidence.

use super::*;
use crate::consent::{Admission, ConsentStore};
use crate::ledger::identity::NodeIdentity;
use crate::ledger::{Ledger, PeerIntroduction};
use crate::peer_transport::protocol::{decode_frame, encode_frame, ConnectRequest};
use crate::reviews::{new_envelope_payload, ReviewSource, SignedReviewEnvelope};
use iroh::EndpointAddr;
use tempfile::TempDir;

#[test]
fn ut_pap_047_frame_limit_and_shape() {
    let framed = encode_frame(b"abc");
    assert_eq!(decode_frame(&framed).unwrap(), b"abc");
    assert!(decode_frame(b"short").is_err());
    let mut wrong = framed.clone();
    wrong[7] = 4;
    assert!(decode_frame(&wrong).is_err());
}

/// UT-PAP-047 (traces to DET-PAP-039/040)
#[test]
fn ut_pap_047_peer_store_imports_only_verified_introductions() {
    let author_dir = TempDir::new().unwrap();
    let recipient_dir = TempDir::new().unwrap();
    let identity = NodeIdentity::load_or_generate(&author_dir.path().join("node.key")).unwrap();
    let canonical = "<!doctype html><html><body><p>Hello</p></body></html>";
    let ledger = Ledger::new(author_dir.path().join("ledger.jsonl"));
    let intro = PeerIntroduction {
        version: 1,
        protocol: PROTOCOL.into(),
        endpoint: identity.fingerprint(),
    };
    let entry = ledger
        .record_with_peer(
            &identity,
            "hello",
            canonical.as_bytes(),
            "2026-07-12T10:00:00Z".into(),
            Some(intro),
        )
        .unwrap();
    let artifact = proof::embed(canonical, &entry).unwrap();
    let store = PeerStore::new(recipient_dir.path().to_path_buf()).unwrap();
    let first = store.import_artifact(artifact.as_bytes(), "Alice").unwrap();
    assert_eq!(first.identity, identity.fingerprint());
    assert_eq!(first.label, "Alice");
    let second = store.import_artifact(artifact.as_bytes(), "A.").unwrap();
    assert_eq!(second.first_seen, first.first_seen);
    assert_eq!(second.label, "A.");
    assert_eq!(store.list_peers().unwrap().len(), 1);

    let renamed = store
        .rename_peer(&identity.fingerprint(), "  Alice Cooper  ")
        .unwrap();
    assert_eq!(renamed.label, "Alice Cooper");
    assert_eq!(renamed.identity, second.identity);
    assert_eq!(renamed.endpoint, second.endpoint);
    assert_eq!(renamed.first_seen, second.first_seen);
    assert_eq!(renamed.last_seen, second.last_seen);
    assert!(store.rename_peer(&identity.fingerprint(), "   ").is_err());
    assert!(store
        .rename_peer(&identity.fingerprint(), &"x".repeat(81))
        .is_err());
    assert!(store.rename_peer("not-a-fingerprint", "Malformed").is_err());
    assert!(store.rename_peer(&"f".repeat(64), "Unknown").is_err());
    assert_eq!(store.peer(&identity.fingerprint()).unwrap(), renamed);

    let tampered = artifact.replace("Hello", "Changed");
    assert!(store
        .import_artifact(tampered.as_bytes(), "Mallory")
        .is_err());
    assert_eq!(store.list_peers().unwrap().len(), 1);
    let reopened = PeerStore::new(recipient_dir.path().to_path_buf()).unwrap();
    assert_eq!(
        reopened.peer(&identity.fingerprint()).unwrap().label,
        "Alice Cooper"
    );
}

fn artifact(
    dir: &Path,
    identity: &NodeIdentity,
    intro: PeerIntroduction,
    id: &str,
    text: &str,
) -> String {
    let canonical = format!(
        "<!doctype html><html><head><title>{id} &amp; shared</title></head><body><p>{text}</p></body></html>"
    );
    let ledger = Ledger::new(dir.join(format!("{id}.jsonl")));
    let entry = ledger
        .record_with_peer(
            identity,
            id,
            canonical.as_bytes(),
            "2026-07-12T10:00:00Z".into(),
            Some(intro),
        )
        .unwrap();
    proof::embed(&canonical, &entry).unwrap()
}

/// UT-PAP-133 (DET-PAP-111): the inbox groups received versions by
/// (author, document id), surfaces the latest with a deterministic
/// tie-break, retains and individually addresses every version, and never
/// writes.
#[test]
fn ut_pap_133_inbox_groups_received_versions_by_document() {
    let root = TempDir::new().unwrap();
    let store = PeerStore::new(root.path().to_path_buf()).unwrap();
    let author_a = "a".repeat(64);
    let author_b = "b".repeat(64);
    let hash = |c: char| format!("{}.html", c.to_string().repeat(64));
    let mk = |name: &str,
              author: &str,
              doc: &str,
              version: Option<u64>,
              index: u64,
              received_at: &str| ReceivedArtifact {
        line: None,
        name: name.to_string(),
        document_id: doc.to_string(),
        author: author.to_string(),
        index,
        version,
        title: format!("{doc} title"),
        timestamp: "2026-07-15T10:00:00Z".into(),
        received_at: received_at.to_string(),
        bytes: 10 + index as usize,
        drop_return: None,
    };

    // Names are content hashes, one per stored version.
    let (d1v0, d1v1, d2v0, d1b, e1, e2, legacy) = (
        hash('1'),
        hash('2'),
        hash('3'),
        hash('4'),
        hash('5'),
        hash('6'),
        hash('7'),
    );
    for name in [&d1v0, &d1v1, &d2v0, &d1b, &e1, &e2, &legacy] {
        fs::write(root.path().join("inbox").join(name), b"x").unwrap();
    }
    let rows = vec![
        mk(&d1v0, &author_a, "doc1", Some(0), 5, "2026-07-15T10:00:00Z"),
        mk(&d1v1, &author_a, "doc1", Some(1), 9, "2026-07-15T10:05:00Z"),
        mk(&d2v0, &author_a, "doc2", Some(0), 7, "2026-07-15T10:02:00Z"),
        // Same document id, different signer → its own group.
        mk(&d1b, &author_b, "doc1", Some(0), 3, "2026-07-15T10:01:00Z"),
        // Same display version, different bytes → the later publication
        // (higher signed index) is latest, even when it was received first.
        mk(&e1, &author_a, "docE", Some(2), 11, "2026-07-15T11:05:00Z"),
        mk(&e2, &author_a, "docE", Some(2), 12, "2026-07-15T11:00:00Z"),
        // Legacy row without a signed version → falls back to the index.
        mk(&legacy, &author_a, "docL", None, 20, "2026-07-15T09:00:00Z"),
    ];
    write_json_atomic(&store.inbox_index_path(), &rows).unwrap();

    let groups = store.list_inbox_grouped().unwrap();
    assert_eq!(groups.len(), 5, "one group per (author, document id)");

    let a_doc1 = groups
        .iter()
        .find(|g| g.author == author_a && g.document_id == "doc1")
        .unwrap();
    assert_eq!(a_doc1.latest.version, 1, "latest is the higher version");
    assert_eq!(a_doc1.latest.name, d1v1);
    assert_eq!(a_doc1.versions.len(), 2);
    assert_eq!(a_doc1.versions[0].version, 1, "versions are newest-first");
    assert_eq!(a_doc1.versions[1].version, 0);
    assert_eq!(
        a_doc1.versions[1].name, d1v0,
        "older version retrievable by its own name"
    );

    let b_doc1 = groups
        .iter()
        .find(|g| g.author == author_b && g.document_id == "doc1")
        .unwrap();
    assert_eq!(
        b_doc1.versions.len(),
        1,
        "a different signer is a separate group"
    );
    assert!(groups
        .iter()
        .any(|g| g.document_id == "doc2" && g.versions.len() == 1));

    let e = groups.iter().find(|g| g.document_id == "docE").unwrap();
    assert_eq!(
        e.latest.name, e2,
        "equal display version: the later publication (higher index) is latest"
    );
    assert_eq!(e.latest.version, 2);

    let l = groups.iter().find(|g| g.document_id == "docL").unwrap();
    assert_eq!(
        l.latest.version, 20,
        "legacy row falls back to the signed index"
    );

    // Grouping is a pure read: the stored index is untouched.
    let raw: Vec<ReceivedArtifact> = read_json_or_default(&store.inbox_index_path()).unwrap();
    assert_eq!(
        raw.len(),
        7,
        "grouping wrote nothing and dropped no version"
    );
}

/// UT-PAP-054 (DET-PAP-047): consuming one imported Inbox item is exact,
/// sibling-preserving, and idempotent.
#[test]
fn ut_pap_054_remove_imported_inbox_item() {
    let root = TempDir::new().unwrap();
    let store = PeerStore::new(root.path().to_path_buf()).unwrap();
    let first_name = format!("{}.html", "a".repeat(64));
    let second_name = format!("{}.html", "b".repeat(64));
    let item = |name: &str, id: &str| ReceivedArtifact {
        line: None,
        name: name.to_string(),
        document_id: id.to_string(),
        author: "c".repeat(64),
        index: 0,
        version: Some(0),
        title: id.to_string(),
        timestamp: "2026-07-15T10:00:00Z".into(),
        received_at: "2026-07-15T10:00:01Z".into(),
        bytes: 4,
        drop_return: None,
    };
    fs::write(root.path().join("inbox").join(&first_name), b"one").unwrap();
    fs::write(root.path().join("inbox").join(&second_name), b"two").unwrap();
    write_json_atomic(
        &store.inbox_index_path(),
        &vec![item(&first_name, "first"), item(&second_name, "second")],
    )
    .unwrap();

    store.remove_inbox(&first_name).unwrap();
    assert!(store.read_inbox(&first_name).is_err());
    assert_eq!(store.read_inbox(&second_name).unwrap(), b"two");
    assert_eq!(store.list_inbox().unwrap()[0].name, second_name);
    store.remove_inbox(&first_name).unwrap();
    assert_eq!(store.list_inbox().unwrap().len(), 1);
    assert!(store.remove_inbox("not-an-inbox-name").is_err());
    assert_eq!(store.list_inbox().unwrap().len(), 1);
}

/// IT-PAP-027 (traces to DET-PAP-040)
#[tokio::test]
async fn it_pap_027_two_nodes_bootstrap_and_exchange() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    let a1 = artifact(
        a_dir.path(),
        &a_id,
        a.introduction(),
        "a1",
        "first document",
    );
    b.store().import_artifact(a1.as_bytes(), "Alice").unwrap();
    let b1 = artifact(b_dir.path(), &b_id, b.introduction(), "b1", "direct reply");

    // REQ-PAP-144: holding A's signed document is not permission to send
    // to A. B can save and verify A, and nothing more, until A consents.
    assert!(
        b.send_to_addr(a.endpoint_addr(), b1.as_bytes())
            .await
            .is_err(),
        "an uninvited sender is refused"
    );
    assert!(a.store().list_inbox().unwrap().is_empty());
    assert!(a.store().peer(&b_id.fingerprint()).is_err());

    // A invites B out of band; B redeems over the real control channel.
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();

    let receipt = b
        .send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .unwrap();
    assert_eq!(receipt.author, b_id.fingerprint());
    assert_eq!(receipt.title, "b1 & shared");
    assert_eq!(receipt.index, 0);
    assert_eq!(a.store().read_inbox(&receipt.name).unwrap(), b1.as_bytes());
    // Connecting was mutual, so A can reply without a second
    // introduction — but it was the *connection* that recorded B, not the
    // delivery, and B carries no name until A gives it one.
    assert_eq!(a.store().peer(&b_id.fingerprint()).unwrap().label, "");
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented
    );

    // Additive inbox metadata remains backward-compatible: an index written
    // before `title` existed is enriched from the verified stored artifact.
    let index_path = a.store().inbox_index_path();
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
    legacy[0].as_object_mut().unwrap().remove("title");
    fs::write(&index_path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();
    let listed = a.store().list_inbox().unwrap();
    assert_eq!(listed[0].title, "b1 & shared");
    assert_eq!(listed[0].index, receipt.index);

    // A learned B from the received document, so the next send needs no
    // second out-of-band invitation. The previous connection also taught
    // iroh a current path for B's endpoint id.
    let a2 = artifact(
        a_dir.path(),
        &a_id,
        a.introduction(),
        "a2",
        "second document",
    );
    // Consent is directional: B having been let in by A says nothing
    // about A being let in by B, so B invites A in turn.
    let b_invitation = b
        .consent()
        .issue_invitation(&b_id, &b.endpoint_id(), 7, "", &[])
        .unwrap();
    a.redeem_invitation_to_addr(b.endpoint_addr(), &b_invitation, false)
        .await
        .unwrap();
    let reply = a
        .send_to_addr(b.endpoint_addr(), a2.as_bytes())
        .await
        .unwrap();
    assert_eq!(b.store().read_inbox(&reply.name).unwrap(), a2.as_bytes());

    let c_dir = TempDir::new().unwrap();
    let c_id = NodeIdentity::load_or_generate(&c_dir.path().join("node.key")).unwrap();
    let c = P2pNode::bind_local(&c_id, c_dir.path()).await.unwrap();
    let b2 = artifact(
        b_dir.path(),
        &b_id,
        b.introduction(),
        "b2",
        "must come from B",
    );
    assert!(
        c.send_to_addr(a.endpoint_addr(), b2.as_bytes())
            .await
            .is_err(),
        "unconsented C cannot carry B's artifact"
    );
    let b2_entry = proof::verify_presented(b2.as_bytes()).entry.unwrap();
    assert!(a
        .store()
        .read_inbox(&format!("{}.html", b2_entry.content_hash))
        .is_err());

    // CONFORMANCE: REQ-PAP-347 / IT-PAP-027
    // COUNTEREXAMPLE: forwarding reattributes B to C, bypasses consent/blocking,
    // mutates signed bytes, or creates a signer contact merely through delivery.
    let invite = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    c.redeem_invitation_to_addr(a.endpoint_addr(), &invite, false)
        .await
        .unwrap();
    let known_b = a.store().peer(&b_id.fingerprint()).unwrap();
    let forwarded = c
        .send_to_addr(a.endpoint_addr(), b2.as_bytes())
        .await
        .unwrap();
    assert_eq!(forwarded.author, b_id.fingerprint());
    assert_eq!(forwarded.document_id, "b2");
    assert_eq!(forwarded.title, "b2 & shared");
    assert_eq!(forwarded.version, Some(b2_entry.display_version()));
    assert_eq!(forwarded.index, b2_entry.index);
    assert_eq!(forwarded.bytes, b2.len());
    assert_eq!(
        a.store().read_inbox(&forwarded.name).unwrap(),
        b2.as_bytes()
    );
    assert_eq!(a.store().peer(&b_id.fingerprint()).unwrap(), known_b);
    assert_eq!(a.store().list_peers().unwrap().len(), 2);
    a.store().remove_inbox(&forwarded.name).unwrap();
    a.store()
        .block(&b_id.fingerprint(), "Blocked original")
        .unwrap();
    assert!(c
        .send_to_addr(a.endpoint_addr(), b2.as_bytes())
        .await
        .is_err());
    assert!(a.store().read_inbox(&forwarded.name).is_err());
    a.store().unblock(&b_id.fingerprint()).unwrap();
    let tampered_forward = b2.replace("must come from B", "changed by C");
    assert!(c
        .send_to_addr(a.endpoint_addr(), tampered_forward.as_bytes())
        .await
        .is_err());
    assert!(a.store().read_inbox(&forwarded.name).is_err());

    let tampered = a2.replace("second document", "changed in transit");
    assert!(a
        .send_to_addr(b.endpoint_addr(), tampered.as_bytes())
        .await
        .is_err());
}

/// UT-PAP-177 (traces to DET-PAP-141, issue #307): a refused knock reports
/// that it was sent, and does not pay for that silence with a claim.
#[tokio::test]
async fn ut_pap_177_a_refused_knock_reports_sent_and_records_nothing() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();
    // A registry entry, so `asked_at` has somewhere it could be stamped.
    b.store().connect_peer(&a_id.fingerprint(), "ep-a").unwrap();

    // Door shut: the sender learns only that they asked.
    assert!(!a.accept_requests());
    b.request_connection_to_addr(a.endpoint_addr(), &a_id.fingerprint(), "hello")
        .await
        .expect("a refusal is not reported to the sender");
    assert!(
        a.consent().list_requests().unwrap().is_empty(),
        "and nothing was queued, which is what the shut door means"
    );
    assert_eq!(
        b.store().peer(&a_id.fingerprint()).unwrap().asked_at,
        None,
        "what the surface withholds it does not instead assert (UT-PAP-171)"
    );

    // Door open: the same call queues the request and records the act.
    a.set_accept_requests(true);
    b.request_connection_to_addr(a.endpoint_addr(), &a_id.fingerprint(), "hello")
        .await
        .unwrap();
    assert_eq!(a.consent().list_requests().unwrap().len(), 1);
    assert!(
        b.store()
            .peer(&a_id.fingerprint())
            .unwrap()
            .asked_at
            .is_some(),
        "an ask that was actually queued is evidence"
    );

    // A redemption that fails is still the user's own business.
    let bad = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    a.store().block(&b_id.fingerprint(), "").unwrap();
    assert!(
        b.redeem_invitation_to_addr(a.endpoint_addr(), &bad, false)
            .await
            .is_err(),
        "an invitation that did not work must be reported"
    );
    a.store().unblock(&b_id.fingerprint()).unwrap();

    // A node that cannot be reached is a fact about the network, not about
    // anybody's door, and stays reportable. The address is well-formed and
    // belongs to an identity no node ever bound.
    let nowhere_dir = TempDir::new().unwrap();
    let nowhere = NodeIdentity::load_or_generate(&nowhere_dir.path().join("node.key")).unwrap();
    let addr: EndpointAddr = EndpointId::from_str(&nowhere.fingerprint()).unwrap().into();
    assert!(
        matches!(
            b.request_connection_to_addr(addr, &a_id.fingerprint(), "hello")
                .await,
            Err(P2pError::Network(_))
        ),
        "unreachable stays reportable"
    );
}

/// IT-PAP-093 (traces to SYS-PAP-083): one anchor, followed across every
/// component boundary it has to survive — the author's stored body, the
/// canonical rendering, the signature, the review transport, and the
/// receiving store. Every previous failure of this feature happened
/// *between* two components that each looked correct alone, which is why
/// this asserts the same value at each hand-off rather than only at the end.
#[tokio::test]
async fn it_pap_093_an_anchor_survives_capture_to_receipt() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // The author's document, anchored the way every write path anchors it.
    let body = crate::tools::anchor("<h1>Report</h1><p>Review me</p>");
    let authored = crate::tools::anchors(&body);
    assert_eq!(authored.len(), 2, "the author's body is anchored");

    let canonical = format!(
        "<!doctype html><html><head><title>anchored</title></head><body>{body}</body></html>"
    );
    let ledger = Ledger::new(a_dir.path().join("anchored.jsonl"));
    let entry = ledger
        .record_with_peer(
            &a_id,
            "a1",
            canonical.as_bytes(),
            "2026-07-28T10:00:00Z".into(),
            Some(a.introduction()),
        )
        .unwrap();
    let signed_source = proof::embed(&canonical, &entry).unwrap();

    // Boundary 1: publication carried every anchor into the signed bytes.
    for id in &authored {
        assert!(
            signed_source.contains(id.as_str()),
            "anchor {id} must reach the signed artifact"
        );
    }
    let published = a_dir.path().join("documents/a1/published");
    fs::create_dir_all(&published).unwrap();
    fs::write(published.join("0.html"), &signed_source).unwrap();

    // Boundary 2: the bytes the reader received carry the same anchors.
    b.store()
        .import_artifact(signed_source.as_bytes(), "Alice")
        .unwrap();
    for id in &authored {
        assert!(
            signed_source.contains(id.as_str()),
            "anchor {id} must be present in what the reader reads"
        );
    }

    // Boundary 3: the comment the reader writes carries the anchor and a
    // digest of that passage's normalized text.
    let commented = authored[1].clone();
    let source = ReviewSource {
        author: a_id.fingerprint(),
        document_id: "a1".into(),
        version: 0,
        content_hash: entry.content_hash.clone(),
    };
    let local = b
        .reviews()
        .create_local(
            "received-a1",
            source.clone(),
            &commented,
            "Review me",
            "Review me",
            "Please clarify this.",
        )
        .unwrap();
    assert_eq!(local.target.anchor, commented);

    // Boundary 4: signing and the transport leave the descriptor untouched.
    let payload = new_envelope_payload(
        source,
        a_id.fingerprint(),
        b_id.fingerprint(),
        b.endpoint_id(),
        std::slice::from_ref(&local),
    )
    .unwrap();
    let envelope = SignedReviewEnvelope::sign(payload, &b_id).unwrap();
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();
    b.send_review_to_addr(a.endpoint_addr(), &envelope.encode().unwrap())
        .await
        .unwrap();

    // Boundary 5: the author holds the same anchor and digest, unmodified,
    // and it names an element that really is in the author's own document.
    let received = a.reviews().list_received().unwrap();
    assert_eq!(received.len(), 1);
    let target = &received[0].envelope.payload.comments[0].target;
    assert_eq!(target.anchor, commented, "the anchor arrived unmodified");
    assert_eq!(
        target.content_digest, local.target.content_digest,
        "the digest arrived unmodified"
    );
    assert!(
        crate::tools::anchors(&body).contains(&target.anchor),
        "and it names a passage of the author's own document, so resolution \
             has something real to look up rather than something to recompute"
    );
}

/// IT-PAP-094 (traces to SYS-PAP-083): the claim that motivated the whole
/// change — feedback resolving in the draft the author is actually working
/// on, without a clone — and each of the three states arising from the
/// situation that should produce it. Asserting only "it resolved" would
/// pass just as well if everything reported the same thing.
#[tokio::test]
async fn it_pap_094_a_comment_resolves_in_a_later_draft_in_all_three_states() {
    let dir = TempDir::new().unwrap();
    let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
    let node = P2pNode::bind_local(&identity, dir.path()).await.unwrap();

    // Version n, as sent: three commented passages.
    let reviewed =
        crate::tools::anchor("<p>Left alone</p><p>To be reworded</p><p>To be deleted</p>");
    let ids = crate::tools::anchors(&reviewed);
    let (untouched, reworded, deleted) = (&ids[0], &ids[1], &ids[2]);

    let digest_of =
        |text: &str| crate::reviews::sha256_hex(crate::reviews::normalize_text(text).as_bytes());
    let written = [
        (untouched.clone(), digest_of("Left alone")),
        (reworded.clone(), digest_of("To be reworded")),
        (deleted.clone(), digest_of("To be deleted")),
    ];

    // The author keeps working, *without* cloning the reviewed version:
    // one passage left alone, one reworded, one deleted. The edits go
    // through the real editing path, so anchors are carried the way an
    // assistant edit or a hand edit carries them.
    let annotated = crate::tools::annotate(&reviewed);
    let pid_of = |body: &str, needle: &str| {
        crate::tools::outline(body)
            .into_iter()
            .find(|item| item.preview.contains(needle))
            .unwrap_or_else(|| panic!("no element previewing {needle:?}"))
            .id
    };
    let after_reword = crate::tools::apply(
        &annotated,
        &crate::tools::EditOp::ReplaceElement {
            id: pid_of(&annotated, "reworded"),
            html: "<p>Reworded entirely</p>".into(),
        },
        false,
    )
    .unwrap();
    let current = crate::tools::apply(
        &after_reword,
        &crate::tools::EditOp::DeleteElement {
            id: pid_of(&after_reword, "deleted"),
        },
        false,
    )
    .unwrap();

    // What the resolver looks up: the anchors present in the current draft,
    // and the text under each of them.
    let present = crate::tools::anchors(&current);
    let text_under = |anchor: &str| -> Option<String> {
        let marker = format!("data-papyrus-anchor=\"{anchor}\"");
        let start = current.find(&marker)?;
        let open = current[start..].find('>')? + start + 1;
        let close = current[open..].find("</")? + open;
        Some(current[open..close].to_string())
    };

    // Unchanged: the anchor is there and the words are the ones commented on.
    assert!(
        present.contains(untouched),
        "the untouched passage is still there"
    );
    assert_eq!(
        digest_of(&text_under(untouched).unwrap()),
        written[0].1,
        "an untouched passage must resolve as unchanged"
    );

    // Revised: the anchor survived the rewrite -- this is the property that
    // stops a reworded paragraph from looking deleted -- and the digest now
    // differs, which is what the surface reports rather than hides.
    assert!(
        present.contains(reworded),
        "a reworded passage keeps its anchor, or feedback on it is lost"
    );
    assert_ne!(
        digest_of(&text_under(reworded).unwrap()),
        written[1].1,
        "and its text is honestly reported as changed since the comment"
    );

    // Removed: the anchor is gone, which is the honest outcome. The comment
    // is not, and neither is the text it was written about.
    assert!(
        !present.contains(deleted),
        "a deleted passage takes its anchor with it"
    );

    // The exact reviewed version stays intact and provable beside the draft.
    let signed = artifact(
        dir.path(),
        &identity,
        node.introduction(),
        "later",
        "irrelevant",
    );
    assert_eq!(
        proof::verify_presented(signed.as_bytes()).verdict,
        Verdict::Verified,
        "the reviewed artifact still verifies alongside the newer draft"
    );

    // And none of this required a clone: every assertion above was made
    // against the author's own working body.
    assert_ne!(current, reviewed, "the author moved on");
    assert_eq!(
        present.len(),
        2,
        "the draft holds exactly the two surviving passages"
    );
}

/// IT-PAP-035 (traces to DET-PAP-048)
#[tokio::test]
async fn it_pap_035_two_nodes_exchange_signed_review() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    let signed_source = artifact(
        a_dir.path(),
        &a_id,
        a.introduction(),
        "a1",
        "first document",
    );
    let source_entry = proof::verify_presented(signed_source.as_bytes())
        .entry
        .unwrap();
    let published = a_dir.path().join("documents/a1/published");
    fs::create_dir_all(&published).unwrap();
    fs::write(published.join("0.html"), &signed_source).unwrap();
    b.store()
        .import_artifact(signed_source.as_bytes(), "Alice")
        .unwrap();

    let source = ReviewSource {
        author: a_id.fingerprint(),
        document_id: "a1".into(),
        version: 0,
        content_hash: source_entry.content_hash,
    };
    let local = b
        .reviews()
        .create_local(
            "received-a1",
            source.clone(),
            "1111111111111111",
            "first document",
            "first document",
            "Please clarify this.",
        )
        .unwrap();
    let payload = new_envelope_payload(
        source,
        a_id.fingerprint(),
        b_id.fingerprint(),
        b.endpoint_id(),
        &[local],
    )
    .unwrap();
    let envelope = SignedReviewEnvelope::sign(payload, &b_id).unwrap();

    // The gate covers the review channel too: an uninvited commenter is
    // refused before any envelope byte is read.
    assert!(
        b.send_review_to_addr(a.endpoint_addr(), &envelope.encode().unwrap())
            .await
            .is_err(),
        "an uninvited commenter is refused"
    );
    assert!(a.reviews().list_received().unwrap().is_empty());

    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();

    let acknowledged = b
        .send_review_to_addr(a.endpoint_addr(), &envelope.encode().unwrap())
        .await
        .unwrap();
    assert_eq!(acknowledged, envelope.payload.envelope_id);
    let received = a.reviews().list_received().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].envelope.payload.commenter, b_id.fingerprint());
    assert_eq!(received[0].envelope.payload.comments.len(), 1);
    assert_eq!(
        a.reviews()
            .exact_source_html(&received[0].envelope.payload.source)
            .unwrap(),
        signed_source
    );

    // A replay is idempotent and does not create a second inbox row.
    b.send_review_to_addr(a.endpoint_addr(), &envelope.encode().unwrap())
        .await
        .unwrap();
    assert_eq!(a.reviews().list_received().unwrap().len(), 1);
}

/// IT-PAP-298 (issue #1236): a review of a publication whose ledger index is
/// not its document version — any publication after the author's first —
/// reaches the author.
#[tokio::test]
async fn it_pap_298_review_of_a_later_publication_is_accepted() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // The author publishes another document first, so the reviewed one is
    // ledger entry 1 but document version 0.
    let ledger = Ledger::new(a_dir.path().join("ledger.jsonl"));
    ledger
        .record_with_peer(
            &a_id,
            "earlier",
            b"<p>earlier</p>",
            "2026-07-12T09:00:00Z".into(),
            Some(a.introduction()),
        )
        .unwrap();
    let canonical = "<!doctype html><html><head><title>Spring plan</title></head><body><p>Spring plan</p></body></html>";
    let entry = ledger
        .record_with_peer(
            &a_id,
            "a2",
            canonical.as_bytes(),
            "2026-07-12T10:00:00Z".into(),
            Some(a.introduction()),
        )
        .unwrap();
    assert_eq!((entry.index, entry.display_version()), (1, 0));
    let signed_source = proof::embed(canonical, &entry).unwrap();
    // The author's store names a published artifact by its ledger index.
    let published = a_dir.path().join("documents/a2/published");
    fs::create_dir_all(&published).unwrap();
    fs::write(published.join("1.html"), &signed_source).unwrap();
    b.store()
        .import_artifact(signed_source.as_bytes(), "Alice")
        .unwrap();

    let source = ReviewSource {
        author: a_id.fingerprint(),
        document_id: "a2".into(),
        version: entry.display_version(),
        content_hash: entry.content_hash.clone(),
    };
    let local = b
        .reviews()
        .create_local(
            "received-a2",
            source.clone(),
            "1111111111111111",
            "Spring plan",
            "Spring plan",
            "Please clarify this.",
        )
        .unwrap();
    let payload = new_envelope_payload(
        source,
        a_id.fingerprint(),
        b_id.fingerprint(),
        b.endpoint_id(),
        &[local],
    )
    .unwrap();
    let envelope = SignedReviewEnvelope::sign(payload, &b_id).unwrap();
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();

    // CONFORMANCE: REQ-PAP-078 / IT-PAP-298
    // COUNTEREXAMPLE: the author refuses the review with "the exact reviewed
    // source version is not available" because it looks for published/0.html.
    let acknowledged = b
        .send_review_to_addr(a.endpoint_addr(), &envelope.encode().unwrap())
        .await
        .unwrap();
    assert_eq!(acknowledged, envelope.payload.envelope_id);
    let received = a.reviews().list_received().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        a.reviews()
            .exact_source_html(&received[0].envelope.payload.source)
            .unwrap(),
        signed_source
    );
    // A different content hash for that version is still refused.
    let mut forged = received[0].envelope.payload.source.clone();
    forged.content_hash = "0".repeat(64);
    assert!(a.reviews().exact_source_html(&forged).is_err());
}

/// IT-PAP-076 (SYS-PAP-071): the transport drains cleanly and within its
/// bounded window on shutdown, and the relaunched same-endpoint-id node
/// resumes receiving from the same peer — a peer sees a brief reconnection,
/// not a lost node.
#[tokio::test]
async fn it_pap_076_transport_drains_and_node_returns() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();
    let a_endpoint = a.endpoint_id();

    // The exchange path is live: B learns A, A invites B, B delivers one
    // artifact. Consent is persisted under A's directory, so the relaunch
    // below must find it again.
    let a1 = artifact(a_dir.path(), &a_id, a.introduction(), "a1", "first");
    b.store().import_artifact(a1.as_bytes(), "Alice").unwrap();
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();
    let b1 = artifact(b_dir.path(), &b_id, b.introduction(), "b1", "reply");
    b.send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .unwrap();

    // A's graceful drain closes its endpoint within the bounded window.
    tokio::time::timeout(std::time::Duration::from_secs(5), a.shutdown())
        .await
        .expect("draining an active node completes within the bounded window");

    // Relaunch A from the same identity/dir — same endpoint id.
    let a2 = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    assert_eq!(
        a2.endpoint_id(),
        a_endpoint,
        "the relaunched node re-binds the same endpoint id"
    );

    // The peer delivers again to the same node after the brief outage.
    let b2 = artifact(b_dir.path(), &b_id, b.introduction(), "b2", "after update");
    let receipt = b
        .send_to_addr(a2.endpoint_addr(), b2.as_bytes())
        .await
        .unwrap();
    assert_eq!(a2.store().read_inbox(&receipt.name).unwrap(), b2.as_bytes());

    // Draining an idle node also returns within the window.
    tokio::time::timeout(std::time::Duration::from_secs(5), b.shutdown())
        .await
        .expect("draining an idle node returns within the window");
}
/// UT-PAP-143 (traces to DET-PAP-119)
#[tokio::test]
async fn ut_pap_143_gate_precedes_payload_and_leaves_no_trace() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let arrivals = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hook = {
        let arrivals = arrivals.clone();
        Arc::new(move || {
            arrivals.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }) as ArrivalNotify
    };
    let a = P2pNode::bind_local_notified(&a_id, a_dir.path(), hook)
        .await
        .unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // B holds A's document — verification, not permission.
    let a1 = artifact(a_dir.path(), &a_id, a.introduction(), "a1", "first");
    b.store().import_artifact(a1.as_bytes(), "Alice").unwrap();
    let b1 = artifact(b_dir.path(), &b_id, b.introduction(), "b1", "reply");

    // Uninvited: refused, with nothing written anywhere.
    assert!(b
        .send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .is_err());
    assert!(a.store().list_inbox().unwrap().is_empty());
    assert!(a.store().list_peers().unwrap().is_empty());
    assert!(a.reviews().list_received().unwrap().is_empty());
    assert!(a.consent().list_consent().unwrap().is_empty());
    assert!(a.consent().list_requests().unwrap().is_empty());
    assert!(a.store().list_blocked().unwrap().is_empty());
    assert_eq!(
        arrivals.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a refused connection fires no arrival hook"
    );
    assert!(!a_dir.path().join("inbox").join("index.json").exists());

    // A blocked sender's refusal is byte-identical to an uninvited one:
    // the wire cannot tell the two cases apart.
    a.store().block(&b_id.fingerprint(), "").unwrap();
    let blocked_error = b
        .send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .expect_err("a blocked sender is refused");
    a.store().unblock(&b_id.fingerprint()).unwrap();
    let unknown_error = b
        .send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .expect_err("an uninvited sender is refused");
    assert_eq!(
        blocked_error.to_string(),
        unknown_error.to_string(),
        "refusal does not disclose whether the sender is blocked"
    );

    // Consented: the same delivery succeeds, end to end.
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();
    let receipt = b
        .send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .unwrap();
    assert_eq!(a.store().read_inbox(&receipt.name).unwrap(), b1.as_bytes());
    assert_eq!(arrivals.load(std::sync::atomic::Ordering::SeqCst), 1);

    // The connection — not the delivery — is what recorded B, and it left
    // B unnamed for A to name.
    assert_eq!(a.store().list_peers().unwrap().len(), 1);
    assert_eq!(a.store().peer(&b_id.fingerprint()).unwrap().label, "");

    // A peer already saved has only `last_seen` refreshed — every other
    // field is preserved, asserted one by one.
    let b_intro = artifact(b_dir.path(), &b_id, b.introduction(), "b0", "intro");
    let saved = a
        .store()
        .import_artifact(b_intro.as_bytes(), "Bob")
        .unwrap();
    let b2 = artifact(b_dir.path(), &b_id, b.introduction(), "b2", "second");
    b.send_to_addr(a.endpoint_addr(), b2.as_bytes())
        .await
        .unwrap();
    let after = a.store().peer(&b_id.fingerprint()).unwrap();
    assert_eq!(after.identity, saved.identity);
    assert_eq!(after.endpoint, saved.endpoint);
    assert_eq!(after.label, "Bob");
    assert_eq!(after.first_seen, saved.first_seen);
}

/// UT-PAP-147 (traces to DET-PAP-121, DET-PAP-122)
#[tokio::test]
async fn ut_pap_147_control_channel_is_bounded_and_reveals_nothing() {
    // A compile-time bound: the channel an uninvited identity can reach
    // must stay orders of magnitude smaller than the artifact limit, so a
    // later change to either constant fails the build rather than a test.
    // CONFORMANCE: REQ-PAP-146 / UT-PAP-147
    // COUNTEREXAMPLE: MAX_CONNECT_BYTES left at 8 KiB rejects valid hybrid v3
    // post-quantum `SignedInvitation` redemptions with "connection message is too large".
    const _: () = assert!(MAX_CONNECT_BYTES == 32 * 1024);
    const _: () = assert!(MAX_ARTIFACT_BYTES / MAX_CONNECT_BYTES >= 1000);

    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // The switch is off by default: a knock reaches nobody.
    assert!(!a.accept_requests());
    let refused_switch_off = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Request {
                endpoint: b.endpoint_id(),
                note: "hello".into(),
            },
        )
        .await
        .expect("the channel answers; DET-PAP-141 leaves the verdict to the caller");
    assert!(!refused_switch_off.ok, "the door is shut");
    assert!(a.consent().list_requests().unwrap().is_empty());

    // On: the identical knock is queued — and queuing is not approval.
    a.set_accept_requests(true);
    b.send_connect(
        a.endpoint_addr(),
        &ConnectRequest::Request {
            endpoint: b.endpoint_id(),
            note: "hello".into(),
        },
    )
    .await
    .unwrap();
    let queued = a.consent().list_requests().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].identity, b_id.fingerprint());
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "a queued request grants nothing"
    );

    // Every refusal on this channel is the same: switch-off, an invalid
    // invitation, and a blocked identity are indistinguishable.
    let refused_bad_invitation = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Redeem {
                token: "not-an-invitation".into(),
                xwing_attestation: None,
            },
        )
        .await
        .expect("the channel answers");
    assert!(
        !refused_bad_invitation.ok,
        "an unreadable invitation is refused"
    );
    a.store().block(&b_id.fingerprint(), "").unwrap();
    let refused_blocked = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Request {
                endpoint: b.endpoint_id(),
                note: "hello".into(),
            },
        )
        .await
        .expect("the channel answers");
    assert!(!refused_blocked.ok, "a blocked identity is refused");
    // REQ-PAP-144: the refusal is constant. Switch-off, an unreadable
    // invitation and a blocked identity are one answer, byte for byte, so
    // no sender can tell which of them they met.
    assert_eq!(refused_switch_off.detail, refused_bad_invitation.detail);
    assert_eq!(refused_bad_invitation.detail, refused_blocked.detail);
    a.store().unblock(&b_id.fingerprint()).unwrap();

    // An oversized message is refused before it is sent, and a malformed
    // one is refused on arrival with nothing stored.
    assert!(b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Request {
                endpoint: b.endpoint_id(),
                note: "x".repeat(MAX_CONNECT_BYTES + 1),
            },
        )
        .await
        .is_err());
    // A malformed payload is refused on arrival — the same constant answer,
    // with nothing stored. (Oversize is refused before it is sent, which is
    // a local error and stays one.)
    let before = a.consent().list_requests().unwrap();
    let refused_malformed = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Redeem {
                token: "!!!not-base64!!!".into(),
                xwing_attestation: None,
            },
        )
        .await
        .expect("the channel answers");
    assert!(!refused_malformed.ok, "a malformed payload is refused");
    assert_eq!(refused_malformed.detail, refused_switch_off.detail);
    assert_eq!(a.consent().list_requests().unwrap(), before);

    // A redemption is processed regardless of the switch, since an
    // invitation is not a request.
    a.set_accept_requests(false);
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    let encoded_token = invitation.encode().unwrap();
    assert!(
        encoded_token.len() > 8 * 1024,
        "hybrid v3 SignedInvitation exceeds legacy 8 KiB connect cap ({} bytes)",
        encoded_token.len()
    );
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented
    );
}

/// TEST-EVIDENCE: IT-PAP-087
/// TEST-EVIDENCE: IT-PAP-088
/// IT-PAP-086 / IT-PAP-087 / IT-PAP-088 (traces to SYS-PAP-079): one
/// exchange opens both directions, declining opens only one, and blocking
/// outranks the whole path — all over the real control channel.
#[tokio::test]
async fn it_pap_086_reciprocity_at_redemption_over_real_transport() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // IT-PAP-087 first, because it is the control: without reciprocity the
    // return direction must stay shut, so the later success cannot be the
    // transport simply admitting everything.
    let inv1 = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    assert!(
        !b.redeem_invitation_to_addr(a.endpoint_addr(), &inv1, false)
            .await
            .unwrap(),
        "declining reports that nothing was granted",
    );
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "redeeming alone must grant the issuer nothing",
    );
    // B may send to A (A consented), but A still may not send to B.
    let b1 = artifact(b_dir.path(), &b_id, b.introduction(), "b1", "from B");
    b.send_to_addr(a.endpoint_addr(), b1.as_bytes())
        .await
        .expect("the direction the invitation opened works");
    let a1 = artifact(a_dir.path(), &a_id, a.introduction(), "a1", "from A");
    assert!(
        a.send_to_addr(b.endpoint_addr(), a1.as_bytes())
            .await
            .is_err(),
        "without reciprocity the return direction is refused",
    );
    assert!(
        b.store().list_inbox().unwrap().is_empty(),
        "a refused delivery writes nothing",
    );

    // IT-PAP-086: the same exchange, with the choice taken. A fresh
    // invitation, because redemption is single-use.
    let inv2 = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    assert!(
        b.redeem_invitation_to_addr(a.endpoint_addr(), &inv2, true)
            .await
            .unwrap(),
        "taking the choice reports that consent was granted",
    );
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Consented,
    );
    let receipt = a
        .send_to_addr(b.endpoint_addr(), a1.as_bytes())
        .await
        .expect("one exchange opened the return direction");
    assert_eq!(b.store().read_inbox(&receipt.name).unwrap(), a1.as_bytes());
    // Provenance says how it arose: B granted this by redeeming A's
    // invitation, not by issuing one of its own.
    let view = b
        .consent()
        .list_consent()
        .unwrap()
        .into_iter()
        .find(|c| c.identity == a_id.fingerprint())
        .expect("consent record");
    assert!(
        matches!(
            view.origin,
            crate::consent::ConsentOrigin::Reciprocal { .. }
        ),
        "expected a reciprocal origin, got {:?}",
        view.origin,
    );

    // IT-PAP-088: blocking outranks it. A third node C, blocked by B
    // before it ever issues, gains nothing from a redeemed invitation.
    let c_dir = TempDir::new().unwrap();
    let c_id = NodeIdentity::load_or_generate(&c_dir.path().join("node.key")).unwrap();
    let c = P2pNode::bind_local(&c_id, c_dir.path()).await.unwrap();
    crate::consent::block_identity(b.store(), b.consent(), &c_id.fingerprint(), "").unwrap();
    let inv3 = c
        .consent()
        .issue_invitation(&c_id, &c.endpoint_id(), 7, "", &[])
        .unwrap();
    assert!(
        !b.redeem_invitation_to_addr(c.endpoint_addr(), &inv3, true)
            .await
            .unwrap(),
        "a blocked issuer gains nothing however the request was phrased",
    );
    assert_eq!(
        b.consent().admit(&c_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "no consent record may exist for a blocked issuer",
    );
    // And unblocking restores nothing.
    crate::consent::unblock_identity(b.store(), &c_id.fingerprint()).unwrap();
    assert_eq!(
        b.consent().admit(&c_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "unblocking must not hand the reciprocal grant back",
    );
}

/// IT-PAP-091 (traces to SYS-PAP-078): a redemption records that the
/// issuing node admitted us, so the redeemer may send immediately — the
/// fact the design was discarding, and the reason gating the send action on
/// a landed delivery would have deadlocked (DD-103).
#[tokio::test]
async fn it_pap_091_redemption_records_that_we_are_admitted() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // A failed redemption records nothing: an unreadable token, a token
    // issued elsewhere, and a withdrawn one all leave B with no reason to
    // believe it may send.
    let withdrawn = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    a.consent()
        .withdraw_invitation(&withdrawn.payload.invitation_id)
        .unwrap();
    assert!(b
        .redeem_invitation_to_addr(a.endpoint_addr(), &withdrawn, false)
        .await
        .is_err());
    assert!(
        b.store().peer(&a_id.fingerprint()).is_err(),
        "a refused redemption creates no destination and no evidence",
    );

    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .unwrap();
    // The point of the test: B knows it may send *before* anything has been
    // sent, because the redemption could not have succeeded without A
    // granting consent.
    let peer = b.store().peer(&a_id.fingerprint()).unwrap();
    assert!(
        peer.admitted_at.is_some(),
        "a successful redemption is evidence that we are admitted",
    );
    assert_eq!(peer.asked_at, None, "and is not evidence of an ask");
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "redeem without reciprocate grants the issuer nothing on B",
    );
    // Not merely plausible: the delivery it licenses actually lands.
    let doc = artifact(b_dir.path(), &b_id, b.introduction(), "b1", "from B");
    b.send_to_addr(a.endpoint_addr(), doc.as_bytes())
        .await
        .expect("the direction the redemption opened works");

    // Reciprocity governs the *return* direction and must not gate this
    // record: a second exchange with the choice taken stamps identically.
    let second = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    b.redeem_invitation_to_addr(a.endpoint_addr(), &second, true)
        .await
        .unwrap();
    assert!(b
        .store()
        .peer(&a_id.fingerprint())
        .unwrap()
        .admitted_at
        .is_some());

    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented,
        "redeeming A's invitation grants B inbound on A",
    );
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Consented,
        "reciprocate true opens the return direction on B",
    );

    // Durable, not session state: a fresh store over the same directory
    // reads it back.
    let reopened = PeerStore::new(b_dir.path().to_path_buf()).unwrap();
    assert!(reopened
        .peer(&a_id.fingerprint())
        .unwrap()
        .admitted_at
        .is_some());
}

#[tokio::test]
async fn it_pap_141_acceptor_name_is_not_the_issuer_name() {
    // CONFORMANCE: REQ-PAP-149 / IT-PAP-141
    // COUNTEREXAMPLE: Accepted reflects Nora, invents a name for an unnamed
    // acceptor, or overwrites an explicitly chosen local peer label.
    for (suggestion, local_label, expected) in [
        ("Mira", "", "Mira"),
        ("", "", ""),
        ("Mira", "My colleague", "My colleague"),
    ] {
        let a_dir = TempDir::new().unwrap();
        let b_dir = TempDir::new().unwrap();
        let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
        let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
        let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
        let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();
        if !local_label.is_empty() {
            a.store()
                .connect_peer(&b_id.fingerprint(), &b.endpoint_id())
                .unwrap();
            a.store()
                .rename_peer(&b_id.fingerprint(), local_label)
                .unwrap();
        }
        let invitation = a
            .consent()
            .issue_invitation(&a_id, &a.endpoint_id(), 7, "Nora", &a.invitation_paths())
            .unwrap();
        if suggestion.is_empty() {
            b.redeem_invitation(&invitation, true).await.unwrap();
        } else {
            b.redeem_invitation_named(&invitation, true, suggestion)
                .await
                .unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if a.store()
                    .peer(&b_id.fingerprint())
                    .is_ok_and(|p| p.admitted_at.is_some())
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Accepted receipt must arrive");
        assert_eq!(a.store().peer(&b_id.fingerprint()).unwrap().label, expected);
        assert_eq!(b.store().peer(&a_id.fingerprint()).unwrap().label, "Nora");
    }
}

/// IT-PAP-141 (DET-PAP-211 / DD-147): Accept records the acceptor's live
/// paths on the issuer, returns without waiting on the receipt, and the
/// receipt grants nothing.
#[tokio::test]
async fn it_pap_141_accept_records_paths_and_grants_nothing() {
    // CONFORMANCE: REQ-PAP-150 / IT-PAP-141
    // COUNTEREXAMPLE: Accept hangs on a second dial, or the inviter later
    // sends with an empty path list and iroh reports no addressing
    // information, or the receipt grants the issuer inbound consent.
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    let paths = a.invitation_paths();
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &paths)
        .unwrap();
    let before = a.consent().list_consent().unwrap().len();
    let finished = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, true),
    )
    .await
    .expect("redeem must not wait on the Accepted receipt")
    .expect("Accept must succeed");
    assert!(finished, "one Accept opens the return direction");

    let dest = a
        .store()
        .peer(&b_id.fingerprint())
        .expect("the issuer must have the acceptor as a send destination");
    assert!(
        !dest.paths.is_empty(),
        "issuer must record the acceptor's live Redeem paths: {dest:?}"
    );
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented
    );
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Consented
    );
    assert_eq!(
        a.consent().list_consent().unwrap().len(),
        before + 1,
        "the receipt must not add a second consent record on the issuer"
    );

    let reply = artifact(a_dir.path(), &a_id, a.introduction(), "a1", "after Accept");
    a.send(&b_id.fingerprint(), reply.as_bytes())
        .await
        .expect("the inviter must send using the stored acceptor paths");

    let mismatched = ConnectRequest::Accepted {
        invitation_id: "not-this-invitation".into(),
        acceptor: b.endpoint_id(),
        name: "Forged".into(),
        paths: b.invitation_paths(),
        xwing_attestation: None,
    };
    let _ = b.send_connect(a.endpoint_addr(), &mismatched).await;
    assert_eq!(
        a.consent().list_consent().unwrap().len(),
        before + 1,
        "a mismatched receipt must not change the issuer consent store"
    );
    assert_ne!(
        a.store().peer(&b_id.fingerprint()).unwrap().label,
        "Forged",
        "a mismatched receipt must not rename the issuer's row"
    );
}

/// IT-PAP-092 (traces to SYS-PAP-078): asking records the act and nothing
/// else — no consent, no destination, and no answer that was never given.
#[tokio::test]
async fn it_pap_092_asking_records_an_act_not_a_permission() {
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    // The configuration issue #304 reported: A holds inbound consent for B
    // from a request A approved, and has never delivered anything to B.
    b.set_accept_requests(true);
    a.consent()
        .grant(&b_id.fingerprint(), crate::consent::ConsentOrigin::Request)
        .unwrap();
    a.store()
        .connect_peer(&b_id.fingerprint(), &b.endpoint_id())
        .unwrap();
    let before = a.store().peer(&b_id.fingerprint()).unwrap();
    assert_eq!(before.admitted_at, None, "nothing proves A may send");
    assert_eq!(before.asked_at, None, "and A has not asked");

    a.request_connection_to_addr(b.endpoint_addr(), &b_id.fingerprint(), "please")
        .await
        .unwrap();
    assert_eq!(
        a.consent().list_requests().unwrap().len(),
        0,
        "A holds no knock"
    );
    assert_eq!(b.consent().list_requests().unwrap().len(), 1, "B does");
    let after = a.store().peer(&b_id.fingerprint()).unwrap();
    assert!(after.asked_at.is_some(), "the act is recorded");
    assert_eq!(after.admitted_at, None, "asking proves nothing");
    // Nothing was granted in either direction by asking.
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented,
        "A's own consent is untouched",
    );
    assert_eq!(
        b.consent().admit(&a_id.fingerprint()).unwrap(),
        Admission::Unknown,
        "a knock is not an admission",
    );

    // B approves. A learns nothing — that silence is what REQ-PAP-146
    // intends, and it is why asking may not be read as permission.
    b.consent().approve_request(&a_id.fingerprint()).unwrap();
    let unchanged = a.store().peer(&b_id.fingerprint()).unwrap();
    assert_eq!(
        unchanged.admitted_at, None,
        "approval reaches the asker nowhere"
    );
    // But the delivery now lands, and that is what proves it.
    let doc = artifact(a_dir.path(), &a_id, a.introduction(), "a1", "from A");
    a.send_to_addr(b.endpoint_addr(), doc.as_bytes())
        .await
        .expect("approval opened the direction, silently");

    // Asking somebody with no entry creates none.
    let c_dir = TempDir::new().unwrap();
    let c_id = NodeIdentity::load_or_generate(&c_dir.path().join("node.key")).unwrap();
    let c = P2pNode::bind_local(&c_id, c_dir.path()).await.unwrap();
    c.set_accept_requests(true);
    a.request_connection_to_addr(c.endpoint_addr(), &c_id.fingerprint(), "hello")
        .await
        .unwrap();
    assert!(
        a.store().peer(&c_id.fingerprint()).is_err(),
        "an unanswered request has made nobody a destination",
    );

    // Durable across a reopen.
    let reopened = PeerStore::new(a_dir.path().to_path_buf()).unwrap();
    assert!(reopened
        .peer(&b_id.fingerprint())
        .unwrap()
        .asked_at
        .is_some());
}

/// UT-PAP-170 (traces to DET-PAP-137): the two outbound-evidence records
/// survive a round trip, are written only by their own act, and reach no
/// admission decision.
#[test]
fn ut_pap_170_outbound_evidence_round_trips_and_decides_nothing() {
    let dir = TempDir::new().unwrap();
    let store = PeerStore::new(dir.path().to_path_buf()).unwrap();
    let fp = |byte: u8| format!("{byte:02x}").repeat(32);
    let one = fp(1);
    let two = fp(2);

    // A registry written before this change has neither field. Every
    // existing field must survive, and both new ones must read as absent —
    // asserted one at a time, because a whole-struct comparison against a
    // default also passes when the parse silently produced defaults.
    let legacy = format!(
        r#"{{"{one}":{{"identity":"{one}","endpoint":"ep-1","label":"Cord",
               "first_seen":"2026-01-01T00:00:00Z","last_seen":"2026-01-02T00:00:00Z"}}}}"#
    );
    crate::library_fs::write(store.peers_path(), legacy).unwrap();
    let read = store.list_peers().unwrap();
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].identity, one, "identity");
    assert_eq!(read[0].endpoint, "ep-1", "endpoint");
    assert_eq!(read[0].label, "Cord", "label");
    assert_eq!(read[0].first_seen, "2026-01-01T00:00:00Z", "first_seen");
    assert_eq!(read[0].last_seen, "2026-01-02T00:00:00Z", "last_seen");
    assert_eq!(read[0].admitted_at, None, "admitted_at");
    assert_eq!(read[0].asked_at, None, "asked_at");
    // Re-serializing a peer that has neither must not introduce the keys:
    // an unrelated write may not rewrite every row in the file.
    store.touch_last_seen(&one).unwrap();
    let written = crate::library_fs::read_to_string(store.peers_path()).unwrap();
    assert!(!written.contains("admitted_at"), "absent stays absent");
    assert!(!written.contains("asked_at"), "absent stays absent");

    // Each act writes its own field and never clears the other.
    store
        .connect_peer_named(&two, "ep-2", "Rowan", OutboundEvidence::Admitted)
        .unwrap();
    let peer = store.peer(&two).unwrap();
    assert!(
        peer.admitted_at.is_some(),
        "a redemption stamps admitted_at"
    );
    assert_eq!(peer.asked_at, None, "and stamps nothing else");
    store.record_request_sent(&two).unwrap();
    let peer = store.peer(&two).unwrap();
    assert!(
        peer.admitted_at.is_some(),
        "asking must not clear admission"
    );
    assert!(peer.asked_at.is_some(), "asking stamps asked_at");
    // An ordinary write — a rename, a re-connect — preserves both.
    store.connect_peer(&two, "ep-2").unwrap();
    let peer = store.peer(&two).unwrap();
    assert!(peer.admitted_at.is_some(), "admitted_at survives an upsert");
    assert!(peer.asked_at.is_some(), "asked_at survives an upsert");

    // Asking somebody with no entry creates none: an entry means somewhere
    // this user may send, and an unanswered request has made nobody that.
    let absent = fp(3);
    store.record_request_sent(&absent).unwrap();
    assert!(
        store.peer(&absent).is_err(),
        "asking creates no destination"
    );

    // Provenance only. Admission turns on a consent record and on nothing
    // this test can write.
    let consent = ConsentStore::new(dir.path().join("consent")).unwrap();
    assert_eq!(consent.admit(&two).unwrap(), Admission::Unknown);
    consent
        .grant(&two, crate::consent::ConsentOrigin::Migrated)
        .unwrap();
    assert_eq!(consent.admit(&two).unwrap(), Admission::Consented);

    // Both die with the peer entry, so unblocking restores neither.
    store.block(&two, "").unwrap();
    assert!(store.peer(&two).is_err(), "blocking detaches the peer");
    store.unblock(&two).unwrap();
    store.connect_peer(&two, "ep-2").unwrap();
    let peer = store.peer(&two).unwrap();
    assert_eq!(peer.admitted_at, None, "a re-added peer carries no history");
    assert_eq!(peer.asked_at, None, "a re-added peer carries no history");
}

/// UT-PAP-171 (traces to DET-PAP-137, DD-103): exactly two assignment
/// sites, and no failure or receipt may ever become evidence.
#[test]
fn ut_pap_171_only_two_acts_stamp_evidence() {
    // Structural: a third path cannot appear without this going red. The
    // whole point of DD-103's third state is that it means "no reason to
    // think this works", never "refused" — so nothing that merely failed
    // may write here.
    // DD-094: resolved from the working directory, never a compile-time
    // path. Read only the shipping half of the file — this test's own
    // source names the same symbols, and counting itself would make the
    // assertion meaningless.
    let whole = crate::library_fs::read_to_string("src/p2p.rs").unwrap();
    let facade = &whole[..whole.find("#[cfg(test)]").expect("test module marker")];
    let transport = crate::library_fs::read_to_string("src/peer_transport/transport.rs").unwrap();
    let source = format!("{facade}\n{transport}");
    let api = crate::library_fs::read_to_string("src/api.rs").unwrap();
    assert_eq!(
        source.matches("OutboundEvidence::Admitted").count(),
        3,
        "admitted evidence: one enum arm in upsert_with, one call in redeem, one Accepted receipt",
    );
    assert_eq!(
        source.matches("peer.asked_at = Some(").count(),
        1,
        "asked evidence has exactly one assignment site",
    );
    assert_eq!(
        source.matches("record_request_sent").count(),
        2,
        "one definition and one caller: the act itself, not a route",
    );
    assert_eq!(
        api.matches("record_request_sent").count(),
        0,
        "no route stamps this; losing it would take a second caller",
    );

    // Behavioural: receiving stamps nothing. An arrival is not an agreement
    // (REQ-PAP-144), and it says nothing about the reverse direction.
    let dir = TempDir::new().unwrap();
    let store = PeerStore::new(dir.path().to_path_buf()).unwrap();
    let sender = "11".repeat(32);
    store.connect_peer(&sender, "ep-1").unwrap();
    store.touch_last_seen(&sender).unwrap();
    let peer = store.peer(&sender).unwrap();
    assert_eq!(peer.admitted_at, None, "a receipt is not evidence");
    assert_eq!(peer.asked_at, None, "a receipt is not evidence");
}

// CONFORMANCE: REQ-PAP-394 / UT-PAP-939
// COUNTEREXAMPLE: the new maintainer's version forms its own inbox group, or another signer carrying the same chain joins the line.
#[test]
fn ut_pap_939_inbox_groups_a_later_maintainers_versions_with_the_line() {
    use crate::handover::{HandoverStatement, LastPublication};
    let dir = TempDir::new().unwrap();
    let key = |name: &str| {
        let profile = dir.path().join(name);
        std::fs::create_dir_all(&profile).unwrap();
        NodeIdentity::load_or_generate(&profile.join("node.key")).unwrap()
    };
    let (x, y, z) = (key("x"), key("y"), key("z"));
    let recipient = TempDir::new().unwrap();
    let store = PeerStore::new(recipient.path().to_path_buf()).unwrap();
    let doc = "abcdef01-0123456789abcdef0123456789abcdef";
    let standalone = |text: &str| {
        format!(
            "<!doctype html><html><head><title>Plan</title></head>{}<p>{text}</p>{}</html>",
            crate::store::BODY_OPEN,
            crate::store::BODY_CLOSE
        )
    };
    let publish = |who: &NodeIdentity, canonical: String, floor: Option<u64>| {
        let ledger = Ledger::new(
            dir.path()
                .join(format!("{}.jsonl", &who.fingerprint()[..8])),
        );
        let entry = ledger
            .record_with_peer_after_version_floor(
                who,
                doc,
                canonical.as_bytes(),
                "2026-11-12T10:00:00Z".into(),
                Some(PeerIntroduction {
                    version: 1,
                    protocol: PROTOCOL.into(),
                    endpoint: who.fingerprint(),
                }),
                crate::ledger::DocumentVersionExpectation::Any,
                floor,
            )
            .unwrap();
        proof::embed(&canonical, &entry).unwrap()
    };
    let first = publish(&x, crate::share::canonical_html(&standalone("by X")), None);
    let statement = HandoverStatement::sign(
        &x,
        doc,
        &y.fingerprint(),
        None,
        LastPublication {
            version: Some(0),
            content_hash: None,
        },
        "2026-11-12T10:01:00Z".into(),
    )
    .unwrap();
    let chain = vec![statement];
    let second = publish(
        &y,
        crate::share::canonical_html_with_handovers(&standalone("by Y"), &chain),
        Some(1),
    );
    // Z re-signs content carrying the X→Y chain: the chain ends at Y, not Z.
    let stray = publish(
        &z,
        crate::share::canonical_html_with_handovers(&standalone("by Z"), &chain),
        Some(1),
    );
    let remote = EndpointId::from_str(&y.fingerprint()).unwrap();
    for artifact in [&first, &second, &stray] {
        store.accept_received(artifact.as_bytes(), &remote).unwrap();
    }
    let groups = store.list_inbox_grouped().unwrap();
    assert_eq!(
        groups.len(),
        2,
        "X and Y versions form one line; Z stays apart"
    );
    let line = groups.iter().find(|g| g.line == x.fingerprint()).unwrap();
    assert_eq!(line.document_id, doc);
    assert_eq!(line.author, y.fingerprint(), "the latest version's signer");
    assert_eq!(
        line.versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        vec![1, 0]
    );
    let apart = groups.iter().find(|g| g.line == z.fingerprint()).unwrap();
    assert_eq!(apart.author, z.fingerprint());
    let rows = store.list_inbox().unwrap();
    assert_eq!(
        rows.iter()
            .filter(|r| r.line.as_deref() == Some(&x.fingerprint()[..]))
            .count(),
        1
    );
}

#[tokio::test]
async fn ut_pap_147_corrupt_blocklist_fails_closed() {
    // CONFORMANCE: REQ-PAP-146 / UT-PAP-147
    // COUNTEREXAMPLE: when blocklist.json is corrupt or unreadable, handle_connect
    // calls store.is_blocked(remote) which returns false on error, letting a
    // connection request succeed and queue an entry when accept_requests is enabled.
    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    a.set_accept_requests(true);
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    std::fs::write(a_dir.path().join("blocklist.json"), "{corrupt-json").unwrap();

    let ack = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Request {
                endpoint: b.endpoint_id(),
                note: "hello".into(),
            },
        )
        .await
        .expect("the channel answers");
    assert!(
        !ack.ok && ack.detail == "refused",
        "corrupt blocklist must fail closed with constant refused ack, got {ack:?}"
    );
    assert!(
        a.consent().list_requests().unwrap().is_empty(),
        "corrupt blocklist must queue zero connection requests"
    );

    let redeem_ack = b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Redeem {
                token: invitation.encode().unwrap(),
                xwing_attestation: None,
            },
        )
        .await
        .expect("the channel answers");
    assert!(
        !redeem_ack.ok && redeem_ack.detail == "refused",
        "corrupt blocklist must refuse invitation redemption fail-closed"
    );
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Unknown
    );
}

/// UT-PAP-1223 (traces to DET-PAP-121)
// CONFORMANCE: REQ-PAP-146 / UT-PAP-1223
// COUNTEREXAMPLE: MAX_CONNECT_BYTES left at 8 KiB rejects valid hybrid v3 SignedInvitation redemptions with "connection message is too large".
#[tokio::test]
async fn ut_pap_1223_hybrid_v3_invitation_redeems_within_connect_cap() {
    const _: () = assert!(MAX_CONNECT_BYTES == 32 * 1024);
    const _: () = assert!(MAX_ARTIFACT_BYTES / MAX_CONNECT_BYTES >= 1000);

    let a_dir = TempDir::new().unwrap();
    let b_dir = TempDir::new().unwrap();
    let a_id = NodeIdentity::load_or_generate(&a_dir.path().join("node.key")).unwrap();
    let b_id = NodeIdentity::load_or_generate(&b_dir.path().join("node.key")).unwrap();
    let a = P2pNode::bind_local(&a_id, a_dir.path()).await.unwrap();
    let b = P2pNode::bind_local(&b_id, b_dir.path()).await.unwrap();

    a.set_accept_requests(false);
    let invitation = a
        .consent()
        .issue_invitation(&a_id, &a.endpoint_id(), 7, "", &[])
        .unwrap();
    let encoded = invitation.encode().unwrap();
    assert!(
        encoded.len() > 8 * 1024,
        "hybrid v3 SignedInvitation must exceed legacy 8 KiB cap (got {} bytes)",
        encoded.len()
    );
    assert!(
        serde_json::to_vec(&ConnectRequest::Redeem {
            token: encoded,
            xwing_attestation: Some(b_id.xwing_key_attestation().unwrap()),
        })
        .unwrap()
        .len()
            <= MAX_CONNECT_BYTES
    );

    b.redeem_invitation_to_addr(a.endpoint_addr(), &invitation, false)
        .await
        .expect("hybrid v3 SignedInvitation redeems cleanly within 32 KiB connect cap");
    assert_eq!(
        a.consent().admit(&b_id.fingerprint()).unwrap(),
        Admission::Consented
    );
    assert!(b
        .send_connect(
            a.endpoint_addr(),
            &ConnectRequest::Request {
                endpoint: b.endpoint_id(),
                note: "x".repeat(MAX_CONNECT_BYTES + 1),
            },
        )
        .await
        .is_err());
    assert!(a.consent().list_requests().unwrap().is_empty());
}
