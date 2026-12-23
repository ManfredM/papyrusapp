#[cfg(test)]
mod model_registry_tests {
    use super::*;

    #[test]
    fn ut_pap_635_real_conversation_advertises_listening() {
        // CONFORMANCE: REQ-PAP-351 / UT-PAP-635
        // COUNTEREXAMPLE: only the unused compose catalogue has the tool, so the actual document conversation cannot prepare listening.
        let capability = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        for upload in [None, Some(&capability)] {
            for local in [false, true] {
                for helpers in [false, true] {
                    for images in [false, true] {
                        for browser in [false, true] {
                            let specs = model_tool_specs_with_browser(
                                upload, local, helpers, images, browser,
                            );
                            let listening: Vec<_> = specs
                                .iter()
                                .filter(|s| s.name == "prepare_listening")
                                .collect();
                            // CONFORMANCE: REQ-PAP-363 / UT-PAP-635
                            // COUNTEREXAMPLE: a release build's document conversation cannot
                            // prepare listening after the owner admitted it (issue #1257).
                            assert_eq!(listening.len(), 1);
                            if let Some(spec) = listening.first() {
                                assert_eq!(
                                    spec.parameters,
                                    serde_json::json!({"type":"object","properties":{},"additionalProperties":false})
                                );
                                assert!(spec.description.contains("Does not start recording"));
                                assert!(spec.description.contains("press the microphone"));
                            }
                        }
                    }
                }
            }
        }
        assert!(!crate::authoring::helper_tool_specs()
            .iter()
            .any(|s| s.name == "prepare_listening"));
    }

    static HUB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn config(provider: &str, key_name: Option<&str>) -> crate::config::LlmConfig {
        crate::config::LlmConfig {
            chaining: false,
            provider: provider.to_string(),
            model: "test-model".to_string(),
            url: "https://example.invalid".to_string(),
            inference_geo: None,
            api_key_env: key_name.map(str::to_string),
            api_key: None,
            web_search: false,
            thinking_level: None,
            context_window: None,
            file_upload: None,
            native: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 10,
                max_identical_calls: 3,
                max_stale_reads: 3,
                max_no_progress_writes: 3,
                max_request_chars: 0,
            },
        }
    }

    /// REQ-PAP-063 regression: readiness is checked again for every registry
    /// read rather than being frozen in browser or startup state.
    #[test]
    fn native_model_readiness_rechecks_local_storage() {
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(crate::native_engine::NativeEngineKind::MistralRs);
        let root = tempfile::tempdir().unwrap();
        let model_path = root.path().join("native-model");
        let mut native = config("mistralrs", None);
        native.model = model_path.display().to_string();
        native.url.clear();
        native.native = Some(crate::config::NativeLlmConfig {
            revision: None,
            uqff: None,
            quantization: crate::config::NativeQuantization::None,
            force_cpu: true,
            max_tokens: 16,
        });
        let entry = ModelEntry {
            id: "m0".into(),
            label: "Native".into(),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            tool_loop: native.tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(vec![entry], vec![native]);
        assert_eq!(registry.preparation(0)["ready"], false);
        crate::library_fs::create_dir(&model_path).unwrap();
        assert_eq!(registry.preparation(0)["ready"], true);
        assert_eq!(
            registry.preparation(0)["cache_path"],
            model_path.display().to_string()
        );
    }

    /// CONFORMANCE: REQ-PAP-233 / UT-PAP-305
    /// COUNTEREXAMPLE: the UQFF cache makes the picker say the llama.cpp model is already there.
    #[test]
    fn ut_pap_233_uqff_alone_is_not_llamacpp_ready() {
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        let uqff_dir = hub
            .path()
            .join("models--mistralrs-community--gemma-4-31B-it-UQFF")
            .join("snapshots")
            .join("91a6449956e3ebb7cd80686dac843385fe931b02");
        crate::library_fs::create_dir_all(&uqff_dir).unwrap();
        crate::library_fs::write(uqff_dir.join("afq4-0.uqff"), b"not-gguf").unwrap();
        let mut native = config("mistralrs", None);
        native.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let entry = ModelEntry {
            id: "m0".into(),
            label: "Native".into(),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            tool_loop: native.tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(vec![entry], vec![native]);
        let payload = registry.preparation(0);
        assert_eq!(
            payload["ready"], false,
            "UQFF must not satisfy the GGUF pin"
        );
        assert_eq!(payload["download_bytes"], pin.total_bytes);
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
    }

    /// CONFORMANCE: REQ-PAP-063 / IT-PAP-025
    /// COUNTEREXAMPLE: approval is a no-op and `preparing` never becomes true.
    #[tokio::test]
    async fn ut_pap_063_prepare_marks_llamacpp_download_in_progress() {
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let mut native = config("mistralrs", None);
        native.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let entry = ModelEntry {
            id: "m0".into(),
            label: "Native".into(),
            client: Some(Arc::new(crate::llm::ScriptedClient::from_text("ok"))),
            unavailable_reason: None,
            tool_loop: native.tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(vec![entry], vec![native]);
        assert_eq!(registry.preparation(0)["preparing"], false);
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        assert_eq!(registry.start_native_prepare("m0").unwrap(), "started");
        assert_eq!(registry.preparation(0)["preparing"], true);
        assert_eq!(registry.start_native_prepare("m0").unwrap(), "running");
        assert!(registry.start_native_prepare("missing").is_err());
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    /// CONFORMANCE: REQ-PAP-233 / IT-PAP-144
    /// COUNTEREXAMPLE: choosing Muse or Qwen starts or completes the Gemma GGUF download.
    #[tokio::test]
    async fn it_pap_144_prepare_muse_uses_muse_pin_not_gemma() {
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let muse_pin = crate::llm::gguf_pin::GgufPin::muse().unwrap();
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-144
        // COUNTEREXAMPLE: choosing Qwen starts or completes the Gemma GGUF download.
        let qwen_pin = crate::llm::gguf_pin::GgufPin::qwen().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut muse = config("mistralrs", None);
        muse.model = "meta-models/Muse-Glimmer-30B-GGUF".into();
        let mut qwen = config("mistralrs", None);
        qwen.model = "ggml-org/Qwen3.8-27B-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let registry = ModelRegistry::configured(
            vec![
                ModelEntry {
                    id: "m0".into(),
                    label: "Gemma 4 31B".into(),
                    client: Some(scripted.clone()),
                    unavailable_reason: None,
                    tool_loop: gemma.tool_loop,
                    file_upload: None,
                    provider: "mistralrs".into(),
                    web_search: false,
                    blurb: None,
                },
                ModelEntry {
                    id: "m1".into(),
                    label: "Muse Glimmer 30B".into(),
                    client: Some(scripted.clone()),
                    unavailable_reason: None,
                    tool_loop: muse.tool_loop,
                    file_upload: None,
                    provider: "mistralrs".into(),
                    web_search: false,
                    blurb: None,
                },
                ModelEntry {
                    id: "m2".into(),
                    label: "Qwen 3.8 27B".into(),
                    client: Some(scripted),
                    unavailable_reason: None,
                    tool_loop: qwen.tool_loop,
                    file_upload: None,
                    provider: "mistralrs".into(),
                    web_search: false,
                    blurb: None,
                },
            ],
            vec![gemma, muse, qwen],
        );
        let gemma_prep = registry.preparation(0);
        let muse_prep = registry.preparation(1);
        let qwen_prep = registry.preparation(2);
        assert_eq!(gemma_prep["ready"], false);
        assert_eq!(muse_prep["ready"], false);
        assert_eq!(qwen_prep["ready"], false);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        assert_eq!(muse_prep["download_bytes"], 18_157_012_832_u64);
        assert_eq!(muse_prep["download_bytes"], muse_pin.total_bytes);
        assert_eq!(qwen_prep["download_bytes"], 21_127_277_760_u64);
        assert_eq!(qwen_prep["download_bytes"], qwen_pin.total_bytes);
        assert_ne!(muse_pin.total_bytes, gemma_pin.total_bytes);
        assert_ne!(qwen_pin.total_bytes, gemma_pin.total_bytes);
        assert_ne!(qwen_pin.total_bytes, muse_pin.total_bytes);
        let gemma_path = gemma_prep["cache_path"].as_str().unwrap();
        let muse_path = muse_prep["cache_path"].as_str().unwrap();
        let qwen_path = qwen_prep["cache_path"].as_str().unwrap();
        assert!(gemma_path.contains("gemma-4-31B-it-GGUF"), "{gemma_path}");
        assert!(
            muse_path.contains("models--meta-models--Muse-Glimmer-30B-GGUF"),
            "{muse_path}"
        );
        assert!(!muse_path.contains("gemma-4"), "{muse_path}");
        assert!(!muse_path.contains("Qwen3.8"), "{muse_path}");
        assert!(
            qwen_path.contains("models--ggml-org--Qwen3.8-27B-GGUF"),
            "{qwen_path}"
        );
        assert!(!qwen_path.contains("gemma-4"), "{qwen_path}");
        assert!(!qwen_path.contains("Muse-Glimmer"), "{qwen_path}");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let muse_running = registry.preparation(1);
        assert_eq!(muse_running["preparing"], true);
        assert_eq!(muse_running["download_bytes"], muse_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        assert_eq!(registry.preparation(2)["ready"], false);
        assert_eq!(
            registry.preparation(2)["download_bytes"],
            qwen_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_352_preparing_inkling_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-352
        // COUNTEREXAMPLE: choosing Inkling starts or completes the Gemma GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let inkling_pin = crate::llm::gguf_pin::GgufPin::inkling().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut inkling = config("mistralrs", None);
        inkling.model = "ggml-org/Inkling-2-Mini-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "Inkling 2 Mini", inkling.tool_loop),
            ],
            vec![gemma, inkling],
        );
        let gemma_prep = registry.preparation(0);
        let inkling_prep = registry.preparation(1);
        assert_eq!(inkling_prep["ready"], false);
        assert_eq!(inkling_prep["download_bytes"], 17_973_851_712_u64);
        assert_eq!(inkling_prep["download_bytes"], inkling_pin.total_bytes);
        assert_ne!(inkling_pin.total_bytes, gemma_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        let inkling_path = inkling_prep["cache_path"].as_str().unwrap();
        assert!(
            inkling_path.contains("models--ggml-org--Inkling-2-Mini-GGUF"),
            "{inkling_path}"
        );
        for other in ["gemma-4", "Muse-Glimmer", "Qwen3.8", "Bonsai"] {
            assert!(!inkling_path.contains(other), "{inkling_path}");
        }
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let running = registry.preparation(1);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], inkling_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_397_preparing_minicpm_v47_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-397
        // COUNTEREXAMPLE: choosing MiniCPM-V 4.7 starts or completes the Gemma GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let minicpm_pin = crate::llm::gguf_pin::GgufPin::minicpm_v47().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut minicpm = config("mistralrs", None);
        minicpm.model = "openbmb/MiniCPM-V-4.7-35B-A3B-gguf".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "MiniCPM-V 4.7 35B-A3B", minicpm.tool_loop),
            ],
            vec![gemma, minicpm],
        );
        let gemma_prep = registry.preparation(0);
        let minicpm_prep = registry.preparation(1);
        assert_eq!(minicpm_prep["ready"], false);
        assert_eq!(minicpm_prep["download_bytes"], 22_285_830_848_u64);
        assert_eq!(minicpm_prep["download_bytes"], minicpm_pin.total_bytes);
        assert_ne!(minicpm_pin.total_bytes, gemma_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        let minicpm_path = minicpm_prep["cache_path"].as_str().unwrap();
        assert!(
            minicpm_path.contains("models--openbmb--MiniCPM-V-4.7-35B-A3B-gguf"),
            "{minicpm_path}"
        );
        for other in ["gemma-4", "Muse-Glimmer", "Qwen3.8", "Inkling", "Bonsai"] {
            assert!(!minicpm_path.contains(other), "{minicpm_path}");
        }
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let running = registry.preparation(1);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], minicpm_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_398_preparing_medgemma2_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-398
        // COUNTEREXAMPLE: choosing MedGemma 2 starts or completes the Gemma GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let medgemma_pin = crate::llm::gguf_pin::GgufPin::medgemma2().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut medgemma = config("mistralrs", None);
        medgemma.model = "ggml-org/medgemma-2-26B-A4B-it-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "MedGemma 2 26B A4B", medgemma.tool_loop),
            ],
            vec![gemma, medgemma],
        );
        let gemma_prep = registry.preparation(0);
        let medgemma_prep = registry.preparation(1);
        assert_eq!(medgemma_prep["ready"], false);
        assert_eq!(medgemma_prep["download_bytes"], 18_352_293_088_u64);
        assert_eq!(medgemma_prep["download_bytes"], medgemma_pin.total_bytes);
        assert_ne!(medgemma_pin.total_bytes, gemma_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        let medgemma_path = medgemma_prep["cache_path"].as_str().unwrap();
        assert!(
            medgemma_path.contains("models--ggml-org--medgemma-2-26B-A4B-it-GGUF"),
            "{medgemma_path}"
        );
        for other in ["gemma-4", "Muse-Glimmer", "Qwen3.8", "Inkling", "Bonsai"] {
            assert!(!medgemma_path.contains(other), "{medgemma_path}");
        }
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let running = registry.preparation(1);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], medgemma_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_402_preparing_qwen4_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-402
        // COUNTEREXAMPLE: choosing Qwen 4 35B starts or completes the Gemma GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let qwen4_pin = crate::llm::gguf_pin::GgufPin::qwen4().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut qwen4 = config("mistralrs", None);
        qwen4.model = "ggml-org/Qwen4-35B-A3B-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "Qwen 4 35B", qwen4.tool_loop),
            ],
            vec![gemma, qwen4],
        );
        let gemma_prep = registry.preparation(0);
        let qwen4_prep = registry.preparation(1);
        assert_eq!(qwen4_prep["ready"], false);
        assert_eq!(qwen4_prep["download_bytes"], 33_512_032_704_u64);
        assert_eq!(qwen4_prep["download_bytes"], qwen4_pin.total_bytes);
        assert_ne!(qwen4_pin.total_bytes, gemma_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        let qwen4_path = qwen4_prep["cache_path"].as_str().unwrap();
        assert!(
            qwen4_path.contains("models--ggml-org--Qwen4-35B-A3B-GGUF"),
            "{qwen4_path}"
        );
        for other in [
            "gemma-4",
            "Muse-Glimmer",
            "Qwen3.8",
            "Inkling",
            "MiniCPM",
            "Bonsai",
        ] {
            assert!(!qwen4_path.contains(other), "{qwen4_path}");
        }
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let running = registry.preparation(1);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], qwen4_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_403_preparing_qwen4_uncensored_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-403
        // COUNTEREXAMPLE: choosing Qwen 4 35B Uncensored starts or completes the
        // Gemma or standard Qwen 4 35B GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let qwen4_pin = crate::llm::gguf_pin::GgufPin::qwen4().unwrap();
        let qwen4_u_pin = crate::llm::gguf_pin::GgufPin::qwen4_uncensored().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut qwen4 = config("mistralrs", None);
        qwen4.model = "ggml-org/Qwen4-35B-A3B-GGUF".into();
        let mut qwen4_u = config("mistralrs", None);
        qwen4_u.model = "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "Qwen 4 35B", qwen4.tool_loop),
                entry("m2", "Qwen 4 35B Uncensored", qwen4_u.tool_loop),
            ],
            vec![gemma, qwen4, qwen4_u],
        );
        let gemma_prep = registry.preparation(0);
        let qwen4_prep = registry.preparation(1);
        let uncensored_prep = registry.preparation(2);
        assert_eq!(uncensored_prep["ready"], false);
        assert_eq!(uncensored_prep["download_bytes"], 39_475_997_120_u64);
        assert_eq!(uncensored_prep["download_bytes"], qwen4_u_pin.total_bytes);
        assert_ne!(qwen4_u_pin.total_bytes, gemma_pin.total_bytes);
        assert_ne!(qwen4_u_pin.total_bytes, qwen4_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        assert_eq!(qwen4_prep["download_bytes"], qwen4_pin.total_bytes);
        let uncensored_path = uncensored_prep["cache_path"].as_str().unwrap();
        assert!(
            uncensored_path.contains("models--AtomicChat--Qwen4-35B-A3B-Uncensored-GGUF"),
            "{uncensored_path}"
        );
        for other in [
            "models--ggml-org--Qwen4-35B-A3B-GGUF",
            "gemma-4",
            "Muse-Glimmer",
            "Qwen3.8",
            "Inkling",
            "MiniCPM",
            "Bonsai",
        ] {
            assert!(!uncensored_path.contains(other), "{uncensored_path}");
        }
        assert_eq!(registry.start_native_prepare("m2").unwrap(), "started");
        let running = registry.preparation(2);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], qwen4_u_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        assert_eq!(registry.preparation(1)["ready"], false);
        assert_eq!(
            registry.preparation(1)["download_bytes"],
            qwen4_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }

    #[tokio::test]
    async fn it_pap_434_preparing_mistral5_nano_uses_its_pin() {
        // CONFORMANCE: REQ-PAP-233 / IT-PAP-434
        // COUNTEREXAMPLE: choosing Mistral 5 Nano starts or completes the Gemma GGUF download.
        use crate::native_engine::NativeEngineKind;
        let _hub = HUB_LOCK.lock().expect("hub lock");
        crate::native_engine::install(NativeEngineKind::LlamaCpp);
        let hub = tempfile::tempdir().unwrap();
        std::env::set_var("HUGGINGFACE_HUB_CACHE", hub.path());
        std::env::set_var("HF_ENDPOINT", "http://127.0.0.1:1");
        let gemma_pin = crate::llm::gguf_pin::GgufPin::shipped().unwrap();
        let nano_pin = crate::llm::gguf_pin::GgufPin::mistral5_nano().unwrap();
        let mut gemma = config("mistralrs", None);
        gemma.model = "mistralrs-community/gemma-4-31B-it-UQFF".into();
        let mut nano = config("mistralrs", None);
        nano.model = "ggml-org/NemoChonk-Nano-95B-A7B-Preview-GGUF".into();
        let scripted: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("ok"));
        let entry = |id: &str, label: &str, tool_loop| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: Some(scripted.clone()),
            unavailable_reason: None,
            tool_loop,
            file_upload: None,
            provider: "mistralrs".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                entry("m0", "Gemma 4 31B", gemma.tool_loop),
                entry("m1", "Mistral 5 Nano", nano.tool_loop),
            ],
            vec![gemma, nano],
        );
        let gemma_prep = registry.preparation(0);
        let nano_prep = registry.preparation(1);
        assert_eq!(nano_prep["ready"], false);
        assert_eq!(nano_prep["download_bytes"], 58_740_293_216_u64);
        assert_eq!(nano_prep["download_bytes"], nano_pin.total_bytes);
        assert_ne!(nano_pin.total_bytes, gemma_pin.total_bytes);
        assert_eq!(gemma_prep["download_bytes"], gemma_pin.total_bytes);
        let nano_path = nano_prep["cache_path"].as_str().unwrap();
        assert!(
            nano_path.contains("models--ggml-org--NemoChonk-Nano-95B-A7B-Preview-GGUF"),
            "{nano_path}"
        );
        for other in [
            "gemma-4",
            "Muse-Glimmer",
            "Qwen3.8",
            "Qwen4",
            "Inkling",
            "MiniCPM",
            "Bonsai",
            "medgemma",
        ] {
            assert!(!nano_path.contains(other), "{nano_path}");
        }
        assert_eq!(registry.start_native_prepare("m1").unwrap(), "started");
        let running = registry.preparation(1);
        assert_eq!(running["preparing"], true);
        assert_eq!(running["download_bytes"], nano_pin.total_bytes);
        assert_eq!(registry.preparation(0)["ready"], false);
        assert_eq!(
            registry.preparation(0)["download_bytes"],
            gemma_pin.total_bytes
        );
        crate::native_engine::install(NativeEngineKind::MistralRs);
        std::env::remove_var("HUGGINGFACE_HUB_CACHE");
        std::env::remove_var("HF_ENDPOINT");
    }
    /// REQ-PAP-064 regression: changing xAI availability must not reconstruct
    /// or replace a client belonging to any other provider.
    #[test]
    fn provider_refresh_is_immediate_and_scoped() {
        let untouched: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("untouched"));
        let entries = vec![
            ModelEntry {
                id: "m0".into(),
                label: "Local".into(),
                client: Some(untouched.clone()),
                unavailable_reason: None,
                tool_loop: config("ollama", None).tool_loop,
                file_upload: None,
                provider: "ollama".into(),
                web_search: false,
                blurb: None,
            },
            ModelEntry {
                id: "m1".into(),
                label: "Grok".into(),
                client: None,
                unavailable_reason: Some("API key missing: PAPYRUS_XAI_API_KEY".into()),
                tool_loop: config("xai", Some("PAPYRUS_XAI_API_KEY")).tool_loop,
                file_upload: None,
                provider: "xai".into(),
                web_search: true,
                blurb: None,
            },
        ];
        let registry = ModelRegistry::configured(
            entries,
            vec![
                config("ollama", None),
                config("xai", Some("PAPYRUS_XAI_API_KEY")),
            ],
        );

        registry
            .refresh_provider_with_key("xai", Some("test-key".into()))
            .unwrap();
        let available = registry.snapshot();
        assert!(Arc::ptr_eq(
            available[0].client.as_ref().unwrap(),
            &untouched
        ));
        // CONFORMANCE: REQ-PAP-354 / UT-PAP-651
        // COUNTEREXAMPLE: credential mutation makes an unchecked older model
        // available before current catalogue discovery, or reconstructs local clients.
        assert!(available[1].client.is_none());
        assert!(available[1]
            .unavailable_reason
            .as_deref()
            .unwrap()
            .contains("catalogue has not loaded"));
        assert_eq!(registry.hosted_offered(&available[1]), Some(false));

        registry.refresh_provider_with_key("xai", None).unwrap();
        let missing = registry.snapshot();
        assert!(Arc::ptr_eq(missing[0].client.as_ref().unwrap(), &untouched));
        assert!(missing[1].client.is_none());
        assert_eq!(
            missing[1].unavailable_reason.as_deref(),
            Some("API key missing: PAPYRUS_XAI_API_KEY")
        );
    }

    // CONFORMANCE: REQ-PAP-354 / UT-PAP-1190
    // COUNTEREXAMPLE: saving a Gemini API key aborts on a retained below-floor Gemini row
    // with "Gemini authoring models require Gemini 4 or newer." and skips rebuilding eligible rows.
    #[test]
    fn ut_pap_1190_gemini_key_refresh_retains_below_floor_and_activates_eligible() {
        let untouched: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("untouched"));
        let mut old_cfg = config("gemini", Some("PAPYRUS_GEMINI_API_KEY"));
        old_cfg.model = "gemini-3.1-pro-preview".into();
        let mut auto_cfg = config("gemini", Some("PAPYRUS_GEMINI_API_KEY"));
        auto_cfg.model = "gemini-auto-router".into();
        let mut current_cfg = config("gemini", Some("PAPYRUS_GEMINI_API_KEY"));
        current_cfg.model = "gemini-4-hydrogen".into();

        let missing_row = |id: &str, label: &str, cfg: &crate::config::LlmConfig| ModelEntry {
            id: id.into(),
            label: label.into(),
            client: None,
            unavailable_reason: Some("API key missing: PAPYRUS_GEMINI_API_KEY".into()),
            tool_loop: cfg.tool_loop,
            file_upload: None,
            provider: "gemini".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![
                ModelEntry {
                    id: "m0".into(),
                    label: "Local".into(),
                    client: Some(untouched.clone()),
                    unavailable_reason: None,
                    tool_loop: config("ollama", None).tool_loop,
                    file_upload: None,
                    provider: "ollama".into(),
                    web_search: false,
                    blurb: None,
                },
                ModelEntry {
                    unavailable_reason: Some(crate::config::GEMINI_AUTHORING_MINIMUM_ERROR.into()),
                    ..missing_row("gemini/gemini-3.1-pro-preview", "Gemini 3.1 Pro", &old_cfg)
                },
                missing_row("gemini/auto", "Google Gemini", &auto_cfg),
                missing_row("gemini/gemini-4-hydrogen", "Gemini 4 Hydrogen", &current_cfg),
            ],
            vec![config("ollama", None), old_cfg, auto_cfg, current_cfg],
        );

        registry
            .refresh_provider_with_key("gemini", Some("test-gemini-key".into()))
            .expect("saving Gemini key succeeds despite retained below-floor model");

        let after_save = registry.snapshot();
        assert!(Arc::ptr_eq(
            after_save[0].client.as_ref().unwrap(),
            &untouched
        ));
        assert!(after_save[1].client.is_none());
        assert_eq!(
            after_save[1].unavailable_reason.as_deref(),
            Some(crate::config::GEMINI_AUTHORING_MINIMUM_ERROR)
        );
        assert!(after_save[2]
            .unavailable_reason
            .as_deref()
            .is_some_and(|r| r.contains("catalogue has not loaded")));
        assert!(after_save[3]
            .unavailable_reason
            .as_deref()
            .is_some_and(|r| r.contains("catalogue has not loaded")));

        registry
            .refresh_provider_with_key("gemini", None)
            .expect("clearing Gemini key succeeds");
        let after_clear = registry.snapshot();
        assert!(Arc::ptr_eq(
            after_clear[0].client.as_ref().unwrap(),
            &untouched
        ));
        assert!(after_clear[2].client.is_none());
        assert_eq!(
            after_clear[2].unavailable_reason.as_deref(),
            Some("API key missing: PAPYRUS_GEMINI_API_KEY")
        );
        assert!(after_clear[3].client.is_none());
        assert_eq!(
            after_clear[3].unavailable_reason.as_deref(),
            Some("API key missing: PAPYRUS_GEMINI_API_KEY")
        );
    }

    /// REQ-PAP-040/064 regression: an unavailable configured primary must not
    /// make an otherwise usable registry fail, while an explicitly selected
    /// unavailable model remains selected so the API can report its key error.
    #[test]
    fn unavailable_primary_defaults_to_first_available_model() {
        let available_client: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text("available"));
        let unavailable = ModelEntry {
            id: "m0".into(),
            label: "Moonshot".into(),
            client: None,
            unavailable_reason: Some("API key missing: PAPYRUS_MOONSHOT_API_KEY".into()),
            tool_loop: config("moonshot", Some("PAPYRUS_MOONSHOT_API_KEY")).tool_loop,
            file_upload: None,
            provider: "moonshot".into(),
            web_search: false,
            blurb: None,
        };
        let available = ModelEntry {
            id: "m1".into(),
            label: "Local".into(),
            client: Some(available_client),
            unavailable_reason: None,
            tool_loop: config("ollama", None).tool_loop,
            file_upload: None,
            provider: "ollama".into(),
            web_search: false,
            blurb: None,
        };
        let registry = ModelRegistry::configured(
            vec![unavailable.clone(), available],
            vec![
                config("moonshot", Some("PAPYRUS_MOONSHOT_API_KEY")),
                config("ollama", None),
            ],
        );

        assert_eq!(registry.select(None).id, "m1");
        // CONFORMANCE: REQ-PAP-353 / UT-PAP-650
        // COUNTEREXAMPLE: a retired explicit model silently falls back to another provider.
        let unknown = registry.select(Some("unknown"));
        assert_eq!(unknown.id, "unknown");
        assert!(unknown.client.is_none());
        assert!(unknown.unavailable_reason.is_some());
        assert_eq!(registry.select(Some("m0")).id, "m0");

        let all_unavailable = ModelRegistry::configured(
            vec![unavailable],
            vec![config("moonshot", Some("PAPYRUS_MOONSHOT_API_KEY"))],
        );
        assert_eq!(all_unavailable.select(None).id, "m0");
    }

    /// TEST-EVIDENCE: UT-PAP-066
    /// UT-PAP-066 / REQ-PAP-088 (issue #1195): reading is Papyrus's own local
    /// text read, so every model receives the reading tools; only native
    /// receipt (`upload_file`) follows the declaration.
    #[test]
    fn selected_model_capability_filters_source_tools() {
        // CONFORMANCE: REQ-PAP-088 / UT-PAP-066
        // COUNTEREXAMPLE: a model without a declaration is refused
        // `file_read` on an attached text folder.
        let incapable = model_tool_specs(None, false, false, false);
        assert!(
            incapable.iter().any(|spec| spec.name == "edit_script"),
            "precision JavaScript editing is a base tool for every model"
        );
        for reader in ["list_directory", "file_read", "line_count", "search_files"] {
            assert!(
                incapable.iter().any(|spec| spec.name == reader),
                "every model reads attached text through {reader}"
            );
        }
        assert!(!incapable.iter().any(|spec| spec.name == "upload_file"));

        let capability = crate::config::FileUploadCapability {
            mime_types: vec!["application/pdf".into()],
        };
        let capable = model_tool_specs(Some(&capability), false, false, false);
        assert!(capable.iter().any(|spec| spec.name == "edit_script"));
        for expected in [
            "list_directory",
            "file_read",
            "line_count",
            "search_files",
            "upload_file",
        ] {
            assert!(capable.iter().any(|spec| spec.name == expected));
        }
    }

    /// UT-PAP-189 (traces to DET-PAP-147), advertisement leg: DD-112's split
    /// at the tool surface — `insert_image` under every declaration,
    /// `view_image` only under an `image/*` one.
    #[test]
    fn ut_pap_189_capability_gates_viewing_never_placement() {
        // CONFORMANCE: REQ-PAP-088 / UT-PAP-189
        // COUNTEREXAMPLE: the reading tools disappear when the declaration
        // is absent (issue #1195).
        const READERS: [&str; 4] = ["list_directory", "file_read", "line_count", "search_files"];
        let incapable = model_tool_specs(None, false, false, false);
        assert!(
            incapable.iter().any(|spec| spec.name == "insert_image"),
            "placement needs no capability"
        );
        assert!(!incapable.iter().any(|spec| spec.name == "view_image"));
        assert!(!incapable.iter().any(|spec| spec.name == "upload_file"));
        let helpers_incapable =
            crate::authoring::helper_tool_specs_with_capabilities(None, false, false);
        for reader in READERS {
            assert!(incapable.iter().any(|spec| spec.name == reader), "{reader}");
            assert!(
                helpers_incapable.iter().any(|spec| spec.name == reader),
                "helper {reader}"
            );
        }
        assert!(!helpers_incapable
            .iter()
            .any(|spec| matches!(spec.name.as_str(), "upload_file" | "view_image")));

        let files_only = crate::config::FileUploadCapability {
            mime_types: vec!["application/pdf".into()],
        };
        let with_files = model_tool_specs(Some(&files_only), false, false, false);
        assert!(with_files.iter().any(|spec| spec.name == "insert_image"));
        assert!(
            !with_files.iter().any(|spec| spec.name == "view_image"),
            "a files-only declaration cannot receive an image"
        );

        let with_images = crate::config::FileUploadCapability {
            mime_types: vec!["application/pdf".into(), "image/png".into()],
        };
        let imaged = model_tool_specs(Some(&with_images), false, false, false);
        assert!(imaged.iter().any(|spec| spec.name == "insert_image"));
        assert!(imaged.iter().any(|spec| spec.name == "view_image"));
        for specs in [&with_files, &imaged] {
            assert!(specs.iter().any(|spec| spec.name == "upload_file"));
            for reader in READERS {
                assert!(specs.iter().any(|spec| spec.name == reader), "{reader}");
            }
        }
    }

    #[test]
    fn ut_pap_428_native_handshake_and_png_capability_gate_website_tools() {
        // CONFORMANCE: REQ-PAP-272 / UT-PAP-428
        // COUNTEREXAMPLE: a normal browser client or a text-only model is
        // offered a tool whose native screenshot result it cannot produce or receive.
        let png = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let text_only = crate::config::FileUploadCapability {
            mime_types: vec!["text/plain".into()],
        };
        for specs in [
            model_tool_specs_with_browser(Some(&png), false, false, false, false),
            model_tool_specs_with_browser(Some(&text_only), false, false, false, true),
            model_tool_specs_with_browser(None, false, false, false, true),
        ] {
            assert!(!specs
                .iter()
                .any(|spec| matches!(spec.name.as_str(), "open_website" | "inspect_website")));
        }
        let enabled = model_tool_specs_with_browser(Some(&png), false, false, false, true);
        assert_eq!(
            enabled
                .iter()
                .filter(|spec| matches!(spec.name.as_str(), "open_website" | "inspect_website"))
                .count(),
            2
        );
        let open = enabled
            .iter()
            .find(|spec| spec.name == "open_website")
            .unwrap();
        assert_eq!(open.parameters["type"], "object");
        assert_eq!(open.parameters["required"], json!(["url"]));
        assert_eq!(open.parameters["properties"]["url"]["type"], "string");
        assert_eq!(open.parameters["additionalProperties"], false);
        let inspect = enabled
            .iter()
            .find(|spec| spec.name == "inspect_website")
            .unwrap();
        assert_eq!(inspect.parameters["required"], json!(["position"]));
        assert_eq!(
            inspect.parameters["properties"]["position"]["oneOf"],
            json!([
                { "type": "string", "enum": ["start", "end"] },
                { "type": "number", "minimum": 0, "maximum": 1 }
            ])
        );
        assert_eq!(inspect.parameters["additionalProperties"], false);
    }

    #[test]
    fn ut_pap_334_compose_and_helper_follow_selected_model_capabilities() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: compose uses select(None) whose file-upload
        // capability differs from the selected model, or helpers lack
        // authorized upload/website readers.
        let png = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let default_specs = model_tool_specs_with_browser(None, false, false, false, false);
        assert!(
            !default_specs
                .iter()
                .any(|spec| matches!(spec.name.as_str(), "upload_file" | "open_website")),
            "default without file_upload must not advertise native receipt"
        );
        assert!(default_specs.iter().any(|spec| spec.name == "file_read"));
        let selected = model_tool_specs_with_browser(Some(&png), false, false, false, true);
        for required in [
            "upload_file",
            "view_image",
            "file_read",
            "open_website",
            "inspect_website",
            "inspect_viewport",
            "replace_document",
        ] {
            assert!(
                selected.iter().any(|spec| spec.name == required),
                "selected model must keep authorized tool {required}"
            );
        }
        let helpers =
            crate::authoring::helper_tool_specs_with_capabilities(Some(&png), false, true);
        for required in [
            "upload_file",
            "view_image",
            "file_read",
            "open_website",
            "inspect_website",
            "inspect_viewport",
            "submit_report",
        ] {
            assert!(
                helpers.iter().any(|spec| spec.name == required),
                "helpers keep authorized reader {required}"
            );
        }
        for forbidden in [
            "replace_document",
            "replace_element",
            "submit_changes",
            "plan_work",
        ] {
            assert!(
                !helpers.iter().any(|spec| spec.name == forbidden),
                "helpers must not mutate the live document via {forbidden}"
            );
        }
        let helpers_without =
            crate::authoring::helper_tool_specs_with_capabilities(None, false, true);
        assert!(!helpers_without
            .iter()
            .any(|spec| matches!(spec.name.as_str(), "upload_file" | "open_website")));
        assert!(helpers_without.iter().any(|spec| spec.name == "file_read"));
    }

    #[test]
    fn ut_pap_357_crop_tool_is_gated_by_document_images() {
        // CONFORMANCE: REQ-PAP-249 / UT-PAP-357
        // COUNTEREXAMPLE: Prompt words or model capability advertise an
        // unusable crop tool, or a proven document image does not expose it.
        let absent = model_tool_specs(None, false, false, false);
        assert!(!absent.iter().any(|spec| spec.name == "cut_and_paste"));
        let present = model_tool_specs(None, false, false, true);
        let crop = present
            .iter()
            .find(|spec| spec.name == "cut_and_paste")
            .expect("document image enables crop");
        assert_eq!(
            crop.parameters["required"],
            serde_json::json!(["handle", "x", "y", "width", "height", "alt", "id", "position"])
        );
        assert_eq!(crop.parameters["additionalProperties"], false);

        // CONFORMANCE: REQ-PAP-439 / IT-PAP-382
        // COUNTEREXAMPLE: generate_illustration is advertised when illustrations are disabled.
        let off = model_tool_specs_with_native(None, false, false, false, false, false, false);
        assert!(!off.iter().any(|spec| spec.name == "generate_illustration"));
        let on = model_tool_specs_with_native(None, false, false, false, false, false, true);
        let gen = on
            .iter()
            .find(|spec| spec.name == "generate_illustration")
            .expect("enabled illustrations advertises generate_illustration");
        assert_eq!(
            gen.parameters["required"],
            serde_json::json!(["prompt", "alt"])
        );
    }

    #[test]
    fn several_helpers_tools_are_automatic_for_hosted_and_absent_for_local() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-322
        // COUNTEREXAMPLE: a hosted model lacks helper tools or a local model
        // is treated as hosted.
        let off = model_tool_specs(None, false, false, false);
        assert!(!off.iter().any(|spec| matches!(
            spec.name.as_str(),
            "plan_work" | "assign_helpers" | "list_helper_jobs" | "passage_generation"
        )));
        let on = model_tool_specs(None, false, true, false);
        for expected in ["plan_work", "assign_helpers", "list_helper_jobs"] {
            assert!(
                on.iter().any(|spec| spec.name == expected),
                "missing {expected}"
            );
        }
        assert!(
            !on.iter().any(|spec| spec.name == "passage_generation"),
            "conductor catalogues must not revive passage_generation"
        );
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: plan_work is advertised only for xai, or a local
        // model is treated as hosted.
        for provider in [
            "ollama",
            "mistralrs",
            "xai",
            "openai",
            "anthropic",
            "gemini",
            "moonshot",
            "deepseek",
            "ollama-cloud",
            "unknown-cloud",
        ] {
            let advertised = several_helpers_advertised(provider);
            let hosted = crate::config::serving_origin(provider).is_some_and(|o| !o.local);
            assert_eq!(advertised, hosted, "provider {provider}");
        }
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: the clause still says split:false means write as usual,
        // or the instruction names a country or other domain as the example.
        let clause = crate::authoring::prompt::several_helpers_prompt_clause();
        let plan = on
            .iter()
            .find(|spec| spec.name == "plan_work")
            .expect("plan_work");
        for text in [clause, plan.description.as_str()] {
            assert!(
                text.contains("may start by reading") && text.contains("independent research"),
                "allow inspection and assess research: {text}"
            );
            assert!(
                text.contains("gather and prepare information")
                    && text.contains("do not write the live document")
                    && text.contains("one final writer"),
                "helpers gather information; one writer consolidates: {text}"
            );
            assert!(
                text.contains("two or more") && text.contains("must split"),
                "must prefer parallel work: {text}"
            );
            assert!(
                text.contains("inherently one job"),
                "split:false is the exception: {text}"
            );
            assert!(
                !text.to_ascii_lowercase().contains("country"),
                "instruction must stay abstract: {text}"
            );
            assert!(
                !text.contains("write as usual"),
                "must not license serial writing as the easy path: {text}"
            );
            assert!(
                text.contains("not a reason for split:false"),
                "must not treat self-writing as serial: {text}"
            );
            assert!(
                !text.contains("Writer") && !text.contains("Tables") && !text.contains("Pictures"),
                "must not classify tasks as helper kinds: {text}"
            );
        }
        let compose = crate::authoring::prompt::compose_prompt_clause();
        assert!(
            compose.contains("only writer")
                && compose.contains("one document")
                && compose.contains("source material"),
            "compose must write one document from reports: {compose}"
        );
        assert!(
            compose.contains("Do not keep each report"),
            "must not paste helper titles: {compose}"
        );
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: the compose clause says the chat reply is only
        // that the document is ready.
        assert!(
            compose.contains("ordinary note")
                && compose.contains("Do not only say that the document is ready")
                && compose.contains("Do not describe assembling"),
            "compose chat reply must not be only ready: {compose}"
        );
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: compose still advertises inspect_viewport/plan_work,
        // or the clause still invites another research pass.
        assert!(
            compose.contains("Write from the reports")
                && compose.contains("gathered and prepared information"),
            "compose must write from prepared helper findings: {compose}"
        );
        let compose_tools = crate::authoring::compose_tool_specs(false);
        let compose_names: Vec<&str> = compose_tools
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert!(
            compose_names.contains(&"replace_document") && compose_names.contains(&"get_outline"),
            "compose must advertise editing tools: {compose_names:?}"
        );
        for required in [
            "inspect_viewport",
            "scroll_document",
            "file_read",
            "search_files",
        ] {
            assert!(
                compose_names.contains(&required),
                "compose keeps authorized reader {required}: {compose_names:?}"
            );
        }
        for forbidden in ["plan_work", "assign_helpers", "submit_report"] {
            assert!(
                !compose_names.contains(&forbidden),
                "compose must not advertise {forbidden}: {compose_names:?}"
            );
        }
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: compose_live_event is true for a token delta, so
        // helper-events overflows and composed never arrives.
        assert!(super::compose_live_event(
            &serde_json::json!({ "type": "tool", "name": "replace_document" })
        ));
        assert!(super::compose_live_event(
            &serde_json::json!({ "type": "canvas", "body_html": "<p>x</p>" })
        ));
        assert!(super::compose_live_event(&serde_json::json!({
            "type": "canvas_inspect_required",
            "request_id": "req"
        })));
        assert!(super::compose_live_event(&serde_json::json!({
            "type": "website_browser_request",
            "request": {}
        })));
        assert!(super::compose_live_event(&serde_json::json!({
            "type": "file_upload_consent_required",
            "request_id": "req"
        })));
        assert!(!super::compose_live_event(
            &serde_json::json!({ "type": "delta", "text": "x" })
        ));
        assert!(!super::compose_live_event(&serde_json::json!({
            "type": "composed",
            "body_html": "<p>x</p>"
        })));
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: composed has no etag, so the next chat If-Match is
        // the pre-compose token and is refused as changed-elsewhere.
        let meta = crate::store::DocumentMeta {
            handovers: Vec::new(),
            inherited_locks: Vec::new(),
            id: "doc".into(),
            node: "node".into(),
            title: "Homeoffice".into(),
            design: "aurora".into(),
            created: "2026-08-23T00:00:00Z".into(),
            modified: "2026-08-23T00:00:00Z".into(),
            archived: false,
            immutable: false,
            pedigree: None,
            waiting_drop: None,
            returned_drop: None,
        };
        let etag = crate::store::VersionToken::derive(&meta, "<p>composed</p>").encode();
        let event = super::composed_event(
            "<p>composed</p>",
            "A short note.",
            "Grok",
            &etag,
            &serde_json::json!({"tokens":13,"coverage":"complete"}),
        );
        assert_eq!(event["type"], "composed");
        assert_eq!(event["etag"], etag);
        assert_eq!(event["body_html"], "<p>composed</p>");
        assert!(
            event.get("usage").is_some(),
            "composed must carry known usage so reload can render totals"
        );
        assert!(
            crate::store::VersionToken::decode(event["etag"].as_str().unwrap()).is_some(),
            "composed etag must be the wire token: {}",
            event["etag"]
        );
        let required = plan.parameters["required"]
            .as_array()
            .expect("plan_work required");
        assert!(
            required
                .iter()
                .any(|v| v.as_str() == Some("independent_slices")),
            "independent_slices must be required: {}",
            plan.parameters
        );
    }

    #[test]
    fn ut_pap_334_research_precedes_writes() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: helper activity withdraws main-conversation writes.
        use crate::helpers::{several_helpers_gate, SplitDecision};
        assert_eq!(several_helpers_gate("get_outline", None), Ok(()));
        for tool in [
            "replace_element",
            "edit_script",
            "insert_before",
            "insert_after",
            "append_child",
            "delete_element",
            "replace_document",
            "insert_image",
            "insert_image_from_url",
            "cut_and_paste",
            "apply_design",
        ] {
            assert_eq!(
                several_helpers_gate(tool, None),
                Ok(()),
                "{tool} stays writable for the main conversation"
            );
            assert_eq!(
                several_helpers_gate(tool, Some(SplitDecision::Drafts)),
                Ok(()),
                "{tool} stays writable while helpers gather information"
            );
            assert_eq!(
                several_helpers_gate(tool, Some(SplitDecision::Serial)),
                Ok(())
            );
        }
        for read in [
            "get_outline",
            "read_element",
            "file_read",
            "search_files",
            "use_skill",
            "read_skill_file",
            "assign_helpers",
        ] {
            assert_eq!(
                several_helpers_gate(read, None),
                Ok(()),
                "{read} may start before planning"
            );
        }
        assert_eq!(
            several_helpers_gate("replace_document", Some(SplitDecision::Serial)),
            Ok(())
        );
        assert_eq!(
            several_helpers_gate("replace_document", Some(SplitDecision::Drafts)),
            Ok(())
        );
        assert_eq!(
            several_helpers_gate("replace_document", Some(SplitDecision::Passages)),
            Ok(())
        );
        assert_eq!(
            several_helpers_gate("replace_element", Some(SplitDecision::Passages)),
            Ok(())
        );
        let serial = crate::helpers::HelperOrchestrator::new();
        let missing = serial
            .plan_from_json(
                "empty",
                "",
                &serde_json::json!({
                    "split": false,
                    "reason": "I will write it myself"
                }),
            )
            .expect_err("split:false without independent_slices must be refused");
        assert!(missing.contains("requires independent_slices"), "{missing}");
        let refused = serial
            .plan_from_json(
                "empty",
                "",
                &serde_json::json!({
                    "split": false,
                    "independent_slices": 3,
                    "reason": "I will write it myself"
                }),
            )
            .expect_err("two or more slices cannot be serial");
        assert!(refused.contains("cannot use split:false"), "{refused}");
        serial
            .plan_from_json(
                "empty",
                "",
                &serde_json::json!({
                    "split": false,
                    "independent_slices": 1,
                    "reason": "one job"
                }),
            )
            .expect("one job may stay serial");

        let nested = crate::helpers::HelperOrchestrator::new();
        let body = "<section data-papyrus-anchor=\"aaaaaaaaaaaaaaaa\"><p data-papyrus-anchor=\"cccccccccccccccc\">x</p></section>";
        let err = nested
            .plan_from_json(
                "doc",
                body,
                &serde_json::json!({
                    "split": true,
                    "reason": "overlap",
                    "tasks": [
                        {"helper":"Writer","title":"Chapter","instruction":"ch","anchors":["aaaaaaaaaaaaaaaa"]},
                        {"helper":"Tables","title":"Cell","instruction":"cell","anchors":["cccccccccccccccc"]}
                    ]
                }),
            )
            .unwrap_err();
        assert!(err.contains("inside each other"), "{err}");
        let too_few = nested
            .plan_from_json(
                "doc",
                body,
                &serde_json::json!({
                    "split": true,
                    "tasks": [{"helper":"Writer","title":"Only","instruction":"one"}]
                }),
            )
            .unwrap_err();
        assert!(too_few.contains("at least two"), "{too_few}");
    }

    #[tokio::test]
    async fn ut_pap_334_serial_plan_validation_preserves_ownership() {
        // CONFORMANCE: REQ-PAP-240 / UT-PAP-334
        // COUNTEREXAMPLE: zero slices/empty reasons allow serial writes, or
        // replanning serial lets a conductor overwrite pending reports.
        use crate::helpers::{
            current_split, set_split, split_scope, HelperOrchestrator, SplitDecision,
        };
        split_scope(async {
            let orch = HelperOrchestrator::new();
            for args in [
                serde_json::json!({"split":false,"independent_slices":0,"reason":"one"}),
                serde_json::json!({"split":false,"independent_slices":1,"reason":" "}),
                serde_json::json!({"split":false,"independent_slices":1}),
            ] {
                assert!(orch.plan_from_json("doc", "", &args).is_err());
                assert_eq!(
                    current_split(),
                    None,
                    "invalid plans cannot change ownership"
                );
            }
            for decision in [
                SplitDecision::Drafts,
                SplitDecision::Passages,
                SplitDecision::ReportsSettled,
            ] {
                set_split(decision);
                assert!(orch
                    .plan_from_json(
                        "doc",
                        "",
                        &serde_json::json!({
                            "split":false,"independent_slices":1,"reason":"write anyway"
                        })
                    )
                    .is_err());
                assert_eq!(current_split(), Some(decision));
            }
        })
        .await;
    }

    /// UT-PAP-117/118 (DET-PAP-102): the words the model receives use the
    /// same source shapes and destination predicate as dispatch and consent.
    #[test]
    fn issue_390_native_file_tool_contract_is_source_accurate_and_destination_truthful() {
        let capability = crate::config::FileUploadCapability {
            mime_types: vec!["image/png".into()],
        };
        let hosted = model_tool_specs(Some(&capability), false, false, false);
        let local = model_tool_specs(Some(&capability), true, false, false);

        fn find<'a>(specs: &'a [crate::llm::ToolSpec], name: &str) -> &'a crate::llm::ToolSpec {
            specs
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("missing {name} tool"))
        }
        for specs in [&hosted, &local] {
            let upload = find(specs, "upload_file");
            assert!(upload.description.contains("managed file or image"));
            assert!(upload
                .description
                .contains("empty path or its display name"));
            assert!(upload.description.contains("relative file path"));
            assert_eq!(
                upload.parameters["properties"]["source_id"]["description"],
                "attached source capability id (folder, managed file, or managed image)"
            );
            assert!(upload.parameters["properties"]["path"]["description"]
                .as_str()
                .expect("path description")
                .contains("empty or the display name"));
        }

        let hosted_upload = find(&hosted, "upload_file");
        let hosted_view = find(&hosted, "view_image");
        assert!(hosted_upload.description.contains("approve transmission"));
        assert!(hosted_view.description.contains("approve before"));

        let local_upload = find(&local, "upload_file");
        let local_view = find(&local, "view_image");
        for description in [&local_upload.description, &local_view.description] {
            assert!(description.contains("stays on this machine"));
            assert!(description.contains("no transmission approval"));
            assert!(!description.contains("sent to"));
        }
    }

    #[test]
    fn ut_pap_221_only_openai_changes_the_authoring_prompt() {
        // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
        // COUNTEREXAMPLE: The OpenAI continuity change reaches the shared
        // Grok, Gemini, Kimi, Ollama, or native prompt boundary.
        let established = crate::authoring::tool_system_prompt();
        for provider in [
            "xai",
            "gemini",
            "moonshot",
            "deepseek",
            "ollama",
            "mistralrs",
        ] {
            assert_eq!(
                crate::provider_runtime::policy(provider).system_prompt(),
                established,
                "{provider} must retain its byte-identical authoring prompt"
            );
        }
        assert_eq!(
            crate::provider_runtime::policy("unknown-future-provider").system_prompt(),
            established
        );
        assert_eq!(
            crate::provider_runtime::policy("OpenAI").system_prompt(),
            established,
            "provider matching remains exact and case-sensitive"
        );
        assert_ne!(
            crate::provider_runtime::policy("openai").system_prompt(),
            established
        );
    }

    #[test]
    fn ut_pap_221_openai_context_excludes_papyrus_conditions() {
        // CONFORMANCE: REQ-PAP-193 / UT-PAP-221
        // COUNTEREXAMPLE: A stopped mutation survives as an unmatched user
        // request and changes the route or execution of the next instruction.
        let history = vec![
            ChatTurn::now("user", "Completed request"),
            ChatTurn::now("assistant", "Model-authored answer"),
            ChatTurn::now("user", "Cancelled mutation"),
            ChatTurn::now_with_notice("assistant", "Stopped", "stopped"),
            ChatTurn::now("user", "Failed request remains useful context"),
            ChatTurn::now_with_notice("assistant", "Provider failed", "server_error"),
            ChatTurn::now("user", "Current instruction"),
        ];
        assert_eq!(
            canonical_visible_history(&history),
            vec![
                ToolMessage::User("Completed request".into()),
                ToolMessage::Assistant("Model-authored answer".into()),
                ToolMessage::User("Failed request remains useful context".into()),
                ToolMessage::User("Current instruction".into()),
            ]
        );
    }

    #[test]
    fn ut_pap_222_openai_preflight_usage_fields_are_complete() {
        // CONFORMANCE: REQ-PAP-194 / UT-PAP-222
        // COUNTEREXAMPLE: Compactor usage loses a stated field or is folded
        // into an indistinguishable classifier-only payload.
        let usage = crate::llm::TokenUsage {
            input: Some(11),
            output: Some(7),
            total: Some(18),
            total_required: false,
            cached: Some(3),
            cache_creation: None,
            details: None,
        };
        let event = json!({
            "router_usage": preflight_usage_json(&usage),
            "compaction_called": true,
            "compaction_usage": preflight_usage_json(&usage),
        });
        for field in ["input", "output", "total", "cached"] {
            assert_eq!(
                event["router_usage"][field],
                event["compaction_usage"][field]
            );
        }
        assert_eq!(event["compaction_called"], true);
        assert_eq!(event["compaction_usage"]["input"], 11);
        assert_eq!(event["compaction_usage"]["output"], 7);
        assert_eq!(event["compaction_usage"]["total"], 18);
        assert_eq!(event["compaction_usage"]["cached"], 3);
    }
}

#[cfg(test)]
mod stale_write_tests {
    use super::ApiError;
    use crate::http::assets::APP_RUNTIME_JS;
    use crate::store::{StoreError, VersionToken};
    use axum::http::{header, StatusCode};
    use axum::response::IntoResponse;

    fn token() -> VersionToken {
        let d = "a".repeat(64);
        let e = "b".repeat(64);
        VersionToken::decode(&format!("v1:{d}:{e}:{d}:{e}")).expect("well-formed token")
    }

    /// The `len` characters following `marker`.
    fn after<'a>(source: &'a str, marker: &str, len: usize) -> &'a str {
        let at = source
            .find(marker)
            .unwrap_or_else(|| panic!("editor source must contain {marker:?}"));
        &source[at..(at + len).min(source.len())]
    }

    /// Text within `radius` characters either side of `marker`.
    fn near<'a>(source: &'a str, marker: &str) -> &'a str {
        let at = source
            .find(marker)
            .unwrap_or_else(|| panic!("editor source must contain {marker:?}"));
        let start = at.saturating_sub(260);
        let end = (at + marker.len() + 260).min(source.len());
        &source[start..end]
    }

    /// UT-PAP-080 (traces to DET-PAP-068): a refusal is transported as a
    /// distinct, recoverable outcome, and no editor path can present it as a
    /// save.
    #[tokio::test]
    async fn ut_pap_080_refusal_mapping_and_honest_editor_state() {
        // CONFORMANCE: REQ-PAP-100 / UT-PAP-080; REQ-PAP-189 / UT-PAP-080 (cfg(test) observer only)
        // COUNTEREXAMPLE: chat drops its scoped expected version or ordinary
        // captured-owner token/adapter guard, inline document rename catches
        // 412 without shared recovery, or recovery resolves success after
        // keep/failure and closes around a title that was not persisted.
        // Step 1: a stale write is 412 and carries the current token, so the
        // client can retry without a second request.
        let expected = token();
        let response = ApiError::Store(StoreError::VersionMismatch {
            current: Box::new(expected.clone()),
        })
        .into_response();
        assert_eq!(response.status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(
            response
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(expected.encode().as_str()),
            "the refusal must hand back the document's current token"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["error"], "stale_document");

        // Step 2: a missing expectation is its own status — a client that
        // forgets the header must fail loudly, not write unconditionally.
        let response = ApiError::PreconditionRequired("missing".into()).into_response();
        assert_eq!(response.status(), StatusCode::PRECONDITION_REQUIRED);
        assert!(
            response.headers().get(header::ETAG).is_none(),
            "428 names no version because none was offered"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(json["error"], "version_required");

        // Step 3: every guarded editor operation sends its expectation.
        for marker in [
            "JSON.stringify({ title: name })", // inline document rename
            "body_html: body",                 // HTML import
            "body_html: cleaned",              // design adoption
            "+ '/design'",                     // design application
            "+ '/archive'",                    // archive and restore
        ] {
            assert!(
                near(APP_RUNTIME_JS, marker).contains("ifMatch: true"),
                "guarded operation near {marker:?} must send If-Match"
            );
        }
        let chat_request = APP_RUNTIME_JS
            .split_once("await fetch('/api' + turnApiBase + '/chat', {")
            .expect("the assembled runtime must contain the chat request")
            .1;
        let chat_request = chat_request
            .split_once("\n        body: JSON.stringify({")
            .expect("the chat headers must precede the request body")
            .0;
        let chat_headers = chat_request
            .split_once("\n        headers: {")
            .expect("the chat request must declare its headers")
            .1
            .strip_suffix("\n        },")
            .expect("the header object must close before the request body");
        assert!(
            chat_headers.contains("versionTokens.get(turnOwner.documentId)"),
            "an authored turn must declare the captured owner and matching view it is based on"
        );
        let header_expression: String = chat_headers.split_whitespace().collect();
        assert!(
            header_expression.contains("...(turnOptions?{'If-Match':turnOptions.expectedVersion}"),
            "a confirmed multilingual turn must send its captured approved version"
        );
        assert!(
            header_expression.contains(
                ":!contentOwner&&!turnIsBackground&&versionTokens.has(turnOwner.documentId)?{'If-Match':versionTokens.get(turnOwner.documentId)}:{}),"
            ),
            "ordinary document turns must guard their captured-owner token and content/background adapters must omit it"
        );

        // Step 4: 412 is the only source of the distinct refusal type, and
        // every path that catches it routes to the one shared handler.
        assert!(
            near(APP_RUNTIME_JS, "res.status === 412").contains("StaleDocumentError"),
            "412 must raise the distinct refusal type"
        );
        // The handler's own retry catch is part of the handler, not a path
        // handling a refusal on its own terms — count only the call sites.
        let handler = after(APP_RUNTIME_JS, "async function handleStaleWrite", 2200);
        let caught = APP_RUNTIME_JS
            .matches("instanceof StaleDocumentError")
            .count()
            - handler.matches("instanceof StaleDocumentError").count();
        assert!(
            caught >= 4,
            "every guarded editor path must catch a refusal"
        );
        assert_eq!(
            caught,
            APP_RUNTIME_JS.matches("await handleStaleWrite(").count(),
            "no path may handle a refusal except through the shared handler"
        );

        // Step 5: the handler recovers first, then asks its own question —
        // and never reports a save. This is what REQ-PAP-100 exists for.
        let recovered = handler
            .find("restoreCanvasOnly")
            .expect("the handler must re-sync from stored state");
        let asked = handler
            .find("appConfirm")
            .expect("the handler must ask its own question");
        assert!(
            recovered < asked,
            "the document must be brought up to date before the author is asked about it"
        );
        assert!(
            !handler.contains("error.message"),
            "the handler must compose its own wording, not display the server's"
        );
        assert_eq!(
            handler.matches("appConfirm").count(),
            1,
            "a refused re-apply must not offer again — one question, not a loop"
        );
        assert!(
            handler.contains("if (!retry)"),
            "paths with no equivalent replay, such as a turn, must be able to omit the offer"
        );
        assert_eq!(
            handler.matches("return true;").count(),
            1,
            "only one successful guarded retry may resolve stale recovery"
        );
        assert!(
            handler.matches("return false;").count() >= 4,
            "no-retry, keep-current, repeated refusal, and retry failure must all reject recovery"
        );
        // CONFORMANCE: REQ-PAP-100 / UT-PAP-080
        // COUNTEREXAMPLE: optional rename arguments obscure intact recovery,
        // or any removed refusal/persistence guard is accepted.
        let inline_rename = after(APP_RUNTIME_JS, "async rename(kind, id, name", 2600);
        assert!(
            inline_rename.contains("instanceof StaleDocumentError")
                && inline_rename.contains("await handleStaleWrite(")
                && inline_rename.contains("if (!applied || !acceptedMeta)"),
            "inline document rename must close only after shared recovery proves persistence"
        );
        // Every message the handler emits is an error. Checking the shape of
        // the calls rather than their wording is what keeps this honest: the
        // handler legitimately says "was not applied", so matching on the word
        // "applied" would forbid the very sentence the requirement asks for.
        assert_eq!(
            handler.matches("status(").count(),
            handler.matches(", true);").count(),
            "the refusal handler may only report errors, never a success"
        );
        for forbidden in ["markDocumentModified", "Renamed to"] {
            assert!(
                !handler.contains(forbidden),
                "the refusal handler must not claim {forbidden:?}"
            );
        }

        // Step 6: the server states the fact and instructs nothing — the
        // editor has already performed the recovery an instruction would name.
        let message = StoreError::VersionMismatch {
            current: Box::new(token()),
        }
        .to_string();
        assert!(
            message.contains("changed elsewhere"),
            "states what happened"
        );
        for instruction in ["reload", "refresh", "try again"] {
            assert!(
                !message.to_lowercase().contains(instruction),
                "the server message must not instruct {instruction:?}"
            );
        }
    }
}

#[cfg(test)]
mod runtime_teardown_tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn ut_pap_1229_router_thumbnails_and_insights_release_without_leaks() {
        // CONFORMANCE: REQ-PAP-135 / UT-PAP-1229
        // COUNTEREXAMPLE: router_with_port retains IdentityRegistry cycles,
        // LibraryThumbnails holds Arc<Self> across idle sleep, or an unpolled
        // schedule_document_insight task leaks its handle in DOCUMENT_INSIGHT_TASKS.
        let dir = tempfile::tempdir().unwrap();
        let identities = Arc::new(
            crate::identities::IdentityRegistry::start(
                dir.path(),
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap(),
        );
        let ctx = identities.current();
        let models = Arc::new(crate::model_registry::ModelRegistry::fixed(Vec::new()));
        let weak_identities = Arc::downgrade(&identities);
        let state = AppState {
            identities,
            document_owner: None,
            conversation_identity: None,
            designs: Arc::new(
                crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap(),
            ),
            plugins: Arc::new(crate::plugins::service::PluginService::open(dir.path())),
            token: Arc::new(crate::security::SessionToken::generate()),
            models: models.clone(),
            strict_html: false,
            search: Arc::new(crate::local_search::SearchLimits::shipped()),
            canvas_inspect: Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
            document_screenshot: Arc::new(
                crate::document_screenshot::DocumentScreenshotStore::new(),
            ),
            loop_continuations: Arc::new(
                crate::tool_loop_continuation::LoopContinuationStore::new(),
            ),
            user_questions: Arc::new(crate::authoring::questions::UserQuestionStore::new()),
            speech: crate::speech::acquire::shared_state(),
            speech_engine: Arc::new(crate::llm::speech::SpeechEngine::native()),
            dictation_tickets: Arc::new(crate::security::DictationTickets::new()),
            force_first_open_guide: false,
            first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            helpers: crate::helpers::HelperOrchestrator::new(),
            protected_library: None,
        };
        let router = crate::api::router_with_port(state, None);
        drop(router);
        // `library_preparation::routes` spawns a one-shot resume task holding
        // `Arc<IdentityRegistry>`; yield until it completes so only cycles remain.
        let router_deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while weak_identities.upgrade().is_some() && std::time::Instant::now() < router_deadline {
            tokio::task::yield_now().await;
        }
        assert!(
            weak_identities.upgrade().is_none(),
            "dropping router_with_port must release IdentityRegistry without Arc reference cycles"
        );

        let thumb_profile = dir.path().join("thumb-profile");
        let thumb_derived = thumb_profile.join("derived");
        std::fs::create_dir_all(&thumb_profile).unwrap();
        let store = Arc::new(
            crate::store::DocumentStore::new(thumb_profile.clone(), "id-2280".into()).unwrap(),
        );
        let service = crate::library_thumbnails::LibraryThumbnails::open(
            thumb_profile,
            thumb_derived,
            "id-2280".into(),
            store,
        );
        service.start().await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while Arc::strong_count(&service) > 1 && std::time::Instant::now() < deadline {
            tokio::task::yield_now().await;
        }
        let weak_service = Arc::downgrade(&service);
        drop(service);
        assert!(
            weak_service.upgrade().is_none(),
            "idle LibraryThumbnails must drop immediately without waiting on its 2s sleep"
        );

        let insight_path =
            crate::llm::openai::insights::document_insight_path(&ctx, "doc-2280");
        let isolated = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let guard = isolated.enter();
        crate::llm::openai::insights::schedule_document_insight(
            models,
            ctx,
            "doc-2280".into(),
            true,
        );
        drop(guard);
        std::thread::spawn(move || drop(isolated)).join().unwrap();
        assert!(
            !crate::llm::openai::insights::has_document_insight_task(&insight_path),
            "dropping an unpolled runtime must remove the task handle from DOCUMENT_INSIGHT_TASKS"
        );
    }

    #[tokio::test]
    async fn it_pap_422_endpoint_preference_route_cleanup_and_disclosure() {
        // CONFORMANCE: REQ-PAP-465 / IT-PAP-422
        // COUNTEREXAMPLE: PUT /api/preferences admits invalid endpoint values,
        // skips EndpointChange cleanup of retained provider context, or fails
        // to update /api/models?legacy=1 origin and endpoint_region.
        use axum::{body::Body, http::{Request, StatusCode}};
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let identities = Arc::new(
            crate::identities::IdentityRegistry::start(
                dir.path(),
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap(),
        );
        let ctx = identities.current();
        let anthropic_dir = ctx.profile_dir.join("anthropic-context");
        std::fs::create_dir_all(&anthropic_dir).unwrap();
        let journal = anthropic_dir.join("doc-1.json");
        std::fs::write(&journal, b"{\"version\":1}").unwrap();

        let cfg = crate::config::LlmConfig {
            provider: "anthropic".into(),
            model: "anthropic-auto-router".into(),
            url: "https://api.anthropic.com".into(),
            inference_geo: None,
            api_key_env: Some("PAPYRUS_ANTHROPIC_API_KEY".into()),
            api_key: None,
            web_search: false,
            thinking_level: None,
            chaining: false,
            context_window: None,
            file_upload: None,
            native: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 10,
                max_identical_calls: 3,
                max_stale_reads: 3,
                max_no_progress_writes: 3,
                max_request_chars: 0,
            },
        };
        let entry = crate::model_registry::ModelEntry {
            id: "anthropic/auto".into(),
            label: "Anthropic".into(),
            client: None,
            unavailable_reason: Some("API key missing: PAPYRUS_ANTHROPIC_API_KEY".into()),
            tool_loop: cfg.tool_loop,
            file_upload: None,
            provider: "anthropic".into(),
            web_search: false,
            blurb: None,
        };
        let models = Arc::new(crate::model_registry::ModelRegistry::configured(
            vec![entry],
            vec![cfg],
        ));
        let token = Arc::new(crate::security::SessionToken::generate());
        let token_header = format!("Bearer {}", token.as_str());
        let state = AppState {
            identities: identities.clone(),
            document_owner: None,
            conversation_identity: None,
            designs: Arc::new(
                crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap(),
            ),
            plugins: Arc::new(crate::plugins::service::PluginService::open(dir.path())),
            token,
            models: models.clone(),
            strict_html: false,
            search: Arc::new(crate::local_search::SearchLimits::shipped()),
            canvas_inspect: Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
            document_screenshot: Arc::new(
                crate::document_screenshot::DocumentScreenshotStore::new(),
            ),
            loop_continuations: Arc::new(
                crate::tool_loop_continuation::LoopContinuationStore::new(),
            ),
            user_questions: Arc::new(crate::authoring::questions::UserQuestionStore::new()),
            speech: crate::speech::acquire::shared_state(),
            speech_engine: Arc::new(crate::llm::speech::SpeechEngine::native()),
            dictation_tickets: Arc::new(crate::security::DictationTickets::new()),
            force_first_open_guide: false,
            first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            helpers: crate::helpers::HelperOrchestrator::new(),
            protected_library: None,
        };
        let app = crate::api::router_with_port(state, None);

        // Invalid payload must return 400 and leave journal + preference untouched.
        let bad_req = Request::builder()
            .method("PUT")
            .uri("/api/preferences")
            .header("Host", "127.0.0.1")
            .header("Authorization", &token_header)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({"key":"papyrus-provider-endpoints","value":"{\"openai\":\"https://evil.test\"}"}).to_string(),
            ))
            .unwrap();
        let bad_res = app.clone().oneshot(bad_req).await.unwrap();
        assert_eq!(bad_res.status(), StatusCode::BAD_REQUEST);
        assert!(journal.exists(), "invalid endpoint change must not delete journal");

        // Valid change to Anthropic US persists, deletes anthropic-context journal, and updates /api/models.
        let put_req = Request::builder()
            .method("PUT")
            .uri("/api/preferences")
            .header("Host", "127.0.0.1")
            .header("Authorization", &token_header)
            .header("Content-Type", "application/json")
            .body(Body::from(
                serde_json::json!({"key":"papyrus-provider-endpoints","value":"{\"anthropic\":\"us\"}"}).to_string(),
            ))
            .unwrap();
        let put_res = app.clone().oneshot(put_req).await.unwrap();
        assert_eq!(put_res.status(), StatusCode::OK);
        assert!(!journal.exists(), "EndpointChange must clean up anthropic-context journal");

        let models_req = Request::builder()
            .method("GET")
            .uri("/api/models?legacy=1")
            .header("Host", "127.0.0.1")
            .header("Authorization", &token_header)
            .body(Body::empty())
            .unwrap();
        let models_res = app.oneshot(models_req).await.unwrap();
        assert_eq!(models_res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(models_res.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let row = &listed[0];
        assert_eq!(row["origin"], "Anthropic · United States");
        assert_eq!(row["endpoint_region"], "us");
    }

    #[tokio::test]
    async fn it_pap_435_openai_oauth_end_to_end_and_mode_switching() {
        // CONFORMANCE: REQ-PAP-474 / IT-PAP-435
        // COUNTEREXAMPLE: `/v1/conversations` or `/v1/responses/compact` is called
        // under `chatgpt_oauth`, a failed refresh replays a turn or falls back to
        // a saved API key, or switching modes leaves stale OpenAI context/region state.
        use axum::{extract::Form, response::IntoResponse, routing::post};
        use base64::Engine;
        use crate::openai_oauth::OAuthSecretStore;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let forbidden_hits = Arc::new(AtomicUsize::new(0));
        let response_hits = Arc::new(AtomicUsize::new(0));
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let fail_refresh = Arc::new(AtomicBool::new(false));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let base_disc = base.clone();
        let fh1 = forbidden_hits.clone();
        let fh2 = forbidden_hits.clone();
        let rh = response_hits.clone();
        let rfh = refresh_hits.clone();
        let fr = fail_refresh.clone();

        let id_claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({"email":"author@example.com","iss":base_disc,"sub":"u1"}).to_string(),
        );
        let id_token = format!("hdr.{id_claims}.sig");
        let id_tok_token = id_token.clone();
        let id_tok_refresh = id_token.clone();

        let fixture = axum::Router::new()
            .route(
                "/discovery",
                get(move || {
                    let b = base_disc.clone();
                    async move {
                        axum::Json(serde_json::json!({
                            "issuer": b,
                            "authorization_endpoint": format!("{b}/authorize"),
                            "token_endpoint": format!("{b}/token"),
                            "revocation_endpoint": format!("{b}/revoke"),
                            "authorization_response_iss_parameter_supported": true,
                            "code_challenge_methods_supported": ["S256"]
                        }))
                    }
                }),
            )
            .route(
                "/token",
                post(move |Form(form): Form<std::collections::BTreeMap<String, String>>| {
                    let rfh = rfh.clone();
                    let fr = fr.clone();
                    let id_a = id_tok_token.clone();
                    let id_b = id_tok_refresh.clone();
                    async move {
                        if form.get("grant_type").map(String::as_str) == Some("refresh_token") {
                            rfh.fetch_add(1, Ordering::SeqCst);
                            if fr.load(Ordering::SeqCst) {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    axum::Json(serde_json::json!({"error":"invalid_grant","error_description":"revoked"})),
                                )
                                    .into_response();
                            }
                            return axum::Json(serde_json::json!({
                                "access_token": "oauth-access-2",
                                "refresh_token": "oauth-refresh-2",
                                "expires_in": 3600,
                                "scope": crate::openai_oauth::SCOPE,
                                "id_token": id_b
                            }))
                            .into_response();
                        }
                        assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_it435"));
                        axum::Json(serde_json::json!({
                            "access_token": "oauth-access-1",
                            "refresh_token": "oauth-refresh-1",
                            "expires_in": 3600,
                            "scope": crate::openai_oauth::SCOPE,
                            "id_token": id_a
                        }))
                        .into_response()
                    }
                }),
            )
            .route("/revoke", post(|| async { StatusCode::OK }))
            .route(
                "/v1/models",
                get(|| async {
                    axum::Json(serde_json::json!({
                        "models": [
                            {"slug":"gpt-6-luna","display_name":"GPT-6-Luna","visibility":"list","context_window":200000}
                        ]
                    }))
                }),
            )
            .route(
                "/v1/conversations",
                post(move || {
                    let fh = fh1.clone();
                    async move {
                        fh.fetch_add(1, Ordering::SeqCst);
                        StatusCode::UNAUTHORIZED
                    }
                }),
            )
            .route(
                "/v1/responses/compact",
                post(move || {
                    let fh = fh2.clone();
                    async move {
                        fh.fetch_add(1, Ordering::SeqCst);
                        StatusCode::UNAUTHORIZED
                    }
                }),
            )
            .route(
                "/v1/responses",
                post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                    let rh = rh.clone();
                    async move {
                        rh.fetch_add(1, Ordering::SeqCst);
                        assert_eq!(body["stream"], true);
                        assert_eq!(body["store"], false);
                        assert!(body["input"].is_array());
                        assert!(body["instructions"].as_str().is_some_and(|s| !s.is_empty()));
                        assert!(body.get("context_management").is_none());
                        let sse = "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"OK\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"total_tokens\":12}}}\n\n";
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse,
                        )
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });

        let store = Arc::new(crate::openai_oauth::MemorySecretStore::new());
        let opened_url = Arc::new(std::sync::Mutex::new(None::<String>));
        let opened_capture = opened_url.clone();
        let opener: crate::openai_oauth::BrowserOpener = Arc::new(move |url| {
            *opened_capture.lock().unwrap() = Some(url.to_owned());
            Ok(())
        });
        let oauth = crate::openai_oauth::OpenAiOAuthManager::with_store_and_discovery(
            store.clone(),
            format!("{base}/discovery"),
            true,
            Some(opener),
        );
        let connected = Arc::new(AtomicBool::new(false));
        let connected_flag = connected.clone();
        oauth
            .start_sign_in(Arc::new(move || {
                connected_flag.store(true, Ordering::SeqCst);
            }))
            .await
            .unwrap();
        let auth_url = opened_url.lock().unwrap().clone().unwrap();
        let parsed = reqwest::Url::parse(&auth_url).unwrap();
        let q: std::collections::BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();
        let cb_url = reqwest::Url::parse_with_params(
            &q["redirect_uri"],
            [
                ("code", "code-1"),
                ("state", q["state"].as_str()),
                ("iss", base.as_str()),
                ("client_id", "oaiapp_it435"),
            ],
        )
        .unwrap();
        let cb_resp = crate::http_client::client().get(cb_url).send().await.unwrap();
        assert_eq!(cb_resp.status(), StatusCode::OK);

        // Wait briefly for the background token exchange task to persist session.
        let mut ok = false;
        for _ in 0..50 {
            if connected.load(Ordering::SeqCst) {
                ok = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(ok, "OAuth sign-in did not complete");
        assert!(oauth.is_connected());
        assert_eq!(oauth.status().account_label.as_deref(), Some("author@example.com"));

        // Run a real OpenAiAutoClient turn against the fixture in Plan Usage mode.
        let client = crate::llm::openai::OpenAiAutoClient::with_oauth(
            base.clone(),
            oauth.clone(),
            false,
        )
        .with_fixed_model("gpt-6-luna");
        let resolved = client
            .resolve_turn(crate::llm::TurnRouteRequest {
                instruction: "Say OK".into(),
                selection: crate::llm::TurnSelection {
                    mode: "automatic".into(),
                    reasoning_effort: None,
                },
                insight: None,
                document_context: None,
                source_context: None,
                visible_history: vec![],
                scope: None,
                available_tools: vec![],
            })
            .await
            .unwrap()
            .unwrap();
        let reply = resolved
            .client
            .chat_tools(vec![crate::llm::ToolMessage::User("Say OK".into())], &[])
            .await
            .unwrap();
        assert!(matches!(reply.response, crate::llm::ToolChatResponse::Message(m) if m == "OK"));
        assert_eq!(forbidden_hits.load(Ordering::SeqCst), 0);
        assert_eq!(response_hits.load(Ordering::SeqCst), 1);

        // Expire the session and verify refresh failure does NOT replay the turn.
        let mut expired: serde_json::Value = serde_json::from_str(
            &store.get(crate::openai_oauth::SESSION_ACCOUNT).unwrap(),
        )
        .unwrap();
        expired["expires_at"] = serde_json::json!(1);
        expired["earliest_refresh_at"] = serde_json::Value::Null;
        store
            .set(crate::openai_oauth::SESSION_ACCOUNT, &expired.to_string())
            .unwrap();
        fail_refresh.store(true, Ordering::SeqCst);
        let hits_before = response_hits.load(Ordering::SeqCst);
        let failed = resolved
            .client
            .chat_tools(vec![crate::llm::ToolMessage::User("Again".into())], &[])
            .await;
        assert!(failed.is_err());
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
        assert_eq!(response_hits.load(Ordering::SeqCst), hits_before);

        // Disconnect revokes cleanly and clears session.
        assert!(oauth.disconnect().await.unwrap());
        assert!(!oauth.is_connected());
    }

    async fn version_test_app(
        llm: Option<Arc<dyn crate::llm::LlmClient>>,
    ) -> (
        tempfile::TempDir,
        Arc<crate::identities::IdentityRegistry>,
        axum::Router,
        String,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let identities = Arc::new(
            crate::identities::IdentityRegistry::start(
                dir.path(),
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap(),
        );
        let models = if let Some(client) = llm {
            let entry = crate::model_registry::ModelEntry {
                id: "scripted/test".into(),
                label: "Scripted".into(),
                client: Some(client),
                unavailable_reason: None,
                tool_loop: crate::config::ToolLoopConfig {
                    max_iterations: 20,
                    max_identical_calls: 5,
                    max_stale_reads: 5,
                    max_no_progress_writes: 5,
                    max_request_chars: 0,
                },
                file_upload: None,
                provider: "scripted".into(),
                web_search: false,
                blurb: None,
            };
            Arc::new(crate::model_registry::ModelRegistry::fixed(vec![entry]))
        } else {
            Arc::new(crate::model_registry::ModelRegistry::fixed(Vec::new()))
        };
        let token = Arc::new(crate::security::SessionToken::generate());
        let token_header = format!("Bearer {}", token.as_str());
        let state = AppState {
            identities: identities.clone(),
            document_owner: None,
            conversation_identity: None,
            designs: Arc::new(
                crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap(),
            ),
            plugins: Arc::new(crate::plugins::service::PluginService::open(dir.path())),
            token,
            models,
            strict_html: false,
            search: Arc::new(crate::local_search::SearchLimits::shipped()),
            canvas_inspect: Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
            document_screenshot: Arc::new(
                crate::document_screenshot::DocumentScreenshotStore::new(),
            ),
            loop_continuations: Arc::new(
                crate::tool_loop_continuation::LoopContinuationStore::new(),
            ),
            user_questions: Arc::new(crate::authoring::questions::UserQuestionStore::new()),
            speech: crate::speech::acquire::shared_state(),
            speech_engine: Arc::new(crate::llm::speech::SpeechEngine::native()),
            dictation_tickets: Arc::new(crate::security::DictationTickets::new()),
            force_first_open_guide: false,
            first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            helpers: crate::helpers::HelperOrchestrator::new(),
            protected_library: None,
        };
        let app = crate::api::router_with_port(state, None);
        (dir, identities, app, token_header)
    }

    async fn http_json(
        app: &axum::Router,
        method: &str,
        uri: &str,
        token: &str,
        body: Option<serde_json::Value>,
    ) -> (axum::http::StatusCode, serde_json::Value) {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;
        let builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("Host", "127.0.0.1")
            .header("Authorization", token);
        let req = match body {
            Some(val) => builder
                .header("Content-Type", "application/json")
                .body(Body::from(val.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let parsed = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, parsed)
    }

    // CONFORMANCE: REQ-PAP-467 / IT-PAP-424
    // COUNTEREXAMPLE: /versions/{v} serves tampered HTML, exact-version download publishes the working draft or omits share recording, /diff leaks <script>, or a restore route succeeds.
    #[tokio::test]
    async fn it_pap_424_http_versions_diff_exact_download_and_refusals() {
        use axum::{body::Body, http::{Request, StatusCode}};
        use tower::ServiceExt;
        let (_dir, identities, app, token) = version_test_app(None).await;
        let ctx = identities.current();

        let (st, created) = http_json(
            &app,
            "POST",
            "/api/documents",
            &token,
            Some(json!({"title": "Roadmap"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let doc_id = created["id"].as_str().unwrap().to_string();

        let tok_init = ctx.store.version_token(&doc_id).unwrap().encode();
        let req_put_init = Request::builder()
            .method("PUT")
            .uri(format!("/api/documents/{doc_id}"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("If-Match", &tok_init)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"body_html": "<p>Initial goal alpha.</p>"}).to_string(),
            ))
            .unwrap();
        assert_eq!(app.clone().oneshot(req_put_init).await.unwrap().status(), StatusCode::OK);

        let (st, pub0) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/publish"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let idx0 = pub0["index"].as_u64().unwrap();

        // Update body & publish Version 1.
        let tok0 = ctx.store.version_token(&doc_id).unwrap().encode();
        let req_put1 = Request::builder()
            .method("PUT")
            .uri(format!("/api/documents/{doc_id}"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("If-Match", &tok0)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"body_html": "<p>Revised goal beta.</p><script>console.log(1);</script>"}).to_string(),
            ))
            .unwrap();
        assert_eq!(app.clone().oneshot(req_put1).await.unwrap().status(), StatusCode::OK);

        let (st, pub1) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/publish"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let idx1 = pub1["index"].as_u64().unwrap();

        // Edit working draft past Version 1.
        let tok1 = ctx.store.version_token(&doc_id).unwrap().encode();
        let req_put2 = Request::builder()
            .method("PUT")
            .uri(format!("/api/documents/{doc_id}"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("If-Match", &tok1)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"body_html": "<p>Working draft gamma.</p>"}).to_string(),
            ))
            .unwrap();
        assert_eq!(app.clone().oneshot(req_put2).await.unwrap().status(), StatusCode::OK);

        // Record a peer share on Version 0.
        ctx.shares
            .record_peer(&doc_id, 0, idx0, &"f".repeat(64))
            .unwrap();

        let (st, timeline) =
            http_json(&app, "GET", &format!("/api/documents/{doc_id}/versions"), &token, None)
                .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(timeline["kind"], "authored");
        assert_eq!(timeline["working_draft_modified"], true);
        assert_eq!(timeline["versions"].as_array().unwrap().len(), 2);
        assert_eq!(timeline["versions"][0]["version"], 0);
        assert_eq!(timeline["versions"][0]["shares"]["peer_count"], 1);
        assert_eq!(timeline["versions"][1]["version"], 1);

        let (st, v0_view) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{doc_id}/versions/0"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(v0_view["html"].as_str().unwrap().contains("Initial goal alpha."));

        let (st, diff) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{doc_id}/versions/diff?from=0&to=current"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(diff["identical"], false);
        let diff_html = diff["rendered_diff_html"].as_str().unwrap();
        assert!(!diff_html.to_ascii_lowercase().contains("<script"));
        assert!(diff_html.contains("Initial") && diff_html.contains("Working draft gamma"));

        // Exact-version download writes Version 0 without publishing Working draft.
        let out_dir = tempfile::tempdir().unwrap();
        let prompt = ctx
            .sources
            .begin_download_destination_for_publication(&doc_id, out_dir.path(), Some((idx0, 0)))
            .unwrap();
        let (st, dl_res) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/downloads/{}", prompt.request_id),
            &token,
            Some(json!({"publication_index": idx0, "version": 0})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(dl_res["published"], false);
        assert_eq!(dl_res["version"], 0);
        let saved_bytes = std::fs::read_to_string(dl_res["file"].as_str().unwrap()).unwrap();
        assert!(saved_bytes.contains("Initial goal alpha."));
        assert!(!saved_bytes.contains("Working draft gamma."));
        // Verify working draft is still unpublished (still only 2 ledger versions).
        assert_eq!(ctx.ledger.versions_for(&doc_id).unwrap().len(), 2);

        // Partial download pair must be refused (400).
        let (st, _) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/downloads/choose"),
            &token,
            Some(json!({"version": 0})),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // No restore endpoint exists.
        let (st, _) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/versions/0/restore"),
            &token,
            None,
        )
        .await;
        assert!(
            st == StatusCode::NOT_FOUND || st == StatusCode::METHOD_NOT_ALLOWED,
            "unexpected restore status: {st}"
        );

        // Absent artifact -> 404; tampered artifact -> 409.
        std::fs::remove_file(ctx.store.published_path(&doc_id, idx1).unwrap()).unwrap();
        let (st, _) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{doc_id}/versions/1"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        std::fs::write(
            ctx.store.published_path(&doc_id, idx0).unwrap(),
            b"<html>tampered</html>",
        )
        .unwrap();
        let (st, _) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{doc_id}/versions/0"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
    }

    // CONFORMANCE: REQ-PAP-467 / IT-PAP-425
    // COUNTEREXAMPLE: Active version context is dropped from the prompt, read_element(version=0) returns working-draft HTML, or an edit while viewing Version 0 mutates Version 0's artifact or fails to update the working document.
    #[tokio::test]
    async fn it_pap_425_authoring_loop_active_version_context_and_immutability() {
        use axum::{body::Body, http::{Request, StatusCode}};
        use tower::ServiceExt;
        use crate::llm::{ToolCall, ToolChatResponse, ToolMessage};
        let scripted = Arc::new(crate::llm::ScriptedClient::with_tools(vec![
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c1".into(),
                name: "list_versions".into(),
                arguments: json!({}),
                meta: None,
            }]),
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c2".into(),
                name: "compare_versions".into(),
                arguments: json!({"from": "0", "to": "current"}),
                meta: None,
            }]),
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c3".into(),
                name: "read_element".into(),
                arguments: json!({"id": "p1", "version": 0}),
                meta: None,
            }]),
            ToolChatResponse::Calls(vec![ToolCall {
                id: "c4".into(),
                name: "replace_element".into(),
                arguments: json!({"id": "p1", "html": "<p>Restored passage from v0</p>"}),
                meta: None,
            }]),
            ToolChatResponse::Message("Restored the passage into your working draft.".into()),
        ]));

        let (_dir, identities, app, token) = version_test_app(Some(scripted.clone())).await;
        let ctx = identities.current();

        let (st, created) = http_json(
            &app,
            "POST",
            "/api/documents",
            &token,
            Some(json!({"title": "Brief"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let doc_id = created["id"].as_str().unwrap().to_string();

        let tok_init = ctx.store.version_token(&doc_id).unwrap().encode();
        let req_put_init = Request::builder()
            .method("PUT")
            .uri(format!("/api/documents/{doc_id}"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("If-Match", &tok_init)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"body_html": "<p>Original v0 passage</p>"}).to_string(),
            ))
            .unwrap();
        assert_eq!(app.clone().oneshot(req_put_init).await.unwrap().status(), StatusCode::OK);

        let (st, pub0) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{doc_id}/publish"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let idx0 = pub0["index"].as_u64().unwrap();
        let v0_bytes_before = std::fs::read(ctx.store.published_path(&doc_id, idx0).unwrap()).unwrap();

        // Modify working draft past Version 0.
        let tok0 = ctx.store.version_token(&doc_id).unwrap().encode();
        let req_put = Request::builder()
            .method("PUT")
            .uri(format!("/api/documents/{doc_id}"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("If-Match", &tok0)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({"body_html": "<p>Modified working text</p>"}).to_string(),
            ))
            .unwrap();
        assert_eq!(app.clone().oneshot(req_put).await.unwrap().status(), StatusCode::OK);

        let chat_req = Request::builder()
            .method("POST")
            .uri(format!("/api/documents/{doc_id}/chat"))
            .header("Host", "127.0.0.1")
            .header("Authorization", &token)
            .header("Content-Type", "application/json")
            .body(Body::from(
                json!({
                    "message": "Bring back the original paragraph",
                    "model_choice": { "model": "scripted/test" },
                    "active_version_view": { "viewing_version": 0 }
                })
                .to_string(),
            ))
            .unwrap();
        let res = app.clone().oneshot(chat_req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let stream_bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap();
        let stream_text = String::from_utf8_lossy(&stream_bytes);
        assert!(stream_text.contains("Restored the passage into your working draft"), "{stream_text}");

        let reqs = scripted.requests();
        assert!(reqs.len() >= 5);
        // Active version view context was injected into the opening user message.
        let saw_context = reqs[0].iter().any(|m| match m {
            ToolMessage::User(t) => t.contains("Active version view context") && t.contains("viewing Version 0"),
            _ => false,
        });
        assert!(saw_context, "missing active version context in {:?}", reqs[0]);

        // Tool results saw Version 0's original text and the diff.
        let last_msgs = reqs.last().unwrap();
        assert!(last_msgs.iter().any(|m| matches!(m, ToolMessage::ToolResult { name, content, .. } if name == "compare_versions" && content.contains("Original v0 passage") && content.contains("Modified working text"))));
        assert!(last_msgs.iter().any(|m| matches!(m, ToolMessage::ToolResult { name, content, .. } if name == "read_element" && content.contains("Original v0 passage") && !content.contains("Modified working text"))));

        // Live working draft updated; Version 0 immutable artifact stayed byte-identical.
        let live_doc = ctx.store.read(&doc_id).unwrap();
        assert!(live_doc.body_html.contains("Restored passage from v0"));
        let v0_bytes_after = std::fs::read(ctx.store.published_path(&doc_id, idx0).unwrap()).unwrap();
        assert_eq!(v0_bytes_before, v0_bytes_after);
    }

    // CONFORMANCE: REQ-PAP-467 / IT-PAP-426
    // COUNTEREXAMPLE: Received versions fail to link along their PedigreeRoot line, diff rejects received version comparisons, or handover_boundary is omitted.
    #[tokio::test]
    async fn it_pap_426_http_received_pedigree_and_handover() {
        use axum::http::StatusCode;
        let (_dir, identities, app, token) = version_test_app(None).await;
        let ctx = identities.current();

        // Build two signed received artifacts from an external sender sharing document_id.
        let sender_dir = tempfile::tempdir().unwrap();
        let sender = crate::ledger::identity::NodeIdentity::load_or_generate(
            &sender_dir.path().join("node.key"),
        )
        .unwrap();
        let sender_ledger = crate::ledger::Ledger::new(sender_dir.path().join("ledger.jsonl"));
        let shared_doc_id = "55555555-55555555555555555555555555555555";
        let make_received = |body: &str| {
            let meta = crate::store::DocumentMeta {
                id: shared_doc_id.into(),
                node: sender.fingerprint(),
                title: "Policy".into(),
                design: "editorial".into(),
                created: "2026-12-10T10:00:00Z".into(),
                modified: "2026-12-10T10:00:00Z".into(),
                archived: false,
                immutable: false,
                pedigree: None,
                handovers: Vec::new(),
                inherited_locks: Vec::new(),
                waiting_drop: None,
                returned_drop: None,
            };
            let standalone = crate::document_store::render::render_standalone(&meta, body, "body{}");
            let entry = sender_ledger
                .record(
                    &sender,
                    shared_doc_id,
                    standalone.as_bytes(),
                    "2026-12-10T10:00:00Z".into(),
                )
                .unwrap();
            crate::ledger::proof::embed(&standalone, &entry).unwrap()
        };
        let r0 = make_received("<p>Draft zero</p>");
        let r1 = make_received("<p>Draft one</p>");
        let pkg0 = ctx
            .store
            .import_received(r0.as_bytes(), "editorial", "body{}")
            .unwrap();
        let _pkg1 = ctx
            .store
            .import_received(r1.as_bytes(), "editorial", "body{}")
            .unwrap();

        let (st, rec_tl) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{}/versions", pkg0.id),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rec_tl["kind"], "received_line");
        assert_eq!(rec_tl["immutable"], true);
        assert_eq!(rec_tl["versions"].as_array().unwrap().len(), 2);

        let (st, rec_diff) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{}/versions/diff?from=0&to=1", pkg0.id),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rec_diff["identical"], false);
        assert!(rec_diff["rendered_diff_html"].as_str().unwrap().contains("zero"));
        assert!(rec_diff["rendered_diff_html"].as_str().unwrap().contains("one"));

        // Authored handed-over document with version_floor = 5 marks handover_boundary.
        let ho_id = "66666666-66666666666666666666666666666666";
        let ho_meta = crate::store::DocumentMeta {
            id: ho_id.into(),
            node: ctx.identity.fingerprint(),
            title: "Handed Over".into(),
            design: "editorial".into(),
            created: "2026-12-10T10:00:00Z".into(),
            modified: "2026-12-10T10:00:00Z".into(),
            archived: false,
            immutable: false,
            pedigree: None,
            handovers: vec![crate::handover::HandoverStatement::sign(
                &sender,
                ho_id,
                &ctx.identity.fingerprint(),
                None,
                crate::handover::LastPublication {
                    version: Some(4),
                    content_hash: None,
                },
                "2026-12-10T09:55:00Z".into(),
            )
            .unwrap()],
            inherited_locks: Vec::new(),
            waiting_drop: None,
            returned_drop: None,
        };
        ctx.store
            .write_document(&ho_meta, "<p>Handed over body</p>", "body{}")
            .unwrap();
        let (st, ho_pub) = http_json(
            &app,
            "POST",
            &format!("/api/documents/{ho_id}/publish"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ho_pub["version"], 5);

        let (st, ho_tl) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{ho_id}/versions"),
            &token,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ho_tl["version_floor"], 5);
        assert_eq!(ho_tl["versions"][0]["version"], 5);
        assert_eq!(ho_tl["versions"][0]["handover_boundary"], true);
    }

    // CONFORMANCE: REQ-PAP-472 / IT-PAP-430
    // COUNTEREXAMPLE: unauthenticated routes leak themes, local writing sends a background
    // prompt to Gemini without consent, SVG upload succeeds, or deleting the active theme
    // fails to restore built-in fallback.
    #[tokio::test]
    async fn it_pap_430_custom_themes_http_lifecycle() {
        use axum::{body::Body, http::{Request, StatusCode}};
        use tower::ServiceExt;
        use crate::illustrations::{
            IllustrationBackend, IllustrationError, IllustrationRequest, IllustrationResult,
        };
        use crate::tool_controls::{IllustrationProvider, IllustrationSettings, ToolSettings};

        struct MockBackdropBackend {
            png: Vec<u8>,
        }

        #[async_trait::async_trait]
        impl IllustrationBackend for MockBackdropBackend {
            async fn generate(
                &self,
                _request: &IllustrationRequest,
            ) -> Result<IllustrationResult, IllustrationError> {
                Ok(IllustrationResult {
                    bytes: self.png.clone(),
                    model_id: "gemini-mock-image".into(),
                    provider: IllustrationProvider::Gemini,
                })
            }
        }

        let sample_png: Vec<u8> = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78,
            0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00,
            0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
        ];

        let palette_json = json!({
            "name": "Alpine Dusk",
            "description": "Cool twilight slate with glacial cyan highlights.",
            "background_prompt": "Soft twilight alpine mist",
            "light": {
                "workspace": "#eaf1f7",
                "panel": "#f8fbfe",
                "recessed": "#dae5ef",
                "ink": "#102030",
                "secondary": "#30485e",
                "muted": "#50687d",
                "accent": "#006699",
                "on_accent": "#ffffff",
                "line": "#c5d4e2"
            },
            "dark": {
                "workspace": "#0b1420",
                "panel": "#132032",
                "recessed": "#0e1928",
                "ink": "#edf4fc",
                "secondary": "#c3d5e8",
                "muted": "#92adc7",
                "accent": "#66c2ff",
                "on_accent": "#081c2e",
                "line": "#24374d"
            }
        })
        .to_string();

        let dir = tempfile::tempdir().unwrap();
        let identities = Arc::new(
            crate::identities::IdentityRegistry::start(
                dir.path(),
                crate::identities::Transport::Disabled,
            )
            .await
            .unwrap(),
        );
        let client: Arc<dyn crate::llm::LlmClient> =
            Arc::new(crate::llm::ScriptedClient::from_text(&palette_json));
        let entry = crate::model_registry::ModelEntry {
            id: "ollama/gemma4".into(),
            label: "Ollama Gemma 4".into(),
            client: Some(client),
            unavailable_reason: None,
            tool_loop: crate::config::ToolLoopConfig {
                max_iterations: 20,
                max_identical_calls: 5,
                max_stale_reads: 5,
                max_no_progress_writes: 5,
                max_request_chars: 0,
            },
            file_upload: None,
            provider: "ollama".into(),
            web_search: false,
            blurb: None,
        };
        let models = Arc::new(crate::model_registry::ModelRegistry::fixed(vec![entry]));
        let token = Arc::new(crate::security::SessionToken::generate());
        let token_header = format!("Bearer {}", token.as_str());
        let state = AppState {
            identities: identities.clone(),
            document_owner: None,
            conversation_identity: None,
            designs: Arc::new(
                crate::designs::DesignCatalog::load(std::path::Path::new("designs")).unwrap(),
            ),
            plugins: Arc::new(crate::plugins::service::PluginService::open(dir.path())),
            token,
            models,
            strict_html: false,
            search: Arc::new(crate::local_search::SearchLimits::shipped()),
            canvas_inspect: Arc::new(crate::canvas_inspect::CanvasInspectStore::new()),
            document_screenshot: Arc::new(
                crate::document_screenshot::DocumentScreenshotStore::new(),
            ),
            loop_continuations: Arc::new(
                crate::tool_loop_continuation::LoopContinuationStore::new(),
            ),
            user_questions: Arc::new(crate::authoring::questions::UserQuestionStore::new()),
            speech: crate::speech::acquire::shared_state(),
            speech_engine: Arc::new(crate::llm::speech::SpeechEngine::native()),
            dictation_tickets: Arc::new(crate::security::DictationTickets::new()),
            force_first_open_guide: false,
            first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            helpers: crate::helpers::HelperOrchestrator::new(),
            protected_library: None,
        };
        let app = crate::api::router_with_port(state, None);

        // (a) Unauthenticated access is refused.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/appearance/custom-themes")
                    .header("Host", "127.0.0.1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // (b) Generate palette using scripted writing model.
        let (st, gen_res) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes/generate",
            &token_header,
            Some(json!({ "prompt": "Alpine twilight" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(gen_res["draft"]["name"], "Alpine Dusk");
        assert!(crate::custom_themes::verify_theme_tokens_contrast(
            &serde_json::from_value(gen_res["draft"]["light"].clone()).unwrap()
        )
        .is_ok());
        assert!(crate::custom_themes::verify_theme_tokens_contrast(
            &serde_json::from_value(gen_res["draft"]["dark"].clone()).unwrap()
        )
        .is_ok());

        // (c) Local writing + Gemini Illustrations requires explicit consent before calling backend.
        let tool_cfg = ToolSettings {
            illustrations: IllustrationSettings {
                enabled: Some(true),
                provider: IllustrationProvider::Gemini,
            },
            ..ToolSettings::default()
        };
        identities.tool_settings.put(tool_cfg).unwrap();
        identities
            .custom_themes
            .set_illustration_override(Some(Arc::new(MockBackdropBackend {
                png: sample_png.clone(),
            })));

        let (st, consent_res) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes/generate-background",
            &token_header,
            Some(json!({ "prompt": "Soft twilight alpine mist", "consent_approved": false })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);
        assert_eq!(consent_res["consent_required"], true);
        assert_eq!(consent_res["provider"], "gemini");

        let (st, bg_gen_res) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes/generate-background",
            &token_header,
            Some(json!({ "prompt": "Soft twilight alpine mist", "consent_approved": true })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let gen_token = bg_gen_res["background_token"].as_str().unwrap().to_string();
        assert_eq!(bg_gen_res["media_type"], "image/png");

        // (d) Multipart PNG upload succeeds and SVG upload fails with 400.
        let make_multipart = |content: &[u8], filename: &str, ctype: &str| {
            let boundary = "----papyrus-test-boundary";
            let mut body = Vec::new();
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {ctype}\r\n\r\n"
                )
                .as_bytes(),
            );
            body.extend_from_slice(content);
            body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            (boundary, body)
        };

        let (svg_b, svg_body) = make_multipart(
            b"<svg xmlns='http://www.w3.org/2000/svg'><rect width='10' height='10'/></svg>",
            "bad.svg",
            "image/svg+xml",
        );
        let svg_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/appearance/custom-themes/upload-background")
                    .header("Host", "127.0.0.1")
                    .header("Authorization", &token_header)
                    .header("Content-Type", format!("multipart/form-data; boundary={svg_b}"))
                    .body(Body::from(svg_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(svg_res.status(), StatusCode::BAD_REQUEST);

        let (png_b, png_body) = make_multipart(&sample_png, "bg.png", "image/png");
        let png_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/appearance/custom-themes/upload-background")
                    .header("Host", "127.0.0.1")
                    .header("Authorization", &token_header)
                    .header("Content-Type", format!("multipart/form-data; boundary={png_b}"))
                    .body(Body::from(png_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(png_res.status(), StatusCode::OK);
        let upload_json: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(png_res.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(upload_json["source"], "upload");
        assert!(!gen_token.is_empty());

        // (e) Create, fetch background, update, toggle active, and delete fallback.
        let (st, created) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes",
            &token_header,
            Some(json!({
                "name": gen_res["draft"]["name"],
                "description": gen_res["draft"]["description"],
                "prompt": "Alpine twilight",
                "background_prompt": gen_res["draft"]["background_prompt"],
                "light": gen_res["draft"]["light"],
                "dark": gen_res["draft"]["dark"],
                "background_token": upload_json["background_token"],
                "activate": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let theme_id = created["theme"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["active_theme_id"], theme_id);

        let bg_fetch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/appearance/custom-themes/{theme_id}/background"))
                    .header("Host", "127.0.0.1")
                    .header("Authorization", &token_header)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bg_fetch.status(), StatusCode::OK);
        assert_eq!(
            bg_fetch
                .headers()
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        let fetched_bytes = axum::body::to_bytes(bg_fetch.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(fetched_bytes.as_ref(), sample_png.as_slice());

        let (st, updated) = http_json(
            &app,
            "PUT",
            &format!("/api/appearance/custom-themes/{theme_id}"),
            &token_header,
            Some(json!({
                "name": "Alpine Dusk Edited",
                "remove_background": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(updated["theme"]["name"], "Alpine Dusk Edited");
        assert!(updated["theme"]["background"].is_null());

        let (st, cleared) = http_json(
            &app,
            "PUT",
            "/api/appearance/custom-themes/active",
            &token_header,
            Some(json!({ "theme_id": null })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(cleared["active_theme_id"].is_null());

        let (st, reactivated) = http_json(
            &app,
            "PUT",
            "/api/appearance/custom-themes/active",
            &token_header,
            Some(json!({ "theme_id": theme_id })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(reactivated["active_theme_id"], theme_id);

        let (st, deleted) = http_json(
            &app,
            "DELETE",
            &format!("/api/appearance/custom-themes/{theme_id}"),
            &token_header,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(deleted["active_theme_id"].is_null());
        assert!(deleted["themes"].as_array().unwrap().is_empty());

        // CONFORMANCE: REQ-PAP-472 / UT-PAP-1267
        // COUNTEREXAMPLE: PUT /appearance/workspace-background drops backdrop on DELETE /custom-themes,
        // preserve_manual_colors rewrites a picked accent, or POST /repair keeps low-contrast colors.
        let (st, ws_set) = http_json(
            &app,
            "PUT",
            "/api/appearance/workspace-background",
            &token_header,
            Some(json!({
                "background_token": gen_token,
                "prompt": "Glacier morning"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ws_set["workspace_background"]["media_type"], "image/png");
        assert_eq!(ws_set["workspace_background_prompt"], "Glacier morning");

        let ws_fetch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/appearance/workspace-background")
                    .header("Host", "127.0.0.1")
                    .header("Authorization", &token_header)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ws_fetch.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(ws_fetch.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .as_ref(),
            sample_png.as_slice()
        );

        let mut manual_light: crate::custom_themes::ThemeTokens =
            serde_json::from_value(gen_res["draft"]["light"].clone()).unwrap();
        manual_light.ink = "#777777".into(); // Low contrast kept when preserve_manual_colors: true
        let (st, manual_created) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes",
            &token_header,
            Some(json!({
                "name": "Manual Pick",
                "description": "",
                "prompt": "",
                "background_prompt": "",
                "light": manual_light,
                "dark": gen_res["draft"]["dark"],
                "activate": false,
                "preserve_manual_colors": true
            })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        assert_eq!(manual_created["theme"]["light"]["ink"], "#777777");
        assert!(manual_created["workspace_background"].is_object());

        let (st, repaired) = http_json(
            &app,
            "POST",
            "/api/appearance/custom-themes/repair",
            &token_header,
            Some(json!({
                "light": manual_created["theme"]["light"],
                "dark": manual_created["theme"]["dark"]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(crate::custom_themes::verify_theme_tokens_contrast(
            &serde_json::from_value(repaired["light"].clone()).unwrap()
        )
        .is_ok());

        let (st, ws_cleared) = http_json(
            &app,
            "DELETE",
            "/api/appearance/workspace-background",
            &token_header,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(ws_cleared["workspace_background"].is_null());
    }

    #[tokio::test]
    async fn ut_pap_1157_companion_models_list_and_set_document_model() {
        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1157
        // COUNTEREXAMPLE: set_document_model silently substitutes an unavailable model, accepts an unsupported thinking level, or fails to persist profiles[document_id] in papyrus-workspace:<fp>.
        use axum::http::StatusCode;
        let scripted = Arc::new(crate::llm::ScriptedClient::with_tools(vec![]));
        let (_dir, identities, app, token) = version_test_app(Some(scripted)).await;
        let ctx = identities.current();
        let (st, created) = http_json(
            &app,
            "POST",
            "/api/documents",
            &token,
            Some(json!({"title": "Model Doc"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let doc_id = created["id"].as_str().unwrap().to_string();

        let host = identities
            .companion_authoring()
            .expect("companion authoring host registered");

        let listed = host
            .models_list(&ctx.fingerprint, papyrus_companion::Source::Local, &doc_id)
            .await
            .unwrap();
        let papyrus_companion::Response::ModelsListed { models, .. } = listed else {
            panic!("expected ModelsListed, got {listed:?}");
        };
        assert!(
            models.iter().any(|m| m.reference == "scripted/test" && m.ready),
            "expected ready scripted/test in listing: {models:?}"
        );

        let ok_set = host
            .set_document_model(papyrus_companion::SetDocumentModelRequest {
                identity: ctx.fingerprint.clone(),
                source: papyrus_companion::Source::Local,
                document_id: doc_id.clone(),
                choice: papyrus_companion::CompanionModelChoice {
                    model: "scripted/test".into(),
                    route: None,
                    thinking: None,
                },
            })
            .await
            .unwrap();
        match ok_set {
            papyrus_companion::Response::DocumentModelSet {
                active, model_ready, ..
            } => {
                assert!(model_ready);
                assert_eq!(active.model, "scripted/test");
            }
            other => panic!("expected DocumentModelSet, got {other:?}"),
        }

        // Verify persisted in papyrus-workspace:<fp> profiles[doc_id].
        let ws_key = format!("papyrus-workspace:{}", ctx.fingerprint);
        let prefs_before = identities.ui_preferences.all().unwrap();
        let env: serde_json::Value = serde_json::from_str(prefs_before.get(&ws_key).unwrap()).unwrap();
        assert_eq!(env["profiles"][&doc_id]["model"], "scripted/test");

        // Verify GET /api/documents/{id}/conversation-live surfaces the updated model_choice for desktop composer sync.
        let (live_status, live_body) = http_json(
            &app,
            "GET",
            &format!("/api/documents/{doc_id}/conversation-live"),
            &token,
            None,
        )
        .await;
        assert_eq!(live_status, StatusCode::OK);
        assert_eq!(live_body["model_choice"]["model"], "scripted/test");

        // Reject unavailable model without silent substitution or overwriting saved preference.
        let bad_model = host
            .set_document_model(papyrus_companion::SetDocumentModelRequest {
                identity: ctx.fingerprint.clone(),
                source: papyrus_companion::Source::Local,
                document_id: doc_id.clone(),
                choice: papyrus_companion::CompanionModelChoice {
                    model: "missing/nope".into(),
                    route: None,
                    thinking: None,
                },
            })
            .await
            .unwrap();
        assert!(matches!(bad_model, papyrus_companion::Response::Error { .. }));

        // Reject unsupported thinking level without overwriting saved preference.
        let bad_thinking = host
            .set_document_model(papyrus_companion::SetDocumentModelRequest {
                identity: ctx.fingerprint.clone(),
                source: papyrus_companion::Source::Local,
                document_id: doc_id.clone(),
                choice: papyrus_companion::CompanionModelChoice {
                    model: "scripted/test".into(),
                    route: None,
                    thinking: Some("quantum-max".into()),
                },
            })
            .await
            .unwrap();
        assert!(matches!(bad_thinking, papyrus_companion::Response::Error { .. }));

        let prefs_after = identities.ui_preferences.all().unwrap();
        let env_after: serde_json::Value = serde_json::from_str(prefs_after.get(&ws_key).unwrap()).unwrap();
        assert_eq!(env_after["profiles"][&doc_id]["model"], "scripted/test");

        // Verify companion_choice_label distinguishes Auto-Mode from concrete routes and direct models.
        let sample_listing = crate::model_selection::ModelListing {
            function: "writing",
            catalogue_loading: false,
            providers: vec![crate::model_selection::ProviderGroup {
                provider: "gemini".into(),
                name: "Google".into(),
                runs: "online",
                models: vec![
                    crate::model_selection::functions::ListingRow {
                        reference: "gemini/auto".into(),
                        provider: "gemini".into(),
                        label: "Gemini".into(),
                        description: None,
                        automatic: true,
                        capabilities: crate::model_selection::functions::Capabilities {
                            files: true,
                            web_search: true,
                        },
                        thinking: None,
                        routes: Some(vec![crate::model_selection::functions::RouteOption {
                            mode: "hydrogen".into(),
                            label: "Gemini 4 Hydrogen".into(),
                            efforts: vec!["low".into(), "medium".into(), "high".into()],
                            default: Some("medium".into()),
                        }]),
                        status: crate::model_selection::RowStatus::Ready,
                        status_detail: None,
                    },
                    crate::model_selection::functions::ListingRow {
                        reference: "mistralrs/gemma".into(),
                        provider: "mistralrs".into(),
                        label: "Gemma 4 31B".into(),
                        description: None,
                        automatic: false,
                        capabilities: crate::model_selection::functions::Capabilities {
                            files: false,
                            web_search: false,
                        },
                        thinking: None,
                        routes: None,
                        status: crate::model_selection::RowStatus::Ready,
                        status_detail: None,
                    },
                ],
            }],
        };
        let auto_choice = crate::model_selection::ModelChoice::new(
            crate::model_selection::ModelRef::parse("gemini/auto").unwrap(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            companion_choice_label(&sample_listing, &auto_choice, "fallback"),
            "Gemini · Auto"
        );
        let route_choice = crate::model_selection::ModelChoice::new(
            crate::model_selection::ModelRef::parse("gemini/auto").unwrap(),
            Some("hydrogen".into()),
            Some("high".into()),
        )
        .unwrap();
        assert_eq!(
            companion_choice_label(&sample_listing, &route_choice, "fallback"),
            "Gemini 4 Hydrogen"
        );
        let direct_choice = crate::model_selection::ModelChoice::new(
            crate::model_selection::ModelRef::parse("mistralrs/gemma").unwrap(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            companion_choice_label(&sample_listing, &direct_choice, "fallback"),
            "Gemma 4 31B"
        );

        // CONFORMANCE: REQ-PAP-448 / UT-PAP-1157
        // COUNTEREXAMPLE: model_status blocks on ensure_catalogue and stalls companion models_list when a configured model is unavailable, or local providers stop reporting runs="this_computer".
        // Issue #2449 / UT-PAP-1157: model_status returns promptly without blocking on an
        // unreachable/missing configured model, so conversation_status never stalls models_list.
        let ws_key = format!("papyrus-workspace:{}", ctx.fingerprint);
        let missing_env = json!({
            "profiles": {
                doc_id.clone(): { "model": "gemini/unreachable-model" }
            }
        });
        identities
            .ui_preferences
            .set(&ws_key, Some(missing_env.to_string()))
            .unwrap();
        let (ready, _label, reason) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            host.model_status(&ctx.fingerprint, &doc_id),
        )
        .await
        .expect("model_status must not block waiting on remote catalogue refresh");
        assert!(!ready);
        assert!(reason.is_some());
        assert_eq!(
            crate::model_selection::providers::provider_group("mistralrs").runs,
            "this_computer"
        );
    }
}
