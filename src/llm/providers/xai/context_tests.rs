use super::*;
use serde_json::json;

fn scope() -> Scope {
    Scope {
        endpoint: "https://provider.invalid".into(),
        account: "credential-fingerprint".into(),
        model: "grok-test".into(),
    }
}

fn compact() -> Value {
    json!({"id":"compact-envelope", "object":"response.compaction", "output":[
        {"type":"compaction", "id":"compact-item", "encrypted_content":"opaque:α", "future":{"sentinel":17}}
    ], "usage":{"input_tokens":201, "output_tokens":13, "total_tokens":214,
        "input_tokens_details":{"cached_tokens":29}, "output_tokens_details":{"reasoning_tokens":7},
        "dropped_message_count":31}})
}

#[test]
fn ut_pap_475_private_output_preserves_every_item_and_affinity_scope() {
    // CONFORMANCE: REQ-PAP-273 / UT-PAP-475
    // COUNTEREXAMPLE: text-only or tool-bearing parsing drops encrypted reasoning,
    // search metadata, a call argument, an unknown field, or reorders output.
    let values = vec![
        json!({"type":"reasoning", "id":"reason-19", "encrypted_content":"secret-opaque", "summary":[], "future":19}),
        json!({"type":"web_search_call", "id":"search-23", "status":"completed", "action":{"query":"query-23"}}),
        json!({"type":"message", "id":"message-29", "role":"assistant", "content":[{"type":"output_text", "text":"visible-29", "annotations":[{"type":"url_citation","url":"https://example.invalid/29"}]}]}),
        json!({"type":"function_call", "id":"item-31", "call_id":"call-31", "name":"read_element", "arguments":"{\"id\":\"node-31\"}", "future":{"sentinel":31}}),
    ];
    for source in [
        values.clone(),
        values[..3].to_vec(),
        vec![values[2].clone()],
    ] {
        let output = private_output(&json!({"output": source})).unwrap();
        assert_eq!(output.len(), source.len(), "item count");
        for (index, item) in source.iter().enumerate() {
            for (field, value) in item.as_object().unwrap() {
                assert_eq!(&output[index][field], value, "item {index} field {field}");
            }
        }
        let projected = super::super::parse_response(&json!({"output":output})).unwrap();
        match projected {
            super::super::ToolChatResponse::Calls(calls) => {
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0].id, "call-31");
                assert_eq!(calls[0].name, "read_element");
                assert_eq!(calls[0].arguments["id"], "node-31");
            }
            super::super::ToolChatResponse::Message(text) => assert_eq!(text, "visible-29"),
        }
    }
    for invalid in [
        json!({}),
        json!({"output":[]}),
        json!({"output":null}),
        json!({"output":[null]}),
        json!({"output":[{}]}),
        json!({"output":[{"type":""}]}),
    ] {
        assert!(private_output(&invalid).is_err(), "reject {invalid}");
    }
    for field in ["name", "call_id", "arguments"] {
        let mut item = values[3].clone();
        item.as_object_mut().unwrap().remove(field);
        assert!(
            private_output(&json!({"output":[item]})).is_err(),
            "missing {field}"
        );
        for invalid in [json!(""), json!(17), Value::Null] {
            let mut item = values[3].clone();
            item[field] = invalid;
            assert!(
                private_output(&json!({"output":[item]})).is_err(),
                "invalid {field}"
            );
        }
    }
    for arguments in ["[]", "null", "3", "not-json"] {
        let mut item = values[3].clone();
        item["arguments"] = json!(arguments);
        assert!(private_output(&json!({"output":[item]})).is_err());
    }
    let first = Context::new(scope()).unwrap();
    let second = Context::new(scope()).unwrap();
    assert_ne!(
        first.affinity, second.affinity,
        "random affinity, not a content-derived identifier"
    );
    assert_eq!(first.affinity.len(), 36);
    assert_eq!(&first.affinity[14..15], "4", "UUID version");
    assert!(!first.affinity.contains("credential"));
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("context.json");
    first.save(&path).unwrap();
    let restored = Context::load(&path).unwrap().unwrap();
    assert_eq!(
        restored.affinity, first.affinity,
        "affinity survives reload"
    );
    for field in ["endpoint", "account", "model"] {
        let mut other = serde_json::to_value(scope()).unwrap();
        other[field] = json!("different");
        let other: Scope = serde_json::from_value(other).unwrap();
        assert_ne!(
            digest(&scope()).unwrap(),
            digest(&other).unwrap(),
            "scope {field}"
        );
    }
    assert_ne!(
        digest(&json!(["earlier"])).unwrap(),
        digest(&json!(["edited"])).unwrap()
    );
}

#[test]
fn ut_pap_476_compaction_fields_budget_and_atomic_replacement() {
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-476
    // COUNTEREXAMPLE: malformed compaction replaces valid state, loses an opaque
    // extension, reuses an old head, omits maintenance cost, or admits over-budget input.
    let parsed = parse_compaction(&compact()).unwrap();
    assert_eq!(parsed.output.len(), 1);
    assert_eq!(parsed.output[0]["type"], "compaction");
    assert_eq!(parsed.output[0]["id"], "compact-item");
    assert_eq!(parsed.output[0]["encrypted_content"], "opaque:α");
    assert_eq!(parsed.output[0]["future"]["sentinel"], 17);
    let usage = parsed.usage.as_ref().unwrap();
    assert_eq!(usage.input, Some(201));
    assert_eq!(usage.output, Some(13));
    assert_eq!(usage.total, Some(214));
    assert_eq!(usage.cached, Some(29));
    assert!(!usage.total_required);
    assert_eq!(usage.cache_creation, None);
    assert_eq!(usage.details, None);
    for pointer in [
        "/object",
        "/id",
        "/output/0/type",
        "/output/0/id",
        "/output/0/encrypted_content",
    ] {
        for bad in [Value::Null, json!(""), json!(42)] {
            let mut invalid = compact();
            *invalid.pointer_mut(pointer).unwrap() = bad;
            assert!(parse_compaction(&invalid).is_err(), "reject {pointer}");
        }
    }
    for output in [
        json!([]),
        Value::Null,
        json!([{"type":"message"}]),
        json!([compact()["output"][0], compact()["output"][0]]),
    ] {
        let mut invalid = compact();
        invalid["output"] = output;
        assert!(parse_compaction(&invalid).is_err());
    }
    for field in [
        "input_tokens",
        "output_tokens",
        "total_tokens",
        "cached_tokens",
        "dropped_message_count",
    ] {
        for bad in [json!(-1), json!(1.5), json!("7"), Value::Null] {
            let mut invalid = compact();
            invalid["usage"][field] = bad;
            assert!(parse_compaction(&invalid).is_err(), "invalid usage {field}");
        }
    }
    for pointer in [
        "/usage/input_tokens_details",
        "/usage/output_tokens_details",
        "/usage/input_tokens_details/cached_tokens",
        "/usage/output_tokens_details/reasoning_tokens",
    ] {
        let mut invalid = compact();
        *invalid.pointer_mut(pointer).unwrap() = json!(-1);
        assert!(parse_compaction(&invalid).is_err(), "invalid {pointer}");
    }
    let mut absent = compact();
    absent.as_object_mut().unwrap().remove("usage");
    assert_eq!(
        parse_compaction(&absent).unwrap().usage,
        None,
        "unknown stays unknown"
    );
    let mut zero = compact();
    zero["usage"] = json!({"input_tokens":0,"output_tokens":0,"total_tokens":0,"cached_tokens":0});
    let zero = parse_compaction(&zero).unwrap().usage.unwrap();
    assert_eq!(zero.input, Some(0));
    assert_eq!(zero.output, Some(0));
    assert_eq!(zero.total, Some(0));
    assert_eq!(zero.cached, Some(0));
    assert!(!should_compact(None, true, 9999));
    assert!(!should_compact(Some(0), true, 9999));
    assert!(!should_compact(Some(1000), false, 9999));
    assert!(!should_compact(Some(1000), true, 699));
    assert!(should_compact(Some(1000), true, 700));
    assert!(should_compact(Some(1000), true, 9999));
    assert!(!should_compact(Some(1), true, 0));
    assert!(should_compact(Some(1), true, 1));
    assert!(!should_compact(Some(u64::MAX), true, 0));
    assert!(should_compact(Some(u64::MAX), true, u64::MAX));
    let mut state = Context::new(scope()).unwrap();
    state.context_tokens = 400;
    state.input = vec![json!({"role":"user","content":"canonical"})];
    state.responses = vec!["old-response".into()];
    state.files = vec!["old-file".into()];
    state.head = Some("old-response".into());
    let original = state.clone();
    let expected = state.source_digest().unwrap();
    assert!(state.replace_compacted("stale", &parsed).is_err());
    assert_eq!(state, original);
    let mut unmeasured = state.clone();
    unmeasured
        .replace_compacted(&expected, &parse_compaction(&absent).unwrap())
        .unwrap();
    assert_eq!(unmeasured.context_tokens, 0);
    assert!(!unmeasured.context_measured);
    assert_eq!(unmeasured.compacted_tokens, None);
    for flag in ["active", "in_flight"] {
        let mut guarded = state.clone();
        if flag == "active" {
            guarded.active = false;
        } else {
            guarded.in_flight = true;
        }
        let unchanged = guarded.clone();
        assert!(guarded.replace_compacted(&expected, &parsed).is_err());
        assert_eq!(guarded, unchanged, "refuse {flag} without any mutation");
    }
    let mut oversized = compact();
    oversized["output"][0]["encrypted_content"] = json!("x".repeat(MAX_STATE_BYTES));
    assert!(
        parse_compaction(&oversized).is_ok(),
        "valid opaque output is not size-rejected"
    );
    let mut altered_source = state.clone();
    altered_source
        .input
        .push(json!({"role":"user", "content":"changed source"}));
    let unchanged = altered_source.clone();
    assert!(altered_source
        .replace_compacted(&expected, &parsed)
        .is_err());
    assert_eq!(
        altered_source, unchanged,
        "source changes invalidate the transaction"
    );
    state.replace_compacted(&expected, &parsed).unwrap();
    assert_eq!(
        state.input, parsed.output,
        "complete opaque output starts the new context"
    );
    assert_eq!(state.context_tokens, 0);
    assert!(!state.context_measured);
    assert_eq!(state.compacted_tokens, Some(13));
    assert_eq!(state.head, None);
    assert_eq!(state.responses, Vec::<String>::new());
    assert_eq!(state.cleanup[0].responses, ["old-response"]);
    // CONFORMANCE: REQ-PAP-274 / UT-PAP-476
    // COUNTEREXAMPLE: compaction queues a file still referenced by its opaque output.
    assert!(state.cleanup[0].files.is_empty());
    assert_eq!(state.files, ["old-file"]);
    assert_eq!(state.history_digest, original.history_digest);
    assert_eq!(state.history_count, original.history_count);
    assert!(state.active);
    assert_eq!(state.epoch, original.epoch + 1);
    let after = state.clone();
    assert!(state.replace_compacted(&expected, &parsed).is_err());
    assert_eq!(state, after);
    state.context_tokens = 400;
    state.input.push(json!({"role":"user","content":"newer"}));
    state
        .replace_compacted(&state.source_digest().unwrap(), &parsed)
        .unwrap();
    assert_eq!(state.input, parsed.output, "recompaction");
}

#[test]
fn ut_pap_477_journal_roundtrip_and_invalidation_preserve_ownership() {
    // CONFORMANCE: REQ-PAP-275 / UT-PAP-477
    // COUNTEREXAMPLE: invalidation or relaunch forgets a response/file, clears
    // uncertainty, leaves the old head active, or serializes a plaintext key.
    let mut state = Context::new(scope()).unwrap();
    state.epoch = 37;
    state.head = Some("response-41".into());
    state.responses = vec!["response-41".into()];
    state.files = vec!["file-43".into()];
    state.input = vec![json!({"type":"reasoning", "encrypted_content":"opaque-47"})];
    state.history_count = 53;
    state.history_digest = "history-59".into();
    state.instructions_digest = "instruction-61".into();
    state.context_tokens = 67;
    state.compacted_tokens = Some(71);
    state.in_flight = true;
    state.uncertain = true;
    state.cleanup = vec![Cleanup {
        scope: scope(),
        responses: vec!["response-73".into()],
        files: vec!["file-79".into()],
        attempts: 83,
        uncertain: true,
        last_outcome: Some("pending".into()),
    }];
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("context.json");
    assert_eq!(Context::load(&path).unwrap(), None);
    state.save(&path).unwrap();
    let restored = Context::load(&path).unwrap().unwrap();
    let expected = serde_json::to_value(&state).unwrap();
    let actual = serde_json::to_value(&restored).unwrap();
    for (field, value) in expected.as_object().unwrap() {
        assert_eq!(&actual[field], value, "journal field {field}");
    }
    assert!(!crate::library_fs::read_to_string(&path)
        .unwrap()
        .contains("api_key"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            crate::library_fs::metadata(&path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let unrelated = Context::new(scope()).unwrap();
    let other_path = root.path().join("other.json");
    unrelated.save(&other_path).unwrap();
    state.invalidate().unwrap();
    state.save(&path).unwrap();
    let invalidated = Context::load(&path).unwrap().unwrap();
    assert!(!invalidated.active);
    assert_eq!(invalidated.head, None);
    assert_eq!(invalidated.epoch, 38);
    assert!(invalidated.input.is_empty());
    assert!(invalidated.responses.is_empty());
    assert!(invalidated.files.is_empty());
    assert!(!invalidated.in_flight);
    assert!(!invalidated.uncertain);
    assert_eq!(invalidated.compacted_tokens, None);
    assert_eq!(invalidated.context_tokens, 0);
    assert_eq!(invalidated.cleanup.len(), 2);
    assert_eq!(invalidated.cleanup[1].scope, scope());
    assert_eq!(invalidated.cleanup[1].responses, ["response-41"]);
    assert_eq!(invalidated.cleanup[1].files, ["file-43"]);
    assert!(invalidated.cleanup[1].uncertain);
    assert_eq!(invalidated.cleanup[1].attempts, 0);
    assert_eq!(invalidated.cleanup[1].last_outcome, None);
    assert_eq!(
        invalidated.cleanup[0].last_outcome.as_deref(),
        Some("pending")
    );
    assert_eq!(
        Context::load(&other_path).unwrap().unwrap(),
        unrelated,
        "unrelated conversation untouched"
    );
    let zero = Context::new(scope()).unwrap();
    zero.save(&path).unwrap();
    let restored = Context::load(&path).unwrap().unwrap();
    assert!(!restored.in_flight);
    assert!(!restored.uncertain);
    assert!(restored.cleanup.is_empty());
    assert_eq!(restored.head, None);
    assert_eq!(restored.responses, Vec::<String>::new());
    assert_eq!(restored.files, Vec::<String>::new());
    for malformed in ["null", "{}", "not json"] {
        crate::library_fs::write(&path, malformed).unwrap();
        assert!(Context::load(&path).is_err());
    }
    let mut unsupported = zero.clone();
    unsupported.version = 2;
    unsupported.save(&path).unwrap();
    assert!(Context::load(&path).is_err());
    let mut exhausted = zero;
    exhausted.epoch = u64::MAX;
    let unchanged = exhausted.clone();
    assert!(exhausted.invalidate().is_err());
    assert_eq!(exhausted, unchanged);
}

#[test]
fn ut_pap_643_guard_removal_preserves_large_private_output_and_text_journal() {
    // CONFORMANCE: REQ-PAP-352 / UT-PAP-643
    // COUNTEREXAMPLE: provider-accepted text or a saved conversation fails at 32 MiB.
    let text = format!("FIRST{}LAST", "x".repeat(32 * 1024 * 1024));
    let item = json!({"type":"message","role":"assistant","id":"accepted-large",
        "content":[{"type":"output_text","text":text}],"future":73});
    let output = private_output(&json!({"output":[item.clone()]})).unwrap();
    assert_eq!(output[0], item);
    let mut state = Context::new(scope()).unwrap();
    state.input = output;
    state.head = Some("accepted-large".into());
    state.responses = vec!["accepted-large".into()];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context");
    state.save(&path).unwrap();
    assert_eq!(Context::load(&path).unwrap().unwrap(), state);
    assert!(state.save(dir.path()).is_err());
    assert!(private_output(&json!({"output":[{"type":"function_call"}]})).is_err());
}
