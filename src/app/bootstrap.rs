//! Application-bundle and installed-configuration bootstrap.

use anyhow::Context;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use papyrus::api::{self, AppState};
use papyrus::config::Config;
use papyrus::designs::DesignCatalog;
use papyrus::security::SessionToken;

use super::state::*;

/// DET-PAP-107: `run` owns graceful application/server shutdown. Runtime
/// destruction is separately bounded so a detached blocking model/native task
/// cannot leave the process and data-directory lock alive after `run` returns.
const RUNTIME_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
}

pub(crate) fn shutdown_runtime(runtime: tokio::runtime::Runtime) {
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
}

pub(crate) fn run_main() {
    papyrus_companion::transport::install_default_crypto_provider();
    // REQ-PAP-164/165 / DET-PAP-152: no bundle, provider, document or peer
    // bootstrap in the child; the parent supplies its private initialization.
    if std::env::args().nth(1).as_deref() == Some("--speech-worker") {
        // Issue #1356: every thread of the worker runs at the user-interactive class.
        let code = match papyrus::llm::speech_worker::build_runtime() {
            Ok(runtime) => {
                let result = runtime.block_on(papyrus::llm::speech_worker::run_child());
                shutdown_runtime(runtime);
                if result.is_ok() {
                    0
                } else {
                    1
                }
            }
            Err(_) => 1,
        };
        std::process::exit(code);
    }
    let launched_as_app = running_from_app_bundle();
    let runtime = match build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            let error = anyhow::Error::new(error).context("cannot start the async runtime");
            eprintln!("Error: {error:#}");
            if launched_as_app {
                report_app_startup_error(&error);
            }
            std::process::exit(1);
        }
    };
    let result = runtime.block_on(run());
    shutdown_runtime(runtime);
    if let Err(error) = result {
        eprintln!("Error: {error:#}");
        if launched_as_app {
            report_app_startup_error(&error);
        }
        std::process::exit(1);
    }
    // Issue #1309 / DET-PAP-364: the host relaunches a server that ends with
    // the library-change status, and startup carries out the recorded request.
    if papyrus::protected_library::library_change_exit_requested() {
        std::process::exit(papyrus::protected_library::LIBRARY_CHANGE_EXIT_STATUS);
    }
}

/// REQ-PAP-040/064: a missing cloud secret is model availability, never a
/// process-startup error. Primary and alternative entries share this single
/// construction boundary so adding a provider cannot bypass the rule.
pub(crate) fn model_entry(
    id: &str,
    label: &str,
    blurb: Option<&str>,
    config: &papyrus::config::LlmConfig,
) -> anyhow::Result<papyrus::api::ModelEntry> {
    model_entry_for_host(
        id,
        label,
        blurb,
        config,
        cfg!(all(target_os = "macos", target_arch = "aarch64")),
    )
}

/// REQ-PAP-341 / UT-PAP-615: host eligibility changes availability, never routing.
pub(crate) fn model_entry_for_host(
    id: &str,
    label: &str,
    blurb: Option<&str>,
    config: &papyrus::config::LlmConfig,
    prism_supported: bool,
) -> anyhow::Result<papyrus::api::ModelEntry> {
    model_entry_for_platform(
        id,
        label,
        blurb,
        config,
        prism_supported,
        papyrus::platform::local_models_supported(),
    )
}

/// REQ-PAP-255 / DET-PAP-239: where local models are absent (stage 1 of
/// Windows) a local-provider entry stays listed but unavailable, with no
/// client, so no download or helper ever starts for it.
pub(crate) fn model_entry_for_platform(
    id: &str,
    label: &str,
    blurb: Option<&str>,
    config: &papyrus::config::LlmConfig,
    prism_supported: bool,
    local_models_supported: bool,
) -> anyhow::Result<papyrus::api::ModelEntry> {
    let local_entry = papyrus::config::serving_origin_for(
        &config.provider,
        papyrus::native_engine::NativeEngineKind::LlamaCpp,
    )
    .is_some_and(|origin| origin.local);
    let missing_key =
        papyrus::config::requires_api_key(&config.provider) && config.api_key.is_none();
    let gguf_only_needs_newer_engine = config.provider == "mistralrs"
        && papyrus::native_engine::selected()
            == papyrus::native_engine::NativeEngineKind::MistralRs
        && papyrus::llm::gguf_pin::GgufPin::gguf_only(&config.model);
    let mut unavailable_reason =
        if matches!(config.model.as_str(), "gemini-catalogue" | "xai-catalogue") {
            Some("Provider catalogue declaration; choose a discovered model.".into())
        } else if local_entry && !local_models_supported {
            Some(papyrus::platform::LOCAL_MODELS_UNAVAILABLE.into())
        } else if config.provider == "prism" && !prism_supported {
            Some("Bonsai 2 currently requires an Apple Silicon Mac.".into())
        } else if gguf_only_needs_newer_engine {
            Some("This model works with the newer local writing engine.".into())
        } else {
            missing_key.then(|| {
                format!(
                    "API key missing: {}",
                    config
                        .api_key_env
                        .as_deref()
                        .expect("cloud key name validated")
                )
            })
        };
    let client = if unavailable_reason.is_some() {
        None
    } else {
        match papyrus::llm::client_from_config(config) {
            Ok(client) => Some(client),
            // REQ-PAP-354 / UT-PAP-127: a valid retained declaration is
            // unavailable at runtime, not a fatal configuration error.
            Err(error)
                if config.provider == "gemini"
                    && config.model != "gemini-auto-router"
                    && error == papyrus::config::GEMINI_AUTHORING_MINIMUM_ERROR =>
            {
                unavailable_reason = Some(error);
                None
            }
            Err(error) => return Err(anyhow::anyhow!(error)),
        }
    };
    Ok(papyrus::api::ModelEntry {
        id: id.to_string(),
        label: label.to_string(),
        client,
        unavailable_reason,
        tool_loop: config.tool_loop,
        file_upload: config.file_upload.clone(),
        provider: config.provider.clone(),
        web_search: config.web_search,
        blurb: blurb.map(str::to_string),
    })
}

pub(crate) async fn run() -> anyhow::Result<()> {
    let bundled_designs = prepare_app_bundle()?;
    let launched_as_app = bundled_designs.is_some();
    // DET-PAP-108 / REQ-PAP-059: `--open-browser` is the only path that
    // invokes `/usr/bin/open` (a non-app developer launch). A packaged app
    // launch never opens the default browser; the AppKit host presents the
    // WKWebView editor.
    let open_browser_flag = std::env::args().skip(1).any(|arg| arg == "--open-browser");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    papyrus::secrets::initialize_automation(&arguments);
    // REQ-PAP-370 / DET-PAP-369: a bad PAPYRUS_STORE_URL stops startup with a plain reason.
    papyrus::store_client::store_base().map_err(anyhow::Error::msg)?;
    papyrus::native_engine::install(
        papyrus::native_engine::resolve(
            &arguments,
            std::env::var("PAPYRUS_NATIVE_ENGINE").ok().as_deref(),
        )
        .map_err(|error| anyhow::anyhow!("{error}"))?,
    );
    let force_first_open_guide = papyrus::identities::first_open::resolve_force(
        &arguments,
        std::env::var("PAPYRUS_FIRST_OPEN_GUIDE").ok().as_deref(),
    );
    // DET-PAP-021: required papyrus.yaml owns deployment values; the environment
    // supplies only secrets under YAML-declared names. Invalid/incomplete config
    // fails here before anything else is touched.
    let mut config = Config::load().map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(position) = arguments
        .iter()
        .position(|argument| argument == "--restore-identity")
    {
        let backup_path = arguments
            .get(position + 1)
            .filter(|value| !value.starts_with("--"))
            .map(std::path::PathBuf::from)
            .context("--restore-identity requires a recovery backup path")?;
        let backup = std::fs::read(&backup_path)
            .with_context(|| format!("cannot read recovery backup {}", backup_path.display()))?;
        eprintln!("Enter the recovery code, then press Return:");
        let mut recovery_code = String::new();
        std::io::stdin()
            .read_line(&mut recovery_code)
            .context("cannot read recovery code from standard input")?;
        let fingerprint = papyrus::identities::restore_profile_offline(
            &config.server.data_dir,
            &backup,
            recovery_code.trim(),
        )
        .map_err(|error| anyhow::anyhow!("cannot restore the Papyrus identity: {error}"))?;
        println!("Restored Papyrus identity: {fingerprint}");
        return Ok(());
    }
    // The AppKit host and server share this fixed Application Support root for
    // lifecycle handoff even when server.data_dir is customized.
    let runtime_dir = launched_as_app
        .then(std::env::current_dir)
        .transpose()
        .context("cannot locate the Papyrus Application Support directory")?;

    // REQ-PAP-290..293 / DET-PAP-286..290: the packaged host alone resolves
    // the app-specific iCloud container. The existing data directory remains
    // an owner-only working cache and migration source; an immutable verified
    // package generation is authoritative before any identity store opens.
    let protected_library = if let Some(support) = runtime_dir.as_deref() {
        if config.server.data_dir.is_relative() {
            config.server.data_dir = support.join(&config.server.data_dir);
        }
        // Issue #1309 / DET-PAP-364: a recorded library change and startup
        // discovery are carried out here, before any identity store opens.
        Some(Arc::new(
            papyrus::protected_library::ProtectedLibraryHandle::prepare(
                &config.server.data_dir,
                support,
            )
            .map_err(anyhow::Error::msg)?,
        ))
    } else {
        None
    };

    // REQ-PAP-059 / DET-PAP-001: a Finder click while Papyrus is already
    // running reopens that authenticated session instead of constructing a
    // second model registry/P2P endpoint and failing on its occupied port.
    // The candidate is probed on the port recorded in the session, not the
    // configured port, so a running instance that fell back to another loopback
    // port (REQ-PAP-116) is still recognised and reactivated.
    if launched_as_app {
        if let Some(session) =
            papyrus::runtime_session::read(runtime_dir.as_deref().expect("app runtime directory"))
        {
            if session.is_live().await {
                // DET-PAP-001 / DET-PAP-041: the already-running AppKit host
                // raises the Papyrus window. Do not open the default browser.
                return Ok(());
            }
        }
    }

    // DET-PAP-087: take the exclusive data-directory lock before the profile
    // collection is loaded, adopted, or written, so a second instance aimed at
    // a data directory already in use fails fast here rather than racing the
    // adoption journal or running a duplicate on the shared stores. The lock
    // may be taken before identity bootstrap now: profile freshness is decided
    // inside each profile directory (DET-PAP-060), which the root lock file
    // never touches. Held until `run` returns.
    let _data_dir_lock = acquire_data_dir_lock(&config.server.data_dir).await?;
    // REQ-PAP-427 / DET-PAP-433: before any identity store opens.
    migrate_model_references(runtime_dir.as_deref(), &config);

    // REQ-PAP-011 / issue #1004: the offline system suite routes peer traffic
    // through its own loopback relay. Honoured only in the harness's test
    // provider environment; a normal launch always uses the public n0 network.
    if std::env::args().any(|argument| argument == "--test-provider-environment") {
        if let Some(url) = std::env::var("PAPYRUS_TEST_P2P_RELAY")
            .ok()
            .filter(|url| !url.is_empty())
        {
            let directory = std::env::var_os("PAPYRUS_TEST_P2P_DIRECTORY")
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("PAPYRUS_TEST_P2P_RELAY requires PAPYRUS_TEST_P2P_DIRECTORY")
                })?;
            papyrus::p2p::use_test_relay(&url, std::path::Path::new(&directory))
                .map_err(|error| anyhow::anyhow!(error))?;
        }
    }

    // SYS-PAP-042 / DET-PAP-060: load, adopt, or initialize the identity
    // profile collection, then build the active profile's scoped runtime —
    // key, document store, ledger, peers, inbox, reviews, known authors, and
    // transport, all rooted at that profile's directory.
    let identities = Arc::new(
        match runtime_dir.as_deref() {
            Some(support) => {
                papyrus::identities::IdentityRegistry::start_with_derived_root(
                    &config.server.data_dir,
                    &support.join("Derived").join("Search"),
                    papyrus::identities::Transport::Network,
                )
                .await
            }
            None => {
                papyrus::identities::IdentityRegistry::start(
                    &config.server.data_dir,
                    papyrus::identities::Transport::Network,
                )
                .await
            }
        }
        .map_err(|error| anyhow::anyhow!("cannot load the Papyrus identities: {error}"))?,
    );
    identities
        .resume_companion()
        .await
        .map_err(|error| anyhow::anyhow!("cannot resume companion connectivity: {error}"))?;
    let runtime = identities.current();
    let node_fingerprint = runtime.fingerprint.clone();
    let documents_dir = runtime.profile_dir.join("documents");
    let designs = match bundled_designs {
        Some(designs) => designs,
        None => DesignCatalog::load_for_launch(None, std::path::Path::new("designs"))
            .map_err(|error| anyhow::anyhow!("{error}"))?,
    };
    seed_at_startup(
        protected_library.as_deref(),
        &runtime.store,
        &runtime.folders,
        &designs,
        &config.server.data_dir,
    )
    .await?;
    // REQ-PAP-346 / DET-PAP-341 (issue #1733): in the background, so a first
    // large sweep delays neither startup nor the first page.
    tokio::spawn(sweep_folder_pages_at_startup(
        protected_library.clone(),
        config.server.data_dir.clone(),
    ));
    // REQ-PAP-302/304: the initial empty-profile rebuild can finish before
    // bundled seeding records its durable invalidations. Schedule once more
    // after seeding so those records are always drained and search cannot stay
    // permanently partial until an unrelated later document mutation.
    runtime.document_search.schedule_rebuild();

    // DET-PAP-108 / REQ-PAP-136: a fresh graceful-shutdown handoff (written by
    // the previous server on SIGTERM, DET-PAP-107) carries the prior session
    // token forward so the Papyrus window or an already-open page still
    // authenticates (DD-079/DD-080). A cold launch finds no handoff and
    // generates a fresh token; the AppKit host presents the editor. Taken
    // only after the duplicate-instance early return above, so a live-session
    // reactivation never consumes the handoff.
    let carried = runtime_dir
        .as_deref()
        .and_then(papyrus::update_handoff::take);
    let token = carried
        .as_ref()
        .and_then(|handoff| SessionToken::from_carried(handoff.token.clone()))
        .unwrap_or_else(SessionToken::generate);
    // The duplicate-tab suppression decision needs the port we actually bind and
    // is resolved below: a handoff is honoured only when this relaunch comes back
    // on the same origin the surviving tab is watching (DET-PAP-108 / DD-080).

    // Build the model registry (REQ-PAP-040): the primary llm is the default,
    // then each configured alternative. REQ-PAP-427 / DET-PAP-433 (issues
    // #1787, #1866): every entry's id is its stable reference, computed over
    // every configured row before platform filtering, never its position.
    let mut models: Vec<papyrus::api::ModelEntry> = Vec::new();
    let mut model_configs = vec![config.llm.clone()];
    model_configs.extend(config.alternatives.iter().map(|alt| alt.llm.clone()));
    let references =
        papyrus::model_selection::references_for(&model_configs.iter().collect::<Vec<_>>());
    // DD-060: primary first, then alternatives in declared order. This Vec is
    // the presentation order — nothing sorts it here or downstream.
    models.push(model_entry(
        &references[0].to_string(),
        &config.llm_label,
        config.llm_blurb.as_deref(),
        &config.llm,
    )?);
    for (i, alt) in config.alternatives.iter().enumerate() {
        models.push(model_entry(
            &references[i + 1].to_string(),
            &alt.label,
            alt.blurb.as_deref(),
            &alt.llm,
        )?);
    }
    // REQ-PAP-255 / DET-PAP-239: where local models are unsupported (stage 1
    // of Windows) a local entry is not listed at all; both vectors are
    // filtered together so each id keeps its configuration.
    let local_models_supported = papyrus::platform::local_models_supported();
    let (models, model_configs): (Vec<_>, Vec<_>) = models
        .into_iter()
        .zip(model_configs)
        .filter(|(entry, _)| {
            papyrus::platform::listed_on_platform(&entry.provider, local_models_supported)
        })
        .unzip();
    let llm_name = models
        .iter()
        .find_map(|entry| entry.client.as_ref().map(|client| client.name()))
        .or_else(|| {
            models
                .first()
                .map(|entry| format!("{} (API key missing)", entry.label))
        })
        .unwrap_or_else(|| "no model".into());

    let plugins = Arc::new(papyrus::plugins::service::PluginService::open(
        config.server.data_dir.clone(),
    ));
    // Validate the durable registry before serving, then reconcile plugin
    // processes in the background. A slow or broken plugin must never delay
    // Papyrus startup or ordinary authoring (REQ-PAP-227 / DET-PAP-199).
    plugins
        .collection(None)
        .await
        .map_err(|error| anyhow::anyhow!("cannot read Agent Plugins: {error}"))?;
    if let Some(root) = bundled_plugin_packages() {
        if let Err(error) = plugins.seed_bundled_packages(&root).await {
            eprintln!("[papyrus] bundled plugin seed failed: {error}");
        }
    }
    {
        let plugins = Arc::clone(&plugins);
        tokio::spawn(async move {
            if let Err(error) = plugins.reconcile_startup().await {
                eprintln!("[papyrus] Agent Plugin reconciliation failed: {error}");
            }
        });
    }

    // Issue #317: the speech-model lifecycle starts here — one detached
    // background pass (DET-PAP-150) that never touches the chat engine or
    // the request path. The state handle is all the API ever sees.
    let speech_state = papyrus::speech::acquire::shared_state();
    let speech_engine = Arc::new(papyrus::llm::speech::SpeechEngine::native_with_profile(
        config.dictation_model,
    ));
    {
        // One detached chain: acquire, then load what became servable
        // (REQ-PAP-168/170 rev 2.129: the microphone appears only when a
        // press means listening). A load failure is a stated fact in the
        // models surface, never a control that would not work.
        let state = speech_state.clone();
        let engine = speech_engine.clone();
        // REQ-PAP-256: no speech model is ever fetched where dictation is
        // unavailable (stage 1 of Windows), whatever the configuration says.
        let enabled = config.dictation_enabled && papyrus::platform::dictation_available();
        let data_dir = config.server.data_dir.clone();
        let speech_model = if papyrus::secrets::test_overrides_permitted()
            && std::env::var_os("PAPYRUS_SPEECH_TEST_PIN").is_some()
        {
            papyrus::speech::SpeechModelKind::Voxtral
        } else {
            identities.selected_speech_model()
        };
        let generation = engine.begin_switch();
        tokio::spawn(async move {
            let hub_cache = papyrus::speech::hub_cache_dir();
            // Warm what is servable THIS INSTANT concurrently with the
            // pass: a restart that walks into a pending update must keep
            // its microphone on the loaded predecessor for the whole fetch
            // (REQ-PAP-167). A pre-warm failure is quiet — the pass may
            // fetch and warm a replacement — but a final failure is a
            // stated fact, never a control that would not work.
            let pre = papyrus::speech::acquire::currently_servable(
                &(if enabled {
                    papyrus::speech::acquire::pin_for_model(speech_model)
                } else {
                    Err("dictation is off".into())
                }),
                &hub_cache,
                &data_dir,
            );
            let pre_warm = async {
                if let Some(serving) = pre {
                    if !engine.is_current_switch(generation) {
                        return;
                    }
                    if let Err(fact) = engine.warm(serving).await {
                        eprintln!("[papyrus] speech pre-warm failed: {fact}");
                    }
                }
            };
            let pass = papyrus::speech::acquire::acquire_once_for(
                enabled,
                speech_model,
                data_dir.clone(),
                hub_cache.clone(),
                papyrus::speech::acquire::endpoint_from_env(),
                state.clone(),
            );
            tokio::join!(pre_warm, pass);
            if !engine.is_current_switch(generation) {
                return;
            }
            let status = papyrus::speech::acquire::snapshot_of(&state);
            if let Some(serving) = status.serving {
                let warm_result = engine.warm(serving).await;
                if !engine.is_current_switch(generation) {
                    return;
                }
                if let Err(fact) = warm_result {
                    if let Ok(mut guard) = state.write() {
                        guard.phase = papyrus::speech::acquire::SpeechPhase::Failed { fact };
                        guard.serving = None;
                    }
                }
            }
        });
    }

    let state = AppState {
        identities: identities.clone(),
        document_owner: None,
        conversation_identity: None,
        designs: Arc::new(designs),
        plugins,
        token: Arc::new(token),
        models: std::sync::Arc::new(
            papyrus::api::ModelRegistry::configured(models, model_configs)
                .with_provider_endpoints(&identities)
                .with_local_preferences(config.server.data_dir.join(".local-model-selection.json"))
                .map_err(|error| anyhow::anyhow!(error))?
                .with_privacy_shield(config.server.data_dir.clone()),
        ),
        strict_html: config.editing.strict_html,
        search: Arc::new(config.search.clone()),
        canvas_inspect: Arc::new(papyrus::canvas_inspect::CanvasInspectStore::new()),
        document_screenshot: Arc::new(papyrus::document_screenshot::DocumentScreenshotStore::new()),
        loop_continuations: Arc::new(papyrus::tool_loop_continuation::LoopContinuationStore::new()),
        user_questions: Arc::new(papyrus::authoring::questions::UserQuestionStore::new()),
        speech: speech_state,
        speech_engine,
        dictation_tickets: Arc::new(papyrus::security::DictationTickets::new()),
        force_first_open_guide,
        first_open_session_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        helpers: papyrus::helpers::HelperOrchestrator::new(),
        protected_library: protected_library.clone(),
    };
    papyrus::api::start_delivery_pumps(&state);

    // Issue #1461 / SYS-PAP-218: the Vault service. Its machine-local state
    // lives beside Library Copies (the Application Support folder), or beside
    // the data directory for a developer launch.
    {
        let support = runtime_dir.clone().unwrap_or_else(|| {
            config
                .server
                .data_dir
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| config.server.data_dir.clone())
        });
        let client = papyrus::store_client::StoreClient::new().map_err(anyhow::Error::msg)?;
        // Issue #1697: the Store's catalogue routes share the Vault's client.
        papyrus::store_client::install_shared(client.clone());
        let vault = Arc::new(papyrus::library_vault::service::VaultService::new(
            &config.server.data_dir,
            &support,
            client,
            env!("CARGO_PKG_VERSION"),
        ));
        vault.attach_runtime(state.identities.clone(), state.designs.clone());
        if let Some(ref protected) = protected_library {
            vault.attach_protected_library(protected.clone());
        }
        papyrus::library_vault::service::install(vault.clone());
        vault.spawn_schedule();
    }
    papyrus::api::sync_active_borrowed_leases(&state);

    // REQ-PAP-001 / REQ-PAP-116: loopback only, by construction. The port may
    // fall back to another free loopback port when the configured one is in use
    // (DET-PAP-086), so a released app and a development build can run at once.
    let listener = bind_loopback_with_fallback(config.server.port).await?;
    // DET-PAP-001 step 6/7: the port actually bound is the single source of
    // truth for every port-bearing artifact — never config.server.port.
    let bound_port = listener
        .local_addr()
        .context("the bound listener has no local address")?
        .port();
    let launch_url = format!(
        "http://127.0.0.1:{}/#token={}",
        bound_port,
        state.token.as_str()
    );

    if launched_as_app {
        papyrus::runtime_session::write(
            runtime_dir.as_deref().expect("app runtime directory"),
            bound_port,
            state.token.as_str(),
        )
        .context("cannot persist the private Papyrus runtime session")?;
    }

    // DET-PAP-108 / DD-080 / REQ-PAP-059: `/usr/bin/open` runs only for
    // `--open-browser`. A packaged app launch never opens the default browser.
    // A fresh handoff still carries the token so the Papyrus window (or an
    // in-place page reload) authenticates; suppression is retained in the
    // decision helper's signature so the truth table stays explicit.
    let suppress_open = carried.as_ref().map(|handoff| handoff.port) == Some(bound_port);
    let open_browser = should_open_browser(launched_as_app, suppress_open, open_browser_flag);
    if open_browser {
        open_browser_url(&launch_url)?;
    }

    println!(
        "{}",
        startup_log_line(bound_port, state.token.as_str(), launched_as_app)
    );
    println!("Documents: {}", documents_dir.display());
    println!(
        "Native engine: {}",
        papyrus::native_engine::selected().as_str()
    );
    println!("AI model:  {llm_name}");
    println!("Node id:   {node_fingerprint}");
    if let Some(p2p) = &runtime.p2p {
        println!("P2P id:    {}", p2p.endpoint_id());
    }

    // DET-PAP-107 / REQ-PAP-135: serve until a termination signal, then shut
    // down gracefully — drain the peer transport and write the update handoff —
    // instead of an abrupt exit, so an always-on node's restart is continuous.
    // The token string is captured before `state` is moved into the router; the
    // bound port travels in the handoff so the relaunch keys tab suppression to
    // this exact origin.
    let shutdown_token = state.token.as_str().to_string();
    let host = host_process();
    let shutdown = shutdown_signal(
        host,
        identities.clone(),
        runtime_dir.clone(),
        shutdown_token,
        bound_port,
        protected_library,
    );
    let cleanup_state = state.clone();
    tokio::spawn(async move {
        if api::resume_provider_cleanup(&cleanup_state).await.is_err() {
            eprintln!("[papyrus] Grok cleanup remains pending; ownership and credentials retained");
        }
    });
    axum::serve(listener, api::router_with_port(state, Some(bound_port)))
        .with_graceful_shutdown(shutdown)
        .await
        .context("server terminated unexpectedly")?;
    Ok(())
}

/// DET-PAP-108 / DD-080 / REQ-PAP-059: `/usr/bin/open` runs only for
/// `--open-browser`. A packaged app launch never opens the default browser;
/// the AppKit host presents the WKWebView editor.
pub(crate) fn should_open_browser(
    _launched_as_app: bool,
    _suppress_open: bool,
    open_flag: bool,
) -> bool {
    open_flag
}

/// The bounded settle window for the graceful transport drain (DET-PAP-107).
/// The drain itself is `IdentityRegistry::drain_transports` (DET-PAP-113): it
/// closes every supervised endpoint — the active profile's plus each opted-in
/// profile's — so each connected peer observes an orderly QUIC close.
pub(crate) const DRAIN_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// Hard backstop after a termination signal (DET-PAP-107). Graceful shutdown
/// normally finishes in well under a second, but Axum's in-flight-request drain
/// is unbounded — a long streaming response (an active chat generation at update
/// time) would keep the connection, and therefore the data-directory lock, open
/// until it finishes. This caps total shutdown so the process always exits — and
/// releases its lock — within the relaunch's `LOCK_ACQUIRE_TIMEOUT` window
/// (`HARD_SHUTDOWN_DEADLINE < LOCK_ACQUIRE_TIMEOUT`), so a graceful update
/// relaunch never aborts on a stuck stream. A cut stream is acceptable: the
/// restart would end it regardless.
pub(crate) const HARD_SHUTDOWN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(7);

/// How `shutdown_signal` finished after the first termination signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShutdownKind {
    Graceful,
    Forced,
}

/// DET-PAP-107: a further SIGINT/SIGTERM wins over a drain that has not
/// finished, so a foreground Ctrl-C mash cannot sit in the 7 s backstop.
pub(crate) async fn race_shutdown<G, S>(graceful: G, second_signal: S) -> ShutdownKind
where
    G: std::future::Future<Output = ()>,
    S: std::future::Future<Output = ()>,
{
    tokio::select! {
        _ = second_signal => ShutdownKind::Forced,
        _ = graceful => ShutdownKind::Graceful,
    }
}

/// DET-PAP-107: drive Axum's graceful shutdown on the host's termination
/// signal. It first writes the update handoff (DET-PAP-108) — carrying the
/// token forward and suppressing the next launch's duplicate tab — before the
/// endpoint closes, so continuity is in place the moment the socket goes away,
/// then drains the peer transport (DD-081). Returning lets Axum stop accepting
/// and finish in-flight requests, after which `run` exits cleanly.
pub(crate) async fn shutdown_signal(
    host: Option<u32>,
    identities: Arc<papyrus::identities::IdentityRegistry>,
    runtime_dir: Option<std::path::PathBuf>,
    token: String,
    port: u16,
    library: Option<Arc<papyrus::protected_library::ProtectedLibraryHandle>>,
) {
    // Issue #1309 / DET-PAP-364: a recorded library change ends the server
    // like Quit; `run_main` then exits with LIBRARY_CHANGE_EXIT_STATUS.
    let library_change = async {
        match library {
            Some(library) => library.wait_for_relaunch().await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = wait_for_terminate() => {}
        _ = wait_for_host_exit(host, parent_process, HOST_POLL) => {
            eprintln!("The Papyrus app that started this server is gone.");
        }
        _ = library_change => {
            eprintln!("Papyrus is switching libraries.");
        }
    }
    eprintln!("Stopping Papyrus…");
    // Hard backstop: guarantee the process exits — and releases its data-dir
    // lock — within the relaunch's lock-wait window even if a long in-flight
    // stream would otherwise hold Axum's graceful shutdown open. Armed only once
    // a signal has been received; if graceful shutdown finishes first (the
    // normal case) the process exits before this fires and the task is dropped.
    tokio::spawn(async {
        tokio::time::sleep(HARD_SHUTDOWN_DEADLINE).await;
        std::process::exit(shutdown_exit_status());
    });
    let kind = race_shutdown(
        async {
            papyrus::llm::llama_server::shutdown_resident().await;
            // Best-effort: a handoff-write error only degrades to a fresh-token
            // relaunch; the update must still proceed.
            if let Some(dir) = runtime_dir.as_deref() {
                let _ = papyrus::update_handoff::write(dir, &token, port);
            }
            // Every supervised endpoint — the active profile's plus each opted-in
            // profile's (DET-PAP-113) — gets the orderly close, in one bounded window.
            identities.drain_transports(DRAIN_WINDOW).await;
        },
        wait_for_terminate(),
    )
    .await;
    if kind == ShutdownKind::Forced {
        std::process::exit(shutdown_exit_status());
    }
}

/// Issue #1309: a forced or backstopped shutdown still reports a recorded
/// library change, so the host relaunches instead of treating it as Quit.
fn shutdown_exit_status() -> i32 {
    if papyrus::protected_library::library_change_exit_requested() {
        papyrus::protected_library::LIBRARY_CHANGE_EXIT_STATUS
    } else {
        0
    }
}

/// How often a host-started server checks that its macOS host still runs.
pub(crate) const HOST_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// Issue #1307 / DET-PAP-107: the macOS host alone sets `PAPYRUS_STARTUP_ID`
/// on the server it starts, and is that server's parent. Its process id is
/// the host to watch; any other launch (a terminal, a test harness) has none.
pub(crate) fn host_process() -> Option<u32> {
    std::env::var_os("PAPYRUS_STARTUP_ID")?;
    parent_process().filter(|pid| *pid > 1)
}

pub(crate) fn parent_process() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(std::os::unix::process::parent_id())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Issue #1307 / DET-PAP-107: resolve once the host that started this server
/// is gone (the server is re-parented). A server left behind by a host that
/// crashed — for example with the window server — can no longer start the
/// helpers that need the current login session, so it must not be reused.
pub(crate) async fn wait_for_host_exit(
    host: Option<u32>,
    parent: impl Fn() -> Option<u32>,
    poll: std::time::Duration,
) {
    let Some(host) = host else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(poll).await;
        if parent() != Some(host) {
            return;
        }
    }
}

/// Resolve on the first delivered terminate signal. On Unix this is `SIGTERM`
/// (the host's `Process.terminate()`) or `SIGINT` (foreground Ctrl-C); on other
/// platforms, Ctrl-C.
pub(crate) async fn wait_for_terminate() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let (mut term, mut intr) = match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) {
            (Ok(term), Ok(intr)) => (term, intr),
            _ => return wait_ctrl_c().await,
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = intr.recv() => {}
        }
    }
    #[cfg(target_os = "windows")]
    {
        // DET-PAP-235: the Windows host sets a named event when its window
        // closes; Ctrl-C remains the console fallback.
        match papyrus::platform::shutdown_event_name() {
            Some(name) => {
                let event = tokio::task::spawn_blocking(move || {
                    papyrus::platform::wait_shutdown_event(&name)
                });
                tokio::select! {
                    waited = event => {
                        if !matches!(waited, Ok(true)) {
                            wait_ctrl_c().await;
                        }
                    }
                    _ = wait_ctrl_c() => {}
                }
            }
            None => wait_ctrl_c().await,
        }
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        wait_ctrl_c().await;
    }
}

pub(crate) async fn wait_ctrl_c() {
    let _ = tokio::signal::ctrl_c().await;
}

pub(crate) fn open_browser_url(url: &str) -> anyhow::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg(url)
        .spawn()
        .context("cannot open the Papyrus browser window")?;
    Ok(())
}

/// DET-PAP-087 / REQ-PAP-116: hold an exclusive advisory lock on the data
/// directory for the process lifetime. Automatic port fallback (DET-PAP-086)
/// removed the incidental `AddrInUse` guard that used to stop a second server
/// from running against the same `data_dir` — which share only in-process locks
/// over the store and ledger — so the guard is made explicit here instead of
/// left to a port collision that no longer happens. The lock is advisory and
/// tied to the open file description, so the OS releases it when this process
/// exits, including on crash: a stale lock file can never wedge a later start.
/// The returned `File` must be kept alive for as long as the server runs.
///
/// DET-PAP-107 (issue #217): a graceful update relaunch can start while the
/// *previous* server is still draining its peer transport, and that draining
/// server holds this lock until it exits (up to `DRAIN_WINDOW`). Acquisition
/// therefore retries within a bounded window slightly longer than the drain, so
/// the relaunch waits for the old process to finish and release the lock rather
/// than aborting the update. A genuine second instance still fails — only after
/// that bounded wait — with the same directory-naming error.
pub(crate) async fn acquire_data_dir_lock(
    data_dir: &std::path::Path,
) -> anyhow::Result<std::fs::File> {
    acquire_data_dir_lock_within(data_dir, LOCK_ACQUIRE_TIMEOUT).await
}

/// The bounded window `acquire_data_dir_lock` waits for a held lock to be
/// released. Slightly longer than `DRAIN_WINDOW` so a relaunch always outlasts
/// the previous server's transport drain.
pub(crate) const LOCK_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);
/// How often the lock acquisition re-polls while it waits.
pub(crate) const LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

pub(crate) async fn acquire_data_dir_lock_within(
    data_dir: &std::path::Path,
    timeout: std::time::Duration,
) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("cannot create data directory {}", data_dir.display()))?;
    let lock_path = data_dir.join(".papyrus.lock");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| {
            format!(
                "cannot open the data-directory lock {}",
                lock_path.display()
            )
        })?;
    let mut waited = std::time::Duration::ZERO;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                if waited >= timeout {
                    return Err(anyhow::anyhow!(
                        "another Papyrus is already using this data directory ({}). \
                         Run this instance with a different server.data_dir.",
                        data_dir.display()
                    ));
                }
                tokio::time::sleep(LOCK_RETRY_INTERVAL).await;
                waited += LOCK_RETRY_INTERVAL;
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error).with_context(|| {
                    format!("cannot lock the data directory {}", data_dir.display())
                });
            }
        }
    }
}

/// Number of ports tried in the sequential window, counting the preferred one.
pub(crate) const PORT_FALLBACK_WINDOW: u16 = 10;

/// DET-PAP-086 / REQ-PAP-116: bind a loopback TCP listener, preferring
/// `preferred`. If that port is in use, try the next ports in a bounded
/// sequential window; if every port in the window is taken, fail with a clear
/// error naming the range rather than moving to an unpredictable port. This is
/// always on — there is no opt-in flag.
///
/// Every attempt targets the loopback address (REQ-PAP-001), a hardcoded
/// `127.0.0.1` constant. The address actually bound is asserted to be loopback
/// before the listener is returned (the load-bearing guard of DD-066), so a
/// future edit that introduced a non-loopback bind would fail loudly instead of
/// silently exposing the server.
pub(crate) async fn bind_loopback_with_fallback(
    preferred: u16,
) -> anyhow::Result<tokio::net::TcpListener> {
    let mut chosen: Option<tokio::net::TcpListener> = None;
    let mut last_port = preferred;
    for offset in 0..PORT_FALLBACK_WINDOW {
        // Stop at the u16 boundary rather than wrapping past it.
        let Some(port) = preferred.checked_add(offset) else {
            break;
        };
        last_port = port;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                chosen = Some(listener);
                break;
            }
            // The port is taken — try the next one in the window.
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            // Any other failure (e.g. PermissionDenied) is a real error: do not
            // treat it as a reason to scan on.
            Err(e) => return Err(e).with_context(|| format!("cannot bind {addr}")),
        }
    }

    // Every port in the window was in use: fail with a clear, actionable error
    // rather than binding an unpredictable port.
    let listener = chosen.ok_or_else(|| {
        anyhow::anyhow!(
            "every loopback port from {preferred} to {last_port} is already in use; \
             free one or set a different server.port"
        )
    })?;

    let addr = listener
        .local_addr()
        .context("the bound listener has no local address")?;
    anyhow::ensure!(
        addr.ip().is_loopback(),
        "refusing to serve: bound non-loopback address {addr} (REQ-PAP-001)"
    );
    Ok(listener)
}

#[cfg(target_os = "macos")]
pub(crate) fn running_from_app_bundle() -> bool {
    use std::path::Path;

    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        })
        .is_some_and(|bundle| bundle.extension().and_then(|value| value.to_str()) == Some("app"))
}

#[cfg(target_os = "windows")]
pub(crate) fn running_from_app_bundle() -> bool {
    papyrus::platform::running_from_windows_package()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn running_from_app_bundle() -> bool {
    false
}

/// DET-PAP-041 / DET-PAP-112: the Application Support folder name. The
/// packaged host reads the bundle-declared name from its Info.plist and passes
/// it to this server child through `PAPYRUS_SUPPORT_DIRECTORY`, so a test
/// bundle (the update rehearsal) keeps a fully separate support identity even
/// though Sparkle's relaunch strips the launch environment — the name travels
/// with the bundle, not with the environment. Production bundles declare no
/// name and use `Papyrus` exactly as before. Only a plain folder name is
/// accepted; anything path-like falls back to the production name.
#[cfg(target_os = "macos")]
pub(crate) fn support_directory_name() -> String {
    resolved_support_directory_name(std::env::var("PAPYRUS_SUPPORT_DIRECTORY").ok().as_deref())
}

pub(crate) fn startup_log_line(bound_port: u16, token: &str, launched_as_app: bool) -> String {
    if launched_as_app {
        format!("Papyrus running: http://127.0.0.1:{bound_port}/")
    } else {
        format!("Papyrus running: http://127.0.0.1:{bound_port}/#token={token}")
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn resolved_support_directory_name(declared: Option<&str>) -> String {
    match declared {
        Some(name)
            if !name.is_empty()
                && !name.contains('/')
                && !name.contains('\\')
                && !name.contains('\0')
                && name != "."
                && name != ".." =>
        {
            name.to_string()
        }
        _ => "Papyrus".to_string(),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn report_app_startup_error(error: &anyhow::Error) {
    let message = format!("{error:#}");
    if let Some(home) = std::env::var_os("HOME") {
        let support = std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(support_directory_name());
        let _ = std::fs::create_dir_all(&support);
        let log_path = support.join("Papyrus.log");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut options = std::fs::OpenOptions::new();
            options
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW);
            if let Ok(mut file) = options.open(&log_path) {
                let _ = papyrus::private_fs::owner_only_file(&log_path);
                let _ = file.write_all(format!("Papyrus could not start:\n{message}\n").as_bytes());
            }
        }
    }

    let arguments: Vec<String> = std::env::args().collect();
    if !startup_error_dialog_allowed(&arguments) {
        return;
    }

    let script = "on run argv\ndisplay alert \"Papyrus could not start\" message (item 1 of argv) as critical buttons {\"OK\"} default button \"OK\"\nend run";
    let _ = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg("--")
        .arg(&message)
        .status();
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn startup_error_dialog_allowed(arguments: &[String]) -> bool {
    !arguments
        .iter()
        .any(|argument| argument == "--test-provider-environment")
}

/// REQ-PAP-250 / DET-PAP-236 (issue #1159): the Windows host shows the reason
/// the server recorded for its own launch in its recovery message.
#[cfg(windows)]
pub(crate) fn report_app_startup_error(error: &anyhow::Error) {
    if let Ok(paths) = papyrus::platform::windows_paths() {
        let _ = write_startup_error(&paths.logs, std::process::id(), &format!("{error:#}"));
    }
}

/// `{pid, reason}` in `<logs>/startup-error.json`, owner-only, the reason cut
/// at 240 characters as the host's recovery text is.
#[cfg(any(windows, test))]
pub(crate) fn write_startup_error(
    logs: &std::path::Path,
    pid: u32,
    message: &str,
) -> std::io::Result<()> {
    let reason: String = message.chars().take(240).collect();
    let bytes = serde_json::to_vec(&serde_json::json!({"pid": pid, "reason": reason}))?;
    papyrus::private_fs::write_owner_only_atomic(&logs.join("startup-error.json"), &bytes)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn report_app_startup_error(_error: &anyhow::Error) {}

#[cfg(target_os = "macos")]
fn macos_app_bundle() -> anyhow::Result<Option<std::path::PathBuf>> {
    use std::path::Path;

    let executable = std::env::current_exe().context("cannot locate the Papyrus executable")?;
    let Some(bundle) = executable
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
    else {
        return Ok(None);
    };
    if bundle.extension().and_then(|value| value.to_str()) != Some("app") {
        return Ok(None);
    }
    Ok(Some(bundle.to_path_buf()))
}

#[cfg(target_os = "macos")]
fn bundled_plugin_packages() -> Option<std::path::PathBuf> {
    let bundle = macos_app_bundle().ok().flatten()?;
    let plugins = bundle.join("Contents").join("Resources").join("plugins");
    plugins.is_dir().then_some(plugins)
}

#[cfg(target_os = "windows")]
fn bundled_plugin_packages() -> Option<std::path::PathBuf> {
    let plugins = windows_package_resources().ok().flatten()?.join("plugins");
    plugins.is_dir().then_some(plugins)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn bundled_plugin_packages() -> Option<std::path::PathBuf> {
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn resolve_automation_support_root(
    automation: bool,
    declared: Option<&std::ffi::OsStr>,
    temporary: &std::path::Path,
) -> anyhow::Result<Option<std::path::PathBuf>> {
    if !automation || declared.is_none() {
        return Ok(None);
    }
    let root = std::path::PathBuf::from(declared.expect("checked above"));
    anyhow::ensure!(
        root.is_absolute()
            && !root
                .components()
                .any(|component| { matches!(component, std::path::Component::ParentDir) }),
        "PAPYRUS_TEST_SUPPORT_ROOT must be an absolute temporary path"
    );
    std::fs::create_dir_all(&root)
        .with_context(|| format!("cannot create test support root {}", root.display()))?;
    let canonical_temporary = temporary
        .canonicalize()
        .context("cannot resolve the temporary directory")?;
    let canonical_root = root
        .canonicalize()
        .with_context(|| format!("cannot resolve test support root {}", root.display()))?;
    anyhow::ensure!(
        canonical_root != canonical_temporary && canonical_root.starts_with(&canonical_temporary),
        "PAPYRUS_TEST_SUPPORT_ROOT must resolve inside the temporary directory"
    );
    Ok(Some(canonical_root))
}

#[cfg(target_os = "macos")]
pub(crate) fn prepare_app_bundle() -> anyhow::Result<Option<DesignCatalog>> {
    let Some(bundle) = macos_app_bundle()? else {
        return Ok(None);
    };
    let designs = DesignCatalog::load_for_launch(Some(&bundle), std::path::Path::new("designs"))
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    let resources = bundle.join("Contents").join("Resources");
    let automation = std::env::args().any(|argument| argument == "--test-provider-environment");
    let support = if let Some(root) = resolve_automation_support_root(
        automation,
        std::env::var_os("PAPYRUS_TEST_SUPPORT_ROOT").as_deref(),
        &std::env::temp_dir(),
    )? {
        root
    } else {
        let home = std::env::var_os("HOME").context("HOME is unavailable")?;
        std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(support_directory_name())
    };
    std::fs::create_dir_all(&support)
        .with_context(|| format!("cannot create {}", support.display()))?;

    let bundled_config = resources.join("papyrus.yaml");
    let config = support.join("papyrus.yaml");
    if !config.exists() {
        std::fs::copy(&bundled_config, &config)
            .with_context(|| format!("cannot initialize {}", config.display()))?;
    }
    keep_configuration_before_reconcile(&config)?;
    // Reconciliation runs at every launch, including right after the first
    // copy — where its semantic no-write gate leaves the freshly copied,
    // commented file untouched.
    reconcile_support_config(&config, &bundled_config)?;
    // REQ-PAP-059 / DET-PAP-034: preserve existing support designs untouched.
    let skills = support.join("skills");
    if !skills.exists() {
        copy_directory(&resources.join("skills"), &skills)?;
    }
    std::env::set_current_dir(&support)
        .with_context(|| format!("cannot use {} as the working directory", support.display()))?;
    Ok(Some(designs))
}

/// DET-PAP-236: the read-only `resources` folder beside the packaged server,
/// or `None` when this process is not an installed MSIX package.
#[cfg(target_os = "windows")]
fn windows_package_resources() -> anyhow::Result<Option<std::path::PathBuf>> {
    if !papyrus::platform::running_from_windows_package() {
        return Ok(None);
    }
    let executable = std::env::current_exe().context("cannot locate PapyrusServer.exe")?;
    let directory = executable
        .parent()
        .context("the packaged server has no directory")?;
    Ok(Some(directory.join("resources")))
}

/// REQ-PAP-252 / DET-PAP-236: seed and reconcile `%LOCALAPPDATA%\Papyrus`
/// from the package resources exactly as macOS does for Application Support.
#[cfg(target_os = "windows")]
pub(crate) fn prepare_app_bundle() -> anyhow::Result<Option<DesignCatalog>> {
    let Some(resources) = windows_package_resources()? else {
        return Ok(None);
    };
    let designs = DesignCatalog::load_shipment(&resources.join("designs"))
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let paths = papyrus::platform::windows_paths()?;
    for directory in std::iter::once(paths.root.as_path()).chain(paths.children()) {
        std::fs::create_dir_all(directory)
            .with_context(|| format!("cannot create {}", directory.display()))?;
    }
    // DET-PAP-239: the package ships the one papyrus.yaml; Windows seeds and
    // reconciles against its company-models-only view.
    let shipped_config = resources.join("papyrus.yaml");
    let shipped = std::fs::read_to_string(&shipped_config)
        .with_context(|| format!("cannot read {}", shipped_config.display()))?;
    let bundled_config = paths.config.join("bundled-papyrus.yaml");
    std::fs::write(
        &bundled_config,
        papyrus::platform::company_models_only_config(&shipped)?,
    )
    .with_context(|| format!("cannot write {}", bundled_config.display()))?;
    let config = paths.root.join("papyrus.yaml");
    if !config.exists() {
        std::fs::copy(&bundled_config, &config)
            .with_context(|| format!("cannot initialize {}", config.display()))?;
    }
    keep_configuration_before_reconcile(&config)?;
    reconcile_support_config(&config, &bundled_config)?;
    let skills = paths.root.join("skills");
    if !skills.exists() {
        copy_directory(&resources.join("skills"), &skills)?;
    }
    std::env::set_current_dir(&paths.root).with_context(|| {
        format!(
            "cannot use {} as the working directory",
            paths.root.display()
        )
    })?;
    Ok(Some(designs))
}

/// REQ-PAP-427 / DET-PAP-433 (issues #1787, #1866): keep the installed
/// configuration as it was before the first reconciliation of a version with
/// stable model references, so stored positional ids are mapped through the
/// rows they were numbered by. Written once; never replaced.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn keep_configuration_before_reconcile(
    installed: &std::path::Path,
) -> anyhow::Result<()> {
    let kept = installed.with_file_name(papyrus::model_selection::migrate::BEFORE_RECONCILE);
    if installed.exists() && !kept.exists() {
        std::fs::copy(installed, &kept)
            .with_context(|| format!("cannot keep {}", kept.display()))?;
    }
    Ok(())
}

/// REQ-PAP-427 / DET-PAP-433 (issues #1787, #1866): rewrite stored positional
/// model ids to stable references once, before any identity store opens. A
/// failure is logged with its path only; nothing changes and the next launch
/// retries.
pub(crate) fn migrate_model_references(
    support: Option<&std::path::Path>,
    config: &papyrus::config::Config,
) {
    use papyrus::model_selection::migrate;
    let kept = support
        .map(|support| support.join(migrate::BEFORE_RECONCILE))
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| migrate::rows_of_yaml(&text));
    let rows = kept.unwrap_or_else(|| {
        std::iter::once(&config.llm)
            .chain(config.alternatives.iter().map(|alt| &alt.llm))
            .map(|llm| (llm.provider.clone(), llm.model.clone()))
            .collect()
    });
    match migrate::run(&config.server.data_dir, &rows) {
        Ok(migrate::Outcome::Migrated(paths)) if !paths.is_empty() => {
            eprintln!(
                "Papyrus: stored model choices now use stable references ({} files)",
                paths.len()
            );
        }
        Ok(_) => {}
        Err(error) => eprintln!("Papyrus: stored model choices were not migrated: {error}"),
    }
}

/// REQ-PAP-023 / DD-077 / DET-PAP-106: bring an installed Application Support
/// `papyrus.yaml` to the current release's model registry — order, labels,
/// blurbs, additions, and removals derived from the `llm.shipped` ledger —
/// while preserving every user-owned value (primary model, server/editing,
/// user-added entries, user-edited operational fields). Runs at every Finder
/// launch, gated by content rather than schema version; atomic and
/// idempotent. Returns whether the file was rewritten.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn reconcile_support_config(
    installed_path: &std::path::Path,
    bundled_path: &std::path::Path,
) -> anyhow::Result<bool> {
    use serde_yaml::{Mapping, Value};

    fn key(name: &str) -> Value {
        Value::String(name.to_string())
    }
    /// DET-PAP-133: fill in what the installed file has nothing to say about.
    /// A key the user already set always wins; a key the bundle gained since
    /// their file was written is adopted. That is what lets a release
    /// introduce a *required* setting — REQ-PAP-152's search ceilings — without
    /// an existing installation refusing to start on the field it never had.
    fn adopt_missing(target: &mut Value, bundled: &Value) {
        let (Some(target), Some(bundled)) = (target.as_mapping_mut(), bundled.as_mapping()) else {
            return;
        };
        for (name, value) in bundled {
            match target.get_mut(name) {
                None | Some(Value::Null) => {
                    target.insert(name.clone(), value.clone());
                }
                Some(existing) => adopt_missing(existing, value),
            }
        }
    }
    fn mapping_identity(map: &Mapping) -> Option<(&str, &str)> {
        let provider = map.get("provider")?.as_str()?;
        let model = map.get("model").and_then(Value::as_str).or_else(|| {
            papyrus::config::discovery_model(provider, map.get("discovery")?.as_str()?)
        })?;
        Some((provider, model))
    }
    fn model_identity(value: &Value) -> Option<(&str, &str)> {
        papyrus::config::model_config_identity(value)
    }
    /// Presentation is app-owned: the `PRESENTATION_KEYS` follow the bundle
    /// exactly (including removal). Every other bundled key is backfilled only
    /// when the installed entry lacks it, so a value the user set survives.
    fn adopt_presentation(target: &mut Mapping, bundled_entry: &Mapping) {
        for &name in papyrus::config::PRESENTATION_KEYS {
            match bundled_entry.get(name) {
                Some(value) => {
                    target.insert(key(name), value.clone());
                }
                None => {
                    target.remove(name);
                }
            }
        }
        if bundled_entry.contains_key("discovery") {
            target.remove("model");
            if mapping_identity(target) == Some(("gemini", "gemini-catalogue"))
                && model_identity(&Value::Mapping(bundled_entry.clone()))
                    == Some(("gemini", "gemini-auto-router"))
            {
                target.insert(key("discovery"), Value::String("automatic".into()));
            }
        }
        for (name, value) in bundled_entry {
            match (target.get_mut(name), value) {
                (None, _) => {
                    target.insert(name.clone(), value.clone());
                }
                // A nested block both sides carry gains the sub-keys the
                // installed entry lacks — how a newly introduced key like
                // `tool_loop.max_request_chars` reaches an installed entry
                // whose block predates it, without touching a value the
                // user set (DET-PAP-106).
                (Some(Value::Mapping(existing)), Value::Mapping(bundled_nested)) => {
                    for (nested_name, nested_value) in bundled_nested {
                        if !existing.contains_key(nested_name) {
                            existing.insert(nested_name.clone(), nested_value.clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let installed_bytes = std::fs::read(installed_path)
        .with_context(|| format!("cannot read {}", installed_path.display()))?;
    let bundled_bytes = std::fs::read(bundled_path)
        .with_context(|| format!("cannot read {}", bundled_path.display()))?;
    let mut installed: Value = serde_yaml::from_slice(&installed_bytes)
        .with_context(|| format!("cannot parse {}", installed_path.display()))?;
    let bundled: Value = serde_yaml::from_slice(&bundled_bytes)
        .with_context(|| format!("cannot parse {}", bundled_path.display()))?;
    let bundled_version = bundled
        .get("schema_version")
        .and_then(Value::as_u64)
        .context("bundled papyrus.yaml is missing numeric schema_version")?;
    let bundled_llm = bundled
        .get("llm")
        .and_then(Value::as_mapping)
        .context("bundled papyrus.yaml llm must be a mapping")?;
    let bundled_alternatives = bundled_llm
        .get("alternatives")
        .and_then(Value::as_sequence)
        .cloned()
        .unwrap_or_default();
    // The ledger of every identity Papyrus ever shipped. Retirement is
    // derived: in the ledger but not in the current registry means shipped
    // once and since removed. A malformed row is an explicit error — it must
    // never silently classify a shipped entry as user-added.
    let mut ledger: Vec<(&str, &str)> = Vec::new();
    if let Some(list) = bundled_llm.get("shipped") {
        let list = list
            .as_sequence()
            .context("bundled llm.shipped must be a sequence")?;
        for entry in list {
            ledger.push(
                model_identity(entry)
                    .context("bundled llm.shipped entries need string provider and model")?,
            );
        }
    }

    let installed_root = installed
        .as_mapping_mut()
        .context("installed papyrus.yaml root must be a mapping")?;
    let installed_llm = installed_root
        .get_mut(key("llm"))
        .and_then(Value::as_mapping_mut)
        .context("installed papyrus.yaml llm must be a mapping")?;

    // The primary entry stays the user's; its presentation follows the bundle
    // only while it still points at the identity the bundle ships as primary.
    if mapping_identity(installed_llm)
        .is_some_and(|identity| Some(identity) == mapping_identity(bundled_llm))
    {
        adopt_presentation(installed_llm, bundled_llm);
    }

    let installed_alternatives = match installed_llm.get("alternatives") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Sequence(sequence)) => sequence.clone(),
        Some(_) => anyhow::bail!(
            "installed llm.alternatives must be a sequence in {}",
            installed_path.display()
        ),
    };
    let mut reconciled: Vec<Value> = Vec::new();
    for bundled_entry in &bundled_alternatives {
        let Some(identity) = model_identity(bundled_entry) else {
            continue;
        };
        let existing = installed_alternatives
            .iter()
            .find(|entry| model_identity(entry) == Some(identity))
            // REQ-PAP-354 / UT-PAP-651: adopt the exact earlier shipped seed,
            // preserving its operational settings rather than adding a second provider.
            .or_else(|| {
                (identity == ("gemini", "gemini-auto-router"))
                    .then(|| {
                        installed_alternatives.iter().find(|entry| {
                            model_identity(entry) == Some(("gemini", "gemini-catalogue"))
                                && entry.get("label").and_then(Value::as_str)
                                    == Some("Google Gemini")
                        })
                    })
                    .flatten()
            });
        match existing {
            Some(entry) => {
                let mut merged = entry.clone();
                adopt_presentation(
                    merged.as_mapping_mut().expect("identity implies mapping"),
                    bundled_entry
                        .as_mapping()
                        .expect("identity implies mapping"),
                );
                reconciled.push(merged);
            }
            None => reconciled.push(bundled_entry.clone()),
        }
    }
    for entry in &installed_alternatives {
        let Some(identity) = model_identity(entry) else {
            // No identity means the entry is not classifiable — keep it
            // rather than destroy something the user wrote.
            reconciled.push(entry.clone());
            continue;
        };
        let in_registry = bundled_alternatives
            .iter()
            .any(|candidate| model_identity(candidate) == Some(identity));
        // In the ledger but not the registry: shipped once, since removed.
        let custom_google_discovery = identity == ("gemini", "gemini-catalogue")
            && entry.get("label").and_then(Value::as_str) != Some("Google Gemini");
        if !in_registry && (!ledger.contains(&identity) || custom_google_discovery) {
            reconciled.push(entry.clone());
        }
    }
    installed_llm.insert(key("alternatives"), Value::Sequence(reconciled));
    // The ledger is migration data read from the bundle alone; a rewrite does
    // not carry it into the user's file (nor the retired list of an earlier
    // shape of this mechanism).
    installed_llm.remove("shipped");
    installed_llm.remove("retired");
    if let Some(bundled_sources) = bundled.get(key("sources")) {
        match installed_root.get_mut(key("sources")) {
            None | Some(Value::Null) => {
                installed_root.insert(key("sources"), bundled_sources.clone());
            }
            Some(existing) => adopt_missing(existing, bundled_sources),
        }
    }
    installed_root.insert(key("schema_version"), Value::Number(bundled_version.into()));

    // The no-write gate is semantic, not byte equality: a file that already
    // says everything the reconciled document says — a fresh first-launch
    // copy of the bundle most of all — keeps its bytes, and with them its
    // comments, until a release actually changes the registry. Ledger keys
    // are ignored for the comparison; they are inert to the loader and drop
    // out at the next real rewrite.
    let mut baseline: Value = serde_yaml::from_slice(&installed_bytes)
        .with_context(|| format!("cannot parse {}", installed_path.display()))?;
    if let Some(map) = baseline
        .as_mapping_mut()
        .and_then(|root| root.get_mut(key("llm")))
        .and_then(Value::as_mapping_mut)
    {
        map.remove("shipped");
        map.remove("retired");
    }
    if installed == baseline {
        return Ok(false);
    }
    let rendered =
        serde_yaml::to_string(&installed).context("cannot serialize reconciled config")?;
    let temporary = installed_path.with_extension("yaml.tmp");
    std::fs::write(&temporary, rendered.as_bytes())
        .with_context(|| format!("cannot write {}", temporary.display()))?;
    if let Ok(metadata) = std::fs::metadata(installed_path) {
        std::fs::set_permissions(&temporary, metadata.permissions())?;
    }
    std::fs::rename(&temporary, installed_path)
        .with_context(|| format!("cannot replace {}", installed_path.display()))?;
    Ok(true)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn copy_directory(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(destination)
        .with_context(|| format!("cannot create {}", destination.display()))?;
    for entry in
        std::fs::read_dir(source).with_context(|| format!("cannot read {}", source.display()))?
    {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_directory(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)
                .with_context(|| format!("cannot copy {}", entry.path().display()))?;
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn prepare_app_bundle() -> anyhow::Result<Option<DesignCatalog>> {
    Ok(None)
}

/// REQ-PAP-401 / DET-PAP-401 (issue #1587): seeding changes the library, so on
/// a protected library it runs as one startup change: published with
/// everything it wrote, or, when this Mac may not write now, not at all, so
/// the next start tries again. If the change cannot be published, the library
/// has returned to its last verified generation; the seed records this start
/// wrote are removed with it, so nothing counts as seeded that is not there.
async fn seed_at_startup(
    protected: Option<&papyrus::protected_library::ProtectedLibraryHandle>,
    store: &papyrus::store::DocumentStore,
    folders: &papyrus::library_folders::FolderIndex,
    designs: &DesignCatalog,
    data_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let Some(protected) = protected else {
        return seed_bundled_documents(store, folders, designs, data_dir);
    };
    let before = seed_record_names(data_dir);
    match protected
        .startup_mutation(|| {
            seed_bundled_documents(store, folders, designs, data_dir)
                .map_err(|error| format!("{error:#}"))?;
            // Every seeded, adopted or refreshed document writes its record.
            Ok(seed_record_names(data_dir) != before)
        })
        .await
    {
        Ok(papyrus::protected_library::StartupMutation::Done) => Ok(()),
        Ok(papyrus::protected_library::StartupMutation::NotNow) => {
            eprintln!("[papyrus] bundled documents wait: this Mac may not change the library now");
            Ok(())
        }
        Err(error) if error.starts_with(papyrus::protected_library::STARTUP_UNPUBLISHED_PREFIX) => {
            for name in seed_record_names(data_dir).difference(&before) {
                let _ = std::fs::remove_file(data_dir.join(name));
            }
            eprintln!("[papyrus] bundled documents not added: {error}");
            Ok(())
        }
        Err(error) => Err(anyhow::anyhow!(error)),
    }
}

/// REQ-PAP-346 / DET-PAP-341 (issue #1733): once per start, remove the page
/// files no folder index reaches any more, in published steps. A Mac that
/// may not write now removes nothing; the next start continues.
async fn sweep_folder_pages_at_startup(
    protected: Option<Arc<papyrus::protected_library::ProtectedLibraryHandle>>,
    data_dir: std::path::PathBuf,
) {
    match papyrus::identities::sweep_replaced_folder_pages_in_steps(
        protected.as_deref(),
        &data_dir,
        papyrus::identities::REPLACED_PAGE_STEP,
    )
    .await
    {
        Ok(0) => {}
        Ok(removed) => eprintln!("[papyrus] removed {removed} replaced folder-index pages"),
        Err(error) => eprintln!("[papyrus] replaced folder-index pages stay: {error}"),
    }
    // Issue #1733, part 2: after the folder pages, at most once a day, remove
    // from the package what no kept generation reaches.
    let Some(protected) = protected else {
        return;
    };
    match protected.clean_package_when_due().await {
        Ok(Some(report)) if report.removed_nodes + report.removed_objects > 0 => eprintln!(
            "[papyrus] library package cleaned: {} index files and {} document files removed, {} saved states kept",
            report.removed_nodes, report.removed_objects, report.kept_generations
        ),
        Ok(_) => {}
        Err(error) => eprintln!("[papyrus] the library package was not cleaned: {error}"),
    }
}

/// The seed records at the data-directory root (DET-PAP-036, DET-PAP-401,
/// DET-PAP-405).
fn seed_record_names(data_dir: &std::path::Path) -> std::collections::BTreeSet<String> {
    std::fs::read_dir(data_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.contains("-seeded")
                || name == super::tutorials::TUTORIALS_FOLDER_RECORD
                || name == super::white_papers::WHITE_PAPERS_FOLDER_RECORD
        })
        .collect()
}
