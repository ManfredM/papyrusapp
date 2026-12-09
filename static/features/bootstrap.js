// REQ-PAP-357 / UT-PAP-655: Summary PostIts belong to Library/search cards;
// document rendering retains its own authoring and Comment lifecycle.
  async function init() {
    let startupOpensLibrary = false;
    // REQ-PAP-235: the tour may open its guide document before the Library would show.
    let guideStarting = Promise.resolve(null);
    const preparing = phase => window.PapyrusStartup({ title: 'Papyrus', message: t('startup.waiting'), detail: t('startup.' + phase) });
    preparing('identity');
    initializeSettings();
    initializeReferenceWorkspace();
    if (!token) {
      noticeEl.hidden = false;
      canvasEl.hidden = true;
      return;
    }
    const node = await api('/node');
    hostCapabilities = node.capabilities || null;
    ambientListeningAdmitted = hostCapabilities?.ambient_listening
      ? hostCapabilities.ambient_listening.available === true
      : node.ambient_listening === true;
    // DET-PAP-009 3l: the key the open-document memory is filed under. Read
    // before anything opens a document, so the first open of the load records
    // under the identity that is actually active.
    activeFingerprint = node.fingerprint || null;
    // REQ-PAP-355 / UT-PAP-653: no current cached note is admitted before the
    // selected application language is acknowledged for the active identity.
    try{await synchronizeLibrarySummaryLanguage();}
    catch(error){status(t('settings.actionFailed'),true);}
    // REQ-PAP-116 / DET-PAP-356: server-held preferences before any model or
    // workspace value is used.
    await preferences.load(activeFingerprint);
    legacyModelSelection = preferences.get('papyrus-model') || (typeof localStorage !== 'undefined' ? localStorage.getItem('papyrus-model') : null) || null;
    currentModel = legacyModelSelection;
    hiddenModelProviders = DocumentWorkspace.providerExclusions(DocumentWorkspace.hiddenProviders(preferences.get('papyrus-hidden-model-providers')));
    cloudModelSelection = DocumentWorkspace.cloudModelSelection(preferences.get('papyrus-ollama-cloud-models'));
    loadSharingActivities();
    const runningVersionLabel = t('app.versionLabel', { version: node.version });
    if (node.build_kind === 'development') {
      const developmentLabel = t('app.developmentBanner', {
        branch: node.build_branch,
        version: node.version,
      });
      developmentBannerEl.textContent = developmentLabel;
      developmentBannerEl.setAttribute('aria-label', developmentLabel);
      developmentBannerEl.hidden = false;
    }
    setAppVersion(node.version, runningVersionLabel);
    preparing('styles');
    const designs = await api('/designs');
    updateHeader({ designSelect: { options: window.PapyrusDesignWorkspace.designSelectOptions(designs) } });
    preparing('models');
    await loadModels();
    preparing('skills');
    await loadSkills();
    // Header identity name (SREQ-PAP-048): visible before any dialog opens.
    refreshIdentities().catch(() => {});
    // REQ-PAP-415 (issue #1697): what this identity may do at the Store.
    if (typeof refreshStoreStatus === 'function') refreshStoreStatus().catch(() => {});
    preparing('library');
    const docs = await loadInitialLibrary();
    initializeDocumentWorkspace(docs || []);
    // The dialog is usable immediately — no need to open a document first.
    setChatEnabled(true);
    // DET-PAP-277: migration already resolves the legacy startup choice;
    // an established empty workspace must stay empty after last-view close.
    if (workspaceState.activeDocumentId) {
      preparing('document');
      if (!await openDoc(workspaceState.activeDocumentId)) throw new Error('Workspace document could not be restored');
    } else {
      // REQ-PAP-359 (issue #1191): with nothing open, the Library is shown once startup is ready.
      startupOpensLibrary = true;
      status(t('statusmsg.ready'));
    }
    if (typeof PapyrusFirstOpenGuide !== 'undefined') {
      const guide = PapyrusFirstOpenGuide.createController({
        Signal: window.PapyrusSignal,
        t,
        api,
        document,
        pending: node.first_open_guide === 'pending',
        listening: ambientListeningAdmitted,
        // Issue #1191: the tour points at real controls, so it leaves Settings
        // and, with nothing open, opens the seeded guide document first.
        prepare: async () => {
          if (settingsVisible) await headerHooks.leaveSettings();
          if (peopleVisible) headerHooks.leavePeople?.();
          if (sharingVisible) headerHooks.leaveSharing?.();
          if (typeof storeVisible !== 'undefined' && storeVisible) headerHooks.leaveStore?.();
          if (current) return;
          const docs = await api('/documents');
          const guideDocument = (docs || []).find(doc => doc.title === 'Configure AI providers' && !doc.archived);
          if (guideDocument) await openDoc(guideDocument.id);
        },
        // REQ-PAP-368: Settings is a workspace; the guide resumes when it is left.
        openKeys: () => headerHooks.settingsPage && headerHooks.settingsPage('api', { onLeave: () => guide.resume() }),
        openSharing: () => headerHooks.share && headerHooks.share(),
        openSources: () => {
          const button = document.getElementById('chat-source-manage');
          if (button && !button.disabled) {
            button.click();
            return;
          }
          const dialog = document.getElementById('source-dialog');
          if (dialog && typeof dialog.showModal === 'function') dialog.showModal();
        },
        isHeaderLocked: () => {
          const toggle = document.getElementById('library-toggle');
          return !!(toggle && toggle.disabled);
        },
      });
      // REQ-PAP-391 / DET-PAP-391 (issue #1531): What's new first; the
      // introduction starts when it closes.
      guideStarting = showPendingWhatsNew().then(() => guide.start());
      headerHooks.firstOpen = () => guide.replay();
      const sourceDialog = document.getElementById('source-dialog');
      sourceDialog?.addEventListener('close', () => guide.resume());
      // REQ-PAP-399: Sharing is a workspace; the guide resumes when it is left.
      headerHooks.sharingLeft = () => guide.resume();
    }
    await refreshSharingNotification().catch(() => {});
    window.setInterval(() => {
      if (document.hidden) return;
      refreshSharingNotification().catch(() => {});
      // An Accept on the other machine writes the issuer's People list
      // without a local action. Refresh while the dialog is open so the
      // row becomes Connected without a reload.
      if (peopleVisible) refreshPeers().catch(() => {});
    }, 5000);
    workspaceStartupReady = true;
    const pendingSettingsPage = window.__PAPYRUS_PENDING_SETTINGS_PAGE__;
    if (pendingSettingsPage && typeof headerHooks?.settingsPage === 'function') {
      window.__PAPYRUS_PENDING_SETTINGS_PAGE__ = null;
      void headerHooks.settingsPage(pendingSettingsPage);
    }
    if (typeof syncDialogModelPicker === 'function') syncDialogModelPicker();
    updateHeader({designs:{enabled:true}});
    if (startupOpensLibrary) void guideStarting.then(() => { if (!current) return showLibraryWorkspace(); }).catch(error => status(error.message, true));
    startConnectionWatchdog();
  }

  // DET-PAP-109 / REQ-PAP-136: keep the single open editor tab alive across an
  // unattended update. Papyrus is a node left running for days; when it updates,
  // the server restarts and — because the graceful shutdown carried the session
  // token forward (DET-PAP-108) and suppressed opening a second tab (DD-080) —
  // this one tab is expected to return itself. The watchdog probes the node
  // resource; when it sees the server go briefly unreachable and then reachable
  // again (the swap), it reloads in place at the same origin, re-authenticating
  // with the carried token and coming back on the new version. It is NOT gated
  // on document.hidden — an update that lands while the tab is backgrounded must
  // still be recovered — and it starts only after a successful init, so it can
  // never loop on a broken load.
  function startConnectionWatchdog() {
    if (typeof PapyrusUpdateWatchdog === 'undefined') return;
    let watchdogState = PapyrusUpdateWatchdog.INITIAL;
    window.setInterval(async () => {
      let reachable = false;
      try {
        const res = await fetch('/api/node', { headers: { 'Authorization': 'Bearer ' + token } });
        reachable = res.ok;
      } catch (e) {
        reachable = false; // no HTTP response at all — the server is down.
      }
      watchdogState = PapyrusUpdateWatchdog.nextWatchdogState(watchdogState, reachable);
      if (watchdogState.reload) location.reload();
    }, 4000);
  }

  // ---- Model switcher (REQ-PAP-040): registry-driven dropdown, per-turn id.
  // Preserve the pre-workspace selection before model discovery can replace an
  // unavailable entry. It becomes the new-document default during migration.
  // REQ-PAP-116 / DET-PAP-356 (issue #1063): browser storage is per port, so
  // these values live on the server and survive Papyrus moving to another
  // port. Browser storage stays a cache and the source of a one-time move.
  const preferences = (() => {
    const values = new Map(), queues = new Map();
    let loaded = false;
    // Issue #1080: the browser copy is only a cache. The server decides whether
    // a value was saved; a refused browser write never changes that answer.
    function cache(key, text) {
      try { if (text === null) localStorage.removeItem(key); else localStorage.setItem(key, text); }
      catch (error) { console.warn('Preference cache not written', key, error); }
    }
    // One queue per key: PUTs for a key leave strictly in order.
    // Issue #1088: how many saves are still on their way, so a reader of the
    // server's copy can wait for them; no key or value is exposed.
    let pendingSaves = 0;
    function markPending(delta) {
      pendingSaves += delta;
      if (typeof document !== 'undefined' && document.documentElement) document.documentElement.dataset.papyrusPreferencesPending = String(pendingSaves);
    }
    function enqueue(key, put) {
      markPending(1);
      const next = (queues.get(key) || Promise.resolve()).catch(() => {}).then(put);
      next.then(() => markPending(-1), () => markPending(-1));
      queues.set(key, next);
      return next;
    }
    function send(key) {
      return enqueue(key, () => api('/preferences', { method: 'PUT', body: JSON.stringify({ key, value: values.has(key) ? values.get(key) : null }) }))
        .catch(error => console.warn('Preference not saved', key, error));
    }
    return {
      async load(fingerprint) {
        const keys = ['papyrus-hidden-model-providers', 'papyrus-ollama-cloud-models', 'papyrus-library-workspace', DocumentWorkspace.storageKey(fingerprint)].filter(Boolean);
        let saved = {};
        try { saved = (await api('/preferences')).values || {}; loaded = true; }
        catch (error) { console.warn('Preferences unavailable', error); }
        for (const [key, value] of Object.entries(saved)) values.set(key, value);
        for (const key of keys) {
          if (Object.prototype.hasOwnProperty.call(saved, key)) continue;
          const local = localStorage.getItem(key);
          if (local === null) continue;
          values.set(key, local);
          if (loaded) send(key);
        }
      },
      get(key) { return values.has(key) ? values.get(key) : loaded ? null : localStorage.getItem(key); },
      // Workspace bookkeeping: applied at once, saved in the background.
      set(key, value) {
        if (value == null) values.delete(key); else values.set(key, String(value));
        cache(key, value == null ? null : String(value));
        return send(key);
      },
      // Settings: nothing changes unless the server accepted the value.
      async save(key, value) {
        const text = value == null ? null : String(value);
        await enqueue(key, () => api('/preferences', { method: 'PUT', body: JSON.stringify({ key, value: text }) }));
        if (text === null) values.delete(key); else values.set(key, text);
        cache(key, text);
      },
    };
  })();
  let legacyModelSelection = localStorage.getItem('papyrus-model') || null;
  let currentModel = legacyModelSelection;
  function legacyAuthoringChoice() {
    if (!legacyModelSelection) return null;
    const model = modelCatalogue.find(entry => entry.id === legacyModelSelection);
    if ((model && model.automatic) || /^(openai|anthropic|gemini)\/auto$/.test(legacyModelSelection)) {
      const family = legacyModelSelection.startsWith('anthropic') ? 'anthropic'
        : legacyModelSelection.startsWith('gemini') ? 'gemini' : 'openai';
      return DocumentWorkspace.cleanChoice({
        model: legacyModelSelection,
        route: localStorage.getItem('papyrus-' + family + '-mode'),
        thinking: localStorage.getItem('papyrus-' + family + '-reasoning-effort'),
      });
    }
    return DocumentWorkspace.cleanChoice({
      model: legacyModelSelection,
      thinking: localStorage.getItem('papyrus-thinking-level:' + legacyModelSelection),
    });
  }
  let availableModels = [];
  let modelCatalogue = [];
  let hiddenModelProviders = DocumentWorkspace.providerExclusions(DocumentWorkspace.hiddenProviders(localStorage.getItem('papyrus-hidden-model-providers')));
  let cloudModelSelection = DocumentWorkspace.cloudModelSelection(localStorage.getItem('papyrus-ollama-cloud-models'));
  // REQ-PAP-025 (issue #1361): providers with their own web search, and those
  // the author switched off. The server holds the list and applies it per turn.
  const webSearchProviders = ['openai', 'anthropic', 'gemini', 'xai'];
  function webSearchOff() {
    try { const off = JSON.parse(preferences.get('papyrus-web-search-off') || '[]'); return Array.isArray(off) ? off : []; }
    catch (_) { return []; }
  }
  function providersWithWebSearch(providers) {
    const off = webSearchOff();
    return providers.map(provider => ({ ...provider, webSearch: webSearchProviders.includes(provider.id) ? { enabled: !off.includes(provider.id) } : null }));
  }
  function modelProvidersSnapshot() {
    const labels = { openai: 'OpenAI', anthropic: 'Anthropic', xai: 'xAI', gemini: 'Google Gemini', moonshot: 'Moonshot', deepseek: 'DeepSeek', 'ollama-cloud': 'Ollama Cloud', local: t('settings.nativeModels'), ollama: 'Ollama' };
    return [...new Set(modelCatalogue.map(model => DocumentWorkspace.modelProvider(model.provider)))].filter(Boolean).map(id => ({ id, title: labels[id] || id, enabled: !hiddenModelProviders.includes(id),
      // DET-PAP-347 (#1101): one rule for every provider. Auto lists its route
      // targets; local and Ollama Cloud models have their own cards below.
      models: ['anthropic','openai'].includes(id) || modelCatalogue.some(model => model.provider === id && model.automatic)
        ? (modelCatalogue.find(model => model.provider === id && model.automatic)?.routed_capabilities?.models || []).map(route => ({id:id+'/'+route.model,title:modelCatalogue.find(model => model.id === id+'/'+route.model)?.label || route.model}))
        : ['local','ollama-cloud'].includes(id) ? [] : modelCatalogue.filter(model => DocumentWorkspace.modelProvider(model.provider) === id && model.offered !== false).map(model => ({id:model.id,title:model.label})),
      error: ['gemini','xai','anthropic','openai'].includes(id) ? modelCatalogue.find(model => model.provider === id && model.catalogue_error)?.catalogue_error || modelCatalogue.find(model => model.provider === id && model.automatic)?.unavailable_reason || null : null,
    }));
  }
  async function setModelProviderVisible(provider, visible) {
    if (!modelCatalogue.some(model => DocumentWorkspace.modelProvider(model.provider) === provider)) throw new Error(t('settings.providerSaveFailed'));
    const candidate = hiddenModelProviders.filter(id => id !== provider);
    if (!visible) candidate.push(provider);
    await preferences.save('papyrus-hidden-model-providers', JSON.stringify(candidate));
    hiddenModelProviders = candidate;
    await loadModels();
    renderChat(); renderSources(); refreshModelSubmissionAvailability();
  }
  async function setProviderWebSearch(provider, enabled) {
    if (!webSearchProviders.includes(provider)) throw new Error(t('settings.providerSaveFailed'));
    const off = webSearchOff().filter(id => id !== provider);
    if (!enabled) off.push(provider);
    await preferences.save('papyrus-web-search-off', off.length ? JSON.stringify(off) : null);
    await loadModels();
  }
  function cloudModelsSnapshot() {
    return modelCatalogue.filter(model => model.offered !== false && model.provider === 'ollama-cloud').map(model => ({
      id: model.id, provider: model.provider, title: model.label, enabled: DocumentWorkspace.cloudModelIncluded(model, cloudModelSelection),
      detail: [describeModel(model), model.unavailable_reason].filter(Boolean).join(' · '),
      modelCardUrl: model.model_card_url || null,
    }));
  }
  function openCloudModelCard(id) {
    const model = modelCatalogue.find(model => model.provider === 'ollama-cloud' && model.id === id);
    if (!model?.model_card_url) throw new Error(t('settings.actionFailed'));
    const url = new URL(model.model_card_url);
    if (url.origin !== 'https://ollama.com' || url.pathname.split('/').length !== 3 || url.pathname.split('/').some((part, index) => index > 0 && !part) || url.username || url.password || url.search || url.hash) throw new Error(t('settings.actionFailed'));
    window.open(url.href, '_blank', 'noopener,noreferrer');
  }
  async function setCloudModelVisible(id, visible) {
    if (!modelCatalogue.some(model => model.provider === 'ollama-cloud' && model.id === id)) throw new Error(t('settings.providerSaveFailed'));
    const previous = cloudModelSelection === null ? cloudModelsSnapshot().filter(model => model.enabled).map(model => model.id) : cloudModelSelection;
    const candidate = previous.filter(saved => saved !== id);
    if (visible) candidate.push(id);
    await preferences.save('papyrus-ollama-cloud-models', JSON.stringify(candidate));
    cloudModelSelection = candidate;
    await loadModels();
    renderChat(); renderSources(); refreshModelSubmissionAvailability();
  }
  function localModelsSnapshot() {
    return modelCatalogue.filter(model => ['mistralrs', 'prism'].includes(model.provider)).map(model => ({
      id: model.id, title: model.label, enabled: model.local_enabled !== false,
      detail: [model.local_enabled !== false && model.unavailable_reason, model.ready ? t('settings.localReady') : t('settings.localNotReady'), model.hardware_guidance].filter(Boolean).join(' · '),
    }));
  }
  async function setLocalModelEnabled(id, enabled) {
    await api('/models/' + encodeURIComponent(id) + '/enabled', { method: 'POST', body: JSON.stringify({ enabled }) });
    await loadModels();
  }
  var modelListings = {
    writing: null,
    library_preparation: null,
    ambient_feedback: null,
    ambient_revision: null,
  };
  var dialogModelPicker = null;
  function modelPickerLabels() {
    const label = (key, fallback, vars) => { const v = t(key, vars); return v === key ? fallback : v; };
    return {
      provider: label('modelPicker.provider', 'AI provider'),
      model: label('modelPicker.model', 'Model'),
      thinking: label('modelPicker.thinking', 'Thinking'),
      none: label('modelPicker.none', 'None'),
      automatic: label('modelPicker.automatic', 'Automatic'),
      online: label('modelPicker.online', 'Online'),
      thisComputer: label('modelPicker.thisComputer', 'On this computer'),
      noProviders: label('modelPicker.noProviders', 'No providers enabled'),
      chooseProvider: label('modelPicker.chooseProvider', 'Choose a provider'),
      chooseModel: label('modelPicker.chooseModel', 'Choose a model'),
      readsFiles: label('modelPicker.readsFiles', 'Reads files'),
      searchesWeb: label('modelPicker.searchesWeb', 'Searches the web'),
      ready: label('modelPicker.ready', 'Ready'),
      download: label('modelPicker.download', 'Download · {size}', { size: '{size}' }),
      downloadPlain: label('modelPicker.downloadPlain', 'Download'),
      needsKey: label('modelPicker.needsKey', 'Add a key'),
      unavailable: label('modelPicker.unavailable', 'No longer available'),
      unavailableChoice: label('modelPicker.unavailableChoice', 'No longer available · choose another model'),
      unavailableOption: label('modelPicker.unavailableOption', '{value} (unavailable)', { value: '{value}' }),
      thinking_minimal: label('modelPicker.thinkingMinimal', 'Minimal'),
      thinking_none: label('openai.effort.none', 'None'),
      thinking_low: label('openai.effort.low', 'Low'),
      thinking_medium: label('openai.effort.medium', 'Medium'),
      thinking_high: label('openai.effort.high', 'High'),
      thinking_xhigh: label('openai.effort.xhigh', 'Extra high'),
      thinking_max: label('openai.effort.max', 'Max'),
    };
  }
  function findModelRowInListing(listing, ref) {
    const providers = Array.isArray(listing?.providers) ? listing.providers : [];
    for (const group of providers) {
      const models = Array.isArray(group?.models) ? group.models : [];
      const row = models.find(entry => entry.ref === ref);
      if (row) return { group, row };
    }
    return null;
  }
  function listingChoiceReady(listing, rawChoice) {
    const choice = DocumentWorkspace.cleanChoice(rawChoice);
    if (!choice) return false;
    const found = findModelRowInListing(listing, choice.model);
    if (!found) return false;
    const { row } = found;
    if (row.status !== 'ready' && row.status !== 'download') return false;
    let levels = [];
    if (row.automatic) {
      if (choice.route) {
        const route = Array.isArray(row.routes) ? row.routes.find(entry => entry.mode === choice.route) : null;
        if (!route) return false;
        levels = Array.isArray(route.efforts) ? route.efforts : [];
      }
    } else {
      if (choice.route) return false;
      levels = row.thinking && Array.isArray(row.thinking.levels) ? row.thinking.levels : [];
    }
    if (choice.thinking && !levels.includes(choice.thinking)) return false;
    return true;
  }
  function firstReadyWritingChoice(listing) {
    const providers = Array.isArray(listing?.providers) ? listing.providers : [];
    for (const group of providers) {
      const models = Array.isArray(group?.models) ? group.models : [];
      const row = models.find(entry => entry.status === 'ready' || entry.status === 'download');
      if (row) return { model: row.ref };
    }
    return null;
  }
  function labelForChoice(choice) {
    const clean = DocumentWorkspace.cleanChoice(choice);
    if (!clean) return '';
    const found = findModelRowInListing(modelListings.writing, clean.model);
    if (!found) return clean.model;
    const { group, row } = found;
    if (row.automatic && clean.route) {
      const route = (row.routes || []).find(entry => entry.mode === clean.route);
      return [group.name, route?.label || clean.route].filter(Boolean).join(' · ');
    }
    return row.automatic ? group.name : (row.label || clean.model);
  }
  function selectedCatalogueRow() {
    return availableModels.find(entry => entry.id === currentModel) || modelCatalogue.find(entry => entry.id === currentModel) || null;
  }
  function selectedModelIsAvailable() {
    const choice = conversationChoice();
    if (!choice) return false;
    if (modelListings.writing && Array.isArray(modelListings.writing.providers)) {
      return listingChoiceReady(modelListings.writing, choice);
    }
    const model = availableModels.find(entry => entry.id === choice.model);
    return Boolean(model && model.available !== false);
  }
  function refreshModelSubmissionAvailability() {
    if (activeConversationBinding().editable && !selectedTurnActive() && !helpersWorking) {
      setChatEnabled(true);
    }
    updateChatComposer({ submissionBlocked: Boolean(selectedTurnActive() || !selectedModelIsAvailable()) });
  }
  function selectedModelSupportsHelpers() {
    const model = selectedCatalogueRow();
    return !!(model && model.local === false);
  }
  function selectedModelIsOpenAiAutomatic() {
    const model = selectedCatalogueRow();
    return !!(model && model.automatic);
  }
  function ensureDialogModelPicker() {
    if (!modelListings) return null;
    const composer = ensureChatComposer();
    const slot = composer && composer.modelSlot;
    if (!slot) return null;
    if (!dialogModelPicker) {
      dialogModelPicker = Signal.modelPicker({
        document,
        function: 'writing',
        listing: modelListings.writing || { function: 'writing', catalogue_loading: false, providers: [] },
        choice: conversationChoice(),
        layout: 'dialog',
        idPrefix: 'composer-model',
        labels: modelPickerLabels(),
        disabled: Boolean((typeof selectedTurnActive === 'function' && selectedTurnActive()) || helpersWorking),
      }, {
        choose: choice => {
          if (!choice) return;
          void handleDialogModelChoice(choice);
        },
        fix: row => {
          void fixModelChoice(row);
        },
      });
      slot.replaceChildren(dialogModelPicker.element);
    }
    return dialogModelPicker;
  }
  function syncDialogModelPicker() {
    const picker = ensureDialogModelPicker();
    if (!picker) return;
    const locked = Boolean(
      (typeof selectedTurnActive === 'function' && selectedTurnActive())
      || (typeof helpersWorking !== 'undefined' && helpersWorking)
      || (typeof designWorkspaceEntering === 'function' && designWorkspaceEntering())
      || (typeof documentPresentationPending !== 'undefined' && documentPresentationPending)
    );
    picker.update({
      function: 'writing',
      listing: modelListings.writing || { function: 'writing', catalogue_loading: false, providers: [] },
      choice: conversationChoice(),
      layout: 'dialog',
      labels: modelPickerLabels(),
      disabled: locked,
    });
  }
  async function handleDialogModelChoice(choice) {
    const selectionOwner = activeConversationBinding();
    const ownsSelectionView = () => selectionOwner.ownsView() && currentModel === choice.model;
    invalidateOpenAiRetry();
    try {
      const applied = await applyCurrentChoice(choice, { explicit: true });
      if (applied && ownsSelectionView()) {
        status(t('load.modelChosen', { model: labelForChoice(choice) }));
      }
    } catch (error) {
      if (!ownsSelectionView()) {
        if (selectionOwner.kind === 'document' && activeFingerprint === selectionOwner.identity) updateWorkspaceEntry(selectionOwner.id, { activity: 'attention' });
        return;
      }
      syncDialogModelPicker();
      status(error.message || String(error), true);
    }
  }
  async function fixModelChoice(row) {
    if (!row) return;
    if (row.status === 'needs_key') {
      await headerHooks.settingsPage?.('api');
      return;
    }
    if (row.status === 'download') {
      await prepareModelByRef(row.ref, row.label);
    }
  }
  // DET-PAP-255 (#1326): prepare the Automatic insight in the background and
  // show none of its states; an unavailable insight makes the server's
  // Automatic route use its balanced fallback.
  async function prepareOpenAiInsight() {
    const model = availableModels.find(entry => entry.id === currentModel);
    const choice = conversationChoice();
    if (activeConversationBinding().kind !== 'document' || !PapyrusOpenAiRouting.shouldPrepareInsight(model, current, choice?.route || 'automatic')) return;
    try {
      await api('/documents/' + encodeURIComponent(current.id) + '/openai-insight/prepare', {
        method: 'POST',
      });
    } catch (_) {}
  }
  function routeMsg(route, before = null) {
    if (!route) return;
    const record = document.createElement('div');
    record.className = 'source-access';
    record.setAttribute('role', 'note');
    const family = route.provider === 'gemini' ? 'gemini' : route.provider === 'anthropic' ? 'anthropic' : 'openai';
    record.textContent = t(family + '.route.summary', {
      model: route.selected_model,
      effort: route.reasoning_effort,
      fallback: route.fallback ? t(family + '.route.fallback') : '',
    });
    if (before && before.parentNode === chatlog) chatlog.insertBefore(record, before);
    else chatlog.appendChild(record);
  }
  // REQ-PAP-088 / DET-PAP-058 (issue #1195): every model reads attached text
  // files and folders; only an attached file the model cannot open natively
  // (a picture or PDF it does not declare) earns the notice.
  function unopenableSources(modelId = currentModel) {
    const model = availableModels.find(entry => entry.id === modelId);
    return PapyrusSourceAccess.unopenableSources(chatSources, model);
  }
  async function confirmModelChange(nextModelId) {
    if (!unopenableSources(nextModelId).length) return true;
    const destination = availableModels.find(entry => entry.id === nextModelId);
    const label = destination ? destination.label : t('load.thisModel');
    return appConfirm(
      t('load.modelNoFilesPrompt', { model: label }),
      t('load.switchAnyway'),
      t('load.keepCurrentModel'),
      'primary',
      false,
      t('load.switchTitle')
    );
  }
  // DET-PAP-071: describe a model only from what the registry reports. Every
  // fragment below is guarded by the field that asserts it, so the picker can
  // never tell the user a model searches the web, takes their files, or runs
  // locally when /api/models did not say so.
  function describeModel(m) {
    const parts = [];
    if (m.blurb && m.provider !== 'ollama-cloud') parts.push(m.blurb);
    if (m.web_search) parts.push(t('load.canSearchWeb'));
    if (m.file_upload && m.file_upload.mime_types && m.file_upload.mime_types.length) {
      parts.push(m.provider === 'ollama-cloud' ? t('load.canReceiveFiles', { types: m.file_upload.mime_types.join(', ') }) : t('load.acceptsFiles'));
    } else if (m.provider === 'ollama-cloud') {
      parts.push(t('settings.cloudNoFiles'));
    }
    if (m.local) parts.push(m.ready ? t('load.readyOnMachine') : t('load.needsDownload'));
    return parts.join(' · ');
  }

  function modelOption(m) {
    const opt = document.createElement('option');
    opt.value = m.id;
    opt.disabled = m.available === false;
    // The native option text stays the plain label — it is what the trigger and
    // assistive technology announce as the selected value.
    // Issue #1579 / DET-PAP-071: "key missing" only when the reason says so; an
    // unreachable catalogue or any other reason reads "(unavailable)".
    opt.textContent = !opt.disabled ? m.label : (m.unavailable_reason || '').includes('API key missing')
      ? t('load.labelKeyMissing', { label: m.label }) : t('settings.defaultUnavailable', { value: m.label });
    if (m.origin) opt.dataset.origin = m.origin;
    const description = describeModel(m);
    if (description) opt.dataset.description = description;
    if (m.unavailable_reason) opt.title = m.unavailable_reason;
    else if (m.file_upload && m.file_upload.mime_types) {
      opt.title = t('load.canReceiveFiles', { types: m.file_upload.mime_types.join(', ') });
    }
    return opt;
  }

  // REQ-PAP-237 / DET-PAP-434: the single writer of currentModel and active
  // ModelChoice from the picker and from loadModels. A different ref abandons
  // leftover turn UI before any await; the same ref re-renders and does not abort.
  async function applyCurrentChoice(rawChoice, { explicit = false } = {}) {
    const nextChoice = DocumentWorkspace.cleanChoice(rawChoice);
    const nextId = nextChoice ? nextChoice.model : null;
    const selectionOwner = activeConversationBinding();
    const ownsSelectionView = () => selectionOwner.ownsView() && currentModel === nextId;
    const changed = nextId !== currentModel;
    if (explicit) {
      if (!nextChoice || (modelListings.writing && !listingChoiceReady(modelListings.writing, nextChoice))) {
        return false;
      }
      if (changed && !(await confirmModelChange(nextId))) {
        syncDialogModelPicker();
        return false;
      }
      // CONFORMANCE: REQ-PAP-284 / UT-PAP-1120
      // Issue #1813: the level chosen for a direct model returns with that model.
      const departing = conversationChoice();
      const selectionState = conversationState(selectionOwner);
      const chosen = modelCatalogue.find(entry => entry.id === nextId);
      const thinkingByModel = DocumentWorkspace.rememberThinking(selectionState.thinkingByModel, departing,
        departing ? modelCatalogue.find(entry => entry.id === departing.model) : null);
      const recalled = changed && chosen && !nextChoice.route && !chosen.automatic
        ? DocumentWorkspace.recallThinking(thinkingByModel, departing ? { ...departing, model: nextId } : nextChoice, chosen)
        : nextChoice;
      if (!(await persistConversationChoice(recalled, selectionOwner))) {
        return false;
      }
      selectionState.thinkingByModel = thinkingByModel;
    }
    if (changed) {
      const previous = modelCatalogue.find(entry => entry.id === currentModel);
      const next = modelCatalogue.find(entry => entry.id === nextId);
      const releaseOpenAi = previous && previous.family === 'openai' && (!next || next.family !== 'openai');
      const retainedProvider = previous && ['xai', 'gemini'].includes(previous.family) ? previous.family : null;
      const releaseProviderDocument = retainedProvider && (!next || next.family !== retainedProvider) && selectionOwner.id;
      if (liveTurn) liveTurn.silentModelChange = true;
      PapyrusModelTurn.abandonPresentation({
        pending: liveTurn && liveTurn.pending,
        clearComposerActivity: () => setComposerActivity(null),
        hideLoadDialog: hideModelLoadDialog,
        hideComposerPrep: () => {
          updateModelPreparation({ visible: false, status: '', actionVisible: false, actionDisabled: false });
          nativePrepareApproved = false;
          stopModelPreparePoll();
        },
      });
      if (liveTurn) liveTurn.pending = null;
      if (liveTurn && liveTurn.controller) liveTurn.controller.abort();
      currentModel = nextId;
      if (!explicit && selectionOwner.id && nextChoice && !conversationChoice()) {
        await persistConversationChoice(nextChoice, selectionOwner);
      }
      syncDialogModelPicker();
      renderSources();
      renderModelReadiness();
      refreshModelSubmissionAvailability();
      prepareOpenAiInsight().catch(() => {});
      if (releaseOpenAi && selectionOwner.id) {
        await api(selectionOwner.apiBase + '/provider-context/openai', { method: 'DELETE' });
      }
      if (releaseProviderDocument) {
        try {
          await api(selectionOwner.apiBase + '/provider-context/' + encodeURIComponent(retainedProvider), { method: 'DELETE' });
          if (ownsSelectionView()) status(t('provider.cleanupConfirmed', { provider: previous.label || retainedProvider }));
        } catch (error) {
          if (ownsSelectionView()) status(t('provider.cleanupPending', { provider: previous.label || retainedProvider }));
          throw error;
        }
      }
      return true;
    }
    syncDialogModelPicker();
    renderSources();
    renderModelReadiness();
    refreshModelSubmissionAvailability();
    prepareOpenAiInsight().catch(() => {});
    return explicit;
  }

  function projectDocumentProfile(documentId) {
    const choice = workspaceChoice(documentId);
    if (!choice && currentModel) {
      const seeded = DocumentWorkspace.cleanChoice(currentModel);
      if (seeded) {
        documentProfiles[documentId] = seeded;
        persistWorkspace();
      }
    }
    const active = workspaceChoice(documentId);
    currentModel = active ? active.model : null;
    // CONFORMANCE: REQ-PAP-284 / IT-PAP-194 — the pane-level picker is a
    // rendered projection too; sync it when switching tabs.
    renderChat();
    syncDialogModelPicker();
    renderSources();
    renderModelReadiness();
    refreshModelSubmissionAvailability();
  }

  // Issue #996 / REQ-PAP-354: the list answers before provider catalogues
  // load; while a background refresh runs, read it again until it settles.
  let catalogueReread = null;
  async function loadModelListing(fn) {
    const listing = await api('/models?function=' + encodeURIComponent(fn));
    if (listing && Array.isArray(listing.providers)) {
      modelListings[fn] = listing;
    }
    return modelListings[fn];
  }
  async function loadModels() {
    const [writingListing, models] = await Promise.all([
      api('/models?function=writing').catch(() => null),
      api('/models?legacy=1'),
    ]);
    if (writingListing && Array.isArray(writingListing.providers)) {
      modelListings.writing = writingListing;
    }
    const loading = Boolean(modelListings.writing?.catalogue_loading || models?.some(model => model.catalogue_loading));
    modelCatalogueLoading = loading;
    // Observable for tests, like data-papyrus-preferences-pending (#1088).
    document.documentElement.toggleAttribute('data-papyrus-models-loading', loading);
    if (!catalogueReread && loading) {
      catalogueReread = setTimeout(() => { catalogueReread = null; loadModels().catch(() => {}); }, 500);
    }
    if (!models || models.length === 0) {
      syncDialogModelPicker();
      refreshModelSubmissionAvailability();
      return;
    }
    modelCatalogue = models;
    availableModels = DocumentWorkspace.visibleModels(models, hiddenModelProviders, cloudModelSelection);
    if (seedInitialWorkspaceProfiles()) persistWorkspace();
    const activeChoice = conversationChoice();
    const fallback = !loading ? firstReadyWritingChoice(modelListings.writing) : null;
    const nextChoice = activeChoice || fallback;
    if (nextChoice) {
      await applyCurrentChoice(nextChoice, { explicit: false });
    } else {
      currentModel = null;
      syncDialogModelPicker();
      renderModelReadiness();
    }
    refreshModelSubmissionAvailability();
    if (typeof settingsPages !== 'undefined') {
      const hasOpenMenu = () => Boolean(document.querySelector('#settings-dialog .cselect-menu:not([hidden])'));
      if (settingsPages.isOpen?.('preparation')) {
        const before = JSON.stringify(modelListings.library_preparation || null);
        await loadModelListing('library_preparation').catch(() => null);
        if (JSON.stringify(modelListings.library_preparation || null) !== before && !hasOpenMenu()) {
          settingsPages.rerender?.('preparation');
        }
      } else if (settingsPages.isOpen?.('ambient')) {
        const before = JSON.stringify([modelListings.ambient_feedback || null, modelListings.ambient_revision || null]);
        await Promise.all([
          loadModelListing('ambient_feedback').catch(() => null),
          loadModelListing('ambient_revision').catch(() => null),
        ]);
        if (JSON.stringify([modelListings.ambient_feedback || null, modelListings.ambient_revision || null]) !== before && !hasOpenMenu()) {
          settingsPages.rerender?.('ambient');
        }
      } else if (settingsPages.isOpen?.('models') && !hasOpenMenu()) {
        settingsPages.rerender?.('models');
      } else if (settingsPages.isOpen?.('providers')) {
        settingsPages.rerender?.('providers');
      }
    }
  }

  let modelPreparePoll = null;
  let nativePrepareApproved = false;
  let modelPreparationState = { visible: false, status: '', actionVisible: false, actionDisabled: false };
  function updateModelPreparation(next) {
    modelPreparationState = { ...next };
    updateChatComposer({ modelPreparation: modelPreparationState });
  }
  function stopModelPreparePoll() {
    if (!modelPreparePoll) return;
    clearInterval(modelPreparePoll);
    modelPreparePoll = null;
  }
  function startModelPreparePoll() {
    if (modelPreparePoll) return;
    modelPreparePoll = setInterval(() => { loadModels().catch(() => {}); }, 1500);
  }
  function renderModelReadiness() {
    const model = availableModels.find(entry => entry.id === currentModel);
    if (!model || !model.local || model.ready) {
      updateModelPreparation({ visible: false, status: '', actionVisible: false, actionDisabled: false });
      nativePrepareApproved = false;
      stopModelPreparePoll();
      if (model && model.ready) hideModelLoadDialog();
      return;
    }
    if (model.preparing || nativePrepareApproved) {
      updateModelPreparation({ visible: true, status: t('load.composerLoading'), actionVisible: false, actionDisabled: true });
      startModelPreparePoll();
      return;
    }
    if (model.prepare_fact) {
      updateModelPreparation({ visible: true, status: t('load.composerFailed', { fact: model.prepare_fact }), actionVisible: true, actionDisabled: false });
      stopModelPreparePoll();
      return;
    }
    const size = Number.isFinite(model.download_bytes) ? formatFileSize(model.download_bytes) : t('load.unknownSize');
    updateModelPreparation({ visible: true, status: t('load.composerNeedsDownload', { size }), actionVisible: true, actionDisabled: false });
    stopModelPreparePoll();
  }
  async function prepareModelByRef(modelRef, modelLabel) {
    if (!modelRef) return;
    nativePrepareApproved = true;
    updateModelPreparation({ visible: true, status: t('load.composerLoading'), actionVisible: false, actionDisabled: true });
    showModelLoadDialog(modelLabel || modelRef);
    try {
      await api('/models/' + encodeURIComponent(modelRef) + '/prepare', { method: 'POST' });
    } catch (_) { /* a later send still starts the existing load path */ }
    startModelPreparePoll();
    loadModels().catch(() => {});
  }
  async function prepareSelectedModel() {
    const model = availableModels.find(entry => entry.id === currentModel);
    if (!model || !model.local || model.ready || model.preparing) return;
    await prepareModelByRef(currentModel, model.label);
  }
  chatHooks.prepareModel = prepareSelectedModel;
  if (modelLoadDialog) {
    modelLoadDialog.addEventListener('close', () => renderModelReadiness());
  }

  // DET-PAP-151 / REQ-PAP-168: acquisition state lives here — the surface
  // that already discusses models — one plain sentence per phase, and never
  // anything inside the composer. Ready renders nothing at all: the
  // microphone itself is the evidence, and an author who never goes looking
  // never learns the ability has machinery behind it.
  let dictationStatus = null;
  let dictationComposerState = { available: false, preparing: false, opening: false, recording: false };
  function updateDictationComposer(patch) {
    dictationComposerState = { ...dictationComposerState, ...patch };
    const active = dictationComposerState.opening || dictationComposerState.recording;
    updateChatComposer({ dictation: { ...dictationComposerState,
      available: active || dictationComposerState.available,
      preparing: !active && dictationComposerState.preparing,
    } });
    if (documentSwitcher) renderDocumentTabs();
  }
  function renderDictationStatus(payload) {
    const note = el('dictation-status');
    dictationStatus = payload;
    document.dispatchEvent(new CustomEvent('papyrus:dictation', { detail: payload }));
    const state = payload && payload.state;
    let text = '';
    if (state === 'preparing' && payload.total_bytes > 0) {
      text = t('dictation.preparing', {
        done: formatFileSize(payload.done_bytes || 0),
        total: formatFileSize(payload.total_bytes),
      });
    } else if (state === 'no_room') {
      text = t('dictation.noRoom', {
        needed: formatFileSize(payload.needed_bytes || 0),
        available: formatFileSize(payload.available_bytes || 0),
      });
    } else if (state === 'off') {
      text = t('dictation.off');
    } else if (state === 'failed') {
      text = t('dictation.failed', { fact: payload.fact || '' });
    }
    if (note) {
      note.textContent = text;
      note.hidden = text === '';
    }
    // Issue #996: keep the sentence in the chat's own state, so a later chat
    // redraw (a model list that settles after this) shows it rather than an
    // empty status line.
    updateChat({ dictationStatus: text || null });
    // The getting-ready sentence — a bare preparing (nothing left to fetch,
    // the ability being lifted into memory) or loading — stands where the
    // microphone will materialize, beside Send. In the models surface the
    // owner looked straight past it, twice (round five): a promise about a
    // control belongs at the control's own spot.
    const preparingHere = state === 'loading' || (state === 'preparing' && !(payload.total_bytes > 0));
    // REQ-PAP-168: the microphone exists exactly while a session could
    // start (the can_dictate bit — DET-PAP-151). It appears without a
    // reload on the poll that first reports readiness, and it never has a
    // disabled or preparing form: absent or present, nothing between.
    const available = typeof PapyrusDictation !== 'undefined' && PapyrusDictation.micVisible(payload);
    updateDictationComposer({ available, preparing: preparingHere });
  }

  // ---- Dictation capture (issue #317, DET-PAP-155, REQ-PAP-164/165).
  // Capture happens in this page (DD-115): getUserMedia from the button's
  // gesture, an AudioWorklet framing 100 ms of mono PCM, and a loopback
  // WebSocket admitted by a single-use ticket (DD-116). Committed text is
  // final (DD-117): it lands through the composer's own insertion path and
  // is never repainted. Audio goes to 127.0.0.1 and nowhere else.
  const listeningPreparation = PapyrusDictation.makeListeningPreparation();
  function listeningOwnerKey() {
    const owner = activeConversationBinding();
    return activeFingerprint + ':' + owner.kind + ':' + (owner.id || 'composer');
  }
  function clearListeningPreparation() { listeningPreparation.clear(); }
  function prepareListeningCapture() { listeningPreparation.arm(listeningOwnerKey()); }
  let dictationLive = null;
  let dictationRestart = null;
  // True from the press until the session is live or setup failed, so a
  // second click during the getting-ready window cannot start a second
  // session (the permit refusal exists server-side too; this just keeps the
  // button honest).
  let dictationStarting = false;
  let dictationDocumentId = null;
  let dictationSetupGeneration = 0;
  let dictationSetup = null;
  function dictationOwnsDocument() {
    return Boolean(dictationDocumentId && (dictationStarting || dictationSetup || dictationLive || dictationRestart));
  }
  function dictationSetupDeadline(setup, milliseconds) {
    clearTimeout(setup.timer);
    setup.timer = setTimeout(() => {
      if (dictationSetup !== setup) return;
      abortDictation();
      status(t('dictation.micFailed', { fact: 'Dictation preparation timed out. Please try again.' }));
    }, milliseconds);
  }
  function dictationRetireGraph(ctx) {
    if (!ctx) return;
    if (dictationGraph16 === ctx) dictationGraph16 = null;
    if (dictationGraphNative === ctx) dictationGraphNative = null;
    try { Promise.resolve(ctx.close()).catch(() => {}); } catch (e) {}
  }
  function dictationSelectedRange() {
    const selection = window.getSelection();
    return selection && selection.rangeCount && chatinput.contains(selection.anchorNode)
      ? selection.getRangeAt(0).cloneRange() : null;
  }

  function dictationRestoreRange(range) {
    if (!range || !chatinput.contains(range.startContainer) || !chatinput.contains(range.endContainer)) return;
    const selection = window.getSelection();
    if (!selection) return;
    selection.removeAllRanges();
    selection.addRange(range);
  }

  function dictationCharBeforeCaret() {
    const sel = window.getSelection();
    if (!sel || !sel.rangeCount || !chatinput.contains(sel.anchorNode)) return '';
    const range = sel.getRangeAt(0).cloneRange();
    range.collapse(true);
    range.setStart(chatinput, 0);
    const before = range.toString();
    return before.slice(-1);
  }

  function insertDictationText(live, text) {
    // DET-PAP-279: chrome inspection must not move speech or steal its focus.
    const chromeFocus = document.activeElement !== chatinput ? document.activeElement : null;
    const chromeSelection = chromeFocus && typeof chromeFocus.selectionStart === 'number'
      ? [chromeFocus.selectionStart, chromeFocus.selectionEnd, chromeFocus.selectionDirection] : null;
    const authorRange = live.captureEnded ? dictationSelectedRange() : null;
    const tail = live.tailRange;
    const moved = authorRange && tail && (
      authorRange.startContainer !== tail.startContainer || authorRange.startOffset !== tail.startOffset
      || authorRange.endContainer !== tail.endContainer || authorRange.endOffset !== tail.endOffset);
    chatinput.focus();
    if (live.captureEnded) dictationRestoreRange(tail);
    else if (chromeFocus) dictationRestoreRange(live.insertionRange);
    const plan = PapyrusDictation.planInsertion(live.session, live.hadSelectionAtPress);
    const sel = window.getSelection();
    if (!plan.replaceSelection && sel && sel.rangeCount && !sel.isCollapsed
        && chatinput.contains(sel.anchorNode)) {
      // Only the selection captured at press may be replaced (typing
      // semantics, once); a selection made mid-dictation is the author's
      // and collapses out of harm's way instead.
      sel.collapseToEnd();
    }
    const spaced = PapyrusDictation.joinText(dictationCharBeforeCaret(), text, plan.firstOfSession);
    if (spaced === '') {
      if (moved) dictationRestoreRange(authorRange);
      if (chromeFocus && chromeFocus.isConnected) chromeFocus.focus({ preventScroll: true });
      if (chromeSelection && chromeFocus.isConnected) chromeFocus.setSelectionRange(...chromeSelection);
      return;
    }
    document.execCommand('insertText', false, spaced);
    chatinput.dispatchEvent(new Event('input', { bubbles: true }));
    live.insertionRange = dictationSelectedRange();
    if (live.captureEnded) live.tailRange = live.insertionRange;
    if (moved) dictationRestoreRange(authorRange);
    dictationKeepCaretVisible();
    if (chromeFocus && chromeFocus.isConnected) chromeFocus.focus({ preventScroll: true });
    if (chromeSelection && chromeFocus.isConnected) chromeFocus.setSelectionRange(...chromeSelection);
  }

  chatinput.addEventListener('blur', () => {
    if (dictationLive && !dictationLive.captureEnded) {
      dictationLive.insertionRange = dictationSelectedRange() || dictationLive.insertionRange;
    }
  });

  // Typing scrolls the caret into view natively; execCommand insertion does
  // not, so a composer filling under dictation ran past its own visible
  // bottom. The adjustment rule is the pure scrollAdjustment (UT-PAP-195);
  // this applies it to the live caret and box.
  function dictationKeepCaretVisible() {
    const sel = window.getSelection();
    if (!sel || !sel.rangeCount) return;
    const range = sel.getRangeAt(0).cloneRange();
    range.collapse(false);
    let caret = range.getBoundingClientRect();
    if (caret && caret.top === 0 && caret.bottom === 0) {
      // A collapsed range at an element boundary reports no box; the
      // nearest element carries the honest one.
      const node = range.startContainer.nodeType === Node.ELEMENT_NODE
        ? range.startContainer : range.startContainer.parentNode;
      if (node && node.getBoundingClientRect) caret = node.getBoundingClientRect();
    }
    const delta = PapyrusDictation.scrollAdjustment(caret, chatinput.getBoundingClientRect());
    if (delta !== 0) chatinput.scrollTop += delta;
  }

  function dictationMarkIdle() {
    updateDictationComposer({ opening: false, recording: false });
  }

  // REQ-PAP-164 / DET-PAP-155: deadlines bound a stopped channel, not
  // recognition speed. Only actual progress renews the relative deadline.
  function dictationDrainProgress(live) {
    if (!live.captureEnded || live.closed) return;
    clearTimeout(live.drainProgressTimer);
    live.drainProgressTimer = setTimeout(() => dictationDrainExpired(live), 5000);
  }

  function dictationDrainExpired(live) {
    if (live.closed || dictationLive !== live) return;
    status(t('dictation.micFailed', { fact: 'The last words could not be finished. Please try dictating again.' }));
    dictationTeardown(live);
  }

  function dictationTeardown(live) {
    if (!live || live.closed) return;
    live.closed = true;
    live.captureEnded = true;
    clearTimeout(live.drainProgressTimer);
    clearTimeout(live.drainAbsoluteTimer);
    clearTimeout(live.openingTimer);
    // Keep ownership until graph suspension completes. A queued restart must
    // not resume the shared graph only to have this old teardown suspend it.
    if (!dictationLive) dictationLive = live;
    try { live.media && live.media.getTracks().forEach(track => track.stop()); } catch (e) {}
    try { live.source && live.source.disconnect(); } catch (e) {}
    try { live.node && live.node.disconnect(); } catch (e) {}
    // The graph is page-lifetime (module registration is per context);
    // suspend rather than close, so the next press reuses it.
    if (live.ws && live.ws.readyState <= 1) { try { live.ws.close(); } catch (e) {} }
    if (dictationLive === live && !dictationRestart) dictationMarkIdle();
    let finished = false;
    let suspensionTimer;
    const finish = () => {
      if (finished) return;
      finished = true;
      clearTimeout(suspensionTimer);
      if (dictationLive !== live) return;
      dictationLive = null;
      const restart = dictationRestart;
      dictationRestart = null;
      if (restart) {
        dictationRestoreRange(restart.range);
        startDictation();
      } else dictationDocumentId = null;
    };
    if (live.ctx && live.ctx.state === 'running') {
      const retire = () => {
        if (finished) return;
        // A late suspend may still execute; never hand this graph to a new
        // session. Closing it is best effort and cannot block handoff.
        if (dictationGraph16 === live.ctx) dictationGraph16 = null;
        if (dictationGraphNative === live.ctx) dictationGraphNative = null;
        try { Promise.resolve(live.ctx.close()).catch(() => {}); } catch (e) {}
        finish();
      };
      suspensionTimer = setTimeout(retire, 1000);
      try { Promise.resolve(live.ctx.suspend()).then(finish, retire); } catch (e) { retire(); }
    } else finish();
  }

  // The control's honest states (DET-PAP-155): quiet getting-ready from the
  // press, primary-tinted capture only from the server's own acknowledgement
  // — because the first press also loads the model, and a recording claim
  // before the session is open would be false. Audio frames are not produced
  // while getting ready, so model load cannot build a backlog.
  function dictationMarkOpening() {
    updateDictationComposer({ opening: true, recording: false });
    status(t('dictation.micOpening'));
  }
  function dictationMarkListening() {
    updateDictationComposer({ opening: false, recording: true });
    status(t('dictation.micListening'));
  }

  function dictationEndCapture(live) {
    if (live.captureEnded) return;
    live.captureEnded = true;
    live.tailRange = dictationSelectedRange() || live.insertionRange;
    dictationDrainProgress(live);
    live.drainAbsoluteTimer = setTimeout(() => dictationDrainExpired(live), 15000);
    // REQ-PAP-228 / DET-PAP-268: stop paint with the microphone, not later
    // when the existing tail-transcription exchange finally closes.
    dictationMarkIdle();
    try { live.media && live.media.getTracks().forEach(track => track.stop()); } catch (e) {}
    try { live.source && live.source.disconnect(); } catch (e) {}
    try { live.node && live.node.disconnect(); } catch (e) {}
  }

  function dictationSendFrames(live, frames) {
    if (!live.ws || live.ws.readyState !== 1) return;
    for (const frame of frames) {
      live.ws.send(PapyrusDictation.wireFrame(frame.sequence, frame.bytes));
    }
  }

  function dictationSendStop(live) {
    if (live.ws && live.ws.readyState === 1) {
      live.ws.send(JSON.stringify({ stop: true }));
    } else {
      dictationTeardown(live);
    }
  }

  // The author pressed Stop: the already-spoken tail is transcribed and
  // inserted before the session closes (REQ-PAP-164). Capture ends at the
  // author's intent — tracks stop now, so the browser's recording
  // indicator does too — while the socket stays open for the done frame.
  function stopDictation() {
    // Explicit Stop ends the status claim too, including queued restarts.
    status('');
    if (dictationRestart) {
      dictationRestart = null;
      dictationMarkIdle();
      if (!dictationLive) dictationDocumentId = null;
      return;
    }
    const live = dictationLive;
    // CONFORMANCE: REQ-PAP-164 / UT-PAP-195
    // Stop is also cancellation while permission/graph/ticket setup awaits.
    if (!live) {
      abortDictation();
      return;
    }
    if (live.captureEnded) return;
    dictationEndCapture(live);
    const out = PapyrusDictation.requestStop(live.flow, false);
    if (out.stop) dictationSendStop(live);
  }

  // Send stops capture and discards the unfinished tail: the author chose
  // the message as it stands, and half a second of tail landing in the
  // emptied composer after the send would read as a ghost.
  function abortDictation() {
    listeningPreparation.clear();
    // REQ-PAP-164 / DET-PAP-155: pending permission or graph/ticket setup
    // belongs to the authoring context that started it, even before live exists.
    dictationSetupGeneration++;
    const setup = dictationSetup;
    dictationSetup = null;
    dictationStarting = false;
    if (setup) {
      clearTimeout(setup.timer);
      if (setup.live) {
        dictationRetireGraph(setup.live.ctx);
        dictationTeardown(setup.live);
      }
    }
    dictationRestart = null;
    dictationMarkIdle();
    const live = dictationLive;
    if (!live) { dictationDocumentId = null; return; }
    dictationTeardown(live);
  }

  // One page-lifetime capture graph (DET-PAP-155): the context and its
  // registered worklet module are built at the first press and reused, so
  // later presses pay only getUserMedia and a source connect — the gap in
  // which a first word could be lost shrinks to the graph hand-off. The
  // fallback context exists because Firefox refuses a microphone stream in
  // a context at another rate; whichever context serves, it is resumed
  // (Safari creates them suspended) and suspended again at teardown.
  let dictationGraph16 = null;
  let dictationGraphNative = null;
  async function dictationCapture(media, setup) {
    const canceled = () => setup.generation !== dictationSetupGeneration;
    const build = async options => {
      const ctx = options ? new AudioContext(options) : new AudioContext();
      setup.live.ctx = ctx;
      try {
        await ctx.audioWorklet.addModule('/dictation-worklet.js');
        if (canceled()) throw new Error('Canceled dictation setup');
      } catch (error) {
        // An uninitialized graph is not reusable. Release it before fallback.
        dictationRetireGraph(ctx);
        throw error;
      }
      return ctx;
    };
    try {
      if (!dictationGraph16) {
        const ctx = await build({ sampleRate: 16000 });
        if (canceled()) { dictationRetireGraph(ctx); throw new Error('Canceled dictation setup'); }
        dictationGraph16 = ctx;
      }
      setup.live.ctx = dictationGraph16;
      if (dictationGraph16.state === 'suspended') await dictationGraph16.resume();
      if (canceled()) throw new Error('Canceled dictation setup');
      const source = dictationGraph16.createMediaStreamSource(media);
      return { ctx: dictationGraph16, source };
    } catch (e) {
      if (canceled()) throw e;
      if (!dictationGraphNative) {
        const ctx = await build(null);
        if (canceled()) { dictationRetireGraph(ctx); throw new Error('Canceled dictation setup'); }
        dictationGraphNative = ctx;
      }
      setup.live.ctx = dictationGraphNative;
      if (dictationGraphNative.state === 'suspended') await dictationGraphNative.resume();
      if (canceled()) throw new Error('Canceled dictation setup');
      return { ctx: dictationGraphNative, source: dictationGraphNative.createMediaStreamSource(media) };
    }
  }

  async function startDictation() {
    // REQ-PAP-164 / DET-PAP-155: idle capture may still have a draining
    // socket. Retain the new Start intent, rather than treating it as Stop.
    if (dictationRestart) return;
    if (dictationLive) {
      if (!dictationLive.captureEnded) { stopDictation(); return; }
      dictationRestart = { range: dictationSelectedRange() };
      dictationMarkOpening();
      return;
    }
    if (dictationStarting) return; // getting ready: the press is already taken
    if (typeof PapyrusDictation === 'undefined' || !navigator.mediaDevices) return;
    if (!dictationDocumentId) {const owner=activeConversationBinding();dictationDocumentId=owner.kind+':'+(owner.id||'composer');}
    const listeningMode = listeningPreparation.consume(listeningOwnerKey());
    dictationStarting = true;
    const setupGeneration = ++dictationSetupGeneration;
    const setupCanceled = () => setupGeneration !== dictationSetupGeneration;
    const setup = { generation: setupGeneration, live: null, timer: null };
    dictationSetup = setup;
    dictationSetupDeadline(setup, 60000);
    const selAtPress = window.getSelection();
    const insertionRange = dictationSelectedRange();
    const hadSelectionAtPress = !!(selAtPress && selAtPress.rangeCount
      && !selAtPress.isCollapsed && chatinput.contains(selAtPress.anchorNode));
    // Respond at the press itself (DET-PAP-155): the very next await may be
    // the browser's own permission dialog, and after that the model load —
    // a button that only reacts once setup finishes reads as broken.
    dictationMarkOpening();
    let media;
    try {
      media = await navigator.mediaDevices.getUserMedia({ audio: true });
    } catch (e) {
      if (!setupCanceled()) {
        clearTimeout(setup.timer); dictationSetup = null;
        dictationStarting = false;
        dictationMarkIdle(); status(t('dictation.micDenied'));
        dictationDocumentId = null;
      }
      return;
    }
    if (setupCanceled()) {
      media.getTracks().forEach(track => track.stop());
      return;
    }
    const live = {
      media, ctx: null, ws: null,
      session: PapyrusDictation.makeSession(),
      flow: PapyrusDictation.makeFlow(),
      hadSelectionAtPress,
      insertionRange,
    };
    setup.live = live;
    dictationSetupDeadline(setup, 15000);
    try {
      const capture = await dictationCapture(media, setup);
      live.ctx = capture.ctx;
      const source = capture.source;
      live.source = source;
      if (setupCanceled()) throw new Error('Canceled dictation setup');
      const node = new AudioWorkletNode(live.ctx, 'papyrus-dictation');
      live.node = node;
      const ticket = (await api('/dictation/ticket', { method: 'POST' })).ticket;
      if (setupCanceled()) throw new Error('Canceled dictation setup');
      const ws = new WebSocket('ws://' + location.host + '/dictation/stream');
      ws.binaryType = 'arraybuffer';
      live.ws = ws;
      clearTimeout(setup.timer);
      dictationSetup = null;
      live.openingTimer = setTimeout(() => {
        if (live.closed || dictationLive !== live) return;
        status(t('dictation.micFailed', { fact: 'The speech engine could not get ready. Please try again.' }));
        dictationTeardown(live);
      }, 130000);
      ws.onopen = () => {
        if (live.closed || dictationLive !== live) return;
        ws.send(JSON.stringify({ ticket, rate: live.ctx.sampleRate, listening_mode: listeningMode }));
      };
      ws.onmessage = event => {
        if (live.closed || dictationLive !== live) return;
        let frame;
        try { frame = JSON.parse(event.data); } catch (e) { return; }
        if (Number.isInteger(frame.ack)) {
          const ack = PapyrusDictation.acceptAck(live.flow, frame.ack);
          if (ack.invalid) {
            status(t('dictation.micFailed', { fact: 'invalid audio acknowledgement' }));
            dictationTeardown(live);
            return;
          }
          dictationDrainProgress(live);
          dictationSendFrames(live, ack.send);
          if (ack.stop) dictationSendStop(live);
          return;
        }
        const out = PapyrusDictation.acceptFrame(live.session, frame);
        if (out.listening) {
          if (live.captureEnded) return;
          clearTimeout(live.openingTimer);
          // DET-PAP-155: capture starts only after the model session is open.
          try {
            source.connect(node);
            node.connect(live.ctx.destination);
            dictationMarkListening();
          } catch (error) {
            status(t('dictation.micFailed', { fact: 'The microphone could not be connected. Please try again.' }));
            dictationTeardown(live);
          }
          return;
        }
        if (out.error) {
          status(t('dictation.micFailed', { fact: out.error }));
          dictationTeardown(live);
          return;
        }
        if (out.texts.some(text => text.length > 0)) dictationDrainProgress(live);
        for (const text of out.texts) insertDictationText(live, text);
        if (out.closed) dictationTeardown(live);
      };
      ws.onclose = () => dictationTeardown(live);
      ws.onerror = () => dictationTeardown(live);
      node.port.onmessage = event => {
        if (live.closed || live.captureEnded || dictationLive !== live) return;
        const bytes = PapyrusDictation.frameToBytes(event.data);
        const offered = PapyrusDictation.offerFrame(live.flow, bytes);
        dictationSendFrames(live, offered.send);
        if (offered.overload) {
          dictationEndCapture(live);
          status(t('dictation.micOverloaded'));
          const stopping = PapyrusDictation.requestStop(live.flow, true);
          if (stopping.stop) dictationSendStop(live);
        }
      };
      dictationLive = live;
      dictationStarting = false;
    } catch (e) {
      clearTimeout(setup.timer);
      if (!setupCanceled()) {
        dictationSetup = null; dictationStarting = false;
        status(t('dictation.micFailed', { fact: e && e.message ? e.message : String(e) }));
        dictationTeardown(live); dictationMarkIdle();
      } else if (!live.closed) {
        dictationRetireGraph(live.ctx);
        try { live.source && live.source.disconnect(); } catch (error) {}
      }
      try { media.getTracks().forEach(track => track.stop()); } catch (err) {}
    }
  }

  chatHooks.startDictation = startDictation;
  chatHooks.stopDictation = stopDictation;

  // ---- Skills (REQ-PAP-042): a /-triggered picker over the chat input.
  let skills = [];
  const skillPicker = el('skillpicker');
  async function loadSkills() {
    skills = (await api('/plugin-authoring/skills').catch(() => [])) || [];
  }
  window.addEventListener('papyrus:plugin-authoring-changed', () => {
    loadSkills().then(updateSkillPicker);
  });
  // DET-PAP-023: every open, re-render, and close of the list advances this
  // generation, so the delayed blur close below can tell whether it is still
  // talking about the list it was armed for (issue #296).
  let skillGeneration = 0;
  function hideSkillPicker() { skillGeneration += 1; skillPicker.hidden = true; skillPicker.innerHTML = ''; }
  function chooseSkill(name) {
    chatinput.value = '/' + name + ' ';
    hideSkillPicker();
    chatinput.focus();
  }
  function moveSkillActive(dir) {
    const items = [...skillPicker.querySelectorAll('.sk')];
    if (!items.length) return;
    let i = items.findIndex(x => x.classList.contains('active'));
    items.forEach(x => x.classList.remove('active'));
    i = (i < 0 ? (dir > 0 ? 0 : items.length - 1) : (i + dir + items.length) % items.length);
    items[i].classList.add('active');
    items[i].scrollIntoView({ block: 'nearest' });
  }
  function updateSkillPicker() {
    skillGeneration += 1;
    // Only while typing a bare "/prefix" at the very start (no space yet).
    const m = chatinput.value.match(/^\/([A-Za-z0-9_-]*)$/);
    if (!m || !skills.length) { hideSkillPicker(); return; }
    const prefix = m[1].toLowerCase();
    const matches = skills.filter(s => s.name.toLowerCase().startsWith(prefix));
    if (!matches.length) { hideSkillPicker(); return; }
    skillPicker.innerHTML = '';
    for (const s of matches) {
      const b = Signal.button({
        baseClass: false,
        className: 'sk',
        content: [Signal.node('b', { text: '/' + s.name }), Signal.node('small', { text: s.description })],
      });
      b.dataset.name = s.name;
      b.onmousedown = ev => { ev.preventDefault(); chooseSkill(s.name); };
      skillPicker.appendChild(b);
    }
    skillPicker.firstChild.classList.add('active');
    skillPicker.hidden = false;
  }

  // ---- Referenced documents (REQ-PAP-153, DET-PAP-135): an @-triggered picker
  // over the chat input, offering the active identity's own documents.
  //
  // Choosing one attaches it as a source *and* leaves its title in the sentence
  // the author is writing (DD-099), so a message can say which of several
  // attached documents it means. The composer is where the author already is,
  // so the whole affordance is operable from the keyboard — a picker that
  // needed a pointer would be a worse route than the copying it replaces.
  const referencePicker = el('referencepicker');
  // DET-PAP-135 latest-input-wins: the updater runs once per input event and
  // awaits that filter's bounded offer, so several invocations are routinely
  // in flight. Every invocation and every close advances this epoch; a
  // completion that no longer holds it renders nothing and hides nothing.
  // Without the epoch, a keystroke burst's late completions re-opened the list
  // with progressively narrower stale filters after a choice had closed it,
  // and a close landing just before Enter turned that Enter into a send of a
  // half-typed sentence (issue #292).
  let referenceEpoch = 0;
  let referenceQuery = null;
  let referenceRows = [];
  // Issue #1434: the library folders matching the filter, from its first page.
  let referenceFolders = [];
  let referenceHasMore = false;
  let referenceNextOffset = 0;
  let referenceLoad = null;
  let referenceLoadGeneration = 0;
  let referenceMoving = false;

  function resetReferencePages() {
    referenceLoadGeneration += 1;
    referenceQuery = null;
    referenceRows = [];
    referenceFolders = [];
    referenceHasMore = false;
    referenceNextOffset = 0;
    referenceLoad = null;
  }

  function hideReferencePicker() {
    referenceEpoch += 1;
    referencePicker.hidden = true;
    referencePicker.replaceChildren();
    resetReferencePages();
    chatinput.removeAttribute('aria-activedescendant');
  }

  /// The `@token` the caret currently sits in, if any. Not every `@` opens the
  /// picker: it must begin the message or follow whitespace, so an author can
  /// still type an email address.
  function referenceToken() {
    return Mentions.mentionToken(composerPlainValue(), chatinput.selectionStart);
  }

  function referencesAllowed() {
    return conversationComposerCapabilities().context && activeConversationBinding().editable;
  }

  function referenceTitle(doc) {
    return doc.title || t('docactions.untitled');
  }

  async function updateReferencePicker() {
    const epoch = ++referenceEpoch;
    try {
      await renderReferencePicker(epoch);
    } catch (err) {
      // The failure path holds the epoch too (DET-PAP-135): a stale rejection
      // closing the offer is the same bug as a stale render opening it — it was
      // exactly the close that landed just before an author's Enter and turned
      // the choice into a send. A live failure still closes, so an error can
      // never wedge the offer open.
      console.error('[papyrus] reference picker failed', err);
      if (epoch === referenceEpoch) hideReferencePicker();
    }
  }

  function referenceMatches() {
    const token = referenceToken();
    if (!token) return [];
    const query = token.query.toLowerCase();
    const owner = activeConversationBinding();
    const openId = owner.kind === 'document' ? owner.id : null;
    return referenceRows
      // DD-100: a document the author put away is not offered, and referencing
      // never brings one back. The open document is excluded because this chat
      // already reads it.
      .filter(doc => !doc.archived && doc.id !== openId)
      .map(doc => ({ doc, at: referenceTitle(doc).toLowerCase().indexOf(query) }))
      .filter(entry => !query || entry.at >= 0)
      // Titles that start with what was typed first, then the rest — each group
      // keeping the server's most-recently-modified order.
      .sort((left, right) => (left.at === 0 ? 0 : 1) - (right.at === 0 ? 0 : 1));
  }

  /// Issue #1424: the whole offer — the action row, this chat's folders and
  /// files, then the documents — as one ordered list of rows. Issue #1434:
  /// the library's matching folders are mixed into the document rows.
  function referenceOfferRows() {
    const token = referenceToken();
    if (!token) return [];
    return Mentions.offerRows(token.query, chatSources, referenceMatches().map(entry => entry.doc),
      referenceFolders, { complete: !referenceHasMore, titleOf: referenceTitle });
  }

  function offerRowCopy(row) {
    if (row.kind === 'choose') return [t('sources.chooseFolderOrFile'), t('sources.chooseFolderOrFileDetail')];
    if (row.kind === 'source') {
      return [row.source.name, row.source.kind === 'disk_file' ? t('sources.diskFileMeta') : t('sources.folderMeta')];
    }
    if (row.kind === 'folder') return [row.folder.name, t('sources.libraryFolderDescription')];
    return [referenceTitle(row.doc), t('sources.referenceDescription')];
  }

  function paintReferenceOptions(rows, append) {
    const start = append ? referencePicker.querySelectorAll('.sk').length : 0;
    const active = append ? -1 : Mentions.initialHighlight(rows);
    if (!append) referencePicker.replaceChildren();
    rows.slice(start).forEach((row, offset) => {
      const index = start + offset;
      const [title, detail] = offerRowCopy(row);
      const option = Signal.button({
        baseClass: false,
        className: ['sk', index === active ? 'active' : ''].filter(Boolean),
        content: [
          Signal.node('b', { text: title }),
          Signal.node('small', { text: detail }),
        ],
        attributes: {
          id: 'reference-option-' + index,
          role: 'option',
          'aria-selected': index === active ? 'true' : 'false',
        },
      });
      if (row.kind === 'choose') option.dataset.choose = 'true';
      else if (row.kind === 'source') option.dataset.source = row.source.id;
      else if (row.kind === 'folder') option.dataset.libraryFolder = row.folder.id;
      else option.dataset.document = row.doc.id;
      option.onmousedown = event => { event.preventDefault(); chooseOfferRow(option); };
      referencePicker.appendChild(option);
    });
  }

  function activateReference(index) {
    const items = [...referencePicker.querySelectorAll('.sk')];
    const item = items[index];
    if (!item) return;
    items.forEach(row => { row.classList.remove('active'); row.setAttribute('aria-selected', 'false'); });
    item.classList.add('active');
    item.setAttribute('aria-selected', 'true');
    item.scrollIntoView({ block: 'nearest' });
    chatinput.setAttribute('aria-activedescendant', item.id);
  }

  async function loadReferencePage(requested, epoch) {
    if (referenceQuery !== requested) {
      referenceLoadGeneration += 1;
      referenceQuery = requested;
      referenceRows = [];
      referenceFolders = [];
      referenceHasMore = true;
      referenceNextOffset = 0;
      referenceLoad = null;
    }
    if (referenceLoad) return referenceLoad;
    if (!referenceHasMore && referenceRows.length) return;
    const offset = referenceNextOffset;
    const generation = referenceLoadGeneration;
    // One bounded page. A different filter must not reuse an earlier page,
    // and this path must not call GET /documents.
    referenceLoad = api('/library/mentions?limit=9&offset=' + offset + '&q=' + encodeURIComponent(requested))
      .then(offer => {
        if (epoch !== referenceEpoch || referenceQuery !== requested || generation !== referenceLoadGeneration) return;
        const docs = (offer && offer.documents) || [];
        referenceRows.push(...docs);
        if (offset === 0) referenceFolders = (offer && offer.folders) || [];
        referenceHasMore = !!(offer && offer.has_more);
        referenceNextOffset = offer && Number.isFinite(offer.next_offset) ? offer.next_offset : offset + docs.length;
      })
      .catch(() => {
        if (epoch === referenceEpoch && referenceQuery === requested && generation === referenceLoadGeneration) referenceHasMore = false;
      })
      .finally(() => {
        if (generation === referenceLoadGeneration) referenceLoad = null;
      });
    return referenceLoad;
  }

  async function renderReferencePicker(epoch) {
    if (!referenceToken() || !referencesAllowed()) { hideReferencePicker(); return; }
    const requested = referenceToken().query;
    // A repeat of the filter keeps the pages already loaded. Only a new
    // filter, or the first page, starts a request.
    if (referenceQuery === requested && referenceRows.length) return;
    await loadReferencePage(requested, epoch);
    // A newer keystroke or a choice owns the picker now; this completion is
    // history and must neither render nor hide anything.
    if (epoch !== referenceEpoch) return;
    const token = referenceToken();
    if (!token) { hideReferencePicker(); return; }
    if (token.query !== requested) return;
    const rows = referenceOfferRows();
    if (!rows.length) { hideReferencePicker(); return; }
    paintReferenceOptions(rows, false);
    referencePicker.hidden = false;
    chatinput.setAttribute('aria-activedescendant', 'reference-option-' + Mentions.initialHighlight(rows));
  }

  /**
   * Replace the `@token` the author was typing with a pill (DD-102).
   *
   * The pill is `contenteditable="false"`, which is what makes the browser
   * treat it as one object: the caret steps over it, one Backspace removes all
   * of it, and a selection takes it whole or not at all. It carries the source
   * id, so the correspondence survives everything a title would not.
   *
   * The token carries its own `end`, because the word being replaced is the one
   * the choice was made *for* and the author may have moved on from it while
   * the attach was in flight (issue #331). When they have, the caret must stay
   * where they are writing rather than jumping back to the pill.
   */
  function insertMention(token, sourceId, title) {
    if (!sourceId) return;
    const text = composerPlainValue();
    const caret = chatinput.selectionStart;
    const end = token.end == null ? caret : token.end;
    const after = text.slice(end);
    const pill = document.createElement('span');
    pill.className = Mentions.MENTION_CLASS;
    pill.setAttribute('contenteditable', 'false');
    pill.setAttribute(Mentions.SOURCE_ATTR, sourceId);
    pill.textContent = '@' + title;
    // One space after the pill, never two: the sentence needs somewhere to
    // carry on from, but when the mention lands mid-sentence the space is
    // already there in what follows.
    const gap = /^\s/.test(after) ? '' : ' ';
    const afterPill = token.start + pill.textContent.length + gap.length;
    const range = typeof rangeForPlainOffsets === 'function' ? rangeForPlainOffsets(token.start, end) : null;
    if (range) {
      withoutMentionSync(() => {
        range.deleteContents();
        if (gap) range.insertNode(document.createTextNode(gap));
        range.insertNode(pill);
      });
      setComposerCaret(caret > end ? caret + (afterPill - end) : afterPill);
      chatinput.dispatchEvent(new Event('input', { bubbles: true }));
      chatinput.focus();
      return;
    }
    const before = text.slice(0, token.start);
    // Fallback rebuild when range mapping is unavailable (e.g. minimal shims).
    const kept = [...chatinput.querySelectorAll('.' + Mentions.MENTION_CLASS)];
    withoutMentionSync(() => {
      chatinput.replaceChildren();
      appendComposerText(before, kept);
      chatinput.appendChild(pill);
      if (gap) chatinput.appendChild(document.createTextNode(gap));
      appendComposerText(after, kept);
    });
    // Writing at the token — the ordinary case — leaves the caret after the
    // pill so the sentence carries on. Writing further along leaves the author
    // where they are, shifted by however much the splice changed the length.
    setComposerCaret(caret > end ? caret + (afterPill - end) : afterPill);
    chatinput.dispatchEvent(new Event('input', { bubbles: true }));
    chatinput.focus();
  }

  /**
   * Append serialized text, restoring any mention whose exact rendering it
   * contains — so rewriting the composer never demotes a pill the author
   * placed earlier into the letters it happens to be made of.
   */
  function appendComposerText(text, pills) {
    let rest = text;
    while (rest) {
      const next = pills
        .map(pill => ({ pill, at: rest.indexOf(pill.textContent) }))
        .filter(entry => entry.at >= 0)
        .sort((left, right) => left.at - right.at)[0];
      if (!next) break;
      if (next.at > 0) chatinput.appendChild(document.createTextNode(rest.slice(0, next.at)));
      chatinput.appendChild(next.pill);
      rest = rest.slice(next.at + next.pill.textContent.length);
    }
    if (rest) chatinput.appendChild(document.createTextNode(rest));
  }

  async function moveReferenceActive(dir) {
    if (referenceMoving) return;
    referenceMoving = true;
    try {
      const items = [...referencePicker.querySelectorAll('.sk')];
      if (!items.length) return;
      let index = items.findIndex(item => item.classList.contains('active'));
      if (index < 0) index = 0;
      const next = index + dir;
      // Down past the last row loads the next page. Neither direction wraps.
      if (next >= items.length) {
        if (dir > 0 && referenceHasMore) {
          const epoch = referenceEpoch;
          const requested = referenceQuery;
          const before = items.length;
          await loadReferencePage(requested, epoch);
          if (epoch !== referenceEpoch) return;
          paintReferenceOptions(referenceOfferRows(), true);
          if (referencePicker.querySelectorAll('.sk').length > before) activateReference(before);
        }
        return;
      }
      if (next < 0) return;
      activateReference(next);
    } finally {
      referenceMoving = false;
    }
  }

  referencePicker.addEventListener('scroll', () => {
    if (referencePicker.hidden || !referenceHasMore || referenceLoad) return;
    const remaining = referencePicker.scrollHeight - referencePicker.scrollTop - referencePicker.clientHeight;
    if (remaining > 24) return;
    const epoch = referenceEpoch;
    const requested = referenceQuery;
    loadReferencePage(requested, epoch).then(() => {
      if (epoch !== referenceEpoch) return;
      paintReferenceOptions(referenceOfferRows(), true);
    });
  });
  referencePicker.addEventListener('wheel', event => {
    if (referencePicker.hidden || event.deltaY <= 0 || !referenceHasMore) return;
    const atEnd = referencePicker.scrollTop + referencePicker.clientHeight >= referencePicker.scrollHeight - 4;
    if (!atEnd) return;
    event.preventDefault();
    const epoch = referenceEpoch;
    const requested = referenceQuery;
    loadReferencePage(requested, epoch).then(() => {
      if (epoch !== referenceEpoch) return;
      paintReferenceOptions(referenceOfferRows(), true);
    });
  }, { passive: false });

  async function recognizePastedMentions(pasted, jsStart) {
    if (!pasted || !pasted.includes('@') || !referencesAllowed()) return;
    let resolved;
    try {
      resolved = await api('/library/mentions/resolve', {
        method: 'POST',
        body: JSON.stringify({ text: pasted }),
      });
    } catch (_) {
      return;
    }
    const mentions = (resolved && resolved.mentions) || [];
    if (!mentions.length) return;
    hideReferencePicker();
    const chars = [...pasted];
    const ordered = [...mentions].sort((left, right) => right.start - left.start);
    for (const mention of ordered) {
      const relStart = chars.slice(0, mention.start).join('').length;
      const relEnd = chars.slice(0, mention.end).join('').length;
      const start = jsStart + relStart;
      const end = jsStart + relEnd;
      const expected = chars.slice(mention.start, mention.end).join('');
      if (composerPlainValue().slice(start, end) !== expected) continue;
      await attachResolvedMention(mention.document_id, mention.title, { start, end }, expected);
    }
  }

  async function attachResolvedMention(documentId, title, token, expected) {
    if (!referencesAllowed()) return;
    const owner = activeConversationBinding();
    try {
      const state = await api(owner.apiBase + '/sources/references', {
        method: 'POST',
        body: JSON.stringify({ document: documentId }),
      });
      if (!owner.ownsView() || !conversationComposerCapabilities(owner).context) return;
      if (composerPlainValue().slice(token.start, token.end) !== expected) return;
      chatSources = state.sources || [];
      renderSources();
      const attached = chatSources.find(source => source.path === 'document://library/' + documentId);
      insertMention(token, attached && attached.id, title);
      setSourceMessage(t('sources.referenceAttached', { title }));
    } catch (err) {
      if (owner.ownsView() && conversationComposerCapabilities(owner).context) setSourceMessage(err.message);
    }
  }

  /// Whichever kind of row was chosen, from the pointer or the keyboard.
  function chooseOfferRow(option) {
    if (option.dataset.choose) return chooseNewSources();
    const title = option.querySelector('b').textContent;
    if (option.dataset.source) return chooseAttachedSource(option.dataset.source, title);
    if (option.dataset.libraryFolder) return chooseLibraryFolder(option.dataset.libraryFolder, title);
    return chooseReference(option.dataset.document, title);
  }

  /// Issue #1434: attach a folder of the library and name it where `@` was
  /// typed, exactly as choosing a document does.
  async function chooseLibraryFolder(folderId, name) {
    const chosenFor = referenceToken();
    hideReferencePicker();
    if (!referencesAllowed()) return;
    const owner = activeConversationBinding();
    try {
      const state = await api(owner.apiBase + '/sources/library-folders', {
        method: 'POST',
        body: JSON.stringify({ folder: folderId }),
      });
      if (!owner.ownsView() || !conversationComposerCapabilities(owner).context) return;
      chatSources = state.sources || [];
      renderSources();
      const attached = chatSources.find(source => source.kind === 'library_folder'
        && source.path === 'folder://library/' + folderId);
      const at = Mentions.locateMentionToken(composerPlainValue(), chosenFor);
      if (at && attached) {
        insertMention(at, attached.id, attached.name);
        setSourceMessage(t('sources.referenceAttached', { title: attached.name }));
      } else {
        setSourceMessage(t('sources.referenceAttachedUnnamed', { title: name }));
      }
    } catch (err) {
      if (owner.ownsView() && conversationComposerCapabilities(owner).context) setSourceMessage(err.message);
    }
    chatinput.focus();
  }

  /// Issue #1424: a folder or file this chat can already read is named in the
  /// sentence; nothing is attached, because it already is.
  function chooseAttachedSource(sourceId, name) {
    const chosenFor = referenceToken();
    hideReferencePicker();
    const at = Mentions.locateMentionToken(composerPlainValue(), chosenFor);
    if (at && chatSources.some(source => source.id === sourceId)) insertMention(at, sourceId, name);
    chatinput.focus();
  }

  /// Issue #1424: choose new folders or files through the same chooser and
  /// approval as the add control, then name each one where `@` was typed.
  /// Cancelling leaves the sentence exactly as it was written.
  async function chooseNewSources() {
    const chosenFor = referenceToken();
    hideReferencePicker();
    if (!referencesAllowed()) return;
    const owner = sourceRequestOwner();
    try {
      const result = await approveChosenSources(owner);
      if (!result || !result.allowed || !sourceRequestIsCurrent(owner)) return;
      const attached = result.items
        .map(item => chatSources.find(source => source.path === item.path
          && (item.kind === 'file' ? source.kind === 'disk_file' : source.kind === 'folder' || !source.kind)))
        .filter(Boolean);
      let at = Mentions.locateMentionToken(composerPlainValue(), chosenFor);
      if (!at) {
        setSourceMessage(t('sources.sourcesAttachedUnnamed'));
        return;
      }
      for (const source of attached) {
        insertMention(at, source.id, source.name);
        const caret = chatinput.selectionStart;
        at = { start: caret, end: caret };
      }
      setSourceMessage(result.copy.allowed);
    } catch (err) {
      if (!sourceRequestIsCurrent(owner) || isChooserCancellation(err)) return;
      setSourceMessage(err.message, 'error');
    } finally {
      chatinput.focus();
    }
  }

  async function chooseReference(documentId, title) {
    // The token this choice was made *for*, read before anything else can move
    // the caret. What comes back after the request is a token, not necessarily
    // this one — see below (issue #331).
    const chosenFor = referenceToken();
    hideReferencePicker();
    if (!referencesAllowed()) return;
    const owner=activeConversationBinding();
    const openId=owner.id;
    try {
      const state = await api(owner.apiBase + '/sources/references', {
        method: 'POST',
        body: JSON.stringify({ document: documentId }),
      });
      if (!owner.ownsView() || !conversationComposerCapabilities(owner).context) return;
      chatSources = state.sources || [];
      renderSources();
      // The capability id of the source just attached — the pill carries this
      // rather than the title, so a rename or a retype around it cannot break
      // the correspondence between the sentence and the source list.
      const attached = chatSources.find(source => source.path === 'document://library/' + documentId);
      // DD-099: the mention stays in the sentence. Without it the author has no
      // way to say which of two attached documents they mean, and "compare
      // them" is the only sentence left to write.
      //
      // Find the word this choice was made for, rather than reading whatever
      // token happens to be under the caret now. Re-reading alone protects
      // against stale offsets and not at all against the author having typed
      // on: by then there may be a different `@word` at the caret, and splicing
      // there renames what they are writing while the document they reached for
      // sits attached and unnamed (issue #331).
      const at = Mentions.locateMentionToken(composerPlainValue(), chosenFor);
      if (at) {
        insertMention(at, attached && attached.id, title);
        setSourceMessage(t('sources.referenceAttached', { title }));
      } else {
        // The word is gone — edited away, deleted, or pushed along by an edit
        // before it. Leave the author's text exactly as they wrote it and say
        // so: an attach that produced no mention must not look identical to one
        // that produced the right one.
        setSourceMessage(t('sources.referenceAttachedUnnamed', { title }));
      }
    } catch (err) {
      // A failure must not also cost the author what they were writing, so the
      // typed text is left exactly as it is.
      if (owner.ownsView() && conversationComposerCapabilities(owner).context) setSourceMessage(err.message);
    }
    chatinput.focus();
  }

  Signal.adoptStatic({ root: document });
  return init();
