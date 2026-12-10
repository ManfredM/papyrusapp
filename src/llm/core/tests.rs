use super::*;
use futures::StreamExt;
use serde_json::json;

/// UT-PAP-108 (traces to DET-PAP-094): every provider maps its own usage
/// payload, and only what it was told.
#[test]
fn ut_pap_108_provider_usage_mapping_and_declared_capacity() {
    // --- step 1: field preservation, with non-equal sentinels so a
    // mapping that reads the wrong field cannot pass ---
    let ollama = ollama::parse_usage(&json!({
        "message": { "content": "hi" }, "done": true,
        "prompt_eval_count": 111, "eval_count": 22,
    }))
    .expect("Ollama states usage at the response root");
    assert_eq!(
        ollama.input,
        Some(111),
        "prompt_eval_count is the input count"
    );
    assert_eq!(ollama.output, Some(22), "eval_count is the output count");
    assert_eq!(ollama.total, None, "Ollama publishes no total of its own");
    assert_eq!(
        ollama.consumed(),
        Some(133),
        "the parts are summed for Ollama"
    );
    assert_eq!(
        ollama.cached, None,
        "no prompt_eval_cached_count stated, so none is read (issue #926)"
    );

    let gemini = gemini::parse_usage(&json!({
        "steps": [], "usage": {
            "total_input_tokens": 3100, "total_output_tokens": 220,
            "total_thought_tokens": 40, "total_tokens": 3360,
            "total_cached_tokens": 2100,
        },
    }))
    .expect("Gemini states usage at the response root");
    assert_eq!(gemini.input, Some(3100));
    assert_eq!(gemini.output, Some(220));
    assert_eq!(gemini.total, Some(3360));
    assert_eq!(
        gemini.cached,
        Some(2100),
        "total_cached_tokens is the cache-read count"
    );
    assert_eq!(
        gemini.consumed(),
        Some(3360),
        "Gemini's own total wins: it also covers thought and tool-use tokens"
    );

    let xai = xai::parse_usage(&json!({
        "output": [], "usage": {
            "input_tokens": 199, "output_tokens": 41, "total_tokens": 240,
            "cached_tokens": 90,
        },
    }))
    .expect("xAI states usage beside the output array");
    assert_eq!(xai.input, Some(199));
    assert_eq!(xai.output, Some(41));
    assert_eq!(xai.total, Some(240));
    assert_eq!(xai.cached, Some(90), "the flat cached_tokens field is read");

    let moonshot = moonshot::parse_usage(&json!({
        "choices": [], "usage": {
            "prompt_tokens": 512, "completion_tokens": 64, "total_tokens": 576,
            "cached_tokens": 300,
        },
    }))
    .expect("Moonshot states OpenAI-shaped usage");
    assert_eq!(moonshot.input, Some(512));
    assert_eq!(moonshot.output, Some(64));
    assert_eq!(moonshot.total, Some(576));
    assert_eq!(
        moonshot.cached,
        Some(300),
        "K3's automatic prefix caching states its hits beside the counts"
    );

    // --- step 1a: both documented homes for the nested cache count, the
    // flat field winning when both are stated ---
    let nested_only = xai::parse_usage(&json!({
        "usage": {
            "input_tokens": 199, "output_tokens": 41, "total_tokens": 240,
            "input_tokens_details": { "cached_tokens": 77 },
        },
    }))
    .expect("usage stated");
    assert_eq!(
        nested_only.cached,
        Some(77),
        "the OpenAI-shaped nested home is read when the flat field is absent"
    );
    let both = xai::parse_usage(&json!({
        "usage": {
            "input_tokens": 199, "output_tokens": 41, "total_tokens": 240,
            "cached_tokens": 90,
            "input_tokens_details": { "cached_tokens": 44 },
        },
    }))
    .expect("usage stated");
    assert_eq!(both.cached, Some(90), "the flat field wins over the nested");
    let moonshot_nested = moonshot::parse_usage(&json!({
        "usage": {
            "prompt_tokens": 512, "completion_tokens": 64, "total_tokens": 576,
            "prompt_tokens_details": { "cached_tokens": 55 },
        },
    }))
    .expect("usage stated");
    assert_eq!(moonshot_nested.cached, Some(55));
    let moonshot_both = moonshot::parse_usage(&json!({
        "usage": {
            "prompt_tokens": 512, "completion_tokens": 64, "total_tokens": 576,
            "cached_tokens": 30,
            "prompt_tokens_details": { "cached_tokens": 44 },
        },
    }))
    .expect("usage stated");
    assert_eq!(moonshot_both.cached, Some(30));
    let deepseek_nested = deepseek::parse_usage(&json!({
        "usage": {
            "prompt_tokens": 40, "completion_tokens": 8, "total_tokens": 48,
            "prompt_tokens_details": { "cached_tokens": 11 },
        },
    }))
    .expect("usage stated");
    assert_eq!(deepseek_nested.cached, Some(11));
    let deepseek_flat = deepseek::parse_usage(&json!({
        "usage": {
            "prompt_tokens": 40, "completion_tokens": 8, "total_tokens": 48,
            "prompt_cache_hit_tokens": 9,
        },
    }))
    .expect("usage stated");
    assert_eq!(deepseek_flat.cached, Some(9));

    // --- step 2: zero is a measurement, not an absence ---
    let zeros = moonshot::parse_usage(&json!({
        "usage": {
            "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0,
            "cached_tokens": 0,
        },
    }))
    .expect("an all-zero payload is still a report");
    assert_eq!(zeros.consumed(), Some(0), "zero survives as measured");
    assert_eq!(
        zeros.cached,
        Some(0),
        "a stated cache count of zero survives"
    );

    // --- step 3: every absent or malformed shape degrades to unreported,
    // and the response still parses exactly as before ---
    let no_usage = json!({ "message": { "content": "All done." }, "done": true });
    assert_eq!(ollama::parse_usage(&no_usage), None, "no usage fields");
    assert!(
        matches!(
            ollama::parse_tool_response(&no_usage).unwrap(),
            ToolChatResponse::Message(ref text) if text == "All done."
        ),
        "a missing usage payload must not disturb the answer"
    );
    assert_eq!(
        gemini::parse_usage(&json!({ "usage": {} })),
        None,
        "an empty usage object states nothing"
    );
    for malformed in [
        json!({ "usage": { "input_tokens": "199", "output_tokens": "41" } }),
        json!({ "usage": { "input_tokens": 1.5, "output_tokens": 2.5 } }),
        json!({ "usage": { "input_tokens": -3, "output_tokens": -1 } }),
        json!({ "usage": { "input_tokens": {}, "output_tokens": [] } }),
    ] {
        assert_eq!(
            xai::parse_usage(&malformed),
            None,
            "a count that is not a non-negative integer is not stated: {malformed}"
        );
    }
    // A partially malformed payload keeps the counts that ARE stated.
    let partial = xai::parse_usage(&json!({
        "usage": { "input_tokens": 10, "output_tokens": "nonsense" },
    }))
    .expect("one usable count is still a report");
    assert_eq!(partial.input, Some(10));
    assert_eq!(partial.output, None);
    assert_eq!(
        partial.consumed(),
        None,
        "one half of the pair is not a total — never guessed"
    );
    // A stated usage object without a cache field stays measured, with the
    // cache count simply not stated; a malformed cache field is the same.
    let uncached = gemini::parse_usage(&json!({
        "usage": {
            "total_input_tokens": 3100, "total_output_tokens": 220,
            "total_tokens": 3360,
        },
    }))
    .expect("usage stated");
    assert_eq!(uncached.cached, None, "absent cache field is not stated");
    assert_eq!(
        uncached.consumed(),
        Some(3360),
        "and the call is measured regardless"
    );
    let malformed_cache = gemini::parse_usage(&json!({
        "usage": {
            "total_input_tokens": 3100, "total_output_tokens": 220,
            "total_tokens": 3360, "total_cached_tokens": "many",
        },
    }))
    .expect("usage stated");
    assert_eq!(malformed_cache.cached, None);
    assert_eq!(malformed_cache.consumed(), Some(3360));

    // --- step 4: consumed() precedence ---
    assert_eq!(
        TokenUsage {
            input: Some(5),
            output: Some(7),
            total: Some(20),
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        }
        .consumed(),
        Some(20),
        "a stated total wins over the sum"
    );
    assert_eq!(
        TokenUsage {
            input: Some(5),
            output: Some(7),
            total: None,
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        }
        .consumed(),
        Some(12)
    );
    assert_eq!(
        TokenUsage {
            input: Some(5),
            output: None,
            total: None,
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        }
        .consumed(),
        None
    );
    assert_eq!(TokenUsage::default().consumed(), None);

    // --- step 5: nothing is derived from the answer's length ---
    let long_answer = json!({
        "message": { "content": "x".repeat(50_000) }, "done": true,
    });
    assert_eq!(
        ollama::parse_usage(&long_answer),
        None,
        "a long answer with no stated usage stays unmeasured — no estimate exists"
    );

    // --- step 6: declared capacity, and the Ollama report pinned to the
    // window the request actually carries ---
    assert_eq!(
        gemini::GeminiClient::new("u".into(), "m".into(), "k".into(), false, None).context_window(),
        None,
        "an undeclared cloud capacity stays unknown"
    );
    assert_eq!(
        xai::XaiClient::new("u".into(), "m".into(), "k".into(), false)
            .with_context_window(Some(500_000))
            .context_window(),
        Some(500_000)
    );
    assert_eq!(
        moonshot::MoonshotClient::new("u".into(), "m".into(), "k".into()).context_window(),
        None
    );
    assert_eq!(
        deepseek::DeepSeekClient::new("u".into(), "m".into(), "k".into())
            .with_context_window(Some(1_048_576))
            .context_window(),
        Some(1_048_576)
    );

    let default_ollama = ollama::OllamaClient::new("http://127.0.0.1:11434".into(), "m".into());
    let declared = ollama::OllamaClient::new("http://127.0.0.1:11434".into(), "m".into())
        .with_context_window(Some(32_768));
    let request = ChatRequest {
        system: "s".into(),
        user: "u".into(),
    };
    for (client, expected) in [(&default_ollama, 16_384u64), (&declared, 32_768)] {
        assert_eq!(
            client.context_window(),
            Some(expected),
            "Ollama reports the window Papyrus requests"
        );
        assert_eq!(
            client
                .tool_body(&[ToolMessage::User("hi".into())], &[])
                .unwrap()["options"]["num_ctx"],
            json!(expected),
            "the reported window IS the one the tool request carries"
        );
        assert_eq!(
            client.stream_body(&request)["options"]["num_ctx"],
            json!(expected),
            "and the one the streaming request carries"
        );
    }
}

/// UT-PAP-109 steps 1–3 (traces to DET-PAP-095): the per-turn account.
#[test]
fn ut_pap_109_turn_account_sums_peaks_and_refuses_partial_totals() {
    let measured = |consumed: u64| {
        Some(TokenUsage {
            input: Some(consumed),
            output: Some(0),
            total: None,
            total_required: false,
            cached: None,
            cache_creation: None,
            details: None,
        })
    };
    let measured_cached = |consumed: u64, cached: Option<u64>| {
        Some(TokenUsage {
            input: Some(consumed),
            output: Some(0),
            total: None,
            total_required: false,
            cached,
            cache_creation: None,
            details: None,
        })
    };

    // --- step 1: total is the sum; peak is tracked separately ---
    let mut account = TurnUsage::default();
    for consumed in [100, 250, 90] {
        account.record(measured(consumed));
    }
    assert_eq!(account.tokens(), Some(440), "every call is real spend");
    assert_eq!(
        account.peak(),
        Some(250),
        "the fullest single request, not the last one and not the total"
    );
    assert_eq!(
        account.cached(),
        Some(0),
        "a measured turn whose calls state no cache reads reports zero — \
             the wire carries it and the note omits it"
    );

    // --- step 1a: cache reads sum under the same gate; a measured call
    // naming none contributes zero rather than poisoning the sum ---
    let mut account = TurnUsage::default();
    account.record(measured_cached(100, Some(60)));
    account.record(measured_cached(250, None));
    account.record(measured_cached(90, Some(40)));
    assert_eq!(account.tokens(), Some(440));
    assert_eq!(
        account.cached(),
        Some(100),
        "DD-070's asymmetry: silence inside a stated usage object is \
             the provider stating none were billed"
    );

    // --- step 2: all-or-nothing, whichever call went unmeasured ---
    for unmeasured in 0..3 {
        let mut account = TurnUsage::default();
        for (index, consumed) in [100u64, 250, 90].into_iter().enumerate() {
            account.record(if index == unmeasured {
                None
            } else {
                measured_cached(consumed, Some(10))
            });
        }
        assert_eq!(
            account.tokens(),
            None,
            "an unmeasured call at position {unmeasured} makes the turn unknown, \
                 never a partial sum"
        );
        assert_eq!(account.peak(), None, "and no share may be derived either");
        assert_eq!(
            account.cached(),
            None,
            "the reuse sum is unknown with the rest, whatever the other calls stated"
        );
    }
    // A usage object that states nothing usable counts as unmeasured too.
    let mut account = TurnUsage::default();
    account.record(measured(100));
    account.record(Some(TokenUsage {
        input: Some(5),
        output: None,
        total: None,
        total_required: false,
        cached: None,
        cache_creation: None,
        details: None,
    }));
    assert_eq!(
        account.tokens(),
        None,
        "an unusable report is not a measurement"
    );

    // --- step 3: an empty turn is unknown, not zero ---
    assert_eq!(TurnUsage::default().tokens(), None);
    assert_eq!(TurnUsage::default().peak(), None);
    assert_eq!(TurnUsage::default().cached(), None);
}

/// UT-PAP-015 (traces to DET-PAP-012)
#[tokio::test]
async fn ut_pap_015_scripted_client_conforms_to_trait() {
    // Tokens arrive in order and concatenate to the scripted response.
    let client = ScriptedClient::new(vec![
        Ok("Hello ".to_string()),
        Ok("world".to_string()),
        Ok("!".to_string()),
    ]);
    let request = ChatRequest {
        system: "s".into(),
        user: "u".into(),
    };
    let mut stream = client.chat_stream(request.clone()).await.expect("stream");
    let mut collected = String::new();
    let mut order = Vec::new();
    while let Some(item) = stream.next().await {
        let token = item.expect("token");
        order.push(token.clone());
        collected.push_str(&token);
    }
    assert_eq!(order, vec!["Hello ", "world", "!"], "token order preserved");
    assert_eq!(
        collected, "Hello world!",
        "tokens concatenate to the response"
    );

    // A mid-stream error propagates explicitly and terminates the stream.
    let failing = ScriptedClient::new(vec![
        Ok("partial".to_string()),
        Err(LlmError::Protocol("boom".to_string())),
    ]);
    let mut stream = failing.chat_stream(request).await.expect("stream");
    assert_eq!(stream.next().await.unwrap().unwrap(), "partial");
    let err = stream.next().await.unwrap().unwrap_err();
    assert!(
        matches!(err, LlmError::Protocol(ref m) if m == "boom"),
        "mid-stream error must propagate: {err}"
    );
}

/// CONFORMANCE: REQ-PAP-194 / UT-PAP-222
/// COUNTEREXAMPLE: Classifier/compactor spend is omitted or summed into the
/// context peak, or a missing called-preflight measurement is exposed as a
/// misleading partial total.
#[test]
fn ut_pap_222_router_and_execution_usage_is_complete_or_absent() {
    let measured = |total, cached| {
        Some(TokenUsage {
            input: None,
            output: None,
            total: Some(total),
            total_required: false,
            cached: Some(cached),
            cache_creation: None,
            details: None,
        })
    };
    let mut complete = TurnUsage::default();
    complete.record(measured(80, 10)); // classifier
    complete.record(measured(400, 120));
    complete.record(measured(300, 30)); // compactor
    assert_eq!(complete.tokens(), Some(780));
    assert_eq!(complete.peak(), Some(400));
    assert_eq!(complete.cached(), Some(160));

    let mut partial = TurnUsage::default();
    partial.record(None);
    partial.record(measured(400, 120));
    assert_eq!(partial.tokens(), None);
    assert_eq!(partial.peak(), None);
    assert_eq!(partial.cached(), None);

    let route = ModelRoute {
        provider: "openai".into(),
        policy: "papyrus-auto-v1".into(),
        mode: "automatic".into(),
        router_model: Some("gpt-5.6-luna".into()),
        selected_model: "gpt-5.6-terra".into(),
        reasoning_effort: "medium".into(),
        insight_used: false,
        fallback: Some("invalid_response".into()),
    };
    let value = serde_json::to_value(&route).unwrap();
    assert_eq!(value["policy"], "papyrus-auto-v1");
    assert_eq!(value["mode"], "automatic");
    assert_eq!(value["router_model"], "gpt-5.6-luna");
    assert_eq!(value["selected_model"], "gpt-5.6-terra");
    assert_eq!(value["reasoning_effort"], "medium");
    assert_eq!(value["insight_used"], false);
    assert_eq!(value["fallback"], "invalid_response");
    for forbidden in ["api_key", "reasoning", "document", "prompt"] {
        assert!(!value.as_object().unwrap().contains_key(forbidden));
    }
    let mut legacy_fast = value.clone();
    legacy_fast["mode"] = Value::String("fast".into());
    let legacy_fast: ModelRoute = serde_json::from_value(legacy_fast).unwrap();
    assert_eq!(legacy_fast.mode, "luna");
    assert_eq!(legacy_fast.selected_model, "gpt-5.6-terra");
    assert_eq!(legacy_fast.reasoning_effort, "medium");
    let mut legacy_thorough = value;
    legacy_thorough["mode"] = Value::String("thorough".into());
    let legacy_thorough: ModelRoute = serde_json::from_value(legacy_thorough).unwrap();
    assert_eq!(legacy_thorough.mode, "sol");
    assert_eq!(legacy_thorough.selected_model, "gpt-5.6-terra");
    assert_eq!(legacy_thorough.reasoning_effort, "medium");
}

#[tokio::test]
async fn ut_pap_968_temporary_failures_are_marked_without_changing_what_the_author_reads() {
    // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
    // COUNTEREXAMPLE: a busy provider's failure is not marked, an
    // authentication failure is marked, or marking changes the wording the
    // author sees.
    use reqwest::StatusCode;
    for code in [408_u16, 429, 500, 502, 503, 504, 529] {
        assert!(
            transient_status(StatusCode::from_u16(code).unwrap()),
            "{code} is temporary"
        );
    }
    for code in [400_u16, 401, 402, 403, 404, 413, 422, 501, 505] {
        assert!(
            !transient_status(StatusCode::from_u16(code).unwrap()),
            "{code} is not temporary"
        );
    }

    let usage = Some(TokenUsage {
        input: Some(7),
        output: Some(2),
        ..TokenUsage::default()
    });
    for inner in [
        LlmError::Unavailable("OpenAI returned 503".into()),
        LlmError::Protocol("cannot read stream".into()),
        LlmError::Inference("server_error".into()),
        LlmError::accounted("timed out", usage.clone()),
        LlmError::Protocol("invalid OpenAI strict tool schema for tool 'x'".into()),
    ] {
        let marked = LlmError::transient(inner.clone());
        assert!(marked.is_transient());
        assert!(!inner.is_transient());
        assert_eq!(marked.to_string(), inner.to_string(), "wording unchanged");
        assert_eq!(
            marked.failure_cause(),
            inner.failure_cause(),
            "cause unchanged"
        );
        assert_eq!(
            marked.accounted_usage().map(|u| u.input),
            inner.accounted_usage().map(|u| u.input),
            "usage unchanged"
        );
        assert_eq!(marked.inner().to_string(), inner.to_string());
        // Marking twice keeps one marker.
        let twice = LlmError::transient(marked.clone());
        assert!(matches!(&twice, LlmError::Transient(boxed) if !boxed.is_transient()));
        // Stated usage attaches inside the marker, which stays.
        let stated = marked.with_stated_usage(usage.clone());
        assert!(stated.is_transient());
        assert_eq!(
            stated.accounted_usage().map(|u| u.input),
            inner
                .clone()
                .with_stated_usage(usage.clone())
                .accounted_usage()
                .map(|u| u.input)
        );
    }
    assert!(LlmError::transient_if(
        StatusCode::SERVICE_UNAVAILABLE,
        LlmError::Unavailable("x".into())
    )
    .is_transient());
    assert!(
        !LlmError::transient_if(StatusCode::UNAUTHORIZED, LlmError::Unavailable("x".into()))
            .is_transient()
    );
    for kind in [
        "overloaded_error",
        "rate_limit_error",
        "api_error",
        "server_error",
        "rate_limit_exceeded",
        "UNAVAILABLE",
        "RESOURCE_EXHAUSTED",
    ] {
        assert!(transient_error_kind(kind), "{kind}");
    }
    for kind in [
        "invalid_request_error",
        "authentication_error",
        "content_filter",
        "INVALID_ARGUMENT",
        "",
    ] {
        assert!(!transient_error_kind(kind), "{kind}");
    }

    // A connection that could not be made is temporary.
    let refused = crate::http_client::client()
        .post("http://127.0.0.1:1/never")
        .send()
        .await
        .expect_err("nothing listens on port 1");
    let error = dispatched_http_send_error(refused, "cannot reach the provider".into());
    assert!(error.is_transient(), "{error:?}");
    assert_eq!(
        error.to_string(),
        "LLM unavailable: cannot reach the provider"
    );
}

#[test]
fn ut_pap_968_dialog_retryability_covers_protocol_and_excludes_configuration_and_refusals() {
    // CONFORMANCE: REQ-PAP-402 / UT-PAP-968
    // COUNTEREXAMPLE: non-configuration Protocol errors (toolless
    // tool_calls/requires_action/tool_use, incomplete streams, unparsed local
    // tool calls) return is_retryable_in_dialog() == false and strand the chat,
    // or configuration schema errors / unmarked refusals / auth become retryable.
    for retryable in [
        LlmError::transient(LlmError::Unavailable("provider busy".into())),
        LlmError::Protocol("xAI generation incomplete: max_output_tokens".into()),
        LlmError::Protocol(
            "Moonshot stopped for tool_calls without any tool calls (received: reasoning)".into(),
        ),
        LlmError::Protocol(
            "Ollama stopped with done_reason=tool_calls without any tool calls (received: thinking)"
                .into(),
        ),
        LlmError::Protocol(
            "llama.cpp stopped for tool_calls without any tool calls (received: content)".into(),
        ),
        LlmError::Protocol("native model returned unparsed tool call".into()),
        LlmError::Protocol("Anthropic stream ended without stop_reason".into()),
    ] {
        assert!(!retryable.is_transient() || matches!(retryable, LlmError::Transient(_)));
        assert!(retryable.is_retryable_in_dialog(), "{retryable}");
    }

    for not_retryable in [
        LlmError::Protocol(
            "invalid OpenAI strict tool schema in view_image at $.properties.source_id: missing type"
                .into(),
        ),
        LlmError::Unavailable("Gemini returned 401 Unauthorized: API key not valid.".into()),
        LlmError::Inference("xAI generation returned 400 Bad Request: invalid request".into()),
        LlmError::ContextOverflow {
            prompt_tokens: Some(9000),
            context_window: Some(8192),
            detail: "context window exceeded".into(),
        },
    ] {
        assert!(!not_retryable.is_retryable_in_dialog(), "{not_retryable}");
    }
}
