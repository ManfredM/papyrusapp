use super::*;

const SEARCH_BLOCK: &str = "sources:\n  search:\n    max_directories: 5000\n    max_files: 20000\n    max_bytes: 67108864\n    max_file_bytes: 8388608\n    max_matches: 200\n    max_elapsed_ms: 3000\n    max_result_bytes: 131072\n    max_line_bytes: 512\n    max_context_lines: 5\n    max_pattern_bytes: 1024\n    max_pattern_program_bytes: 1048576\n";

fn file(yaml: &str) -> FileConfig {
    if yaml.trim().is_empty() {
        return serde_yaml::from_str(SEARCH_BLOCK).expect("search fixture YAML");
    }
    let yaml = if yaml.contains("\nsources:") || yaml.starts_with("sources:") {
        yaml.to_string()
    } else {
        format!("{yaml}{SEARCH_BLOCK}")
    };
    serde_yaml::from_str(&yaml).expect("test fixture YAML")
}

fn complete_local() -> FileConfig {
    file("server:\n  port: 7407\n  data_dir: ./data\nllm:\n  label: Local test\n  provider: ollama\n  model: test-model\n  url: http://127.0.0.1:9999\n  web_search: false\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n")
}

/// UT-PAP-062: file input is explicit, exact, duplicate-free, and only on
/// providers with an implemented transport.
#[test]
fn ut_pap_062_file_upload_capability_validation() {
    let parsed = file(
        "llm:\n  capabilities:\n    file_upload:\n      mime_types: [application/pdf, image/png]\n",
    );
    let capability = resolve_file_upload("gemini", "g", &parsed.llm.capabilities)
        .unwrap()
        .expect("declared capability");
    assert_eq!(capability.mime_types, ["application/pdf", "image/png"]);
    assert_eq!(
        capability.fingerprint("gemini", "g"),
        FileUploadCapability {
            mime_types: vec!["image/png".into(), "application/pdf".into()]
        }
        .fingerprint("gemini", "g"),
        "fingerprint ignores declaration order"
    );
    assert!(
        resolve_file_upload("gemini", "g", &FileCapabilities::default())
            .unwrap()
            .is_none()
    );
    for yaml in [
        "llm:\n  capabilities:\n    file_upload:\n      mime_types: []\n",
        "llm:\n  capabilities:\n    file_upload:\n      mime_types: [image/*]\n",
        "llm:\n  capabilities:\n    file_upload:\n      mime_types: [Image/PNG]\n",
        "llm:\n  capabilities:\n    file_upload:\n      mime_types: [image/png, image/png]\n",
    ] {
        let invalid = file(yaml);
        assert!(resolve_file_upload("gemini", "g", &invalid.llm.capabilities).is_err());
    }
    assert!(resolve_file_upload("ollama", "local", &parsed.llm.capabilities).is_err());
}

/// UT-PAP-116: the in-process provider may declare a file capability
/// (REQ-PAP-127), but only for media types it can actually deliver — the
/// check that keeps an undeliverable declaration from becoming a model that
/// inexplicably ignores a file.
#[test]
fn ut_pap_116_native_entries_declare_only_deliverable_types() {
    let declared = |types: &str| {
        file(&format!(
            "llm:\n  capabilities:\n    file_upload:\n      mime_types: [{types}]\n"
        ))
    };

    // Admitted, where before this was a startup error naming the provider.
    let capability = resolve_file_upload(
        "mistralrs",
        "local",
        &declared("image/png, image/jpeg").llm.capabilities,
    )
    .unwrap()
    .expect("a native entry may declare deliverable image types");
    let expected = if cfg!(target_os = "macos") {
        vec!["image/png", "image/jpeg", "application/pdf"]
    } else {
        vec!["image/png", "image/jpeg"]
    };
    assert_eq!(capability.mime_types, expected);

    // Audio and frame-based video are deliverable too (issue #200).
    let audio = resolve_file_upload(
        "mistralrs",
        "local",
        &declared("audio/wav, audio/mpeg").llm.capabilities,
    )
    .unwrap()
    .expect("recordings are deliverable to a local model");
    assert_eq!(audio.mime_types, ["audio/wav", "audio/mpeg"]);

    // Undeliverable declarations fail closed, each naming the media type.
    for (types, why) in [
        ("application/pdf", "no modality"),
        ("video/mp4", "container video has no decoder"),
        ("audio/aac", "no decoder for this codec"),
        ("image/avif", "no bundled decoder"),
    ] {
        let error = resolve_file_upload("mistralrs", "local", &declared(types).llm.capabilities)
            .expect_err(why);
        let ConfigError::Yaml(message) = error else {
            panic!("{why} must be a configuration error");
        };
        assert!(
            message.contains(types) && message.contains("local"),
            "{why}: the error names the type and the model: {message}"
        );
    }

    // The deliverability check is native-only: a hosted entry is untouched.
    assert!(
        resolve_file_upload("gemini", "g", &declared("application/pdf").llm.capabilities)
            .unwrap()
            .is_some(),
        "PDF stays declarable for a provider that can transport it"
    );

    // Every pre-existing validation still applies to a native entry.
    for types in ["", "image/*", "Image/PNG", "image/png, image/png"] {
        assert!(
            resolve_file_upload("mistralrs", "local", &declared(types).llm.capabilities).is_err(),
            "native entries are not exempt from the shared rules: [{types}]"
        );
    }

    // Absence still means no capability, and therefore no source tools.
    assert!(
        resolve_file_upload("mistralrs", "local", &FileCapabilities::default())
            .unwrap()
            .is_none()
    );
}

/// UT-PAP-117 (predicate half): `in_process` is narrower than `Origin::local`
/// — Ollama runs on this machine but is a separate server, so a file sent to
/// it does travel (DET-PAP-102).
#[test]
fn ut_pap_117_in_process_is_narrower_than_local() {
    use crate::native_engine::NativeEngineKind;
    assert!(
        in_process_for("mistralrs", NativeEngineKind::MistralRs),
        "the previous writing engine is in-process"
    );
    assert!(
        !in_process_for("mistralrs", NativeEngineKind::LlamaCpp),
        "ordinary llama.cpp writing is local but not in-process"
    );
    for provider in [
        "ollama",
        "ollama-cloud",
        "gemini",
        "xai",
        "moonshot",
        "deepseek",
        "unknown",
    ] {
        assert!(
            !in_process(provider),
            "{provider} does not run inside the Papyrus process"
        );
    }
    assert!(
        serving_origin("ollama").expect("known provider").local,
        "Ollama is still local — locality and in-process are different questions"
    );
}

/// CONFORMANCE: REQ-PAP-231 / UT-PAP-302
/// COUNTEREXAMPLE: llama.cpp chat is still classified in-process so file consent is skipped.
#[test]
fn ut_pap_302_in_process_follows_engine() {
    use crate::native_engine::NativeEngineKind;
    assert!(in_process_for("mistralrs", NativeEngineKind::MistralRs));
    assert_eq!(
        serving_origin_for("mistralrs", NativeEngineKind::MistralRs)
            .unwrap()
            .display,
        "Papyrus · in-process"
    );
    assert!(!in_process_for("mistralrs", NativeEngineKind::LlamaCpp));
    let origin = serving_origin_for("mistralrs", NativeEngineKind::LlamaCpp).unwrap();
    assert!(origin.local);
    assert_eq!(origin.display, "Papyrus · this machine");
    for engine in [NativeEngineKind::MistralRs, NativeEngineKind::LlamaCpp] {
        assert!(!in_process_for("ollama", engine));
        assert!(serving_origin_for("ollama", engine).unwrap().local);
    }
    for provider in KNOWN_PROVIDERS {
        assert!(
            serving_origin_for(provider, NativeEngineKind::LlamaCpp).is_some(),
            "{provider} must keep an origin under llamacpp"
        );
    }
}

#[test]
fn ut_pap_024_complete_yaml_is_the_value_source() {
    let cfg = Config::from_file(complete_local(), None).expect("complete config");
    assert_eq!(cfg.server.port, 7407);
    assert_eq!(cfg.server.data_dir, PathBuf::from("./data"));
    assert_eq!(cfg.llm_label, "Local test");
    assert_eq!(cfg.llm.provider, "ollama");
    assert_eq!(cfg.llm.model, "test-model");
    assert_eq!(cfg.llm.url, "http://127.0.0.1:9999");
    assert!(!cfg.llm.web_search);
    assert!(!cfg.editing.strict_html);
    assert_eq!(cfg.llm.tool_loop.max_iterations, 60);
    assert_eq!(cfg.llm.tool_loop.max_identical_calls, 6);
    assert_eq!(cfg.llm.tool_loop.max_stale_reads, 12);
    assert_eq!(cfg.llm.tool_loop.max_no_progress_writes, 8);
    assert_eq!(
        cfg.dictation_model,
        crate::llm::speech::SpeechProfile::Accurate,
        "absent dictation.model preserves the accurate default"
    );

    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    let production = include_str!("../config.rs")
        .split("#[cfg(test)]")
        .next()
        .expect("production source");
    for entry in std::iter::once(&shipped.llm)
        .map(|m| (&m.model, &m.url, &m.api_key_env))
        .chain(
            shipped
                .llm
                .alternatives
                .iter()
                .map(|m| (&m.model, &m.url, &m.api_key_env)),
        )
    {
        for value in [entry.0.as_deref(), entry.1.as_deref(), entry.2.as_deref()]
            .into_iter()
            .flatten()
            .filter(|v| !v.is_empty())
        {
            assert!(
                !production.contains(value),
                "YAML deployment value leaked into config.rs"
            );
        }
    }
}

#[test]
fn ut_pap_354_shipped_hosted_loop_limits_match() {
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-354
    // CONFORMANCE: REQ-PAP-247 / UT-PAP-354
    // COUNTEREXAMPLE: Anthropic/OpenAI pause after six stale reads while Grok/Gemini allow 100.
    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    for provider in ["openai", "anthropic", "xai", "gemini"] {
        let entry = shipped
            .llm
            .alternatives
            .iter()
            .find(|entry| entry.provider.as_deref() == Some(provider))
            .expect("shipped hosted entry");
        assert_eq!(entry.tool_loop.max_iterations, Some(1000), "{provider}");
        assert_eq!(entry.tool_loop.max_identical_calls, Some(100), "{provider}");
        assert_eq!(entry.tool_loop.max_stale_reads, Some(100), "{provider}");
        assert_eq!(
            entry.tool_loop.max_no_progress_writes,
            Some(8),
            "{provider}"
        );
        assert_eq!(entry.tool_loop.max_request_chars, Some(0), "{provider}");
    }
    // CONFORMANCE: REQ-PAP-021 / UT-PAP-354
    // COUNTEREXAMPLE: a shipped local entry retains 60/3/6/3 or a static max_request_chars > 0.
    assert_eq!(shipped.llm.tool_loop.max_iterations, Some(1000), "primary");
    assert_eq!(
        shipped.llm.tool_loop.max_identical_calls,
        Some(100),
        "primary"
    );
    assert_eq!(shipped.llm.tool_loop.max_stale_reads, Some(100), "primary");
    assert_eq!(
        shipped.llm.tool_loop.max_no_progress_writes,
        Some(8),
        "primary"
    );
    assert_eq!(shipped.llm.tool_loop.max_request_chars, Some(0), "primary");
    for entry in shipped
        .llm
        .alternatives
        .iter()
        .filter(|entry| matches!(entry.provider.as_deref(), Some("mistralrs" | "prism")))
    {
        let label = entry.label.as_deref().unwrap_or("local");
        assert_eq!(entry.tool_loop.max_iterations, Some(1000), "{label}");
        assert_eq!(entry.tool_loop.max_identical_calls, Some(100), "{label}");
        assert_eq!(entry.tool_loop.max_stale_reads, Some(100), "{label}");
        assert_eq!(entry.tool_loop.max_no_progress_writes, Some(8), "{label}");
        assert_eq!(entry.tool_loop.max_request_chars, Some(0), "{label}");
    }
}

#[test]
fn ut_pap_195_dictation_model_profile_is_explicit_and_closed() {
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-195
    // COUNTEREXAMPLE: efficient silently maps to accurate, or an unknown
    // model name is accepted and produces an unreproducible runtime.
    let mut efficient = complete_local();
    efficient.dictation.model = Some("efficient".into());
    assert_eq!(
        Config::from_file(efficient, None).unwrap().dictation_model,
        crate::llm::speech::SpeechProfile::Efficient
    );
    let mut invalid = complete_local();
    invalid.dictation.model = Some("small".into());
    let error = Config::from_file(invalid, None).unwrap_err().to_string();
    assert!(error.contains("dictation.model"));
    assert!(error.contains("accurate"));
    assert!(error.contains("efficient"));

    let startup = include_str!("../app/bootstrap.rs");
    assert!(startup.contains("SpeechEngine::native_with_profile"));
    assert!(startup.contains("config.dictation_model"));
    let loader = include_str!("../llm/speech/native.rs");
    assert_eq!(
        loader.matches("MultimodalModelBuilder::new(&path)").count(),
        1,
        "both profiles must build the same served checkpoint path"
    );
    assert!(loader.contains("profile == SpeechProfile::Efficient"));
    assert!(loader.contains("with_auto_isq(mistralrs::IsqBits::Four)"));
}

#[test]
fn ut_pap_025_incomplete_yaml_fails_explicitly() {
    let missing = std::path::Path::new("/tmp/papyrus-config-test-does-not-exist.yaml");
    assert!(matches!(
        Config::read_file(missing),
        Err(ConfigError::MissingFile(_))
    ));
    assert!(
        matches!(Config::from_file(FileConfig::default(), None), Err(ConfigError::MissingField(ref f)) if f == "server.port")
    );

    let mut unknown = complete_local();
    unknown.llm.provider = Some("azure".into());
    assert!(
        matches!(Config::from_file(unknown, None), Err(ConfigError::UnknownProvider(ref p)) if p == "azure")
    );

    let cloud = file("server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Cloud\n  provider: xai\n  model: configured-model\n  url: https://configured.invalid\n  web_search: false\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n");
    assert!(
        matches!(Config::from_file(cloud, None), Err(ConfigError::MissingField(ref f)) if f == "llm.api_key_env")
    );

    for provider in ["xai", "gemini", "moonshot", "deepseek", "ollama-cloud"] {
        let cloud = file(&format!(
            "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Cloud\n  provider: {provider}\n  model: configured-model\n  url: https://configured.invalid\n  api_key_env: MY_CLOUD_KEY\n  web_search: false\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n"
        ));
        let unavailable = Config::from_file(cloud.clone(), None)
            .expect("a missing cloud secret is runtime availability, not a startup error");
        assert_eq!(unavailable.llm.api_key, None);
        assert_eq!(unavailable.llm.api_key_env.as_deref(), Some("MY_CLOUD_KEY"));

        let available =
            Config::from_file(cloud, Some("secret".into())).expect("declared secret resolved");
        assert_eq!(available.llm.provider, provider);
        assert_eq!(available.llm.model, "configured-model");
        assert_eq!(available.llm.url, "https://configured.invalid");
        assert_eq!(available.llm.api_key.as_deref(), Some("secret"));
    }

    let mut unsupported = complete_local();
    unsupported.llm.web_search = Some(true);
    assert!(matches!(
        Config::from_file(unsupported, None),
        Err(ConfigError::WebSearchUnsupported(ref provider)) if provider == "ollama"
    ));

    // UT-PAP-025 step 7 (DET-PAP-021 1c, issue #703): thinking_level is
    // accepted per provider with each provider's own closed value set —
    // never silently ignored, and one provider's vocabulary never accepted
    // for another.
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-025
    // COUNTEREXAMPLE: Gemini still accepts thinking_level minimal, which
    // Gemini 4.8 Flash rejects at the API.
    let mut wrong_provider = complete_local();
    wrong_provider.llm.thinking_level = Some("high".into());
    assert!(matches!(
        Config::from_file(wrong_provider, None),
        Err(ConfigError::Yaml(ref m)) if m.contains("thinking_level") && m.contains("ollama")
    ));
    let cloud_yaml = |provider: &str, model: &str, level: &str| {
        file(&format!(
            "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: G\n  provider: {provider}\n  model: {model}\n  url: https://configured.invalid\n  api_key_env: MY_CLOUD_KEY\n  web_search: false\n  thinking_level: {level}\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n"
        ))
    };
    let gemini_yaml = |level: &str| cloud_yaml("gemini", "gemini-4.8-flash", level);
    assert!(matches!(
        Config::from_file(gemini_yaml("maximum"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("'maximum'") && m.contains("'low', 'medium', 'high'")
    ));
    assert!(matches!(
        Config::from_file(gemini_yaml("minimal"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("'minimal'") && m.contains("'low', 'medium', 'high'")
    ));
    for level in ["low", "medium", "high"] {
        let cfg = Config::from_file(gemini_yaml(level), None).expect("accepted level");
        assert_eq!(cfg.llm.thinking_level.as_deref(), Some(level));
    }
    // xAI exposes no reasoning-effort control on the shipped generation:
    // the declaration is refused like any other control-less provider.
    assert!(matches!(
        Config::from_file(cloud_yaml("xai", "grok-4.6", "high"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("thinking_level") && m.contains("xai")
    ));
    let moonshot_yaml = |level: &str| cloud_yaml("moonshot", "kimi-k3", level);
    // 'medium' is Gemini vocabulary; Moonshot's own set is named instead.
    assert!(matches!(
        Config::from_file(moonshot_yaml("medium"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("'medium'") && m.contains("'low', 'high', 'max'")
    ));
    for level in ["low", "high", "max"] {
        let cfg = Config::from_file(moonshot_yaml(level), None).expect("accepted level");
        assert_eq!(cfg.llm.thinking_level.as_deref(), Some(level));
    }
    let deepseek_yaml = |level: &str| cloud_yaml("deepseek", "deepseek-flash", level);
    assert!(matches!(
        Config::from_file(deepseek_yaml("medium"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("'medium'") && m.contains("'none', 'low', 'high', 'max'")
    ));
    for level in ["none", "low", "high", "max"] {
        let cfg = Config::from_file(deepseek_yaml(level), None).expect("accepted level");
        assert_eq!(cfg.llm.thinking_level.as_deref(), Some(level));
    }

    // UT-PAP-025 step 8 (DET-PAP-021 1e, issue #350): chaining is accepted
    // only where the provider holds conversation state, absent means the
    // stateless default, and the shipped catalogue opts nobody in.
    let chained_yaml = |provider: &str, model: &str| {
        file(&format!(
            "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: G\n  provider: {provider}\n  model: {model}\n  url: https://configured.invalid\n  api_key_env: MY_CLOUD_KEY\n  web_search: false\n  chaining: true\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n"
        ))
    };
    for (provider, model) in [("gemini", "gemini-4.8-flash"), ("xai", "grok-4.7")] {
        let cfg = Config::from_file(chained_yaml(provider, model), None).expect("accepted");
        assert!(cfg.llm.chaining, "{provider} may opt in");
    }
    assert!(matches!(
        Config::from_file(chained_yaml("moonshot", "kimi-k3"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("chaining") && m.contains("moonshot")
    ));
    assert!(matches!(
        Config::from_file(chained_yaml("deepseek", "deepseek-flash"), None),
        Err(ConfigError::Yaml(ref m)) if m.contains("chaining") && m.contains("deepseek")
    ));
    let mut local_chaining = complete_local();
    local_chaining.llm.chaining = Some(true);
    assert!(matches!(
        Config::from_file(local_chaining, None),
        Err(ConfigError::Yaml(ref m)) if m.contains("chaining") && m.contains("ollama")
    ));
    let absent = Config::from_file(complete_local(), None).expect("valid");
    assert!(!absent.llm.chaining, "absent means the stateless default");
    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    assert!(
        shipped.llm.chaining.is_none(),
        "the native primary has no server-held state to chain"
    );
    for alt in &shipped.llm.alternatives {
        let expected = false; // Discovery does not inherit version-specific chaining.
        assert_eq!(
            alt.chaining,
            expected.then_some(true),
            "discovery must not inherit version-specific retained state: {:?}",
            alt.label
        );
    }
}

#[test]
fn ut_pap_041_native_settings_are_explicit() {
    let yaml = "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Native\n  provider: mistralrs\n  model: repo/model\n  quantization: none\n  device: cpu\n  max_tokens: 777\n  web_search: false\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: true\n";
    let native = file(yaml);
    let cfg = Config::from_file(native, None).expect("complete native config");
    let options = cfg.llm.native.expect("native options");
    assert_eq!(options.quantization, NativeQuantization::None);
    assert!(options.force_cpu);
    assert_eq!(options.max_tokens, 777);

    let auto = Config::from_file(
        file(
            &yaml
                .replace("quantization: none", "quantization: auto-4bit")
                .replace("device: cpu", "device: auto"),
        ),
        None,
    )
    .expect("supported native overrides");
    let auto = auto.llm.native.unwrap();
    assert_eq!(auto.quantization, NativeQuantization::Auto4Bit);
    assert!(!auto.force_cpu);

    for (needle, replacement, diagnostic) in [
        (
            "quantization: none",
            "quantization: q8",
            "unknown llm.quantization 'q8'",
        ),
        ("device: cpu", "device: gpu", "unknown llm.device 'gpu'"),
        (
            "max_tokens: 777",
            "max_tokens: 0",
            "llm.max_tokens must be greater than zero",
        ),
    ] {
        let error = Config::from_file(file(&yaml.replace(needle, replacement)), None)
            .expect_err("invalid native option must fail fast");
        assert!(matches!(error, ConfigError::Native(ref message) if message.contains(diagnostic)));
    }
}

// CONFORMANCE: REQ-PAP-088 / UT-PAP-127
// COUNTEREXAMPLE: absent or explicit null upload gains a capability,
// an explicit subset is widened, or the file loader's null-block error is
// masked by the different in-memory Value conversion behavior.
#[test]
fn ut_pap_127_gemini_explicit_capability_loader_semantics() {
    let shipped: serde_yaml::Value =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let base = shipped["llm"]["alternatives"]
        .as_sequence()
        .unwrap()
        .iter()
        .find(|entry| entry["provider"] == "gemini")
        .unwrap();
    for declaration in [
        "absent",
        "empty",
        "subset",
        "null-upload",
        "null-capabilities",
    ] {
        let mut raw = base.clone();
        raw.as_mapping_mut().unwrap().remove("capabilities");
        match declaration {
            "absent" => {}
            "empty" => raw["capabilities"] = serde_yaml::Value::Mapping(Default::default()),
            "subset" => {
                raw["capabilities"] =
                    serde_yaml::from_str("file_upload:\n  mime_types: [image/png]\n").unwrap()
            }
            "null-upload" => {
                raw["capabilities"] = serde_yaml::from_str("file_upload: null\n").unwrap()
            }
            "null-capabilities" => raw["capabilities"] = serde_yaml::Value::Null,
            _ => unreachable!(),
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("papyrus.yaml");
        let mut complete = shipped.clone();
        complete["llm"]["alternatives"] = serde_yaml::Value::Sequence(vec![raw.clone()]);
        let file_bytes = serde_yaml::to_string(&complete).unwrap().into_bytes();
        std::fs::write(&path, &file_bytes).unwrap();
        let loaded = Config::read_file(&path);
        let value_parsed = serde_yaml::from_value::<FileModelAlt>(raw.clone()).unwrap();
        if declaration == "null-capabilities" {
            let error = loaded.unwrap_err();
            assert!(
                matches!(error, ConfigError::Yaml(ref message) if message.contains("invalid type: unit value, expected struct FileCapabilities"))
            );
            assert!(value_parsed.capabilities.file_upload.is_none());
            let text_error =
                serde_yaml::from_str::<FileModelAlt>(&serde_yaml::to_string(&raw).unwrap())
                    .unwrap_err();
            assert!(text_error
                .to_string()
                .contains("invalid type: unit value, expected struct FileCapabilities"));
            assert_eq!(std::fs::read(&path).unwrap(), file_bytes);
            continue;
        }
        let loaded = loaded.unwrap();
        assert_eq!(loaded.llm.alternatives.len(), 1);
        let parsed = loaded.llm.alternatives.into_iter().next().unwrap();
        assert_eq!(parsed, value_parsed);
        assert_eq!(
            parsed,
            serde_yaml::from_str::<FileModelAlt>(&serde_yaml::to_string(&raw).unwrap()).unwrap()
        );
        assert_eq!(std::fs::read(&path).unwrap(), file_bytes);
        let choices =
            resolve_alternatives_with_secret_reader(&[parsed], |_| Some("synthetic".into()))
                .unwrap();
        assert_eq!(choices.len(), 1);
        let config = &choices[0].llm;
        assert_eq!(choices[0].label, "Google Gemini");
        assert_eq!(
            choices[0].blurb.as_deref(),
            Some("Selects a current Gemini model for each task.")
        );
        assert_eq!(config.provider, "gemini");
        assert_eq!(config.model, "gemini-auto-router");
        assert_eq!(config.url, "https://generativelanguage.googleapis.com");
        assert_eq!(
            config.api_key_env.as_deref(),
            Some("PAPYRUS_GEMINI_API_KEY")
        );
        assert_eq!(config.api_key.as_deref(), Some("synthetic"));
        assert!(!config.web_search);
        assert_eq!(config.thinking_level, None);
        assert_eq!(config.context_window, None);
        assert!(!config.chaining);
        assert!(config.native.is_none());
        assert_eq!(config.tool_loop.max_iterations, 1000);
        assert_eq!(config.tool_loop.max_identical_calls, 100);
        assert_eq!(config.tool_loop.max_stale_reads, 100);
        assert_eq!(config.tool_loop.max_no_progress_writes, 8);
        assert_eq!(config.tool_loop.max_request_chars, 0);
        assert_eq!(
            config.file_upload,
            (declaration == "subset").then(|| FileUploadCapability {
                mime_types: vec!["image/png".into()]
            })
        );
    }
}

#[test]
fn ut_pap_043_shipped_registry_keeps_cloud_configuration() {
    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    for provider in ["gemini", "xai", "moonshot", "deepseek", "ollama-cloud"] {
        for model in shipped
            .llm
            .alternatives
            .iter()
            .filter(|m| m.provider.as_deref() == Some(provider))
        {
            assert!(model.url.as_deref().is_some_and(|v| !v.is_empty()));
            assert!(model.api_key_env.as_deref().is_some_and(|v| !v.is_empty()));
            assert!(model.web_search.is_some());
        }
    }
    // UT-PAP-024 step 6 refined by REQ-PAP-354: Gemini keeps its provider
    // endpoint/key while discovery owns model versions and capabilities.
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-024
    // COUNTEREXAMPLE: the live discovery declaration still pins a Gemini version.
    let gemini = shipped
        .llm
        .alternatives
        .iter()
        .find(|entry| entry.provider.as_deref() == Some("gemini"))
        .expect("shipped Gemini alternative");
    assert_eq!(gemini.label.as_deref(), Some("Google Gemini"));
    assert_eq!(gemini.model.as_deref(), None);
    assert_eq!(
        gemini.api_key_env.as_deref(),
        Some("PAPYRUS_GEMINI_API_KEY")
    );
    assert_eq!(gemini.web_search, Some(false));
    assert_eq!(gemini.thinking_level, None);
    assert_eq!(gemini.context_window, None);
    assert_eq!(gemini.chaining, None);
    assert_eq!(gemini.discovery, Some(ModelDiscovery::Automatic));
    // CONFORMANCE: REQ-PAP-024 / UT-PAP-024
    // COUNTEREXAMPLE: shipped Auto loses its approved attachment contract,
    // expands it from a successor name, or drops it during configuration resolution.
    let gemini_mime_types = ["application/pdf", "image/png", "image/jpeg", "image/webp"];
    assert_eq!(
        gemini.capabilities.file_upload.as_ref().unwrap().mime_types,
        gemini_mime_types
    );
    let resolved = resolve_alternatives_with_secret_reader(std::slice::from_ref(gemini), |_| {
        Some("synthetic-gemini-key".into())
    })
    .unwrap();
    assert_eq!(resolved.len(), 1);
    let choice = &resolved[0];
    assert_eq!(choice.label, "Google Gemini");
    assert_eq!(choice.blurb, gemini.blurb);
    let config = &choice.llm;
    assert_eq!(config.provider, "gemini");
    assert_eq!(config.model, "gemini-auto-router");
    assert_eq!(config.url, "https://generativelanguage.googleapis.com");
    assert_eq!(
        config.api_key_env.as_deref(),
        Some("PAPYRUS_GEMINI_API_KEY")
    );
    assert_eq!(config.api_key.as_deref(), Some("synthetic-gemini-key"));
    assert_eq!(
        config.file_upload.as_ref().unwrap().mime_types,
        gemini_mime_types
    );
    assert!(!config.web_search);
    assert_eq!(config.thinking_level, None);
    assert_eq!(config.context_window, None);
    assert!(!config.chaining);
    assert!(config.native.is_none());
    assert_eq!(config.tool_loop.max_iterations, 1000);
    assert_eq!(config.tool_loop.max_identical_calls, 100);
    assert_eq!(config.tool_loop.max_stale_reads, 100);
    assert_eq!(config.tool_loop.max_no_progress_writes, 8);
    assert_eq!(config.tool_loop.max_request_chars, 0);
    let client = crate::llm::client_from_config(config).unwrap();
    assert_eq!(client.name(), "gemini/automatic");
    assert!(client.supports_tools());
    assert_eq!(client.context_window(), None);
    let kimi = shipped
        .llm
        .alternatives
        .iter()
        .find(|entry| {
            entry.provider.as_deref() == Some("moonshot")
                && entry.model.as_deref() == Some("kimi-k3")
        })
        .expect("native Moonshot K3 alternative");
    // REQ-PAP-101: the origin is structured data now, so the label carries
    // no hand-written "· cloud" suffix.
    assert_eq!(kimi.label.as_deref(), Some("Kimi K3"));
    assert_eq!(kimi.url.as_deref(), Some("https://api.moonshot.ai"));
    assert_eq!(
        kimi.api_key_env.as_deref(),
        Some("PAPYRUS_MOONSHOT_API_KEY")
    );
    assert_eq!(kimi.web_search, Some(false));
    let mime_types = &kimi
        .capabilities
        .file_upload
        .as_ref()
        .expect("K3 visual input")
        .mime_types;
    for expected in ["image/png", "image/webp", "video/mp4", "video/3gpp"] {
        assert!(mime_types.iter().any(|mime| mime == expected));
    }
    let pro = shipped
        .llm
        .alternatives
        .iter()
        .find(|entry| {
            entry.provider.as_deref() == Some("deepseek")
                && entry.model.as_deref() == Some("deepseek-v4-pro")
        })
        .expect("native DeepSeek V4 Pro alternative");
    assert_eq!(pro.label.as_deref(), Some("DeepSeek V4 Pro"));
    assert_eq!(pro.url.as_deref(), Some("https://api.deepseek.com"));
    assert_eq!(pro.api_key_env.as_deref(), Some("PAPYRUS_DEEPSEEK_API_KEY"));
    assert_eq!(pro.web_search, Some(false));
    assert_eq!(pro.thinking_level.as_deref(), Some("max"));
    assert_eq!(pro.context_window, Some(1_048_576));
    assert!(pro.capabilities.file_upload.is_none());
    let flash = shipped
        .llm
        .alternatives
        .iter()
        .find(|entry| {
            entry.provider.as_deref() == Some("deepseek")
                && entry.model.as_deref() == Some("deepseek-flash")
        })
        .expect("native DeepSeek Flash alternative");
    assert_eq!(flash.label.as_deref(), Some("DeepSeek Flash"));
    assert_eq!(flash.web_search, Some(false));
    assert_eq!(flash.thinking_level.as_deref(), Some("max"));
    let flash_types = &flash
        .capabilities
        .file_upload
        .as_ref()
        .expect("Flash visual input")
        .mime_types;
    for expected in ["image/jpeg", "image/png", "image/gif", "image/webp"] {
        assert!(flash_types.iter().any(|mime| mime == expected));
    }
}

/// One alternative entry with a chosen label/blurb; everything else is the
/// minimum a local Ollama entry needs to validate.
fn alt_yaml(label: &str, blurb: Option<&str>) -> String {
    let blurb = blurb.map_or(String::new(), |b| format!("      blurb: {b}\n"));
    format!(
        "    - label: {label}\n{blurb}      provider: ollama\n      model: m\n      url: http://127.0.0.1:11434\n      web_search: false\n      tool_loop:\n        max_iterations: 60\n        max_identical_calls: 3\n        max_stale_reads: 6\n        max_no_progress_writes: 3\n"
    )
}

fn with_alternatives(alternatives: &str) -> FileConfig {
    file(&format!(
        "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Primary\n  provider: ollama\n  model: p\n  url: http://127.0.0.1:11434\n  web_search: false\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 3\n    max_stale_reads: 6\n    max_no_progress_writes: 3\n  alternatives:\n{alternatives}editing:\n  strict_html: false\n"
    ))
}

/// TEST-EVIDENCE: UT-PAP-081
/// UT-PAP-081 (traces to DET-PAP-069): an undeclared description stays
/// undeclared, and the configuration file's order is the registry's order.
#[test]
fn declared_description_is_optional_and_order_is_preserved() {
    // Step 1: blurb present / absent / empty / whitespace-only.
    assert_eq!(
        optional_text(Some("Fast and local.".into())).as_deref(),
        Some("Fast and local.")
    );
    assert_eq!(
        optional_text(Some("  padded  ".into())).as_deref(),
        Some("padded")
    );
    assert_eq!(optional_text(None), None, "absent stays absent");
    assert_eq!(
        optional_text(Some("".into())),
        None,
        "empty is not a description"
    );
    assert_eq!(
        optional_text(Some("   \t ".into())),
        None,
        "whitespace-only is not a description"
    );

    let parsed = Config::from_file(
        with_alternatives(&alt_yaml("Only", Some("Declared sentence."))),
        None,
    )
    .expect("valid configuration");
    assert_eq!(parsed.llm_blurb, None, "primary declared no blurb");

    // Step 2: a deliberately non-alphabetical, non-length-ordered sequence
    // that no incidental sort could reproduce.
    let written = ["Mango", "Apple", "Zebra", "Banana"];
    let yaml: String = written.iter().map(|l| alt_yaml(l, None)).collect();
    let config = resolve_alternatives(&with_alternatives(&yaml).llm.alternatives)
        .expect("valid configuration");
    let order: Vec<&str> = config.iter().map(|choice| choice.label.as_str()).collect();
    assert_eq!(order, written, "declaration order is the registry order");

    // Step 3: transposing two entries transposes the registry.
    let swapped = ["Mango", "Zebra", "Apple", "Banana"];
    let yaml: String = swapped.iter().map(|l| alt_yaml(l, None)).collect();
    let config = resolve_alternatives(&with_alternatives(&yaml).llm.alternatives)
        .expect("valid configuration");
    let order: Vec<&str> = config.iter().map(|choice| choice.label.as_str()).collect();
    assert_eq!(order, swapped, "reordering the file reorders the registry");

    // Step 4: descriptions ride along with their own entry only.
    let yaml = format!(
        "{}{}",
        alt_yaml("Described", Some("A declared sentence.")),
        alt_yaml("Undescribed", None)
    );
    let config = resolve_alternatives(&with_alternatives(&yaml).llm.alternatives)
        .expect("valid configuration");
    assert_eq!(config[0].blurb.as_deref(), Some("A declared sentence."));
    assert_eq!(
        config[1].blurb, None,
        "an undescribed entry is never given generated prose"
    );
}

/// TEST-EVIDENCE: UT-PAP-082
/// UT-PAP-082 (traces to DET-PAP-069): serving origin is total over the
/// validated provider set, exact, and default-free.
#[test]
fn serving_origin_is_total_exact_and_default_free() {
    let local = ["ollama", "mistralrs"];
    let hosted = [
        ("xai", "xAI"),
        ("openai", "OpenAI"),
        ("gemini", "Google"),
        ("moonshot", "Moonshot"),
        ("deepseek", "DeepSeek"),
        ("ollama-cloud", "Ollama Cloud"),
    ];

    for provider in local {
        let origin = serving_origin(provider).expect("local provider maps");
        assert!(origin.local, "{provider} runs on this machine");
    }
    assert_ne!(
        serving_origin("ollama").unwrap().display,
        serving_origin("mistralrs").unwrap().display,
        "the local Ollama service and in-process mistral.rs are distinguishable"
    );

    for (provider, display) in hosted {
        let origin = serving_origin(provider).expect("hosted provider maps");
        assert_eq!(origin.display, display, "{provider} names its destination");
        assert!(
            !origin.local,
            "{provider} sends the document off this machine"
        );
    }

    // Totality: a provider added to KNOWN_PROVIDERS without an origin fails
    // here, since the compiler cannot prove exhaustiveness over strings.
    for provider in KNOWN_PROVIDERS {
        assert!(
            serving_origin(provider).is_some(),
            "{provider} is a known provider but has no serving origin"
        );
    }

    // No default: an unmapped provider yields nothing rather than a
    // plausible-but-wrong origin or a silent `local: false`.
    assert_eq!(serving_origin("azure"), None);
    assert_eq!(serving_origin(""), None);
}

/// UT-PAP-109 step 6 (traces to DET-PAP-021 1d, REQ-PAP-123): a declared
/// model capacity is validated, never defaulted, and the shipped catalogue's
/// own declarations parse.
#[test]
fn ut_pap_109_declared_capacity_is_validated_never_defaulted() {
    // Present on the primary entry, and on an alternative. Both entries are
    // local providers so resolution never consults a key store.
    let declared = file("server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Primary\n  provider: ollama\n  model: p\n  url: http://127.0.0.1:11434\n  web_search: false\n  context_window: 16384\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 3\n    max_stale_reads: 6\n    max_no_progress_writes: 3\n  alternatives:\n    - label: Wider\n      provider: ollama\n      model: w\n      url: http://127.0.0.1:11434\n      web_search: false\n      context_window: 1048576\n      tool_loop:\n        max_iterations: 60\n        max_identical_calls: 3\n        max_stale_reads: 6\n        max_no_progress_writes: 3\nediting:\n  strict_html: false\n");
    let alternatives =
        resolve_alternatives(&declared.llm.alternatives).expect("alternatives resolve");
    assert_eq!(
        alternatives[0].llm.context_window,
        Some(1_048_576),
        "an alternative carries its own capacity"
    );
    let cfg = Config::from_file(declared, None).expect("declared capacity is valid");
    assert_eq!(cfg.llm.context_window, Some(16384));

    // Absent stays absent — never replaced by a default at this layer.
    assert_eq!(
        Config::from_file(complete_local(), None)
            .expect("complete config")
            .llm
            .context_window,
        None,
        "an undeclared capacity is unknown, not a substituted number"
    );

    // Zero is a mistake, not a value, and the error names the model.
    let zero = file("server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: Primary\n  provider: ollama\n  model: zero-window\n  url: http://127.0.0.1:11434\n  web_search: false\n  context_window: 0\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 3\n    max_stale_reads: 6\n    max_no_progress_writes: 3\nediting:\n  strict_html: false\n");
    let error = Config::from_file(zero, None).expect_err("zero capacity must fail");
    assert!(
        matches!(error, ConfigError::Yaml(ref message)
            if message.contains("zero-window") && message.contains("context_window")),
        "the error must name the model and the field: {error}"
    );

    // A non-integer is a typed deserialization failure, not a silent skip.
    assert!(
        serde_yaml::from_str::<FileConfig>("llm:\n  context_window: wide\n").is_err(),
        "a non-integer capacity must fail to parse"
    );

    // The shipped catalogue's own declarations must parse and be positive.
    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    for window in std::iter::once(shipped.llm.context_window)
        .chain(
            shipped
                .llm
                .alternatives
                .iter()
                .map(|alt| alt.context_window),
        )
        .flatten()
    {
        assert!(
            window > 0,
            "a shipped capacity declaration must be positive"
        );
    }
}

/// CONFORMANCE: REQ-PAP-191 / UT-PAP-219
/// COUNTEREXAMPLE: OpenAI is accepted without its exact key declaration,
/// mapped as local, or projected as multiple technical model entries.
#[test]
fn ut_pap_219_openai_is_one_keyed_hosted_virtual_provider() {
    assert!(KNOWN_PROVIDERS.contains(&"openai"));
    assert!(requires_api_key("openai"));
    assert_eq!(
        serving_origin("openai"),
        Some(Origin {
            display: "OpenAI",
            local: false,
        })
    );
    let yaml = "    - label: OpenAI\n      provider: openai\n      model: openai-auto-router\n      url: https://api.openai.com\n      api_key_env: PAPYRUS_OPENAI_API_KEY\n      web_search: true\n      tool_loop:\n        max_iterations: 60\n        max_identical_calls: 3\n        max_stale_reads: 6\n        max_no_progress_writes: 3\n";
    // CONFORMANCE: REQ-PAP-191 / UT-PAP-219
    // COUNTEREXAMPLE: The resolver asks for a different secret account, skips
    // the declared account, or drops the secret-reader value from the model.
    let requested_accounts = std::cell::RefCell::new(Vec::new());
    let choices = resolve_alternatives_with_secret_reader(
        &with_alternatives(yaml).llm.alternatives,
        |account| {
            requested_accounts.borrow_mut().push(account.to_string());
            Some("deterministic-openai-secret".to_string())
        },
    )
    .expect("OpenAI automatic entry resolves without blocking startup");
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].label, "OpenAI");
    assert_eq!(choices[0].llm.provider, "openai");
    assert_eq!(choices[0].llm.model, "openai-auto-router");
    assert_eq!(
        choices[0].llm.api_key_env.as_deref(),
        Some("PAPYRUS_OPENAI_API_KEY")
    );
    assert_eq!(
        requested_accounts.into_inner(),
        vec!["PAPYRUS_OPENAI_API_KEY"],
        "resolution asks only for the exact declared OpenAI secret account"
    );
    assert_eq!(
        choices[0].llm.api_key.as_deref(),
        Some("deterministic-openai-secret"),
        "resolution projects the secret-reader result without touching the host credential store"
    );
}

/// CONFORMANCE: REQ-PAP-262 / IT-PAP-168
/// COUNTEREXAMPLE: The shipped Anthropic entry is missing, asks for a wrong
/// credential account, loses native capabilities, or resolves as local.
#[test]
fn it_pap_168_anthropic_configuration_and_secret_resolution_are_exact() {
    let shipped: FileConfig =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).expect("shipped YAML");
    let anthropic: Vec<_> = shipped
        .llm
        .alternatives
        .iter()
        .filter(|entry| entry.provider.as_deref() == Some("anthropic"))
        .collect();
    assert_eq!(anthropic.len(), 1);
    let entry = anthropic[0];
    assert_eq!(entry.label.as_deref(), Some("Anthropic"));
    assert_eq!(entry.model, None);
    assert_eq!(entry.discovery, Some(ModelDiscovery::Automatic));
    assert_eq!(entry.url.as_deref(), Some("https://api.anthropic.com"));
    assert_eq!(
        entry.api_key_env.as_deref(),
        Some("PAPYRUS_ANTHROPIC_API_KEY")
    );
    assert_eq!(entry.web_search, Some(true));
    let upload = entry
        .capabilities
        .file_upload
        .as_ref()
        .expect("Anthropic declares native upload types");
    for mime in ["application/pdf", "image/jpeg", "image/png", "image/webp"] {
        assert!(
            upload.mime_types.iter().any(|value| value == mime),
            "{mime}"
        );
    }
    assert_eq!(
        serving_origin("anthropic"),
        Some(Origin {
            display: "Anthropic",
            local: false,
        })
    );
    let requested = std::cell::RefCell::new(Vec::new());
    let resolved =
        resolve_alternatives_with_secret_reader(std::slice::from_ref(entry), |account| {
            requested.borrow_mut().push(account.to_string());
            Some("anthropic-secret-sentinel".into())
        })
        .unwrap();
    assert_eq!(requested.into_inner(), vec!["PAPYRUS_ANTHROPIC_API_KEY"]);
    assert_eq!(resolved[0].llm.provider, "anthropic");
    assert_eq!(
        resolved[0].llm.api_key.as_deref(),
        Some("anthropic-secret-sentinel")
    );
}

/// UT-PAP-107 (traces to DET-PAP-093): the shipped catalogue declares its
/// hosted entries in descending total-parameter order, so REQ-PAP-101's
/// declaration-order contract puts the most capable model first in the
/// picker's Cloud section. Ranked in DET-PAP-093 and in `papyrus.yaml`'s own
/// comment; a hosted model inserted in the wrong slot fails here.
#[test]
fn ut_pap_107_shipped_hosted_entries_are_in_capability_order() {
    // CONFORMANCE: REQ-PAP-084 / UT-PAP-107
    // COUNTEREXAMPLE: the registry still ships the superseded Gemini or Grok
    // identity, or the hosted sequence no longer matches the DET-PAP-093 ranking.
    const SHIPPED: &str = include_str!("../../papyrus.yaml");
    // Total parameters, descending. Undisclosed counts are placed by the
    // vendor's own tier: xAI's frontier above every published count,
    // Google's designated fast sibling at the trillion/sub-trillion line.
    const RANKED: [&str; 9] = [
        "xAI",              // not published — xAI frontier tier
        "Kimi K3",          // 2.8 T
        "DeepSeek V4 Pro",  // 1.6 T
        "Google Gemini",    // not published — fast sibling of the flagship
        "Kimi K2.7 Code",   // ~1 T
        "GLM 5.2",          // 744 B
        "DeepSeek Flash",   // 552 B
        "Nemotron 3 Super", // 120 B
        "gpt-oss 120b",     // ~117 B
    ];

    let shipped: FileConfig = serde_yaml::from_str(SHIPPED).expect("shipped YAML");
    let origin = |entry: &FileModelAlt| {
        let provider = entry
            .provider
            .as_deref()
            .expect("shipped entry names a provider");
        serving_origin(provider)
            .unwrap_or_else(|| panic!("shipped provider '{provider}' has no serving origin"))
    };
    let (local, hosted): (Vec<_>, Vec<_>) = shipped
        .llm
        .alternatives
        .iter()
        .partition(|entry| origin(entry).local);

    // Step 1 + 3: the hosted sequence matches exactly — one ordered
    // comparison, so a failure names both the expectation and the file.
    let automatic: Vec<_> = hosted
        .iter()
        .filter(|entry| matches!(entry.provider.as_deref(), Some("openai" | "anthropic")))
        .collect();
    assert_eq!(
        automatic.len(),
        2,
        "each routed provider has one virtual catalogue entry"
    );
    for entry in &automatic {
        assert_eq!(entry.model, None);
        assert_eq!(entry.discovery, Some(ModelDiscovery::Automatic));
    }
    let ranked: Vec<&str> = hosted
        .iter()
        .filter(|entry| !matches!(entry.provider.as_deref(), Some("openai" | "anthropic")))
        .map(|entry| entry.label.as_deref().expect("shipped entry names a label"))
        .collect();
    assert_eq!(
        ranked,
        RANKED.to_vec(),
        "shipped hosted entries must be declared in descending total-parameter order \
         (DET-PAP-093); a new hosted model belongs at its parameter count, and this \
         sequence, the papyrus.yaml comment, and DET-PAP-093 must be extended together"
    );

    // Step 4: Local entries exist and are out of scope — reordering or
    // adding one cannot fail the assertion above.
    assert!(
        !local.is_empty(),
        "the shipped catalogue offers local models too"
    );
    for entry in &local {
        let label = entry.label.as_deref().expect("shipped entry names a label");
        assert!(
            !RANKED.contains(&label),
            "'{label}' is local but appears in the hosted capability order"
        );
    }

    // Step 5: the primary entry heads the registry ahead of every
    // alternative, so a hosted primary would head the Cloud section without
    // appearing in the sequence above. Pin it local, which is what makes
    // "the hosted entries" and "the Cloud section" the same list.
    let primary = shipped
        .llm
        .provider
        .as_deref()
        .expect("the shipped primary names a provider");
    assert!(
        serving_origin(primary)
            .expect("the shipped primary's provider maps to an origin")
            .local,
        "the shipped primary model is hosted ('{primary}'): it would head the Cloud \
         section, so REQ-PAP-121's order must account for it rather than covering \
         llm.alternatives alone"
    );

    // Step 6: order is still carried by position alone. Serde ignores
    // unknown keys, so the file text is what proves no ranking field was
    // introduced (REQ-PAP-121). Matched at the start of a trimmed line, so
    // a comment mentioning the words and a longer key ending in one of them
    // are both left alone.
    for forbidden in ["rank:", "tier:", "priority:", "parameters:"] {
        let declared = SHIPPED
            .lines()
            .find(|line| line.trim_start().starts_with(forbidden));
        assert_eq!(
            declared, None,
            "papyrus.yaml declares '{forbidden}': declaration order is the only \
             ordering contract (REQ-PAP-101, DD-062)"
        );
    }
}

/// CONFORMANCE: REQ-PAP-341 / UT-PAP-615
/// COUNTEREXAMPLE: the legacy engine switch redirects Bonsai upstream or makes Prism in-process so consent is skipped.
#[test]
fn ut_pap_615_prism_routing_and_local_origin() {
    use crate::native_engine::NativeEngineKind;
    let mut input = complete_local();
    input.llm.provider = Some("prism".into());
    input.llm.model = Some(crate::llm::gguf_pin::PRISM_MODEL.into());
    input.llm.url = None;
    input.llm.capabilities = file("llm:\n  capabilities:\n    file_upload:\n      mime_types: [image/png, image/jpeg, image/webp, image/gif]\n").llm.capabilities;
    let cfg = Config::from_file(input.clone(), None).unwrap();
    assert_eq!(cfg.llm.provider, "prism");
    assert_eq!(cfg.llm.model, crate::llm::gguf_pin::PRISM_MODEL);
    assert_eq!(cfg.llm.url, "");
    assert_eq!(cfg.llm.api_key, None);
    assert_eq!(cfg.llm.native, None);
    assert!(!cfg.llm.web_search);
    assert!(!requires_api_key("prism"));
    let expected = if cfg!(target_os = "macos") {
        vec![
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "application/pdf",
        ]
    } else {
        vec!["image/png", "image/jpeg", "image/webp", "image/gif"]
    };
    assert_eq!(cfg.llm.file_upload.as_ref().unwrap().mime_types, expected);
    let client = crate::llm::client_from_config(&cfg.llm).unwrap();
    assert_eq!(
        client.name(),
        format!("prism/{}", crate::llm::gguf_pin::PRISM_MODEL)
    );
    assert!(client.supports_tools());
    assert_eq!(client.context_window(), None);
    for engine in [NativeEngineKind::LlamaCpp, NativeEngineKind::MistralRs] {
        let origin = serving_origin_for("prism", engine).unwrap();
        assert_eq!(origin.display, "Papyrus · this machine");
        assert!(origin.local);
        assert!(!in_process_for("prism", engine));
    }
    for model in ["prism-ml/Ternary-Bonsai-2-27B-gguf-dev", "repo/unknown"] {
        let mut bad = input.clone();
        bad.llm.model = Some(model.into());
        assert!(Config::from_file(bad, None)
            .unwrap_err()
            .to_string()
            .contains("Prism supports only"));
    }
    let mut bad_url = input.clone();
    bad_url.llm.url = Some("https://example.com".into());
    assert!(Config::from_file(bad_url, None)
        .unwrap_err()
        .to_string()
        .contains("bundled local runtime"));
    let mut custom_ctx = input.clone();
    custom_ctx.llm.context_window = Some(65536);
    let custom_cfg = Config::from_file(custom_ctx, None).unwrap();
    assert_eq!(
        crate::llm::client_from_config(&custom_cfg.llm)
            .unwrap()
            .context_window(),
        Some(65536)
    );
    let mut zero_ctx = input.clone();
    zero_ctx.llm.context_window = Some(0);
    assert!(Config::from_file(zero_ctx, None).is_err());
    let mut upstream = input.clone();
    upstream.llm.provider = Some("mistralrs".into());
    assert!(Config::from_file(upstream, None)
        .unwrap_err()
        .to_string()
        .contains("requires provider 'prism'"));
    for mime in ["application/pdf", "audio/wav", "image/bmp", "image/tiff"] {
        let caps = file(&format!(
            "llm:\n  capabilities:\n    file_upload:\n      mime_types: [{mime}]\n"
        ))
        .llm
        .capabilities;
        assert!(resolve_file_upload("prism", crate::llm::gguf_pin::PRISM_MODEL, &caps).is_err());
    }
    let shipped: FileConfig = serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let bonsai = shipped
        .llm
        .alternatives
        .iter()
        .find(|m| m.provider.as_deref() == Some("prism"))
        .unwrap();
    assert_eq!(
        bonsai.model.as_deref(),
        Some(crate::llm::gguf_pin::PRISM_MODEL)
    );
    assert_eq!(bonsai.context_window, None);
    assert_eq!(
        bonsai.capabilities.file_upload.as_ref().unwrap().mime_types,
        ["image/png", "image/jpeg", "image/webp", "image/gif"]
    );
}

/// CONFORMANCE: REQ-PAP-127 / UT-PAP-624
/// COUNTEREXAMPLE: an image-capable Mac-local model cannot select a PDF even
/// though the packaged renderer can provide its bounded page images.
#[cfg(target_os = "macos")]
#[test]
fn ut_pap_624_mac_local_image_models_derive_pdf_capability() {
    for provider in ["mistralrs", "prism"] {
        let caps = file("llm:\n  capabilities:\n    file_upload:\n      mime_types: [image/png]\n")
            .llm
            .capabilities;
        let resolved = resolve_file_upload(provider, "local-vision", &caps)
            .expect("image capability is valid")
            .expect("file capability exists");
        assert_eq!(resolved.mime_types, ["image/png", "application/pdf"]);
    }
}

/// CONFORMANCE: REQ-PAP-345 / UT-PAP-622
/// COUNTEREXAMPLE: a supported native default is rejected, or unknown local
/// models and hosted/Ollama providers silently accept a llama.cpp allowance.
#[test]
fn ut_pap_622_local_thinking_configuration() {
    for level in ["none", "low", "medium", "high"] {
        let mut native = complete_local();
        native.llm.provider = Some("mistralrs".into());
        native.llm.model = Some("ggml-org/gemma-4-31B-it-GGUF".into());
        native.llm.native.quantization = Some("none".into());
        native.llm.native.device = Some("cpu".into());
        native.llm.native.max_tokens = Some(777);
        native.llm.thinking_level = Some(level.into());
        let resolved = Config::from_file(native.clone(), None);
        if crate::native_engine::selected() != crate::native_engine::NativeEngineKind::LlamaCpp {
            assert!(
                resolved.is_err(),
                "mistral.rs must reject the llama.cpp default"
            );
            continue;
        }
        let cfg = resolved.unwrap();
        let client = crate::llm::client_from_config(&cfg.llm).unwrap();
        assert_eq!(
            client.local_thinking(),
            Some(serde_json::json!({
                "levels":["none","low","medium","high"],"default":level,"kind":"token_budget"
            }))
        );
        for bad_model in ["unknown/model", "", "meta-models/Muse-Glimmer-30B-GGUF"] {
            native.llm.model = Some(bad_model.into());
            assert!(Config::from_file(native.clone(), None).is_err());
        }
        let mut ollama = complete_local();
        ollama.llm.thinking_level = Some(level.into());
        assert!(Config::from_file(ollama, None).is_err());
    }
    let mut native = complete_local();
    native.llm.provider = Some("mistralrs".into());
    native.llm.model = Some("ggml-org/gemma-4-31B-it-GGUF".into());
    native.llm.thinking_level = Some("max".into());
    assert!(
        matches!(Config::from_file(native, None),Err(ConfigError::Yaml(m)) if m.contains("thinking_level"))
    );
}

/// CONFORMANCE: REQ-PAP-353 / UT-PAP-650
/// COUNTEREXAMPLE: local Ollama entries remain selectable or their ledger retirement identities are lost on upgrade.
#[test]
fn ut_pap_650_retired_local_ollama_ledger() {
    let value: serde_yaml::Value =
        serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let alternatives = value["llm"]["alternatives"].as_sequence().unwrap();
    let ledger = value["llm"]["shipped"].as_sequence().unwrap();
    for model in ["llama3.2", "gemma4:31b"] {
        assert!(!alternatives
            .iter()
            .any(|entry| entry["provider"].as_str() == Some("ollama")
                && entry["model"].as_str() == Some(model)));
        assert!(ledger
            .iter()
            .any(|entry| entry["provider"].as_str() == Some("ollama")
                && entry["model"].as_str() == Some(model)));
    }
    for provider in ["mistralrs", "prism", "ollama-cloud"] {
        assert!(alternatives
            .iter()
            .any(|entry| entry["provider"].as_str() == Some(provider)));
    }
}

/// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
/// COUNTEREXAMPLE: YAML pins an auto-discovered model, accepts an unsupported discovery policy, or silently inherits version-specific context/effort declarations.
#[test]
fn ut_pap_651_model_free_provider_configuration() {
    let yaml: serde_yaml::Value = serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let shipped: FileConfig = serde_yaml::from_value(yaml.clone()).unwrap();
    for (provider, policy, identity) in [
        ("openai", "automatic", "openai-auto-router"),
        ("anthropic", "automatic", "anthropic-auto-router"),
        ("gemini", "automatic", "gemini-auto-router"),
        ("xai", "latest", "xai-catalogue"),
    ] {
        let entry = shipped
            .llm
            .alternatives
            .iter()
            .find(|e| e.provider.as_deref() == Some(provider))
            .unwrap();
        assert_eq!(entry.model, None);
        assert_eq!(
            entry.discovery,
            Some(if policy == "latest" {
                ModelDiscovery::Latest
            } else {
                ModelDiscovery::Automatic
            })
        );
        assert_eq!(entry.context_window, None);
        assert_eq!(entry.thinking_level, None);
        let resolved = resolve_alternatives_with_secret_reader(std::slice::from_ref(entry), |_| {
            Some("fixture".into())
        })
        .unwrap();
        assert_eq!(resolved[0].llm.model, identity);
        assert_eq!(resolved[0].llm.provider, provider);
        assert_eq!(resolved[0].label, entry.label.as_ref().unwrap().as_str());
        let raw = yaml["llm"]["alternatives"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|e| e["provider"] == provider)
            .unwrap();
        assert_eq!(model_config_identity(raw), Some((provider, identity)));
        for mutation in ["model", "context_window", "thinking_level"] {
            let mut invalid = entry.clone();
            match mutation {
                "model" => invalid.model = Some("retired-1.0".into()),
                "context_window" => invalid.context_window = Some(1234),
                _ => invalid.thinking_level = Some("high".into()),
            }
            assert!(
                resolve_alternatives_with_secret_reader(&[invalid], |_| None)
                    .unwrap_err()
                    .to_string()
                    .contains("discovery cannot also declare")
            );
        }
        let mut invalid = entry.clone();
        invalid.discovery = Some(if policy == "latest" {
            ModelDiscovery::Automatic
        } else {
            ModelDiscovery::Latest
        });
        if provider == "gemini" {
            assert_eq!(
                resolve_alternatives_with_secret_reader(&[invalid], |_| Some("fixture".into()))
                    .unwrap()[0]
                    .llm
                    .model,
                "gemini-catalogue"
            );
        } else {
            assert!(
                resolve_alternatives_with_secret_reader(&[invalid], |_| None)
                    .unwrap_err()
                    .to_string()
                    .contains("unsupported provider")
            );
        }
        let mut invalid = entry.clone();
        invalid.provider = Some("ollama-cloud".into());
        assert!(resolve_alternatives_with_secret_reader(&[invalid], |_| None).is_err());
        let mut invalid = raw.clone();
        invalid["discovery"] = serde_yaml::Value::String("invented".into());
        assert!(serde_yaml::from_value::<FileModelAlt>(invalid).is_err());
    }
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: the owner-approved Gemini automatic discovery policy still resolves as unsupported.
#[test]
fn ut_pap_651_gemini_automatic_configuration_regression() {
    assert_eq!(
        discovery_model("gemini", "automatic"),
        Some("gemini-auto-router")
    );
    assert_eq!(
        discovery_model("gemini", "latest"),
        Some("gemini-catalogue")
    );
}

// CONFORMANCE: REQ-PAP-354 / UT-PAP-651
// COUNTEREXAMPLE: an installed old/custom Gemini declaration prevents startup,
// is rewritten, creates an executable client before discovery, or loses fields.
#[test]
fn ut_pap_651_gemini_floor_preserves_config_and_gates_fixed_clients() {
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
            ("10.1", true),
            ("3.5.1", false),
            ("3.x", false),
            ("999999999999999999999999999999", false),
        ] {
            for suffix in ["", "-preview", "-preview-2026-10-14", "-image"] {
                let id = format!("gemini-{version}-{family}{suffix}");
                let eligible = eligible && suffix != "-image";
                let yaml = format!("label: Owner saved choice\nblurb: Owner saved prose\nprovider: gemini\nmodel: {id}\nurl: http://127.0.0.1:1\napi_key_env: PAPYRUS_TEST_971_FLOOR_KEY\nweb_search: true\nchaining: true\ncontext_window: 12345\ncapabilities:\n  file_upload:\n    mime_types: [application/pdf, image/png]\ntool_loop:\n  max_iterations: 60\n  max_identical_calls: 4\n  max_stale_reads: 8\n  max_no_progress_writes: 5\n  max_request_chars: 0\n");
                let raw: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
                let entry: FileModelAlt = serde_yaml::from_value(raw.clone()).unwrap();
                let choices =
                    resolve_alternatives_with_secret_reader(&[entry], |_| Some("synthetic".into()))
                        .expect(
                            "old declarations remain loadable; only their execution is excluded",
                        );
                let choice = &choices[0];
                assert_eq!(choice.label, "Owner saved choice");
                assert_eq!(choice.blurb.as_deref(), Some("Owner saved prose"));
                assert_eq!(
                    choice.llm,
                    LlmConfig {
                        provider: "gemini".into(),
                        model: id.clone(),
                        url: "http://127.0.0.1:1".into(),
                        inference_geo: None,
                        api_key_env: Some("PAPYRUS_TEST_971_FLOOR_KEY".into()),
                        api_key: Some("synthetic".into()),
                        web_search: true,
                        thinking_level: None,
                        chaining: true,
                        context_window: Some(12345),
                        file_upload: Some(FileUploadCapability {
                            mime_types: vec!["application/pdf".into(), "image/png".into()]
                        }),
                        native: None,
                        tool_loop: ToolLoopConfig {
                            max_iterations: 60,
                            max_identical_calls: 4,
                            max_stale_reads: 8,
                            max_no_progress_writes: 5,
                            max_request_chars: 0
                        },
                    }
                );
                let before = choice.llm.clone();
                let client = crate::llm::client_from_config(&choice.llm);
                if eligible {
                    let client = client.unwrap();
                    assert_eq!(client.name(), format!("gemini/{id}"));
                    assert!(client.supports_tools());
                    assert!(client.supports_chaining());
                    assert_eq!(client.context_window(), Some(12345));
                } else {
                    let reason = client
                        .err()
                        .expect("ineligible fixed Gemini must not construct an execution client");
                    assert!(reason.contains("Gemini 4"), "{id}: {reason}");
                }
                assert_eq!(choice.llm, before);
                assert_eq!(model_config_identity(&raw), Some(("gemini", id.as_str())));
            }
        }
    }
    let shipped: FileConfig = serde_yaml::from_str(include_str!("../../papyrus.yaml")).unwrap();
    let automatic = shipped
        .llm
        .alternatives
        .iter()
        .find(|entry| entry.provider.as_deref() == Some("gemini"))
        .unwrap();
    let automatic =
        resolve_alternatives_with_secret_reader(std::slice::from_ref(automatic), |_| {
            Some("synthetic".into())
        })
        .unwrap();
    assert_eq!(automatic[0].llm.model, "gemini-auto-router");
    assert_eq!(
        crate::llm::client_from_config(&automatic[0].llm)
            .unwrap()
            .name(),
        "gemini/automatic"
    );
}

#[test]
fn ut_pap_985_configuration_levels_follow_the_vocabulary() {
    // CONFORMANCE: REQ-PAP-404 / UT-PAP-985
    // COUNTEREXAMPLE: the loader accepts an Anthropic level the registry then
    // ignores, or accepts a level the composer does not offer for the provider.
    let cloud_yaml = |provider: &str, model: &str, level: &str| {
        file(&format!(
            "server:\n  port: 1\n  data_dir: ./d\nllm:\n  label: G\n  provider: {provider}\n  model: {model}\n  url: https://configured.invalid\n  api_key_env: MY_CLOUD_KEY\n  web_search: false\n  thinking_level: {level}\n  tool_loop:\n    max_iterations: 60\n    max_identical_calls: 6\n    max_stale_reads: 12\n    max_no_progress_writes: 8\nediting:\n  strict_html: false\n"
        ))
    };
    for (provider, model) in [
        ("gemini", "gemini-4.8-flash"),
        ("moonshot", "kimi-k3"),
        ("deepseek", "deepseek-v4-pro"),
    ] {
        let vocabulary = crate::llm::thinking::vocabulary(provider).unwrap();
        for level in crate::llm::thinking::ThinkingLevel::ALL {
            let result = Config::from_file(cloud_yaml(provider, model, level.as_str()), None);
            if vocabulary.levels.contains(&level) {
                assert_eq!(
                    result.expect("offered level").llm.thinking_level.as_deref(),
                    Some(level.as_str())
                );
            } else {
                assert!(
                    matches!(result, Err(ConfigError::Yaml(ref m)) if m.contains(&format!("'{level}'"))),
                    "{provider} {level}"
                );
            }
        }
    }
    for (provider, model) in [
        ("anthropic", "anthropic-auto-router"),
        ("openai", "openai-auto-router"),
        ("xai", "grok-4.7"),
    ] {
        assert!(
            matches!(
                Config::from_file(cloud_yaml(provider, model, "high"), None),
                Err(ConfigError::Yaml(ref m)) if m.contains(provider) && m.contains("per conversation")
            ),
            "{provider}"
        );
    }
}
