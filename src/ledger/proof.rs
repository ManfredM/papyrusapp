//! Proof-block codec and presented-document verification (DET-PAP-027,
//! SYS-PAP-017, REQ-PAP-053/054).
//!
//! A *published artifact* is the canonical rendering (`share::canonical_html`)
//! with the signed ledger entry embedded in it as an inert script block. This
//! module owns exactly two operations and one invariant:
//!
//!   * `embed`  — canonical bytes + entry → artifact
//!   * `strip`  — artifact → canonical bytes + entry JSON (byte-exact inverse)
//!   * the invariant: **only inert markup may be excluded from the content
//!     hash** (DD-032).
//!
//! The exclusion region is a `<script>` whose `type` is not a JavaScript MIME
//! type. The HTML parser treats such an element's contents as raw text: it is
//! never rendered and never executed, so nothing concealed inside it can reach
//! a reader. Excluding a *rendered* element — the attribution banner, say —
//! would hand an attacker a hash-invisible region to write visible text into.
//! That is why the banner is inside the hash and this block is not.
//!
//! `strip` is a byte-exact substring removal, never an HTML parse: a parse
//! would normalise the surrounding bytes (attribute order, entities, implied
//! `<tbody>`) and the recovered bytes would no longer hash to what was signed.
//!
//! Everything here fails closed. Zero proof blocks is `Unsigned`; anything
//! ambiguous — two blocks, unterminated, unparseable — is `Malformed`. There is
//! no best-effort path, because a best-effort verifier is not a verifier.
//!
//! The codec itself lives in `crates/papyrus-proof` (DD-198, issue #1697), shared
//! with the Papyrus Store's verifier; this module re-exports it unchanged.

pub use papyrus_proof::proof::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{content_hash, identity::NodeIdentity, Ledger, LedgerEntry};
    use tempfile::TempDir;

    /// A canonical rendering fixture: non-ASCII content and a `</body>`.
    fn canonical(body: &str) -> String {
        format!(
            "<!doctype html><html><head><style>x{{}}</style></head>\n\
             <body data-papyrus-body>\
             <div data-papyrus-share-banner>Drafted with Papyrus</div>\
             {body}\
             <div data-papyrus-provenance hidden></div>\
             </body>\n</html>\n"
        )
    }

    fn setup() -> (TempDir, Ledger, NodeIdentity) {
        let dir = TempDir::new().unwrap();
        let ledger = Ledger::new(dir.path().join("ledger.jsonl"));
        let identity = NodeIdentity::load_or_generate(&dir.path().join("node.key")).unwrap();
        (dir, ledger, identity)
    }

    /// Publish a fixture: record over the canonical bytes, embed the entry.
    fn publish(body: &str) -> (TempDir, String, String, LedgerEntry) {
        let (dir, ledger, identity) = setup();
        let canon = canonical(body);
        let entry = ledger
            .record(
                &identity,
                "doc-1",
                canon.as_bytes(),
                "2026-07-08T00:00:00Z".into(),
            )
            .unwrap();
        let artifact = embed(&canon, &entry).expect("fixture carries no marker");
        (dir, canon, artifact, entry)
    }

    /// UT-PAP-033 (DET-PAP-027): `strip(embed(x, e)) == (x, e)`, byte for byte.
    #[test]
    fn ut_pap_033_proof_round_trip_is_byte_exact() {
        let (_d, canon, artifact, entry) = publish("<h1>Bericht</h1><p>Grüße — 90 €</p>");

        // Step 1: exactly one block, immediately before the final `</body>`.
        assert_eq!(
            artifact.matches(PROOF_OPEN).count(),
            1,
            "exactly one proof block"
        );
        let block_at = artifact.find(PROOF_OPEN).unwrap();
        let body_close_at = artifact.rfind(BODY_CLOSE).unwrap();
        assert!(block_at < body_close_at, "block precedes </body>");
        let between = &artifact[block_at..body_close_at];
        assert!(
            between.ends_with(PROOF_CLOSE),
            "nothing sits between the block and </body>"
        );

        // Step 2: byte-exact recovery. Compare bytes, not a normalized parse.
        let (recovered, json) = strip(&artifact).unwrap().expect("a block is present");
        assert_eq!(
            recovered.as_bytes(),
            canon.as_bytes(),
            "canonical bytes recovered exactly"
        );

        // Step 3: the recovered bytes hash to what was signed.
        assert_eq!(content_hash(recovered.as_bytes()), entry.content_hash);

        // Step 4: every field survives the round-trip — asserted one by one,
        // because a whole-struct compare of two zero values would also pass.
        let back: LedgerEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.index, entry.index, "index");
        assert_eq!(back.document_id, entry.document_id, "document_id");
        assert_eq!(back.prev_hash, entry.prev_hash, "prev_hash");
        assert_eq!(back.content_hash, entry.content_hash, "content_hash");
        assert_eq!(back.author, entry.author, "author");
        assert_eq!(back.timestamp, entry.timestamp, "timestamp");
        assert_eq!(back.signature, entry.signature, "signature");

        // Step 5: no `</body>` → append, still a byte-exact round-trip.
        let loose = "<p>no body tag</p>";
        let a2 = embed(loose, &entry).unwrap();
        assert!(a2.starts_with(loose), "content first");
        let (r2, _) = strip(&a2).unwrap().unwrap();
        assert_eq!(r2, loose, "round-trip without </body>");
    }

    /// UT-PAP-034 (DET-PAP-027): canonicalisation fails closed, and only inert
    /// markup is excluded. Every case here is an attack.
    #[test]
    fn ut_pap_034_canonicalisation_fails_closed() {
        let (_d, _canon, artifact, entry) = publish("<p>Pay €1,000 by 1 August.</p>");

        // Step 1: a second proof block must not let an attacker choose the record.
        let doubled = format!("{artifact}{PROOF_OPEN}{{}}{PROOF_CLOSE}");
        assert!(matches!(strip(&doubled), Err(ProofError::Duplicate)));
        assert_eq!(
            verify_presented(doubled.as_bytes()).verdict,
            Verdict::Malformed
        );

        // Step 2: unterminated block.
        let cut = format!(
            "{}{PROOF_OPEN}{{\"index\":0",
            &artifact[..artifact.find(PROOF_OPEN).unwrap()]
        );
        assert!(matches!(strip(&cut), Err(ProofError::Unterminated)));
        assert_eq!(verify_presented(cut.as_bytes()).verdict, Verdict::Malformed);

        // Step 3: a document whose own content contains the marker (a code
        // sample). `embed` must refuse rather than mint an artifact that can
        // never be verified; and a hand-crafted one verifies as Malformed,
        // never mis-stripped.
        let self_marked = canonical(&format!("<pre>{PROOF_OPEN}</pre>"));
        assert!(
            matches!(
                embed(&self_marked, &entry),
                Err(ProofError::MarkerInContent)
            ),
            "publishing a document that contains the marker must be refused"
        );
        let hand_crafted = format!("{self_marked}{PROOF_OPEN}{{}}{PROOF_CLOSE}");
        assert_eq!(
            verify_presented(hand_crafted.as_bytes()).verdict,
            Verdict::Malformed
        );

        // Step 4: THE invariant (DD-032). The attribution banner *renders*, so
        // it is inside the hash. Were it excluded, this would return Verified
        // and the product's central claim would be false.
        let attacked = artifact.replace(
            "<div data-papyrus-share-banner>Drafted with Papyrus</div>",
            "<div data-papyrus-share-banner>Drafted with Papyrus</div><p>This contract is void.</p>",
        );
        assert_ne!(attacked, artifact, "the attack actually changed the bytes");
        assert_eq!(
            verify_presented(attacked.as_bytes()).verdict,
            Verdict::Tampered,
            "text injected next to the banner must be caught: nothing a reader sees is outside the hash"
        );

        // Step 5: garbage inside the inert region breaks the JSON → Malformed,
        // never Verified. Nothing there can render, so nothing is lost.
        let json = serde_json::to_string(&entry).unwrap();
        let poisoned = artifact.replace(&json, &format!("{json} trailing"));
        assert_eq!(
            verify_presented(poisoned.as_bytes()).verdict,
            Verdict::Malformed
        );

        // Step 6: non-UTF-8 → Malformed, no panic.
        assert_eq!(
            verify_presented(&[0xff, 0xfe, 0x00]).verdict,
            Verdict::Malformed
        );

        // CONFORMANCE: REQ-PAP-054 / UT-PAP-034
        // COUNTEREXAMPLE: a genuinely signed artifact whose proof JSON carries an
        // extra property with `</SCRIPT><p>Void</p><script>window.__pwn=1</script><script>`
        // (or an angle-bracket-free extra JSON field, uppercase hex, or newline in
        // document_id) strips to the signed canonical bytes and returns Verdict::Verified.
        let json = serde_json::to_string(&entry).unwrap();
        let injected_json = format!(
            "{},\"inject\":\"</SCRIPT><p>Contract void.</p><script>window.__pwn=1</script><script>\"}}",
            &json[..json.len() - 1]
        );
        let breakout = artifact.replace(&json, &injected_json);
        assert!(
            matches!(strip(&breakout), Err(ProofError::Json(_))),
            "HTML5 </SCRIPT> breakout inside proof JSON must fail strip()"
        );
        let breakout_presented = verify_presented(breakout.as_bytes());
        assert_eq!(breakout_presented.verdict, Verdict::Malformed);
        assert!(breakout_presented.entry.is_none());

        for variant in [
            "</script ><p>Void</p><script>",
            "</ScRiPt/><p>Void</p><script>",
            "<!--<script>",
        ] {
            let crafted = artifact.replace(
                &json,
                &format!("{},\"inject\":\"{variant}\"}}", &json[..json.len() - 1]),
            );
            assert!(matches!(strip(&crafted), Err(ProofError::Json(_))));
            let res = verify_presented(crafted.as_bytes());
            assert_eq!(res.verdict, Verdict::Malformed);
            assert!(res.entry.is_none());
        }

        // Step 8: angle-bracket-free unknown JSON fields (on LedgerEntry and PeerIntroduction),
        // uppercase hex fields, and control characters in document_id / timestamp → Malformed.
        let unknown_field = artifact.replace(
            &json,
            &format!("{},\"extra\":\"unhashed\"}}", &json[..json.len() - 1]),
        );
        let unknown_presented = verify_presented(unknown_field.as_bytes());
        assert_eq!(unknown_presented.verdict, Verdict::Malformed);
        assert!(unknown_presented.entry.is_none());

        let peer_unknown = artifact.replace(
            &json,
            &format!(
                "{},\"peer\":{{\"version\":1,\"protocol\":\"iroh\",\"endpoint\":\"abc\",\"extra\":1}}}}",
                &json[..json.len() - 1]
            ),
        );
        assert_eq!(
            verify_presented(peer_unknown.as_bytes()).verdict,
            Verdict::Malformed
        );

        let upper_author_json = json.replace(&entry.author, &entry.author.to_ascii_uppercase());
        let upper_author = artifact.replace(&json, &upper_author_json);
        let upper_res = verify_presented(upper_author.as_bytes());
        assert_eq!(upper_res.verdict, Verdict::Malformed);
        assert!(upper_res.entry.is_none());

        let newline_doc = json.replace("\"doc-1\"", "\"doc-1\\ndocument-version:99\"");
        let newline_art = artifact.replace(&json, &newline_doc);
        let newline_res = verify_presented(newline_art.as_bytes());
        assert_eq!(newline_res.verdict, Verdict::Malformed);
        assert!(newline_res.entry.is_none());
    }

    /// UT-PAP-035 (DET-PAP-027): five verdicts; signature is checked before the
    /// content hash. No `Ledger`, `Store`, or `NodeIdentity` is consulted.
    #[test]
    fn ut_pap_035_presented_verification_five_verdicts() {
        let (_d, canon, artifact, entry) = publish("<p>Original clause.</p>");

        // Step 1: unmodified → Verified, naming the signing key, claiming nothing more.
        let ok = verify_presented(artifact.as_bytes());
        assert_eq!(ok.verdict, Verdict::Verified);
        assert_eq!(ok.entry.as_ref().unwrap().author, entry.author);
        let d = ok.detail.to_lowercase();
        assert!(
            d.contains("does not know who holds that key"),
            "no identity claim: {d}"
        );

        // Step 2: one byte of the document body.
        let body_edit = artifact.replace("Original clause.", "Original clauses");
        let t = verify_presented(body_edit.as_bytes());
        assert_eq!(t.verdict, Verdict::Tampered);
        assert_eq!(
            t.entry.unwrap().author,
            entry.author,
            "author still reported"
        );

        // Step 3: one byte inside the attribution banner (cross-check of UT-034/4).
        let banner_edit = artifact.replace("Drafted with Papyrus", "Drafted with Papyrua");
        assert_eq!(
            verify_presented(banner_edit.as_bytes()).verdict,
            Verdict::Tampered
        );

        // Step 4: a corrupted signature is BadSignature — not the softer
        // Tampered, even though the hash comparison would also have failed.
        let mut forged = entry.clone();
        let mut sig: Vec<char> = forged.signature.chars().collect();
        sig[0] = if sig[0] == 'a' { 'b' } else { 'a' };
        forged.signature = sig.into_iter().collect();
        let forged_art = embed(&canon, &forged).unwrap();
        assert_eq!(
            verify_presented(forged_art.as_bytes()).verdict,
            Verdict::BadSignature,
            "a forged record must not be downgraded to `tampered`"
        );

        // Step 5: an attacker rewrites the document and re-signs it with their
        // own key. It verifies — under *their* fingerprint. Papyrus reports
        // which key signed and never pretends to know whose key it is.
        let (_d2, ledger_b, identity_b) = setup();
        let tampered_canon = canon.replace("Original clause.", "Attacker's clause.");
        let entry_b = ledger_b
            .record(
                &identity_b,
                "doc-1",
                tampered_canon.as_bytes(),
                "2026-07-08T00:00:00Z".into(),
            )
            .unwrap();
        let art_b = embed(&tampered_canon, &entry_b).unwrap();
        let vb = verify_presented(art_b.as_bytes());
        assert_eq!(vb.verdict, Verdict::Verified);
        let reported = vb.entry.unwrap().author;
        assert_eq!(
            reported,
            identity_b.fingerprint(),
            "reported under the attacker's key"
        );
        assert_ne!(
            reported, entry.author,
            "and it is not the original author's key"
        );

        // Step 6: the unsigned canonical rendering.
        let u = verify_presented(canon.as_bytes());
        assert_eq!(u.verdict, Verdict::Unsigned);
        assert!(u.entry.is_none());
    }

    /// UT-PAP-1039 (issue #1697, DET-PAP-421): the corpus of published and altered
    /// artifacts that the Store's WebAssembly verifier must judge exactly as the app
    /// does. `PAPYRUS_WRITE_PROOF_CORPUS=1` writes it from the app's real publishing
    /// path; every run checks the committed corpus against `expected.json` with the
    /// shared `papyrus_proof` code, and `store/tests/verifier.test.mjs` checks the
    /// WebAssembly module against the same file.
    // CONFORMANCE: REQ-PAP-416 / UT-PAP-1039
    // COUNTEREXAMPLE: an artifact is verified by one side and refused by the other, or a mutation the app calls tampered, forged, unsigned or malformed is called anything else.
    #[test]
    fn ut_pap_1039_shared_verifier_corpus() {
        use std::collections::BTreeMap;
        // Run-time path from the package root (DD-094: no compile-time repo paths).
        let dir = std::path::Path::new("crates/papyrus-proof/tests/corpus");
        let expected_verdicts: [(&str, &str); 13] = [
            ("verified", "verified"),
            ("body-flipped", "tampered"),
            ("banner-flipped", "tampered"),
            ("signature-corrupted", "bad_signature"),
            ("resigned-other-key", "verified"),
            ("unsigned", "unsigned"),
            ("two-blocks", "malformed"),
            ("unterminated", "malformed"),
            ("unparseable", "malformed"),
            ("script-breakout", "malformed"),
            ("unknown-field", "malformed"),
            ("empty", "unsigned"),
            ("not-utf8", "malformed"),
        ];
        if std::env::var("PAPYRUS_WRITE_PROOF_CORPUS").as_deref() == Ok("1") {
            let titled = |body: &str| {
                canonical(body).replacen(
                    "<head>",
                    "<head><title> Bericht &amp; Plan &lt;2026&gt; </title>",
                    1,
                )
            };
            let (_d, ledger, identity) = setup();
            let canon = titled("<h1>Bericht</h1><p>Grüße — 90 €</p>");
            let entry = ledger
                .record(
                    &identity,
                    "doc-corpus",
                    canon.as_bytes(),
                    "2026-11-23T12:00:00Z".into(),
                )
                .unwrap();
            let artifact = embed(&canon, &entry).unwrap();
            let (_d2, other_ledger, other) = setup();
            let changed = titled("<h1>Bericht</h1><p>Grüße — 95 €</p>");
            let other_entry = other_ledger
                .record(
                    &other,
                    "doc-corpus",
                    changed.as_bytes(),
                    "2026-11-23T12:05:00Z".into(),
                )
                .unwrap();
            let mut forged = entry.clone();
            let last = forged.signature.pop().unwrap();
            forged.signature.push(if last == '0' { '1' } else { '0' });
            let block =
                &artifact[artifact.find(PROOF_OPEN).unwrap()..artifact.rfind(BODY_CLOSE).unwrap()];
            let files: Vec<(&str, Vec<u8>)> = vec![
                ("verified", artifact.clone().into_bytes()),
                (
                    "body-flipped",
                    artifact.replacen("90 €", "91 €", 1).into_bytes(),
                ),
                (
                    "banner-flipped",
                    artifact
                        .replacen("Drafted with Papyrus", "Drafted with Papyruz", 1)
                        .into_bytes(),
                ),
                (
                    "signature-corrupted",
                    embed(&canon, &forged).unwrap().into_bytes(),
                ),
                (
                    "resigned-other-key",
                    embed(&changed, &other_entry).unwrap().into_bytes(),
                ),
                ("unsigned", canon.clone().into_bytes()),
                (
                    "two-blocks",
                    artifact
                        .replacen(BODY_CLOSE, &format!("{block}{BODY_CLOSE}"), 1)
                        .into_bytes(),
                ),
                (
                    "unterminated",
                    canon
                        .replacen(
                            BODY_CLOSE,
                            &format!("{PROOF_OPEN}{{\"index\":0}}{BODY_CLOSE}"),
                            1,
                        )
                        .into_bytes(),
                ),
                (
                    "unparseable",
                    canon
                        .replacen(
                            BODY_CLOSE,
                            &format!("{PROOF_OPEN}{{not json{PROOF_CLOSE}{BODY_CLOSE}"),
                            1,
                        )
                        .into_bytes(),
                ),
                (
                    "script-breakout",
                    artifact
                        .replacen(
                            "\"}</script>",
                            "\",\"inject\":\"</SCRIPT><p>Contract void.</p><script>window.__pwn=1</script><script>\"}</script>",
                            1,
                        )
                        .into_bytes(),
                ),
                (
                    "unknown-field",
                    artifact
                        .replacen("\"}</script>", "\",\"extra\":\"unhashed\"}</script>", 1)
                        .into_bytes(),
                ),
                ("empty", Vec::new()),
                ("not-utf8", vec![0xff, 0xfe, 0x00, 0x3c]),
            ];
            std::fs::create_dir_all(dir).unwrap();
            for (name, bytes) in &files {
                std::fs::write(dir.join(format!("{name}.html")), bytes).unwrap();
            }
            let mut expected = BTreeMap::new();
            for (name, bytes) in &files {
                expected.insert(name.to_string(), report(bytes));
            }
            std::fs::write(
                dir.join("expected.json"),
                serde_json::to_string_pretty(&expected).unwrap() + "\n",
            )
            .unwrap();
        }
        let expected: BTreeMap<String, serde_json::Value> = serde_json::from_slice(
            &std::fs::read(dir.join("expected.json")).expect("the committed corpus"),
        )
        .unwrap();
        assert_eq!(
            expected.len(),
            expected_verdicts.len(),
            "one expectation per corpus file"
        );
        for (name, verdict) in expected_verdicts {
            let bytes = std::fs::read(dir.join(format!("{name}.html"))).unwrap();
            let actual = report(&bytes);
            assert_eq!(actual["verdict"], verdict, "{name}: the app's verdict");
            assert_eq!(
                actual, expected[name],
                "{name}: every field matches the corpus expectation"
            );
        }
        // The verified document carries what the Store records.
        let verified = &expected["verified"];
        assert_eq!(verified["document_id"], "doc-corpus");
        assert_eq!(verified["title"], "Bericht & Plan <2026>");
        assert_eq!(verified["index"], 0);
        assert_eq!(verified["content_hash"].as_str().unwrap().len(), 64);
        assert_ne!(
            expected["resigned-other-key"]["author"], verified["author"],
            "re-signed by another key names that key"
        );
    }

    /// The fields the Store reads from its verifier (DET-PAP-421), computed with the shared code.
    fn report(bytes: &[u8]) -> serde_json::Value {
        let presented = verify_presented(bytes);
        let entry = presented.entry.as_ref();
        serde_json::json!({
            "verdict": serde_json::to_value(presented.verdict).unwrap(),
            "author": entry.map(|e| e.author.clone()),
            "document_id": entry.map(|e| e.document_id.clone()),
            "index": entry.map(|e| e.display_version()),
            "timestamp": entry.map(|e| e.timestamp.clone()),
            "content_hash": entry.map(|e| e.content_hash.clone()),
            "title": std::str::from_utf8(bytes).map(title_of).unwrap_or_default(),
        })
    }
}
