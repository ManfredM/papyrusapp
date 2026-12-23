  // DET-PAP-009: token from URL fragment -> sessionStorage, fragment stripped.
  const frag = new URLSearchParams(location.hash.slice(1));
  if (frag.get('token')) {
    sessionStorage.setItem('papyrus-token', frag.get('token'));
    history.replaceState(null, '', location.pathname + location.search);
  }
  const token = sessionStorage.getItem('papyrus-token');

  const el = id => document.getElementById(id);
  // REQ-PAP-228 / DET-PAP-202: every feature composes the same framework-free
  // Signal constructors; domain fragments do not own component anatomy.
  const Signal = window.PapyrusSignal;
  let referenceController = null;
  let referenceIdentity = null;
  let referenceRoot = null;
  let referenceVisible = false;

  let referenceRequest = 0;
  let referenceToggle = null;
  let referenceHeaderActions = null;

  // --- Interface localization composition (issue #136, DET-PAP-076/077/079) --
  const browserI18n = PapyrusI18nBrowser.create({
    runtime: PapyrusI18n,
    catalogs: PapyrusLocales,
    storage: window.localStorage,
    environment: (navigator.languages && navigator.languages.length)
      ? navigator.languages : [navigator.language || 'en'],
    document,
    IntlImpl: Intl,
    reload: () => location.reload(),
  });
  const { t, has, fmtDateTime, localeStore } = browserI18n;
  // Issue #464: every Dialog composition reads the copy its caller leaves out
  // from `dialogs.<id>.<key>`. Placeholders such as {name} stay for the
  // composition to fill.
  const dialogCopyKeys = Object.keys((PapyrusLocales && PapyrusLocales.en) || {}).filter(key => key.startsWith('dialogs.'));
  const keepPlaceholders = new Proxy({}, { get: (_, name) => (typeof name === 'string' ? '{' + name + '}' : undefined), has: () => true });
  window.PapyrusDialogControllers?.setCopyResolver?.(id => {
    const prefix = 'dialogs.' + id + '.';
    const copy = {};
    for (const key of dialogCopyKeys) if (key.startsWith(prefix)) copy[key.slice(prefix.length)] = t(key, keepPlaceholders);
    return copy;
  });
  const {
    identityPresentation, identityTabScrollState, applyFingerprint,
  } = window.PapyrusIdentityPresentation;
  function renderIdentityFingerprint(element, value, options = {}) {
    const labelKey = options.full
      ? 'identity.fullFingerprintTooltip'
      : options.peer ? 'identity.peerFingerprintTooltip' : 'identity.fingerprintTooltip';
    return applyFingerprint(element, value, {
      full: options.full === true,
      label: t(labelKey),
    });
  }
  function identityFingerprintNode(value, options = {}) {
    const node = document.createElement('code');
    renderIdentityFingerprint(node, value, options);
    return node;
  }
  // DET-PAP-268: the header is one composition, re-rendered whole from this
  // model; no code mutates its descendants. Feature slices arrive through
  // updateHeader as each feature initializes inside this shared closure.
  // Handlers in the model are stable closures delegating to headerHooks, so a
  // feature binding its behavior never needs a re-render; anatomy changes do.
  const headerHooks = {};
  // Issue #1143 / DET-PAP-275: API keys, storage and plugins are managed inside
  // Settings. Each owner keeps its state and API calls, registers its page model
  // and actions here, and asks Settings to re-render that page when it changes.
  const settingsPages = { owners: {}, rerender: () => {}, isOpen: () => false };
  const hook = name => (...args) => headerHooks[name] && headerHooks[name](...args);
  const headerModel = {
    title: '',
    documentIdentityVisible: false,
    onLibrary: hook('library'),
    versionBadge: null,
    exportBadge: null,
    history: null,
    actions: {},
    sharing: { newCount: 0, attentionCount: 0 },
    peopleName: '',
    outgoingQueue: { visible: false, onClick: hook('outgoingQueue') },
    share: { visible: false, disabled: true, onClick: hook('share') },
    peers: { visible: true, onClick: hook('peers') },
    people: { visible: true, onClick: hook('people') },
    settings: { visible: true, tooltip: true, onClick: hook('settings') },
    providerKeys: { visible: false, onClick: hook('providerKeys') },
    plugins: { visible: false, onClick: hook('plugins') },
    firstOpen: { visible: false, onClick: hook('firstOpen') },
    mode: { visible: false, onClick: hook('mode') },
    language: { visible: false },
    chatToggle: { visible: true, tooltip: true, compactOnly: false, onClick: hook('chatToggle') },
    designs: { visible: true, enabled: false, current: false },
    designSelect: { visible: true, enabled: false },
    dropHint: false,
    locked: false,
  };
  let workspaceStartupReady = false;
  const headerEnhancers = [];
  let headerEl = document.querySelector('[data-surface-mount="header"]');
  var libraryHeaderObserver;
  let designEl = null;
  function renderHeader() {
    // DET-PAP-282: construction reparents retained workspace children, so
    // capture focus before invoking the constructor, not after it blurs them.
    const active = document.activeElement && headerEl.contains && headerEl.contains(document.activeElement)
      ? document.activeElement : null;
    const selection = active && typeof active.selectionStart === 'number'
      ? [active.selectionStart, active.selectionEnd, active.selectionDirection] : null;
    const next = Signal.headerBar({
      document,
      twoRow: false,
      labels: {
        library: t('folders.root'), clone: t('header.clone'),
        createVersion: t('version.openInitial'),
        email: t('header.email'), download: t('header.download'),
        outgoingQueue: t('header.outgoingQueue'),
        share: t('header.share'), communications: t('header.communications'),
        peers: t('header.communications'), people: t('header.people'),
        print: t('header.print'), clearValues: t('header.clearValues'), design: t('chat.design'), model: t('header.model'),
        offerInStore: t('store.offerAction'),
        providerKeys: t('header.providerKeys'), plugins: t('plugins.title'),
        settings: t('settings.title'),
        firstOpen: t('header.firstOpen'),
        language: t('app.language.label'), mode: t('header.mode'),
        chatToggle: t('header.chatToggle'), dropImport: t('notice.dropImport'),
        designs: t('designWorkspace.menu'),
        tools: t('library.workspace'),
      },
      ...headerModel,
      // REQ-PAP-416 (issue #1697): Offer in the Store, for an identity that may offer.
      actions: { ...headerModel.actions, offerInStore: typeof offerInStoreAction === 'function' ? offerInStoreAction() : { visible: false } },
      // REQ-PAP-367 / DET-PAP-362 (issue #1191): navigation lives in the rail;
      // the toolbar keeps the visible workspace's own tools.
      rail: true, brand: false,
      railMenu: { label: t('rail.label'), attention: railAttention(), expanded: railOpen, onClick: () => setRailOpen(!railOpen) },
      overflowActions: { label: t('header.moreDocumentActions') },
      // REQ-PAP-333 / DET-PAP-328: each owner supplies only its relevant
      // chrome. Settings owns Introduction; Dialog stays a shared control.
      firstOpen: { ...headerModel.firstOpen, visible: false },
      chatToggle: { ...headerModel.chatToggle, label: t('header.chatToggle'), compactOnly: false },
      viewActions: workspaceStartupReady && typeof designWorkspaceOpen === 'function' && designWorkspaceOpen() ? null : referenceHeaderActions,
      ...(workspaceStartupReady && typeof designWorkspaceOpen === 'function' && designWorkspaceOpen() ? designHeaderProjection() : {}),
      ...(libraryWorkspaceVisible ? libraryHeaderProjection():{}),
      ...(peopleWorkspaceShown() && !settingsWorkspaceShown() ? peopleHeaderProjection() : {}),
      ...(sharingWorkspaceShown() && !peopleWorkspaceShown() && !settingsWorkspaceShown() ? sharingHeaderProjection() : {}),
      ...(storeWorkspaceShown() && !sharingWorkspaceShown() && !peopleWorkspaceShown() && !settingsWorkspaceShown() ? storeHeaderProjection() : {}),
      ...(settingsWorkspaceShown() ? settingsHeaderProjection() : {}),
      ...(referenceVisible && !settingsWorkspaceShown() ? {designSelect:{...headerModel.designSelect,visible:false},history:{visible:false},actions:{},designs:{visible:false},share:{visible:false},people:{visible:false},outgoingQueue:{visible:false},peers:{visible:false},settings:{visible:false},providerKeys:{visible:false},plugins:{visible:false},firstOpen:{visible:false},language:{visible:false},mode:{visible:false},chatToggle:{visible:false}} : {}),
    });
    headerEl.replaceWith(next);
    headerEl = next;
    // REQ-PAP-359 / DET-PAP-352: arrange the compact drawer below the
    // current toolbar; observe geometry rather than guessing row heights.
    libraryHeaderObserver?.disconnect();
    if (libraryWorkspaceVisible) {
      const arrange = () => document.body.style.setProperty('--library-toolbar-bottom', headerEl.getBoundingClientRect().bottom + 'px');
      arrange();libraryHeaderObserver = new ResizeObserver(arrange);libraryHeaderObserver.observe(headerEl);
    } else {
      libraryHeaderObserver = null;document.body.style.removeProperty('--library-toolbar-bottom');
    }
    designEl = next.querySelector('#design');
    for (const enhance of headerEnhancers) enhance(next);
    renderRail();
    if (railStateReady && typeof syncDocumentFindUi === 'function') syncDocumentFindUi();
    if (active) {
      const successor = next.contains(active) ? active : active.id && next.querySelector('#' + CSS.escape(active.id));
      if (successor && !successor.disabled && !successor.closest('[hidden]')) {
        successor.focus({ preventScroll: true });
        if (selection && typeof successor.setSelectionRange === 'function') successor.setSelectionRange(...selection);
      }
    }
  }
  // REQ-PAP-367 / DET-PAP-362 (issue #1191): the workspace rail. Its state is
  // derived from the workspaces' own flags; nothing else records it.
  const Rail = window.PapyrusWorkspaceRail;
  // `current` and `workspaceState` are declared further down this closure; the
  // first header render precedes them, so the rail reads them only once ready.
  let railEl = null, railOpen = false, railStateReady = false;
  // A document is open when one is presented, or when the active one was closed
  // inside the Library and its successor is presented on leaving (REQ-PAP-366).
  const railDocument = () => railStateReady && Boolean(current || workspaceState.activeDocumentId);
  const settingsWorkspaceShown = () => typeof settingsVisible !== 'undefined' && Boolean(settingsVisible);
  // REQ-PAP-395 (issue #1481): People is a workspace, owned by identities.js.
  const peopleWorkspaceShown = () => typeof peopleVisible !== 'undefined' && Boolean(peopleVisible);
  // REQ-PAP-399 (issue #1565): Sharing is a workspace, owned by sharing.js.
  const sharingWorkspaceShown = () => typeof sharingVisible !== 'undefined' && Boolean(sharingVisible);
  // REQ-PAP-418 (issue #1697): the Store is a workspace, owned by store.js.
  const storeWorkspaceShown = () => typeof storeVisible !== 'undefined' && Boolean(storeVisible);
  function visibleWorkspace() {
    return Rail.visibleWorkspace({
      settings: settingsWorkspaceShown(),
      people: peopleWorkspaceShown(),
      communications: sharingWorkspaceShown(),
      store: storeWorkspaceShown(),
      library: typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible,
      style: workspaceStartupReady && typeof designWorkspaceOpen === 'function' && designWorkspaceOpen(),
      document: railDocument(),
    });
  }
  function railNeedsYou() {
    if (!railStateReady) return 0;
    return workspaceState.entries.filter(entry => ['attention', 'completed'].includes(entry.activity)).length;
  }
  function railProjection() {
    return Rail.projection({
      workspace: visibleWorkspace(),
      hasDocument: railDocument(),
      working: Boolean(headerModel.locked),
      styleAvailable: headerModel.designs.enabled !== false,
      // The old Style Close was disabled while Style was busy; its rail exits are too.
      leaveBlocked: visibleWorkspace() === 'style' && typeof designMutationBusy === 'function' && designMutationBusy(),
      sharing: headerModel.sharing,
      outgoingVisible: Boolean(headerModel.outgoingQueue.visible),
      needsYou: railNeedsYou(),
      // Issue #1191 (owner decision): the rail is icon-only, so People names the
      // acting identity in its tooltip and accessible name.
      labels: { library: t('rail.library'), document: t('rail.document'), style: t('rail.style'), store: t('rail.store'),
        people: headerModel.peopleName ? t('rail.peopleActing', { name: headerModel.peopleName }) : t('rail.people'),
        // The Communications and Outgoing names carry their news, as the header's did.
        communications: headerModel.peers.label || t('header.communications'), outgoing: headerModel.outgoingQueue.label || t('header.outgoingQueue'), settings: t('settings.title'),
        openFromLibrary: t('rail.openFromLibrary') },
    });
  }
  const railAttention = () => railProjection().attention;
  // REQ-PAP-367 / DET-PAP-362 (issue #1409): the page title names the visible
  // workspace; the macOS host makes it the window title (REQ-PAP-059).
  function renderPageTitle() {
    const title = Rail.pageTitle({ workspace: visibleWorkspace(), documentTitle: railStateReady && current ? current.title : '',
      labels: { settings: t('settings.title'), people: t('people.title'), communications: t('header.communications'), library: t('rail.library'), style: t('rail.style'), store: t('rail.store'), untitled: t('docactions.untitled'), app: 'Papyrus' } });
    if (document.title !== title) document.title = title;
  }
  function renderRail() {
    renderPageTitle();
    const items = railProjection().items;
    if (railEl) { Signal.navigationRail.configure(railEl, { items, open: railOpen }); return; }
    const mount = document.querySelector('[data-surface-mount="rail"]');
    if (!mount) return;
    railEl = Signal.navigationRail({ document, label: t('rail.label'),
      items, open: railOpen, onSelect: id => { selectWorkspace(id).catch(error => status(error.message, true)); } });
    mount.replaceWith(railEl);
  }
  // Compact drawer: the toolbar's Workspaces button opens the rail over the
  // shared scrim; Escape and the scrim close it and return focus to the button.
  function setRailOpen(open) {
    if (railOpen === Boolean(open)) return;
    railOpen = Boolean(open);
    document.body.classList.toggle('rail-open', railOpen);
    const backdrop = el('backdrop');
    if (backdrop) backdrop.hidden = !(railOpen || document.body.classList.contains('nav-open') || document.body.classList.contains('chat-open'));
    renderHeader();
    if (railOpen) railEl?.querySelector('[aria-current="page"], button:not(:disabled)')?.focus({ preventScroll: true });
  }
  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || !railOpen) return;
    setRailOpen(false);
    el('rail-menu')?.focus({ preventScroll: true });
  });
  el('backdrop')?.addEventListener('click', () => { if (railOpen) { setRailOpen(false); el('rail-menu')?.focus({ preventScroll: true }); } });
  // Leaving goes through each workspace's own exit; a refused exit stops here.
  async function leaveVisibleWorkspace(target) {
    const visible = visibleWorkspace();
    if (visible === 'settings') {
      await headerHooks.leaveSettings();
      if (settingsWorkspaceShown()) return false;
      return leaveVisibleWorkspace(target);
    }
    if (visible === 'people' && target !== 'people') {
      headerHooks.leavePeople?.();
      if (peopleWorkspaceShown()) return false;
      return leaveVisibleWorkspace(target);
    }
    if (visible === 'communications' && target !== 'communications') {
      headerHooks.leaveSharing?.();
      if (sharingWorkspaceShown()) return false;
      return leaveVisibleWorkspace(target);
    }
    if (visible === 'store' && target !== 'store') {
      headerHooks.leaveStore?.();
      if (storeWorkspaceShown()) return false;
      return leaveVisibleWorkspace(target);
    }
    if (visible === 'library' && target !== 'library') {
      if (hideLibraryWorkspace() === false) return false;
    }
    if (visible === 'style' && target !== 'style' && target !== 'settings') {
      await closeDesignWorkspace();
      if (designWorkspaceOpen()) return false;
    }
    return true;
  }
  async function selectWorkspace(id) {
    setRailOpen(false);
    if (id === 'outgoing') return headerHooks.outgoingQueue?.();
    if (id === visibleWorkspace()) return;
    if (id === 'communications') return headerHooks.peers?.();
    if (id === 'people') return headerHooks.people?.();
    if (id === 'settings') return headerHooks.settings();
    if (!await leaveVisibleWorkspace(id)) return;
    if (id === 'library' && !(typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible)) return headerHooks.library();
    if (id === 'style') return headerHooks.designs?.();
    if (id === 'store') return headerHooks.store?.();
    renderHeader();
  }
  // REQ-PAP-395 (issue #1481): the People toolbar names the workspace and nothing else.
  function peopleHeaderProjection() {
    return {
      title: '', documentIdentityVisible: false, versionBadge: null, exportBadge: null, tools: null, viewActions: null,
      workspaceIdentity: Signal.editableLabel({ document, tagName: 'h1', text: t('people.title'), readOnly: true, typography: 'lead', attributes: { id: 'people-workspace-title' } }),
      designSelect: { ...headerModel.designSelect, visible: false }, history: { visible: false }, actions: {}, share: { visible: false },
      chatToggle: { ...headerModel.chatToggle, visible: false }, dropHint: false,
    };
  }
  // REQ-PAP-399 (issue #1565): the Sharing toolbar names the workspace and nothing else.
  function sharingHeaderProjection() {
    return {
      ...peopleHeaderProjection(),
      workspaceIdentity: Signal.editableLabel({ document, tagName: 'h1', text: t('header.communications'), readOnly: true, typography: 'lead', attributes: { id: 'sharing-workspace-title' } }),
    };
  }
  // REQ-PAP-418 (issue #1697): the Store toolbar names the workspace, or the
  // opened document or review, and carries the Store's own tools.
  function storeHeaderProjection() {
    return {
      ...peopleHeaderProjection(),
      workspaceIdentity: typeof storeHeaderIdentity === 'function' ? storeHeaderIdentity() : Signal.editableLabel({ document, tagName: 'h1', text: t('rail.store'), readOnly: true, typography: 'lead', attributes: { id: 'store-workspace-title' } }),
      viewActions: typeof storeHeaderActions === 'function' ? storeHeaderActions() : null,
    };
  }
  // REQ-PAP-368: the Settings toolbar names the workspace and nothing else.
  function settingsHeaderProjection() {
    return {
      title: '', documentIdentityVisible: false, versionBadge: null, exportBadge: null, tools: null, viewActions: null,
      workspaceIdentity: Signal.editableLabel({ document, tagName: 'h1', text: t('settings.title'), readOnly: true, typography: 'lead', attributes: { id: 'settings-workspace-title' } }),
      designSelect: { ...headerModel.designSelect, visible: false }, history: { visible: false }, actions: {}, share: { visible: false },
      chatToggle: { ...headerModel.chatToggle, visible: false }, dropHint: false,
    };
  }
  const renderableHeader = () =>
    JSON.stringify(headerModel, (key, value) => (typeof value === 'function' ? '(fn)' : value));
  renderHeader();
  let headerRendered = renderableHeader();
  function updateHeader(patch) {
    for (const [key, value] of Object.entries(patch)) {
      headerModel[key] = value && typeof value === 'object' && !Array.isArray(value)
        && headerModel[key] && typeof headerModel[key] === 'object'
        ? { ...headerModel[key], ...value }
        : value;
    }
    const next = renderableHeader();
    if (next === headerRendered) return;
    headerRendered = next;
    renderHeader();
  }
  function patchHeaderAction(name, changes) {
    updateHeader({ actions: { ...headerModel.actions, [name]: { ...headerModel.actions[name], ...changes } } });
  }
  function addHeaderEnhancer(enhance) {
    headerEnhancers.push(enhance);
    enhance(headerEl);
  }

  // REQ-PAP-295 / DET-PAP-291: compose the approved Signal Storage Dialog
  // from authenticated status. Filesystem selection remains native; browser
  // code never accepts or persists a path string.
  function storageCopy() {
    // Issue #1309: the newer storage strings live only as
    // `dialogs.storage-dialog.<key>`; Settings renders the composition
    // directly, so this caller supplies them in the interface language.
    const prefix = 'dialogs.storage-dialog.';
    const catalogue = {};
    for (const key of dialogCopyKeys) if (key.startsWith(prefix)) catalogue[key.slice(prefix.length)] = t(key, keepPlaceholders);
    return {
      ...catalogue,
      eyebrow: t('storage.eyebrow'), title: t('storage.title'),
      unavailable: t('storage.unavailable'), unavailableDetail: t('storage.unavailableDetail'),
      protected: t('storage.protected'), protectedDetail: t('storage.protectedDetail'),
      custom: t('storage.custom'), customDetail: t('storage.customDetail'),
      readOnly: t('storage.readOnly'), readOnlyDetail: t('storage.readOnlyDetail'),
      local: t('storage.local'), localDetail: t('storage.localDetail'),
      needsAttention: t('storage.needsAttention'), verified: t('storage.verified'), localBadge: t('storage.localBadge'),
      location: t('storage.location'), generation: t('storage.generation'), writer: t('storage.writer'), repaired: t('storage.repaired'),
      recoveryTitle: t('storage.recoveryTitle'), recoveryDetail: t('storage.recoveryDetail'),
      reveal: t('storage.reveal'), change: t('storage.change'), useIcloud: t('storage.useIcloud'), returnLocal: t('storage.returnLocal'), verify: t('storage.verify'), retry: t('storage.retry'), takeOver: t('storage.takeOver'), copying: t('storage.copying'), verifying: t('storage.verifying'), verificationComplete: t('storage.verificationComplete'), actionFailed: t('storage.actionFailed'),
    };
  }
  let storagePoll = null;
  let storageRequest = 0;
  let storagePending = false;
  function storageCount(value) {
    try { return new Intl.NumberFormat(localeStore.get()).format(value); } catch (_) { return String(value); }
  }
  // REQ-PAP-346 / DET-PAP-341 (issue #1308): preparation names its step and,
  // once counting starts, its count; it never stays a bare static label.
  function storageProgressLabel(progress) {
    if (!progress) return t('storage.copying');
    const phase = ['planning', 'checking', 'copying', 'catching-up', 'verifying', 'selecting', 'complete', 'failed'].includes(progress.phase) ? progress.phase : 'planning';
    if (phase === 'planning' || phase === 'checking') {
      if (progress.total_objects != null) {
        return t('storage.checkingCount', { completed: storageCount(progress.completed_objects || 0), total: storageCount(progress.total_objects) });
      }
      if (phase === 'checking') return t('storage.checking');
      return progress.completed_objects ? t('storage.findingCount', { count: storageCount(progress.completed_objects) }) : t('storage.finding');
    }
    const label = t(`storage.phase.${phase}`);
    if (progress.total_objects == null) return label;
    const count = t('storage.objects', { completed: storageCount(progress.completed_objects || 0), total: storageCount(progress.total_objects) });
    return `${label} — ${count}${progress.percentage == null ? '' : ` (${progress.percentage}%)`}`;
  }
  function pollStorage() {
    clearTimeout(storagePoll);
    const request = storageRequest;
    storagePoll = setTimeout(async () => {
      if (!settingsPages.isOpen('storage')) return;
      const rendered = storageRendered;
      const current = () => request === storageRequest && rendered === storageRendered && settingsPages.isOpen('storage');
      try {
        const model = await api('/storage');
        if (!current()) return;
        renderStorageDialog({ ...model, busy: storagePending });
      } catch (_) {
        if (current()) pollStorage();
      }
    }, 500);
  }
  async function runStorageCopy(model, path, body = null) {
    const request = ++storageRequest;
    storagePending = true;
    storageOccupied = null;
    const verifying = /\/(verify|retry)$/.test(path);
    renderStorageDialog({ ...model, move_progress: null, verification_progress: verifying ? { phase: 'waiting', outcome: 'running' } : null, busy: true });
    try {
      const result = await api(path, { method: 'POST', ...(body ? { body: JSON.stringify(body) } : {}) });
      if (request === storageRequest) {
        storagePending = false;
        if (settingsPages.isOpen('storage')) renderStorageDialog(result);
      }
    } catch (error) {
      if (request === storageRequest) {
        storagePending = false;
        const latest = await api('/storage').catch(() => model);
        // REQ-PAP-291 / DET-PAP-291 (issue #1309): a destination that already
        // holds a library changed nothing; the page shows both libraries and
        // asks, instead of reporting a failure.
        if (error?.code === 'destination_occupied' && error.problem?.destination) {
          storageOccupied = { source: /\/icloud$/.test(path) ? 'icloud' : 'folder', destination: error.problem.destination, this_mac: error.problem.this_mac || null };
          if (settingsPages.isOpen('storage')) renderStorageDialog(latest);
          return;
        }
        // REQ-PAP-295 / issue #1143: the failure stays in the page's model, so a
        // later Settings render keeps the specific reason visible.
        if (settingsPages.isOpen('storage')) renderStorageDialog({ ...latest, feedback: { text: error?.message?.trim() || t('storage.actionFailed'), kind: 'error' } });
      }
      throw error;
    }
  }
  // Issue #1143: Storage and recovery is a Settings page; this owner keeps the
  // storage state, its polling and its actions.
  let storageModel = null;
  // REQ-PAP-295 (issue #1331): counts page renders. A status poll answered
  // after a newer render, such as a move's own answer, read the status before
  // it and is dropped, so it never puts the old location back.
  let storageRendered = 0;
  // Issue #1309: the occupied destination of the last Use iCloud or Choose
  // folder (client-side until the user chooses) and the switch in progress.
  let storageOccupied = null;
  let storageSwitching = false;
  let storageStructure = null;
  let storageChoiceFocused = null;
  function storageDate(ms) {
    const value = Number(ms);
    if (!Number.isFinite(value) || value <= 0) return null;
    try { return new Intl.DateTimeFormat(localeStore.get(), { dateStyle: 'medium' }).format(new Date(value)); } catch (_) { return null; }
  }
  function storageSize(bytes) {
    const value = Number(bytes);
    if (!Number.isFinite(value) || value < 0) return null;
    const [unit, scale] = value >= 1e9 ? ['gigabyte', 1e9] : value >= 1e6 ? ['megabyte', 1e6] : ['kilobyte', 1e3];
    try {
      return new Intl.NumberFormat(localeStore.get(), { style: 'unit', unit, unitDisplay: 'short', maximumFractionDigits: 1 }).format(Math.max(value / scale, unit === 'kilobyte' && value > 0 ? 1 : 0));
    } catch (_) { return null; }
  }
  function storageLibrary(summary) {
    return summary && { ...summary, lastChangeLabel: storageDate(summary.last_change_unix_ms) };
  }
  // The page model: server status plus the client-side choice, localized
  // dates and sizes, the progress label and the copy.
  function storageView() {
    if (!storageModel) return null;
    const model = storageModel;
    return {
      ...model,
      discovered_library: storageLibrary(model.discovered_library) || null,
      occupied_destination: storageOccupied ? { ...storageOccupied, destination: storageLibrary(storageOccupied.destination) } : null,
      library_copies: Array.isArray(model.library_copies) ? model.library_copies.map(item => ({ ...item, dateLabel: storageDate(item.created_unix_ms), sizeLabel: storageSize(item.size_bytes) })) : [],
      writerLastChangeLabel: storageDate(model.writer_last_change_unix_ms),
      switching: storageSwitching,
      progressLabel: model.verification_progress?.outcome === "running" ? t(model.verification_progress.phase === "waiting" ? 'storage.verificationWaiting' : 'storage.verifying') : storageProgressLabel(model.move_progress),
      copy: storageCopy(),
    };
  }
  // REQ-PAP-290: Keep this Mac's library is the default focus when the
  // comparison appears, also when the storage page opens with it: Settings
  // calls this after each render, once its own focus restoration is done.
  function focusStorageChoice() {
    const view = storageView();
    const open = settingsPages.isOpen('storage');
    const choice = open ? el('settings-dialog')?.querySelector('[data-storage-default-focus]') : null;
    const choiceKey = choice ? JSON.stringify([view?.occupied_destination?.destination?.library_id, view?.discovered_library?.library_id, view?.discovered_library?.generation]) : null;
    if (choice && choiceKey !== storageChoiceFocused) choice.focus();
    storageChoiceFocused = choiceKey;
  }
  function renderStorageDialog(model) {
    clearTimeout(storagePoll);
    storageRendered++;
    storageModel = model;
    // REQ-PAP-346 / DET-PAP-341 (issue #1308): a poll that changes only the
    // progress updates the mounted progress element in place, so its
    // indeterminate sweep keeps running; any other change renders the page.
    const view = storageView();
    const key = window.PapyrusStorageDialog.structureKey(view);
    const open = settingsPages.isOpen('storage');
    if (!(open && key === storageStructure && window.PapyrusStorageDialog.update(el('settings-dialog'), view, Signal))) settingsPages.rerender('storage');
    focusStorageChoice();
    if (model.busy || model.move_progress?.outcome === "running" || model.verification_progress?.outcome === "running") pollStorage();
  }
  // REQ-PAP-295 / DET-PAP-364: Use and Restore are carried out by Papyrus
  // starting again; the page says so and opens the relaunched app once the
  // server answers again. A refused mutation with `library_moved_on` (REQ-PAP-294)
  // waits the same way while Papyrus loads the newest library.
  let libraryRelaunch = null;
  function awaitLibraryRelaunch(message) {
    if (message) status(message);
    storageSwitching = true;
    if (storageModel && settingsPages.isOpen('storage')) renderStorageDialog(storageModel);
    if (libraryRelaunch) return libraryRelaunch;
    libraryRelaunch = (async () => {
      let away = false;
      for (;;) {
        await new Promise(resolve => setTimeout(resolve, 500));
        try {
          await browserApi.request('/storage');
          if (away) { location.reload(); return; }
        } catch (_) { away = true; }
      }
    })();
    return libraryRelaunch;
  }
  // A storage route answers with the new status, or with nothing; then the
  // page reads the status again.
  async function renderStorageResult(result) {
    renderStorageDialog(result && typeof result === 'object' && typeof result.state === 'string' ? result : await api('/storage'));
  }
  async function requestLibrarySwitch(path, body) {
    const result = await api(path, { method: 'POST', body: JSON.stringify(body || {}) });
    if (result?.relaunching) { storageOccupied = null; awaitLibraryRelaunch(); return; }
    await renderStorageResult(result);
  }
  function storageChoiceTarget() {
    const view = storageView();
    const pending = view?.occupied_destination;
    return pending ? { source: pending.source, library: pending.destination } : view?.discovered_library ? { source: 'icloud', library: view.discovered_library } : null;
  }
  settingsPages.owners.storage = {
    model: () => {
      const view = storageView();
      // The structure now mounted; a later poll with the same key updates in place.
      storageStructure = view ? window.PapyrusStorageDialog.structureKey(view) : null;
      return { storage: view };
    },
    actions: {
      verify: async () => runStorageCopy(storageModel, '/storage/verify'),
      retry: async () => runStorageCopy(storageModel, '/storage/retry'),
      reveal: async () => { await api('/storage/reveal', { method: 'POST' }); },
      change: async () => runStorageCopy(storageModel, '/storage/change'),
      icloud: async () => runStorageCopy(storageModel, '/storage/icloud'),
      'return-local': async () => runStorageCopy(storageModel, '/storage/local'),
      takeover: async () => renderStorageDialog(await api('/storage/takeover', { method: 'POST' })),
      // REQ-PAP-290 / REQ-PAP-291 / REQ-PAP-295 (issue #1309): the choice.
      'choice-use': async () => {
        const target = storageChoiceTarget();
        if (!target) return;
        const confirmed = await appConfirm(t('storage.useConfirm'), t(target.source === 'folder' ? 'storage.useConfirmFolderYes' : 'storage.useConfirmIcloudYes'), t('action.cancel'), 'primary', false, t('storage.useConfirmTitle'));
        if (!confirmed) return;
        await requestLibrarySwitch('/storage/discovered/use', { source: target.source, library_id: target.library.library_id, generation: target.library.generation });
      },
      'choice-keep': async () => {
        if (storageOccupied) { storageOccupied = null; renderStorageDialog(storageModel); return; }
        const target = storageChoiceTarget();
        if (!target) return;
        await renderStorageResult(await api('/storage/discovered/keep', { method: 'POST', body: JSON.stringify({ library_id: target.library.library_id, generation: target.library.generation }) }));
      },
      'choice-cancel': async () => { storageOccupied = null; renderStorageDialog(storageModel); },
      'choice-replace': async () => {
        const target = storageChoiceTarget();
        if (!target) return;
        const confirmed = await appConfirm(t('storage.replaceConfirm'), t('storage.replaceConfirmYes'), t('action.cancel'), 'danger-primary', false, t('storage.replaceConfirmTitle'));
        if (!confirmed) return;
        await runStorageCopy(storageModel, '/storage/replace', { source: target.source, library_id: target.library.library_id, generation: target.library.generation });
      },
      // REQ-PAP-293 / DET-PAP-365: Restore asks first and keeps the current library as a copy.
      'restore-copy': async ({ dataset }) => {
        const id = dataset.copyId;
        if (!id) return;
        const confirmed = await appConfirm(t('storage.restoreConfirm'), t('storage.restoreConfirmYes'), t('action.cancel'), 'primary', false, t('storage.restoreConfirmTitle'));
        if (!confirmed) return;
        await requestLibrarySwitch(`/storage/copies/${encodeURIComponent(id)}/restore`);
      },
      'request-dismiss': async () => renderStorageResult(await api('/storage/request/dismiss', { method: 'POST' })),
    },
    afterRender: focusStorageChoice,
    async open() { storageModel = await api('/storage'); storageChoiceFocused = null; if (storageModel.busy || storageModel.move_progress?.outcome === 'running' || storageModel.verification_progress?.outcome === 'running') pollStorage(); },
    close() { clearTimeout(storagePoll); storageStructure = null; storageOccupied = null; },
    // REQ-PAP-295: a failed storage action keeps its specific reason.
    errorMessage: error => error?.message?.trim() || t('storage.actionFailed'),
  };
  headerHooks.storage = () => headerHooks.settingsPage('storage');
  // REQ-PAP-359 (issue #1191): the card Library is the only library. Its search
  // scope, archive choice and loaded folder state live here; nothing renders a list.
  const sidebarHooks = {};
  const sidebarHook = name => (...args) => sidebarHooks[name] && sidebarHooks[name](...args);
  // REQ-PAP-305 / DET-PAP-298: a deliberate search scope survives clear and relaunch.
  const SEARCH_SCOPE_KEY = 'papyrus-search-all-identities';
  function rememberedSearchScope() {
    try { return localStorage.getItem(SEARCH_SCOPE_KEY) === 'true'; }
    catch { return false; }
  }
  const sidebarModel = {
    page: { status: t('library.preparing') },
    showArchived: false,
    folders: [],
    documents: [],
    fab: false,
    newFolder: false,
    search: {
      query: '', active: false, allIdentities: rememberedSearchScope(), results: [], status: '', error: false,
      onInput: sidebarHook('searchInput'),
      onScopeChange: sidebarHook('searchScope'),
      onOpenResult: sidebarHook('searchOpen'),
      onRetry: sidebarHook('searchRetry'),
      onAction: sidebarHook('searchAction'),
    },
    onShowArchived: sidebarHook('showArchived'),
    onOpenDocument: sidebarHook('openDocument'),
    onCopyToIdentity: sidebarHook('copyToIdentity'),
    onAddDocument: sidebarHook('addDocument'),
    onAddFolder: sidebarHook('addFolder'),
    onArchive: sidebarHook('archive'),
    onUnarchive: sidebarHook('unarchive'),
    onDeleteDocument: sidebarHook('deleteDocument'),
    onDeleteFolder: sidebarHook('deleteFolder'),
  };
  const libraryLive = {
    state: { folders: [], documents: [], openIds: [], showArchived: false, landedId: null, editingId: null },
    canMove() { return false; },
    move() { return false; },
    toggle(id) {
      const index = this.state.openIds.indexOf(id);
      if (index >= 0) this.state.openIds.splice(index, 1);
      else this.state.openIds.push(id);
      this.state.landedId = null;
      return true;
    },
    refresh() {},
    rename() { return false; },
  };
  function updateSidebar(patch) {
    for (const [key, value] of Object.entries(patch)) sidebarModel[key] = value;
  }
  // REQ-PAP-187 retired: focus generation is still read by library reveals.
  let libraryFocusGeneration = 0;
  document.addEventListener('focusin', () => { libraryFocusGeneration += 1; }, true);

  // DET-PAP-268 (issue #617): the chat pane is one composition. `#chatlog` and
  // the conversation composer are mounts this shell owns and hands to every
  // render, so streaming rows, follow state, and the draft survive a tools
  // re-render — and feature references never go stale.
  const chatLogEl = document.createElement('div');
  chatLogEl.id = 'chatlog';
  let chatFollowHintEl = null;
  const chatReviewEl = document.createElement('div');
  chatReviewEl.id = 'reviewpane';
  chatReviewEl.setAttribute('data-surface-mount', 'review');
  chatReviewEl.hidden = true;
  const chatQuestionDockEl = Object.assign(document.createElement('div'), {
    id: 'chat-question-dock',
    className: 'chat-question-dock',
    hidden: true,
  });
  let chatComposerMount = null;
  let chatComposerData = {
    draft: '', disabled: true, busy: false, activity: { active: false, label: '' }, capabilityNote: '',
    modelPreparation: { visible: false, status: '', actionVisible: false, actionDisabled: false },
    model: { value: '', options: [], disabled: true },
    thinking: { value: '', options: [], disabled: true },
    dictation: { available: false, preparing: false, opening: false, recording: false },
    sources: [],
  };
  const chatHooks = {};
  const chatHook = name => (...args) => chatHooks[name] && chatHooks[name](...args);
  const chatModel = {
    // REQ-PAP-380 / DET-PAP-378 (issue #1482): the per-document Editing switch.
    editing: { enabled: false, checked: false, onChange: chatHook('editing') },
    comments: { enabled: false, checked: false, onChange: chatHook('comments') },
    // REQ-PAP-385 (issue #1484): Recipient view, for the author's own document.
    readerView: { visible: false, enabled: false, checked: false, count: '', onChange: chatHook('readerView') },
    selfStyled: null,
    dictationStatus: null,
    followHint: false,
  };
  let chatPaneEl = document.querySelector('[data-surface-mount="chat"]');
  function chatLabels() {
    return {
      heading: libraryWorkspaceVisible ? t('library.chat') : t('chat.heading'),
      editing: t('chat.editingToggle'),
      comments: t('chat.commentsToggle'),
      readerView: t('readerView.switch'),
      design: t('chat.design'), model: t('header.model'),
      moreBelow: t('chat.moreBelow'),
      modelSettings: t('chat.modelSettings'),
      context: t('chat.context'),
      dropFiles: t('notice.dropFiles'),
      manageSources: t('sources.add'),
      parkedSources: t('sources.parkedUnavailable'),
      keptSources: t('sources.kept'),
      availableSources: t('sources.available'),
      inputPlaceholder: t('chat.inputPlaceholder'),
      mic: t('dictation.micStart'),
      ambient: t('ambient.open'),
      micStop: t('dictation.micStop'),
      dictationPreparing: t('dictation.loading'),
      send: t('chat.send'),
      stop: t('action.stop'),
      preparing: t('chat.preparing'),
      thinking: t('openai.effort.label'),
      emptyContext: t('sources.inContextEmpty'),
      emptyParking: t('sources.parkingEmpty'),
      openSource: source => source.kind === 'folder'
        ? t('sources.revealFolderAria', { name: source.name })
        : t('sources.openDocumentAria', { name: source.name }),
      removeSource: source => source.kind === 'folder'
        ? t('sources.removeFolderAria', { name: source.name })
        : source.kind === 'document'
          ? t('sources.removeReferenceAria', { name: source.name })
          : t('sources.removeFileAria', { name: source.name }),
      loadApprove: t('load.composerApprove'),
      referencePicker: t('reference.pickerLabel'),
    };
  }
  function resetComposerDropState() {
    const hint = el('chat-drop-hint');
    if (hint) hint.hidden = true;
  }
  function ensureChatComposer() {
    if (!chatComposerMount) {
      chatComposerMount = Signal.composer({
        document,
        labels: chatLabels(),
        data: chatComposerData,
        callbacks: {
          onDraftChange: value => {
            chatComposerData = { ...chatComposerData, draft: value };
            if (current && !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen()) && !(typeof designWorkspaceEntering === 'function' && designWorkspaceEntering())) {
              captureConversationView();
            }
            if (typeof rememberDesignDraft === 'function') rememberDesignDraft(value);
            if (typeof rememberLibraryDraft === 'function') rememberLibraryDraft(value);
            return chatHook('draftChange')(value);
          },
          onPrepareModel: chatHook('prepareModel'),
          onSubmit: chatHook('submit'),
          onStop: chatHook('stop'),
          onStartDictation: chatHook('startDictation'),
          onStopDictation: chatHook('stopDictation'),
          onOpenAmbient: chatHook('openAmbient'),
          onAddSource: chatHook('addSource'),
          onOpenSource: chatHook('openSource'),
          onRemoveSource: chatHook('removeSource'),
          onMoveSource: chatHook('moveSource'),
          onDropFiles: chatHook('dropFiles'),
          onError: error => chatHooks.error ? chatHooks.error(error) : console.error(error),
        },
      });
    }
    return chatComposerMount;
  }
  function updateChatComposer(data) {
    chatComposerData = { ...chatComposerData, ...data, capabilities: conversationComposerCapabilities() };
    // REQ-PAP-363 / DET-PAP-357: the ambient listening entry follows every change.
    if (typeof ambientComposerState === 'function') chatComposerData = { ...chatComposerData, ambient: ambientComposerState() };
    ensureChatComposer().update(typeof designWorkspaceEntering === 'function' && designWorkspaceEntering()
      ? {...chatComposerData,disabled:true,submissionBlocked:true,busy:false}
      : typeof documentPresentationPending !== 'undefined' && documentPresentationPending
        ? {...chatComposerData,disabled:true,submissionBlocked:true,busy:false}
        : chatComposerData);
    if (typeof workspaceStartupReady !== 'undefined' && workspaceStartupReady && typeof syncDialogModelPicker === 'function') syncDialogModelPicker();
  }
  // REQ-PAP-356 / DET-PAP-349: one shared composer, configured by its owner.
  // This projection is also safe during the shell's initial mount.
  function conversationComposerCapabilities(owner) {
    const library = owner ? owner.kind === 'libraryWorkspace'
      : typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible;
    return { context: !library, fileDrop: !library, mentions: true };
  }
  const chatEnhancers = [];
  function addChatEnhancer(enhance) {
    chatEnhancers.push(enhance);
    if (chatPaneEl) enhance(chatPaneEl);
  }
  function renderChat() {
    const active = document.activeElement && chatPaneEl.contains && chatPaneEl.contains(document.activeElement)
      ? document.activeElement.id : null;
    const projection = { labels: chatLabels(), ...chatModel,
      // REQ-PAP-356 / DET-PAP-349 (issue #1462): only the Library chat can be deleted to start over.
      ...(libraryWorkspaceVisible ? {selfStyled:null,editing:{...chatModel.editing,visible:false},comments:{...chatModel.comments,visible:false},readerView:{...chatModel.readerView,visible:false},action:{label:t('library.deleteChat'),symbol:'delete',onClick:deleteLibraryChat}} : {}),
    };
    // REQ-PAP-228 / DET-PAP-268: never detach live writing or progress merely
    // to refresh Comments, lock state or localized pane chrome.
    if (chatFollowHintEl) {
      Signal.chatPane.configure(chatPaneEl, projection);
    } else {
      const next = Signal.chatPane({
        document, ...projection, logMount: chatLogEl,
        questionMount: chatQuestionDockEl,
        composer: ensureChatComposer(), reviewMount: chatReviewEl,
      });
      // REQ-PAP-367 / DET-PAP-362 (issue #1409): the conversation is a sheet in the frame.
      next.classList.add('app-sheet');
      chatPaneEl.replaceWith(next);
      chatPaneEl = next;
      chatFollowHintEl = next.querySelector('#chat-follow-hint');
    }
    for (const enhance of chatEnhancers) enhance(chatPaneEl);
    if (typeof workspaceStartupReady !== 'undefined' && workspaceStartupReady && typeof syncDialogModelPicker === 'function') syncDialogModelPicker();
    if (active) {
      const successor = chatPaneEl.querySelector('#' + CSS.escape(active));
      if (successor && successor !== document.activeElement) successor.focus();
    }
  }
  const renderableChat = () =>
    JSON.stringify(chatModel, (key, value) => (typeof value === 'function' ? '(fn)' : value));
  renderChat();
  let chatRendered = renderableChat();
  function updateChat(patch) {
    for (const [key, value] of Object.entries(patch)) {
      chatModel[key] = value && typeof value === 'object' && !Array.isArray(value)
        && chatModel[key] && typeof chatModel[key] === 'object'
        ? { ...chatModel[key], ...value }
        : value;
    }
    const next = renderableChat();
    if (next === chatRendered) return;
    chatRendered = next;
    renderChat();
  }
  browserI18n.listen(() => renderChat());

  let canvasEl = el('canvas');
  const noticeEl = el('notice'),
        developmentBannerEl = el('development-banner');
  let current = null;
  let currentFolderId = null;
  let currentPublication = null;
  // DD-019: the server-provided body is the single authoritative copy. Every
  // canvas render builds from it; nothing is ever read back out of the frame,
  // so browser normalization can never reach disk.
  let currentBody = '';
  const DocumentWorkspace = window.PapyrusDocumentWorkspace;
  const DocumentZoom = window.PapyrusDocumentZoom;
  let workspaceState = DocumentWorkspace.empty();
  railStateReady = true;
  let documentProfiles = {};
  let documentZooms = {};
  let documentZoomUi = null;
  let documentZoomPersistTimer = null;
  let newDocumentDefault = DocumentWorkspace.cleanChoice(null);
  // Issue #996: true while the model list reports a catalogue refresh; no lasting
  // model choice (seeding, migration, fallback) is made from such a list.
  let modelCatalogueLoading = false;
  let workspaceNeedsInitialProfileSeed = false;
  const conversationStates = new Map();
  function conversationState(owner = activeConversationBinding()) {
    const key = DocumentWorkspace.conversationKey(owner.identity, owner.kind, owner.id);
    if (!conversationStates.has(key)) conversationStates.set(key, DocumentWorkspace.conversationState());
    return conversationStates.get(key);
  }
  let documentSwitcher = null;
  let workspaceTurnDocumentId = null;
  // REQ-PAP-286 / DET-PAP-281: each authored document owns its active turn.
  // The selected-document globals are projections of this registry, retained
  // for the existing canvas and header modules.
  const documentTurns = new Map();
  const entryFollowIdleWaiters = new Set();
  function notifyEntryFollowIdle() {
    for (const resolve of entryFollowIdleWaiters) {
      entryFollowIdleWaiters.delete(resolve);
      resolve();
    }
  }
  const documentTurnKey = (identityId, documentId) => DocumentWorkspace.turnKey(identityId, documentId);
  const documentTurn = (documentId, identityId = activeFingerprint) => documentTurns.get(documentTurnKey(identityId, documentId));
  const workspaceMetadata = new Map();
  const workspaceVersions = new Map();
  const pendingWorkspaceVersions = new Set();

  function hydrateWorkspaceVersion(id) {
    if (workspaceVersions.has(id) || pendingWorkspaceVersions.has(id)) return;
    const identity = activeFingerprint;
    pendingWorkspaceVersions.add(id);
    api('/documents/' + id + '/verify').then(verification => {
      if (identity !== activeFingerprint) return;
      const version = publicationVersion(verification);
      const kind = !Number.isInteger(version) ? 'initial' : verification.status === 'verified' ? 'published' : verification.status === 'mismatch' ? 'modified' : 'invalid';
      const value = headerVersionControls({kind,version,actionable:false},t).versionBadge;
      workspaceVersions.set(id, value);
    }).catch(() => {
      if (identity === activeFingerprint) workspaceVersions.set(id, { text: t('verify.versionUnavailable'), variant: 'error' });
    }).finally(() => {
      pendingWorkspaceVersions.delete(id);
      if (identity === activeFingerprint) renderDocumentTabs();
    });
  }

  // REQ-PAP-285 / DET-PAP-434: commit only the identity-local canonical default choice after durable write succeeds.
  async function setDefaultModelChoice(choice) {
    const candidate = PapyrusModelChoice.validate(choice);
    if (!candidate) throw new Error(t('settings.defaultSaveFailed'));
    if (!listingChoiceReady(modelListings.writing, candidate)) {
      throw new Error(t('settings.defaultSaveFailed'));
    }
    const key = DocumentWorkspace.storageKey(activeFingerprint);
    if (!key) throw new Error(t('settings.defaultSaveFailed'));
    await preferences.save(key, DocumentWorkspace.serialize(workspaceState, documentProfiles, candidate, typeof documentZooms === 'undefined' ? undefined : documentZooms));
    newDocumentDefault = candidate;
  }

  // REQ-PAP-314 / DET-PAP-309: the workspace owns the whole conversation.
  let conversationGeneration = 0;
  function activeConversationBinding() {
    const identity = activeFingerprint;
    const workspace = typeof designWorkspaceOpen === 'function' && designWorkspaceOpen() ? designWorkspaceView : null;
    const library = typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible ? libraryConversationView : null;
    const kind = workspace ? 'styleWorkspace' : library ? 'libraryWorkspace' : current ? 'document' : 'empty';
    const id = workspace ? workspace.id : library ? library.id : current?.id || null;
    const generation = conversationGeneration;
    const presentation = typeof documentPresentation === 'undefined' ? null : documentPresentation;
    return {kind,id,identity,generation,apiBase:id ? (workspace ? '/design-workspaces/' : library ? '/library/workspaces/' : '/documents/')+id : null,
      editable:workspace || library ? true : Boolean(current && !current.immutable && !current.waiting_drop),
      ownsView:()=>{
        const active = typeof designWorkspaceOpen === 'function' && designWorkspaceOpen() ? designWorkspaceView : null;
        const activeLibrary = typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible ? libraryConversationView : null;
        return activeFingerprint===identity && conversationGeneration===generation
          && (kind==='styleWorkspace' ? active?.id===id : kind==='libraryWorkspace' ? activeLibrary?.id===id : !active && !activeLibrary && (current?.id||null)===id
            && (typeof documentPresentation==='undefined' || documentPresentation===presentation));
      }};
  }
  function conversationChoice() {
    const owner=activeConversationBinding();
    if(owner.kind==='libraryWorkspace'){
      return DocumentWorkspace.cleanChoice(libraryConversationView.model_selection, newDocumentDefault);
    }
    if(owner.kind==='styleWorkspace'){
      return DocumentWorkspace.cleanChoice(designWorkspaceView.modelSelection, newDocumentDefault);
    }
    return workspaceChoice(owner.id);
  }
  let conversationChoiceWrites=Promise.resolve();
  async function persistConversationChoice(choice, owner=activeConversationBinding()) {
    const candidate=DocumentWorkspace.cleanChoice(choice);
    // Issue #1313: a workspace's stored choice always names a model; never send an empty one.
    if((owner.kind==='libraryWorkspace'||owner.kind==='styleWorkspace')&&!candidate)return false;
    if(owner.kind==='libraryWorkspace'){
      const write=conversationChoiceWrites.catch(()=>{}).then(async()=>{
        if(!owner.ownsView())return false;
        const result=await api(owner.apiBase+'/preferences',{method:'PATCH',body:JSON.stringify({model_selection:candidate})});
        if(!owner.ownsView())return false;
        libraryConversationView={...result,composer_draft:libraryConversationView.composer_draft};return true;
      });conversationChoiceWrites=write;return write;
    }
    if(owner.kind==='styleWorkspace'){
      const write=conversationChoiceWrites.catch(()=>{}).then(async()=>{
        if(!owner.ownsView())return false;
        const result=await api(owner.apiBase+'/preferences',{method:'PATCH',body:JSON.stringify({requestId:crypto.randomUUID(),
          expectedWorkspaceRevision:designWorkspaceView.revision,modelSelection:candidate})});
        if(!result.ok)throw new Error(result.error?.message||t('designWorkspace.openFailed'));
        if(!owner.ownsView())return false;
        designWorkspaceView=result.data;return true;
      });
      conversationChoiceWrites=write;return write;
    }
    if(!owner.ownsView())return false;
    if(owner.id)documentProfiles[owner.id]=candidate;else newDocumentDefault=candidate;
    persistWorkspace();return true;
  }
  function conversationSkillRequest(message) {
    const mentions = typeof window !== 'undefined' && window.PapyrusMentions;
    if (mentions && typeof mentions.parseSkillInvocation === 'function') {
      return mentions.parseSkillInvocation(message, skills);
    }
    const raw = String(message == null ? '' : message);
    const known = new Set((Array.isArray(skills) ? skills : []).map(skill => skill && skill.name).filter(Boolean));
    if (!known.size) return { skill: null, text: raw };
    for (const match of raw.matchAll(/(^|\s)\/([A-Za-z0-9_-]+)(?=$|\s)/g)) {
      const name = match[2];
      if (!known.has(name)) continue;
      const slashStart = match.index + match[1].length;
      const tokenEnd = match.index + match[0].length;
      const before = raw.slice(0, slashStart);
      const after = raw.slice(tokenEnd);
      const beforeTrimmed = before.replace(/[ \t]+$/, '');
      let joined;
      if (beforeTrimmed && after) {
        if (beforeTrimmed.endsWith('\n') && after.startsWith('\n')) {
          joined = beforeTrimmed + after.slice(1);
        } else if (beforeTrimmed.endsWith('\n') || after.startsWith('\n')) {
          joined = beforeTrimmed + after.replace(/^[ \t]+/, '');
        } else {
          joined = beforeTrimmed + ' ' + after.replace(/^[ \t]+/, '');
        }
      } else {
        joined = beforeTrimmed + after.replace(/^[ \t]+/, '');
      }
      return {
        skill: name,
        text: joined.trim() || ('Create this content using the ' + name + ' skill.'),
      };
    }
    return { skill: null, text: raw };
  }

  function workspaceChoice(documentId) {
    if (!documentId) return DocumentWorkspace.cleanChoice(newDocumentDefault);
    if (!documentProfiles[documentId]) {
      const seeded = DocumentWorkspace.cleanChoice(newDocumentDefault);
      if (seeded) {
        documentProfiles[documentId] = seeded;
        persistWorkspace();
      }
    }
    return documentProfiles[documentId] || null;
  }
  function seedInitialWorkspaceProfiles() {
    if (!workspaceNeedsInitialProfileSeed || modelCatalogueLoading) return false;
    // Issue #1313: never the current model, which may be a choice made while the list loaded.
    const standardChoice = firstReadyWritingChoice(modelListings.writing);
    if (!standardChoice) return false;
    const seeded = DocumentWorkspace.seedInitialChoices(
      [...workspaceMetadata.keys()], documentProfiles, newDocumentDefault,
      standardChoice,
    );
    documentProfiles = seeded.profiles;
    newDocumentDefault = seeded.newDocumentDefault;
    workspaceNeedsInitialProfileSeed = false;
    return true;
  }
  function updateWorkspaceEntry(documentId, patch) {
    workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'update', documentId, ...patch });
    persistWorkspace(); renderDocumentTabs();
  }
  function persistWorkspace() {
    const key = DocumentWorkspace.storageKey(activeFingerprint);
    if (key) preferences.set(key, DocumentWorkspace.serialize(workspaceState, documentProfiles, newDocumentDefault, documentZooms));
  }
  function currentDocumentZoom(docId = current && current.id) {
    if (!DocumentZoom) return 1;
    return DocumentZoom.normalize(docId ? documentZooms[docId] : 1);
  }
  function documentZoomInteractionActive() {
    return Boolean(
      current
      && (typeof referenceVisible === 'undefined' || !referenceVisible)
      && (typeof libraryWorkspaceVisible === 'undefined' || !libraryWorkspaceVisible)
      && !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen())
      && !settingsWorkspaceShown()
      && !peopleWorkspaceShown()
      && !sharingWorkspaceShown()
      && !storeWorkspaceShown()
      && !document.querySelector('dialog[open]')
    );
  }
  function flushDocumentZoomPersist() {
    if (documentZoomPersistTimer !== null) {
      clearTimeout(documentZoomPersistTimer);
      documentZoomPersistTimer = null;
      persistWorkspace();
    }
  }
  function syncDocumentZoomUi() {
    if (!documentZoomUi || !DocumentZoom) return;
    const zoom = currentDocumentZoom();
    const pct = DocumentZoom.percent(zoom);
    const label = DocumentZoom.format(zoom);
    const zoomDisabled = !current;
    documentZoomUi.outBtn.disabled = zoomDisabled || zoom <= DocumentZoom.MIN;
    documentZoomUi.outBtn.setAttribute('aria-disabled', String(documentZoomUi.outBtn.disabled));
    documentZoomUi.inBtn.disabled = zoomDisabled || zoom >= DocumentZoom.MAX;
    documentZoomUi.inBtn.setAttribute('aria-disabled', String(documentZoomUi.inBtn.disabled));
    documentZoomUi.resetBtn.disabled = zoomDisabled || pct === 100;
    documentZoomUi.resetBtn.setAttribute('aria-disabled', String(documentZoomUi.resetBtn.disabled));
    documentZoomUi.trigger.disabled = zoomDisabled;
    documentZoomUi.trigger.setAttribute('aria-disabled', String(zoomDisabled));
    documentZoomUi.trigger.dataset.zoomPercent = String(pct);
    documentZoomUi.trigger.setAttribute('aria-label', t('zoom.level', { percent: pct }));
    if (documentZoomUi.trigger.textContent !== label) documentZoomUi.trigger.textContent = label;
    for (const item of documentZoomUi.items) {
      const itemPct = Number(item.dataset.zoomPreset);
      item.setAttribute('aria-checked', String(itemPct === pct));
    }
  }
  function setDocumentZoom(nextZoom, options = {}) {
    if (!current || !DocumentZoom) return false;
    const normalized = DocumentZoom.normalize(nextZoom);
    const prev = currentDocumentZoom(current.id);
    if (normalized === DocumentZoom.DEFAULT) delete documentZooms[current.id];
    else documentZooms[current.id] = normalized;
    if (typeof applyDocumentZoom === 'function') applyDocumentZoom(normalized);
    syncDocumentZoomUi();
    if (!options.silent && normalized !== prev) {
      const liveEl = el('reveal-status');
      if (liveEl) liveEl.textContent = t('zoom.announced', { percent: DocumentZoom.percent(normalized) });
    }
    if (normalized !== prev) {
      if (options.deferPersist) {
        clearTimeout(documentZoomPersistTimer);
        documentZoomPersistTimer = setTimeout(() => {
          documentZoomPersistTimer = null;
          persistWorkspace();
        }, 200);
      } else {
        clearTimeout(documentZoomPersistTimer);
        documentZoomPersistTimer = null;
        persistWorkspace();
      }
    }
    return normalized !== prev;
  }
  function buildDocumentZoomControls() {
    const zoom = currentDocumentZoom();
    const pct = DocumentZoom ? DocumentZoom.percent(zoom) : 100;
    const presets = DocumentZoom ? DocumentZoom.PRESETS : [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
    const outBtn = Signal.iconButton({
      document, symbol: 'remove', label: t('zoom.out'), tooltip: true,
      attributes: { id: 'zoom-out-btn', 'data-header-keep-enabled': 'true' },
      onClick: () => setDocumentZoom(DocumentZoom.stepOut(currentDocumentZoom())),
    });
    const inBtn = Signal.iconButton({
      document, symbol: 'add', label: t('zoom.in'), tooltip: true,
      attributes: { id: 'zoom-in-btn', 'data-header-keep-enabled': 'true' },
      onClick: () => setDocumentZoom(DocumentZoom.stepIn(currentDocumentZoom())),
    });
    const resetBtn = Signal.iconButton({
      document, symbol: 'replay', label: t('zoom.reset'), tooltip: true,
      attributes: { id: 'zoom-reset-btn', 'data-header-keep-enabled': 'true' },
      onClick: () => setDocumentZoom(DocumentZoom ? DocumentZoom.DEFAULT : 1),
    });
    const menu = Signal.actionMenu({
      document,
      label: t('zoom.level', { percent: pct }),
      triggerText: `${pct}%`,
      variant: 'quiet',
      attributes: { id: 'zoom-menu' },
      triggerAttributes: { id: 'zoom-level-btn', 'data-header-keep-enabled': 'true', 'data-zoom-percent': String(pct) },
      items: presets.map((preset) => {
        const presetPct = Math.round(preset * 100);
        return {
          id: `zoom-${presetPct}`,
          label: presetPct === 100 ? t('zoom.presetDefault', { percent: presetPct }) : `${presetPct}%`,
          checked: presetPct === pct,
          attributes: { 'data-zoom-preset': String(presetPct) },
          onClick: () => setDocumentZoom(preset),
        };
      }),
    });
    const trigger = menu.querySelector('#zoom-level-btn');
    const items = [...menu.querySelectorAll('[data-zoom-preset]')];
    const group = Signal.actionGroup({
      document,
      attributes: { id: 'zoom-controls', role: 'group', 'aria-label': t('zoom.presets') },
      actions: [outBtn, menu, inBtn, resetBtn],
    });
    documentZoomUi = { group, outBtn, menu, trigger, inBtn, resetBtn, items };
    syncDocumentZoomUi();
    return group;
  }
  // REQ-PAP-466 / DET-PAP-490 (issue #2357): ephemeral per-document Find state and floating toolbar.
  const DocumentFind = typeof PapyrusDocumentFind !== 'undefined' ? PapyrusDocumentFind : null;
  const documentFindStates = new Map();
  let documentFindBtn = null, documentFindUi = null, documentFindDebounce = null, documentFindReturnFocus = null;
  function documentFindState(docId = railStateReady && current ? current.id : null, create = false) {
    if (!docId) return { open: false, query: '', activeIndex: -1, total: 0, eligible: false, generation: 0 };
    if (!documentFindStates.has(docId)) {
      const initial = { open: false, query: '', activeIndex: -1, total: 0, eligible: false, generation: 0 };
      if (create) documentFindStates.set(docId, initial);
      return initial;
    }
    return documentFindStates.get(docId);
  }
  function isDocumentFindOpen() {
    return Boolean(railStateReady && current && documentFindState(current.id).open);
  }
  function deleteDocumentFindState(docId) {
    if (docId) documentFindStates.delete(docId);
  }
  function clearAllDocumentFindStates() {
    clearTimeout(documentFindDebounce); documentFindDebounce = null;
    documentFindStates.clear();
    syncDocumentFindUi();
  }
  function postToDocumentCanvas(payload) {
    const target = typeof canvasEl !== 'undefined' && canvasEl ? canvasEl.contentWindow : null;
    if (target) target.postMessage(payload, '*');
  }
  function syncCanvasFindState() {
    if (!railStateReady || !current || !DocumentFind) return;
    const state = documentFindState(current.id);
    postToDocumentCanvas({ type: 'papyrus-find-state', open: Boolean(state.open) });
    if (state.open && DocumentFind.queryLength(state.query) >= DocumentFind.MIN_QUERY_CHARS) {
      postToDocumentCanvas({
        type: 'papyrus-find-query',
        query: state.query,
        generation: state.generation,
        activeIndex: state.activeIndex >= 0 ? state.activeIndex : 0,
        scroll: false,
      });
    } else {
      postToDocumentCanvas({ type: 'papyrus-find-clear', generation: state.generation, close: !state.open });
    }
  }
  function ensureDocumentFindUi() {
    const host = el('document-find-host');
    if (!host) return null;
    if (documentFindUi && documentFindUi.host === host) return documentFindUi;
    const input = Signal.field({
      document,
      type: 'search',
      label: t('find.inputLabel'),
      placeholder: t('find.placeholder'),
      attributes: { id: 'document-find-input' },
      onInput: event => onDocumentFindInput(event.target.value),
    });
    input.addEventListener('keydown', event => {
      if (event.key === 'Enter' && !event.altKey && !event.metaKey && !event.ctrlKey) {
        event.preventDefault();
        stepDocumentFind(event.shiftKey ? 'prev' : 'next');
        return;
      }
      if (event.key === 'Escape' && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey) {
        event.preventDefault();
        closeDocumentFind({ restoreFocus: true });
      }
    });
    const findStatusNode = Signal.node('span', {
      document,
      className: 'caption',
      attributes: { id: 'document-find-status', role: 'status', 'aria-live': 'polite' },
    });
    const prevBtn = Signal.iconButton({
      document,
      symbol: 'keyboard_arrow_up',
      variant: 'quiet',
      label: t('find.previous'),
      tooltip: true,
      attributes: { id: 'document-find-prev' },
      onClick: () => stepDocumentFind('prev'),
    });
    const nextBtn = Signal.iconButton({
      document,
      symbol: 'keyboard_arrow_down',
      variant: 'quiet',
      label: t('find.next'),
      tooltip: true,
      attributes: { id: 'document-find-next' },
      onClick: () => stepDocumentFind('next'),
    });
    const closeBtn = Signal.iconButton({
      document,
      symbol: 'close',
      variant: 'quiet',
      label: t('find.close'),
      tooltip: true,
      attributes: { id: 'document-find-close' },
      onClick: () => closeDocumentFind({ restoreFocus: true }),
    });
    const actions = Signal.actionGroup({
      document,
      layout: 'context',
      actions: [prevBtn, nextBtn, closeBtn],
    });
    const panel = Signal.floatingPanel({
      document,
      presentation: 'toolbar',
      role: 'search',
      attributes: { id: 'document-find-bar', 'aria-label': t('find.label') },
      content: [input, findStatusNode, actions],
    });
    host.replaceChildren(panel);
    documentFindUi = { host, panel, input, findStatusNode, prevBtn, nextBtn, closeBtn };
    return documentFindUi;
  }
  function documentFindStatusText(state) {
    if (!DocumentFind) return '';
    const len = DocumentFind.queryLength(state.query);
    if (len === 0) return '';
    if (len < DocumentFind.MIN_QUERY_CHARS) return t('find.minimum');
    if (!state.eligible) {
      return DocumentFind.parseQuery(state.query).clauses.length === 0 ? t('find.noMatches') : '';
    }
    if (state.total <= 0) return t('find.noMatches');
    return t('find.count', { current: state.activeIndex + 1, total: state.total });
  }
  function syncDocumentFindUi() {
    if (!railStateReady) return;
    const ui = ensureDocumentFindUi();
    const activeDoc = current || null;
    const state = documentFindState(activeDoc ? activeDoc.id : null);
    const viewportActive = Boolean(
      activeDoc
      && (typeof referenceVisible === 'undefined' || !referenceVisible)
      && (typeof libraryWorkspaceVisible === 'undefined' || !libraryWorkspaceVisible)
      && !(typeof designWorkspaceOpen === 'function' && designWorkspaceOpen())
      && !settingsWorkspaceShown()
      && !peopleWorkspaceShown()
      && !sharingWorkspaceShown()
      && !storeWorkspaceShown()
    );
    const shown = Boolean(viewportActive && state.open);
    if (ui) {
      ui.host.hidden = !shown;
      if (ui.input.value !== state.query) ui.input.value = state.query;
      const nextStatus = shown ? documentFindStatusText(state) : '';
      if (ui.findStatusNode.textContent !== nextStatus) ui.findStatusNode.textContent = nextStatus;
      const navDisabled = !shown || state.total <= 0;
      ui.prevBtn.disabled = navDisabled;
      ui.prevBtn.setAttribute('aria-disabled', String(navDisabled));
      ui.nextBtn.disabled = navDisabled;
      ui.nextBtn.setAttribute('aria-disabled', String(navDisabled));
    }
    if (documentFindBtn) {
      const pressed = Boolean(activeDoc && state.open);
      documentFindBtn.disabled = !activeDoc;
      documentFindBtn.setAttribute('aria-disabled', String(!activeDoc));
      documentFindBtn.setAttribute('aria-pressed', String(pressed));
      documentFindBtn.classList.toggle('icon-btn--primary', pressed);
      documentFindBtn.classList.toggle('icon-btn--ghost', !pressed);
    }
  }
  function onDocumentFindInput(value) {
    if (!railStateReady || !current || !DocumentFind) return;
    const state = documentFindState(current.id, true);
    state.query = String(value ?? '');
    state.generation += 1;
    clearTimeout(documentFindDebounce);
    documentFindDebounce = null;
    if (DocumentFind.queryLength(state.query) < DocumentFind.MIN_QUERY_CHARS
      || DocumentFind.parseQuery(state.query).clauses.length === 0) {
      state.total = 0;
      state.activeIndex = -1;
      state.eligible = false;
      syncDocumentFindUi();
      postToDocumentCanvas({ type: 'papyrus-find-clear', generation: state.generation, close: false });
      return;
    }
    const docId = current.id, query = state.query, generation = state.generation;
    documentFindDebounce = setTimeout(() => {
      documentFindDebounce = null;
      if (!current || current.id !== docId) return;
      const curState = documentFindState(docId);
      if (!curState.open || curState.generation !== generation) return;
      postToDocumentCanvas({ type: 'papyrus-find-query', query, generation, activeIndex: 0, scroll: true });
    }, DocumentFind.DEBOUNCE_MS);
  }
  function openDocumentFind({ focus = true, select = true } = {}) {
    if (!railStateReady || !current) return false;
    const state = documentFindState(current.id, true);
    if (!state.open) {
      const active = document.activeElement;
      documentFindReturnFocus = active && active !== document.body && active !== document.documentElement
        && !el('document-find-host')?.contains(active) ? active : documentFindBtn;
    }
    state.open = true;
    syncDocumentFindUi();
    postToDocumentCanvas({ type: 'papyrus-find-state', open: true });
    if (DocumentFind && DocumentFind.queryLength(state.query) >= DocumentFind.MIN_QUERY_CHARS) {
      postToDocumentCanvas({
        type: 'papyrus-find-query',
        query: state.query,
        generation: ++state.generation,
        activeIndex: state.activeIndex >= 0 ? state.activeIndex : 0,
        scroll: false,
      });
    }
    if (focus && documentFindUi?.input) {
      documentFindUi.input.focus({ preventScroll: true });
      if (select && typeof documentFindUi.input.select === 'function') documentFindUi.input.select();
    }
    return true;
  }
  function closeDocumentFind({ restoreFocus = false } = {}) {
    clearTimeout(documentFindDebounce);
    documentFindDebounce = null;
    if (railStateReady && current) {
      const state = documentFindState(current.id, true);
      state.open = false;
      state.generation += 1;
      state.total = 0;
      state.activeIndex = -1;
      state.eligible = false;
      postToDocumentCanvas({ type: 'papyrus-find-clear', generation: state.generation, close: true });
    }
    syncDocumentFindUi();
    if (restoreFocus) {
      const target = documentFindReturnFocus && document.contains(documentFindReturnFocus) ? documentFindReturnFocus : documentFindBtn;
      documentFindReturnFocus = null;
      if (target && !target.disabled && !target.closest('[hidden]')) target.focus({ preventScroll: true });
    }
  }
  function toggleDocumentFind() {
    if (!railStateReady || !current) return false;
    if (isDocumentFindOpen()) closeDocumentFind({ restoreFocus: false });
    else openDocumentFind({ focus: true, select: true });
    return true;
  }
  function stepDocumentFind(direction = 'next') {
    if (!railStateReady || !current || !DocumentFind) return false;
    const state = documentFindState(current.id);
    if (!state.open || state.total <= 0) return false;
    state.generation += 1;
    postToDocumentCanvas({
      type: 'papyrus-find-step',
      direction: direction === 'prev' ? 'prev' : 'next',
      generation: state.generation,
    });
    return true;
  }
  function handleFindBridgeMessage(d) {
    if (!railStateReady || !current || !d) return;
    const state = documentFindState(current.id);
    if (Number(d.generation) !== state.generation || String(d.query ?? '') !== state.query) return;
    state.eligible = Boolean(d.eligible);
    state.total = Number.isInteger(d.total) && d.total >= 0 ? d.total : 0;
    state.activeIndex = Number.isInteger(d.activeIndex) ? d.activeIndex : -1;
    syncDocumentFindUi();
  }
  function handleFindShortcutAction(action) {
    if (action === 'open') openDocumentFind({ focus: true, select: true });
    else if (action === 'next') {
      if (!isDocumentFindOpen()) openDocumentFind({ focus: true, select: true });
      else stepDocumentFind('next');
    } else if (action === 'prev') {
      if (!isDocumentFindOpen()) openDocumentFind({ focus: true, select: true });
      else stepDocumentFind('prev');
    } else if (action === 'close') {
      if (isDocumentFindOpen()) closeDocumentFind({ restoreFocus: true });
    }
  }
  function buildDocumentFindControl() {
    const open = isDocumentFindOpen();
    documentFindBtn = Signal.iconButton({
      document,
      symbol: 'search',
      variant: open ? 'primary' : 'quiet',
      label: t('find.open'),
      tooltip: true,
      attributes: { id: 'doc-find-btn', 'data-header-keep-enabled': 'true', 'aria-pressed': String(open) },
      onClick: () => toggleDocumentFind(),
    });
    return documentFindBtn;
  }
  function renderDocumentTabs() {
    for (const entry of workspaceState.entries) hydrateWorkspaceVersion(entry.documentId);
    const entries = workspaceState.entries.map(entry => ({ ...entry,
      activity: documentTurn(entry.documentId) ? 'busy' : entry.activity,
      version: workspaceVersions.get(entry.documentId),
      readOnly: Boolean(workspaceMetadata.get(entry.documentId)?.immutable || workspaceMetadata.get(entry.documentId)?.waiting_drop),
      renameTooltip: workspaceMetadata.get(entry.documentId)?.waiting_drop
        ? t('drop.waitingNameLocked')
        : workspaceMetadata.get(entry.documentId)?.immutable
          ? t('docactions.immutableNameLocked')
          : undefined,
    }));
    // DET-PAP-282 (issue #1185): the header shows the current identity only.
    const projection = { document, entries, activeDocumentId: workspaceState.activeDocumentId,
      labels: { saving: t('inlineName.saving') },
      onRename: async (id, name) => {
        if (!await libraryLive.rename('document', id, name)) throw new Error(t('docactions.renameNotApplied', { title: name }));
      },
    };
    if (documentSwitcher) Signal.workspaceSwitcher.configure(documentSwitcher, projection);
    else {
      documentSwitcher = Signal.workspaceSwitcher(projection);
      updateHeader({ workspaceIdentity: documentSwitcher });
    }
    documentSwitcher.hidden = workspaceState.entries.length === 0
      || document.body.classList.contains('design-workspace-open');
    // REQ-PAP-367: the rail's Library count follows the same entries.
    renderRail();
    if (railStateReady && typeof syncDocumentFindUi === 'function') syncDocumentFindUi();
    if (typeof refreshCurrentWork === 'function') refreshCurrentWork();
  }
  function activityText(entry) {
    if (entry.activity === 'busy') return t('workspace.working');
    if (entry.activity === 'completed') return t('workspace.readyReview');
    if (entry.activity === 'attention') return t('workspace.needsAttention');
    return entry.readOnly ? t('currentWork.received') : '';
  }
  function speechOwnsActiveDocument() {
    return (typeof dictationOwnsDocument === 'function' && dictationOwnsDocument())
      || (typeof ambientOwnsDocument === 'function' && ambientOwnsDocument());
  }
  function documentSwitchAllowed(documentId) {
    const decision = DocumentWorkspace.navigationDecision(current && current.id, documentId, speechOwnsActiveDocument() && current ? current.id : null);
    if (decision.allowed) return true;
    status(t('workspace.speechLocked'), true); return false;
  }
  function initializeDocumentWorkspace(documents) {
    const key = DocumentWorkspace.storageKey(activeFingerprint);
    const legacy = typeof legacyAuthoringChoice === 'function'
      ? legacyAuthoringChoice()
      : DocumentWorkspace.cleanChoice(legacyModelSelection);
    const restored = DocumentWorkspace.deserialize(key && preferences.get(key), documents, legacy);
    if (typeof clearAllDocumentFindStates === 'function') clearAllDocumentFindStates();
    workspaceState = restored.state; documentProfiles = restored.profiles; documentZooms = restored.zooms || {}; newDocumentDefault = restored.newDocumentDefault;
    // Issue #1313: decided from what is stored on every start, so a page that closed
    // while the model list loaded still seeds on the next one.
    workspaceNeedsInitialProfileSeed = restored.needsInitialSeed;
    workspaceMetadata.clear(); workspaceVersions.clear();
    for (const doc of documents) workspaceMetadata.set(doc.id, doc);
    for (const entry of workspaceState.entries) if (entry.activity === 'busy') entry.activity = 'attention';
    if (restored.migrated && legacy) {
      for (const document of documents) documentProfiles[document.id] = DocumentWorkspace.cleanChoice(legacy);
    }
    seedInitialWorkspaceProfiles();
    const searched = consumeSearchDocument(documents);
    if (searched) {
      workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'open-or-activate', documentId: searched.id, entry: { title: searched.title } });
    } else if (restored.needsDocumentRecovery && !workspaceState.entries.length && documents.length) {
      const first = documentToOpen(documents);
      workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'open-or-activate', documentId: first.id, entry: { title: first.title } });
    }
    persistWorkspace(); renderDocumentTabs();
    if (typeof syncDialogModelPicker === 'function') syncDialogModelPicker();
  }
  async function closeDocumentTab(documentId) {
    if (documentId === current?.id && typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return false;
    flushDocumentZoomPersist();
    // DET-PAP-278: enforce ownership even when invoked outside the visible UI.
    if (documentTurn(documentId)) { status(t('workspace.busyClose'), true); return false; }
    const wasActive = workspaceState.activeDocumentId === documentId;
    if (wasActive && speechOwnsActiveDocument()) { status(t('workspace.speechLocked'), true); return false; }
    const next = DocumentWorkspace.reduce(workspaceState, { type: 'close', documentId });
    if (next === workspaceState) return false;
    if (wasActive && next.activeDocumentId && !documentSwitchAllowed(next.activeDocumentId)) return false;
    // REQ-PAP-366: inside the Library the successor is presented when the Library closes.
    const libraryOwnsView = typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible;
    if (wasActive && next.activeDocumentId && !libraryOwnsView) await presentDocument(next.activeDocumentId);
    const closedKey = DocumentWorkspace.conversationKey(activeFingerprint, 'document', documentId);
    helperSubscriptions.get(closedKey)?.abort(); helperSubscriptions.delete(closedKey);
    conversationStates.delete(closedKey);
    clearTimeout(documentFindDebounce); documentFindDebounce = null;
    deleteDocumentFindState(documentId);
    workspaceState = next;
    if (wasActive && libraryOwnsView) {
      // The closed document's unsent draft does not return with the Library.
      if (typeof libraryConversationSaved !== 'undefined') libraryConversationSaved = null;
      current = null; currentBody = ''; currentPublication = null;
      renderReferenceNavigation(); renderCanvas(false); refreshSelfStyled(); showDocumentVersion(); setDocEnabled(false);
    } else if (wasActive && !next.activeDocumentId) {
      resetConversationProjection();
      current = null; currentBody = ''; currentPublication = null;
      chatSources = []; renderSources(); sourceDialogFeedback = null;
      currentModel = newDocumentDefault ? newDocumentDefault.model : null; renderChat(); syncDialogModelPicker(); renderModelReadiness(); refreshModelSubmissionAvailability(); reconcileTurnComposer();
      hideReviewPane(); renderReferenceNavigation(); renderCanvas(false); refreshSelfStyled(); showDocumentVersion();
      updateHeader({ title: '' }); chatlog.innerHTML = ''; chatinput.value = ''; updateChatComposer({ draft: '' }); setDocEnabled(false); void showLibraryWorkspace().catch(error => status(error.message, true)); // REQ-PAP-359 (issue #1191)
    }
    persistWorkspace(); renderDocumentTabs(); await refreshList(); return true;
  }
  // DET-PAP-068: the version token last seen for each document, keyed by id.
  // Per document, not one global value: renaming and archiving act on rows in
  // the list, which are usually NOT the open document — a single token would
  // send one document's version as another's and refuse a write that was fine.
  const versionTokens = new Map();
  let activeReceivedReview = null;
  // DET-PAP-140: opening a received review must not be undone by a document
  // presentation that started earlier (boot restore of the working draft).
  let documentPresentation = 0;
  function beginDocumentPresentation() {
    if (typeof clearListeningPreparation === 'function') clearListeningPreparation();
    return ++documentPresentation;
  }
  function documentPresentationIsCurrent(ticket) {
    return ticket === documentPresentation;
  }
  let pendingReviewTarget = null;
  // Issue #1010: true while a review comment save is waiting for the server.
  let reviewSaveInFlight = false;
  let localReviewComments = [];
  let editingReviewId = null;
  let pendingShareIds = [];
  let reviewPeersByIdentity = new Map();
  let currentReviewOverlays = [];
  const receivedReviewResolutions = new Map();
  let closeReceivedComposer = null;
  let addressingCommentId = null;
  let addressBusy = false;
  let addressConflict = null;
  let addressDraft = '';

  const { SELF_STYLED_MARK, isSelfStyled, stripImportedStyles } = PapyrusDocumentStyle;
  const designStyleTag = css => PapyrusDocumentStyle.designStyleTag(currentBody, css);

  // DET-PAP-267: the footer is one composition, re-rendered from this model;
  // no code mutates its descendants.
  const footerModel = { status: t('statusmsg.ready'), error: false, version: null, versionLabel: null };
  let footerEl = document.querySelector('[data-surface-mount="footer"]');
  function renderFooter() {
    const next = Signal.footerBar({ document, ...footerModel });
    footerEl.replaceWith(next);
    footerEl = next;
  }
  renderFooter();
  // REQ-PAP-423 / DET-PAP-428 rule 3 (issue #1702): while a plan runs in
  // the visible conversation, the status bar names its current step.
  let turnStatusOverride = null;
  function status(msg, isError) {
    const step = !isError && typeof turnStatusOverride === 'function' ? turnStatusOverride() : null;
    footerModel.status = step || msg;
    footerModel.error = !!isError;
    renderFooter();
  }
  function setAppVersion(version, label) {
    footerModel.version = version;
    footerModel.versionLabel = label;
    renderFooter();
  }

  const { StaleDocumentError } = window.PapyrusApiClient;
  const browserApi = window.PapyrusApiClient.create({
    fetchImpl: (...args) =>
      typeof window !== 'undefined' && typeof window.__PAPYRUS_WEB_FETCH__ === 'function'
        ? window.__PAPYRUS_WEB_FETCH__(...args)
        : window.fetch(...args),
    getToken: () => token,
    translate: t,
    versionTokens,
    classifyRequestFailure: PapyrusTransportFailure.classifyRequestFailure,
    log: console.error.bind(console),
  });
  const { raw: apiRaw, attachment: apiAttachment, html: apiHtml } = browserApi;
  // REQ-PAP-294 / DET-PAP-291 (issue #1309): another Mac changed the library,
  // so the server refused the change and is loading the newest library; the
  // page says so and opens again once Papyrus is back.
  async function api(path, options) {
    try {
      return await browserApi.request(path, options);
    } catch (error) {
      // A refusal while a recorded switch is pending says so the same way;
      // there is only ever one wait, and it reloads only once the server has
      // gone away and answers again.
      if (error?.code === 'library_moved_on') awaitLibraryRelaunch(error.problem?.message || t('storage.libraryMovedOn'));
      else if (error?.code === 'library_switching') awaitLibraryRelaunch(error.problem?.message || t('storage.librarySwitching'));
      throw error;
    }
  }

  // REQ-PAP-100: the single refusal handler. Papyrus performs the recovery
  // itself and then offers the choice — it never instructs the author to do
  // something, because "reload the document" names no control they can see and
  // the reload has already happened by the time they read it.
  //
  // `what` names the author's change in their own terms ("your rename to
  // “Q3 Report”"). `retry` re-issues exactly the refused operation; it runs
  // against the token refreshed a moment earlier, and only once — a second
  // refusal reports without offering again, so a busy document cannot trap the
  // author in a loop. Omit `retry` where replay is not equivalent to the
  // original act, as for an assistant turn.
  //
  // Callers must not report success after this.
  // `outcome` is a complete sentence naming what did not happen — "Your rename
  // to “Q3 Report” was not applied." Complete, because it is shown on its own
  // in the status line as well as inside the question; a fragment reads as a
  // sentence starting in lower case in one place and as broken grammar in the
  // other ("archiving “Contract” was not applied").
  async function handleStaleWrite(error, docId, outcome, retry, afterRefresh = null) {
    const recover = async () => {
      if (current && current.id === docId) {
        try { await restoreCanvasOnly(docId); } catch (_) { /* reported below */ }
      }
      await refreshList().catch(() => {});
      if (afterRefresh) afterRefresh();
    };
    // Recover first, so the question is asked about a document the author can
    // already see is up to date.
    await recover();
    // Not "someone": the other writer is usually the same person in a second
    // window, or their own assistant turn. Naming a person would be both
    // wrong and quietly alarming in a single-user application.
    const changed = error?.kind === 'publication'
      ? t('version.publicationChanged') : t('statusmsg.docChangedWhileEditing');
    if (!retry) {
      status(changed + ' ' + outcome, true);
      return false;
    }
    // The dialog reads as one flowing sentence, so the outcome joins with a
    // comma and drops its capital; the status line shows the same words
    // standing alone, so it keeps them. Same facts, two grammatical positions.
    const joined = outcome.charAt(0).toLowerCase() + outcome.slice(1);
    const apply = await appConfirm(
      changed + ' ' + t('statusmsg.updatedAndOutcome', { outcome: joined }),
      t('statusmsg.applyAnyway'),
      t('statusmsg.keepCurrent'),
      'danger-primary',
      true,
      t('statusmsg.applyTitle'),
    );
    if (!apply) {
      status(outcome, true);
      return false;
    }
    try {
      await retry();
      return true;
    } catch (e) {
      // Refused again: report it, and do not offer a third time.
      if (e instanceof StaleDocumentError) {
        status(t('statusmsg.changedAgain', { outcome }), true);
        await recover();
        return false;
      }
      status(e.message, true);
      return false;
    }
  }

  /// The design's shown label, never its folder name — the picker's options
  /// carry the label, so a message names the word the author actually clicked.
  function designLabel(name) {
    const option = designEl.querySelector('option[value="' + CSS.escape(name) + '"]');
    return (option && option.textContent) || name;
  }

  // REQ-PAP-068 / DET-PAP-040: distinguish the editable working document from
  // its latest immutable signed publication. The server remains authoritative;
  // immediate client transitions keep the state honest while an edit is live.
  function showDocumentVersion(text = '', variant = 'outline', actionable = false) {
    if (current) workspaceVersions.set(current.id, text ? { text, variant } : null);
    const version = publicationVersion(currentPublication);
    const actionLabel = actionable
      ? Number.isInteger(version) ? t('version.open', { version }) : t('version.openInitial')
      : text;
    updateHeader({
      versionBadge: text ? { text, variant, action: null } : null,
      actions: {
        createVersion: actionable
          ? { visible: true, label: actionLabel, onClick: hook('versionAction') }
          : { visible: false },
      },
    });
    renderDocumentTabs();
  }
  const { publicationVersion, documentVersionState, headerVersionControls, folderName } = window.PapyrusPublicationState;
  // REQ-PAP-338: header and graph previews share the exact version formatter.
  function showDocumentVersionState(state) {
    const controls = headerVersionControls(state, t);
    showDocumentVersion(controls.versionBadge?.text || '', controls.versionBadge?.variant || 'outline', controls.createVersion.visible);
  }
  function markDocumentModified(nextBody = currentBody) {
    if (current) updateWorkspaceEntry(current.id, { modified: true });
    if (Number.isInteger(publicationVersion(currentPublication))) currentPublication = { ...currentPublication, status: 'mismatch' };
    showDocumentVersionState(documentVersionState({ document: current, publication: currentPublication, body: nextBody }));
  }
  async function refreshDocumentVersion(owner=activeConversationBinding()) {
    // REQ-PAP-333 / UT-PAP-593: an owner-local ID is not sufficient after
    // verification awaits; retain the captured restoration/presentation binding.
    if(!owner.ownsView())return;
    if (!current) { currentPublication = null; showDocumentVersion(); return; }
    const id = current.id;
    try {
      const verification = await api('/documents/' + id + '/verify');
      if (!owner.ownsView() || !current || current.id !== id) return;
      updateWorkspaceEntry(id, { modified: verification.status === 'mismatch' });
      currentPublication = Number.isInteger(publicationVersion(verification)) ? verification : null;
      showDocumentVersionState(documentVersionState({ document: current, publication: verification, body: currentBody }));
    } catch (error) {
      if (!owner.ownsView() || !current || current.id !== id) return;
      currentPublication = null;
      showDocumentVersion(t('verify.versionUnavailable'), 'error');
      console.error('[papyrus] document version lookup failed', error);
    }
  }

  // REQ-PAP-126: the folder this document keeps up to date. A check Badge on
  // Download marks that state; pressing Download then opens the folder dialog.
  let exportDialog = el('export-dialog');
  let exportOfferDialog = el('export-offer-dialog');
  let currentExport = null;
  let pendingExportOffer = null;

  function showExportState() {
    if (!currentExport) {
      updateHeader({ exportBadge: null });
      return;
    }
    const failed = !!currentExport.failure;
    updateHeader({
      exportBadge: {
        variant: failed ? 'caution' : 'success',
        label: t('export.manage'),
      },
    });
  }
  function clearExportState() {
    currentExport = null;
    showExportState();
  }
  async function refreshExportState() {
    if (!current || current.immutable) {
      clearExportState();
      return;
    }
    const id = current.id;
    try {
      const record = await api('/documents/' + id + '/exports');
      if (!current || current.id !== id) return;
      currentExport = record || null;
    } catch (error) {
      if (!current || current.id !== id) return;
      currentExport = null;
      console.error('[papyrus] maintained folder lookup failed', error);
    }
    showExportState();
  }
  function exportFailureText(reason, file) {
    return window.PapyrusPublicationState.exportFailureText(reason, file, t);
  }
  // Every publishing response carries its export outcome beside — never merged
  // into — its own result, so the two stay the two separate facts they are.
  function exportOutcomeText(result) {
    return window.PapyrusPublicationState.exportOutcome(result, t);
  }
  function reportExport(result) {
    const outcome = exportOutcomeText(result);
    if (outcome) status(outcome.text, outcome.isError);
  }
  function renderExportOffer(offer) {
    let replacement = window.PapyrusDialogControllers.transition(exportOfferDialog, {
      Signal,
      document,
      id: 'export-offer-dialog',
      state: 'Choose export',
      mode: 'application',
      model: {
        className: 'dialog dialog-stack',
        titleId: 'export-offer-title',
        closeLabel: t('action.close'),
        file: offer?.file || '',
        folder: offer ? folderName(offer.directory) : '',
        copy: {
          eyebrow: t('export.eyebrow'),
          title: t('export.offerTitle'),
          caption: t('export.offerCaption'),
          saved: t('export.offerSaved'),
          supporting: offer ? t('export.offerBody', { file: offer.file, folder: folderName(offer.directory) }) : '',
          folderLabel: t('export.offerFolder'),
          formatLabel: t('export.offerFormatLabel'),
          format: t('export.offerFormat'),
          statusLabel: t('export.offerStatusLabel'),
          complete: t('export.offerComplete'),
          fileLabel: t('verify.file'),
          noteTitle: t('action.close'),
          note: t('export.offerCaption'),
          optional: t('export.offerComplete'),
          decline: t('export.offerNever'),
          notNow: t('export.offerDecline'),
          accept: t('export.offerAccept'),
        },
      },
      actions: {
        accept: () => answerExportOffer('accept'),
        decline: () => answerExportOffer('decline'),
        'not-now': () => answerExportOffer('not-now'),
        close: () => { pendingExportOffer = null; },
      },
    });
    exportOfferDialog = replacement;
  }
  function openExportOffer(offer) {
    pendingExportOffer = offer;
    renderExportOffer(offer);
    exportOfferDialog.showModal();
  }
  async function answerExportOffer(decision) {
    const offer = pendingExportOffer;
    pendingExportOffer = null;
    exportOfferDialog.close();
    if (decision === 'not-now' || !offer || !current) return;
    const accept = decision === 'accept';
    const route = accept ? '/exports/arm' : '/exports/decline';
    try {
      const record = await api('/documents/' + current.id + route, {
        method: 'POST',
        body: JSON.stringify({ offer_id: offer.offer_id }),
      });
      if (accept) {
        currentExport = record || null;
        showExportState();
        status(t('export.armed', { folder: folderName(offer.directory) }));
      }
    } catch (error) {
      status(error.message, true);
    }
  }
  renderExportOffer(null);
  function renderExportManager(forceOpen = false, feedback = null) {
    const previous = exportDialog;
    const reopen = forceOpen || Boolean(previous.open);
    const reason = currentExport?.failure?.reason;
    exportDialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'export-dialog',
      state: reason ? 'Failed' : 'Up to date',
      mode: 'application',
      model: {
        className: 'dialog--medium',
        closeLabel: t('action.close'),
        file: currentExport?.file || '',
        folder: currentExport?.directory || '',
        version: Number.isInteger(currentExport?.version)
          ? t('verify.version', { version: currentExport.version }) : '',
        failure: reason ? exportFailureText(reason, currentExport.file) : null,
        feedback,
        copy: {
          eyebrow: t('export.eyebrow'), title: t('export.dialogTitle'),
          body: currentExport ? t('export.dialogBody', { file: currentExport.file, folder: currentExport.directory }) : '',
          file: t('verify.file'), folder: t('export.offerFolder'), version: t('reviewShare.version'),
          upToDate: t('export.upToDate'), notUpdated: t('export.notUpdated'),
          stop: t('export.stop'), repoint: t('export.repoint'), stopNote: t('export.stopNote'),
        },
      },
      actions: {
        stop: stopMaintainedExport,
        repoint: repointMaintainedExport,
      },
    });
    if (reopen && !exportDialog.open) exportDialog.showModal();
  }
  headerHooks.exportAction = () => {
    if (!currentExport) return;
    renderExportManager(true);
  };
  async function stopMaintainedExport() {
    exportDialog.close();
    if (!current) return;
    try {
      await api('/documents/' + current.id + '/exports', { method: 'DELETE' });
      clearExportState();
      status(t('export.stopped'));
    } catch (error) {
      status(error.message, true);
    }
  }
  async function repointMaintainedExport() {
    exportDialog.close();
    // Repointing is an ordinary save into the new folder, then arming from what
    // Papyrus just wrote there — the destination never comes from this page.
    const saved = await saveSignedCopy();
    if (saved && saved.offer) {
      pendingExportOffer = saved.offer;
      await answerExportOffer('accept');
    }
  }
  renderExportManager();

  // Cloud credentials live in the native app's macOS Keychain. This UI only
  // receives metadata and deliberately has no endpoint that can read a value.
  // REQ-PAP-338 / DET-PAP-333: a read-only workspace projection, not source authority.
  function initializeReferenceWorkspace() {
    renderReferenceNavigation();
  }
  function renderReferenceNavigation() {
    referenceToggle = Signal.iconButton({document, symbol:'hub',label:t(referenceVisible?'references.document':'references.show'),
      title:t(referenceVisible?'references.document':'references.show'),variant:referenceVisible?'primary':'secondary',attributes:{'aria-pressed':String(referenceVisible)},
      onClick:()=>referenceVisible?hideReferenceWorkspace():showReferenceWorkspace()});
    const zoomControls = current && !referenceVisible ? buildDocumentZoomControls() : null;
    if (!zoomControls) documentZoomUi = null;
    const findControl = current && !referenceVisible ? buildDocumentFindControl() : null;
    if (!findControl) documentFindBtn = null;
    referenceHeaderActions = current ? Signal.actionGroup({document,actions:[referenceToggle,...(referenceVisible&&referenceController?[referenceController.toolbar]:[]),...(zoomControls?[zoomControls]:[]),...(findControl?[findControl]:[])]}) : null;
    renderHeader();
  }
  function hideReferenceWorkspace() {
    referenceVisible = false;
    ++referenceRequest;
    el('reference-workspace').hidden = true;
    document.querySelector('.document-viewport').hidden = false;
    renderReferenceNavigation();
  }
  function referenceDocumentNavigation(id) {
    hideReferenceWorkspace();
    if (referenceIdentity !== activeFingerprint || referenceRoot !== id) {
      referenceController?.destroy(); referenceController = null;
      referenceRoot = id; referenceIdentity = activeFingerprint;
    }
    // presentDocument updates current after its guarded response arrives.
    requestAnimationFrame(renderReferenceNavigation);
  }
  function referenceVersionBadge(node) {
    return headerVersionControls(node.version_state, t).versionBadge;
  }
  async function showReferenceWorkspace() {
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible)hideLibraryWorkspace();
    // REQ-PAP-314 / UT-PAP-574: graph navigation belongs to the document owner.
    if ((typeof designWorkspaceEntering === 'function' && designWorkspaceEntering())
      || (typeof designWorkspaceOpen === 'function' && designWorkspaceOpen())) return;
    if (!current) return;
    // The graph belongs to the document that is open now, even when an
    // earlier graph was rooted at a different document.
    if (referenceIdentity !== activeFingerprint || referenceRoot !== current.id) {
      referenceController?.destroy(); referenceController = null;
      referenceIdentity = activeFingerprint; referenceRoot = current.id;
    }
    referenceVisible = true;
    el('reference-workspace').hidden = false;
    document.querySelector('.document-viewport').hidden = true;
    renderReferenceNavigation();
    await refreshReferenceWorkspace();
  }
  function referenceLoading() {
    const frame = document.createElement('div');
    frame.className = 'reference-loading';
    frame.append(Signal.card({
      document,
      title: t('references.title'),
      supporting: t('references.loading'),
      content: Signal.progress({ document, label: t('references.loading') }),
    }));
    return frame;
  }
  function mergeReferenceSlice(graph, extra) {
    const nodes = graph.nodes.slice(), edges = graph.edges.slice();
    const seen = new Set(nodes.map(node => node.id));
    for (const node of extra.nodes || []) if (!seen.has(node.id)) { nodes.push(node); seen.add(node.id); }
    const have = new Set(edges.map(edge => edge.source + '\0' + edge.target + '\0' + (edge.source_id || '')));
    for (const edge of extra.edges || []) {
      const key = edge.source + '\0' + edge.target + '\0' + (edge.source_id || '');
      if (!have.has(key)) edges.push(edge);
    }
    for (const update of extra.updated || []) {
      const node = nodes.find(item => item.id === update.id);
      if (node && typeof update.can_expand_incoming === 'boolean') node.can_expand_incoming = update.can_expand_incoming;
    }
    return { nodes, edges };
  }
  function referenceStyleDetails(data, designs) {
    // REQ-PAP-338 / DET-PAP-333: display names never replace persistent keys.
    const labels = new Map(designs.map(style => [style.name, style.label]));
    return { ...data, nodes: data.nodes.map(node => {
      if (node.kind === 'library_folder') {
        if (node.available === false) return { ...node, detail: '' };
        const ancestors = typeof node.detail === 'string' ? node.detail.trim() : '';
        return { ...node, detail: ancestors ? t('folders.root') + ' / ' + ancestors : t('sources.libraryFolderDescription') };
      }
      if (node.kind !== 'document' || node.available === false) return node;
      const label = labels.get(node.design);
      return { ...node, detail: typeof label === 'string' && label.trim()
        ? label : t('library.styleUnavailable') };
    }) };
  }
  async function referenceIncoming(rootId, targetId, visibleIds) {
    const [data, designs] = await Promise.all([
      api('/reference-graph?root=' + encodeURIComponent(rootId) + '&expand=' + encodeURIComponent(targetId) + '&visible=' + encodeURIComponent(visibleIds.join(','))),
      api('/designs'),
    ]);
    return referenceStyleDetails(data, designs);
  }
  async function refreshReferenceWorkspace() {
    if (!referenceVisible || !current) return;
    const ticket = ++referenceRequest, identity = activeFingerprint, rootId = referenceRoot;
    const mount = el('reference-workspace');
    if (!referenceController) mount.replaceChildren(referenceLoading());
    try {
      const [graphData, designs] = await Promise.all([
        api('/reference-graph?root=' + encodeURIComponent(rootId)), api('/designs'),
      ]);
      let data = referenceStyleDetails(graphData, designs);
      const expanded = referenceController?.expandedIds?.() || [];
      for (const id of expanded) {
        if (ticket !== referenceRequest || identity !== activeFingerprint || rootId !== referenceRoot || !referenceVisible) return;
        const extra = await referenceIncoming(rootId, id, data.nodes.map(node => node.id));
        data = mergeReferenceSlice(data, extra);
      }
      if (ticket !== referenceRequest || identity !== activeFingerprint || rootId !== referenceRoot || !referenceVisible) return;
      const labels = {graph:t('references.title'),heading:t('references.title'),scope:t('references.scope'),legend:t('references.legend'),canvas:t('references.canvas'),
        open:(kind,title)=>t('references.open',{kind,title}),incoming:title=>t('references.incoming',{title}),expanded:title=>t('references.expanded',{title}),
        connectionCount:count=>t('references.connections',{count}),
        missingVersion:t('references.missingVersion'),missingTarget:t('references.missingTarget'),ambiguousTarget:t('references.ambiguousTarget'),lastUsed:version=>t('references.lastUsed',{version}),allShown:t('references.allShown'),unknown:t('references.unknown'),
        folderOpen:title=>t('references.folderOpen',{title}),directoryUnavailable:t('references.directoryUnavailable'),libraryFolderUnavailable:t('sources.libraryFolderUnavailable'),replaceDirectory:t('references.replaceDirectory'),zoomIn:t('references.zoomIn'),zoomOut:t('references.zoomOut'),fit:t('references.fit'),reset:t('references.reset')};
      if (referenceController) referenceController.configure({...data,roots:[rootId],versionBadge:referenceVersionBadge});
      else {
        const graph = Signal.referenceGraph({document,...data,roots:[rootId],labels,versionBadge:referenceVersionBadge,scoped:true,
          loadIncoming:(node,shown)=>referenceIncoming(rootId,node.id,shown.nodes.map(item=>item.id)),
          onOpen:node=>openReferenceNode(node,referenceController.projection.edges),onReplaceDirectory:node=>replaceReferenceDirectory(node)});
        referenceController = graph.controller; mount.replaceChildren(graph);
      }
      referenceController.feedback.replaceChildren();
      renderReferenceNavigation();
      referenceController.fit();
    } catch(error) {
      if (ticket !== referenceRequest || identity !== activeFingerprint || !referenceVisible) return;
      const failure = Signal.snackbar({document,kind:'error',text:t('references.failed',{reason:error.message})});
      const retry = Signal.button({document,text:t('references.retry'),onClick:()=>refreshReferenceWorkspace()});
      if (referenceController) referenceController.feedback.replaceChildren(failure,retry);
      else mount.replaceChildren(failure,retry);
    }
  }
  async function openReferenceNode(node, edges) {
    const identity = activeFingerprint;
    // REQ-PAP-338 / DET-PAP-333: missing folders report through their red Card pill.
    if (!node.available) { await refreshReferenceWorkspace(); if(node.kind!=='directory'&&node.kind!=='library_folder') referenceController.feedback.replaceChildren(Signal.snackbar({document,kind:'error',text:t('references.unavailable')})); return; }
    if (node.kind === 'document') {
      await openDoc(node.id);
      renderReferenceNavigation();
      return;
    }
    if (node.kind === 'library_folder') {
      const folderId = typeof node.folder_id === 'string' ? node.folder_id : '';
      if (!folderId) {
        await refreshReferenceWorkspace();
        if (identity === activeFingerprint && referenceVisible) {
          referenceController.feedback.replaceChildren(Signal.snackbar({document,kind:'error',text:t('references.unavailable')}));
        }
        return;
      }
      try {
        const folders = await api('/library/folders');
        if (identity !== activeFingerprint || !referenceVisible) return;
        const exists = Array.isArray(folders) && folders.some(folder => folder.id === folderId);
        if (!exists) {
          await refreshReferenceWorkspace();
          return;
        }
        await openLibraryFolder(folderId);
      } catch (error) {
        if (identity === activeFingerprint && referenceVisible) {
          await refreshReferenceWorkspace();
          const missingLibraryFolder = referenceController?.projection.nodes.some(item => item.id === node.id && item.available === false);
          if (!missingLibraryFolder) referenceController.feedback.replaceChildren(Signal.snackbar({document,kind:'error',text:error.message}));
        }
      }
      return;
    }
    const edge = edges.find(edge=>edge.target===node.id);
    if (!edge) return;
    const path = '/documents/'+encodeURIComponent(edge.owner_document_id)+'/sources/'+encodeURIComponent(edge.source_id);
    try {
      if (node.kind === 'directory') { await api(path+'/reveal',{method:'POST'}); return; }
      if (node.kind === 'website') throw new Error(t('references.unsupported'));
      const response = await fetch('/api'+path+'/content',{headers:{Authorization:'Bearer '+token}});
      if (!response.ok) throw new Error(t('references.unavailable'));
      const blob = await response.blob();
      if (identity !== activeFingerprint || !referenceVisible) return;
      let url = null, content;
      if (/^(image\/|text\/html|application\/pdf)/.test(blob.type)) {
        url = URL.createObjectURL(blob);
        content = Signal.node('iframe',{document,attributes:{sandbox:'',title:node.title,src:url},className:'document-viewport__canvas'});
      } else content = Signal.node('pre',{document,text:await blob.text()});
      const dialog = Signal.dialogShell({document,title:node.title,titleId:'reference-source-preview-title',className:'dialog--wide',
        onClose:()=>dialog.close(),body:Signal.dialogBody({document,inset:true,content})});
      dialog.addEventListener('close',()=>{if(url) URL.revokeObjectURL(url);dialog.remove();referenceToggle?.focus();},{once:true});
      document.body.append(dialog);dialog.showModal();
    } catch(error) {
      if (identity === activeFingerprint && referenceVisible) {
        await refreshReferenceWorkspace();
        const missingFolder=node.kind==='directory' && referenceController.projection.nodes.some(item=>item.id===node.id && item.available===false);
        if(!missingFolder) referenceController.feedback.replaceChildren(Signal.snackbar({document,kind:'error',text:error.message}));
      }
    }
  }

  // REQ-PAP-338 / DET-PAP-333: explicit shared folder lifecycle control.
  async function replaceReferenceDirectory(node) {
    const identity=activeFingerprint,root=referenceRoot;
    const edge=referenceController?.projection.edges.find(edge=>edge.target===node.id);
    if(!edge)return;
    const owner=edge.owner_document_id;
    try {
      const selection=await api('/documents/'+encodeURIComponent(owner)+'/sources/'+encodeURIComponent(edge.source_id)+'/replace-folder',{method:'POST'});
      if(identity!==activeFingerprint||root!==referenceRoot||!referenceVisible)return;
      let prompt=t('references.replaceDetail',{path:selection.path});
      if(selection.measured?.exceeds_search)prompt+='\n\n'+t('sources.folderTooLargeToSearch',{count:selection.measured.files});
      const allow=await appConfirm(prompt,t('sources.allowFolderYes'),t('action.cancel'),'primary',false,t('references.replaceTitle',{name:node.title}));
      if(identity!==activeFingerprint||root!==referenceRoot||!referenceVisible)return;
      await api('/documents/'+encodeURIComponent(owner)+'/source-choices/'+encodeURIComponent(selection.request_id),{method:'POST',body:JSON.stringify({decision:allow?'allow':'cancel'})});
      if(identity!==activeFingerprint||root!==referenceRoot||!referenceVisible)return;
      await refreshSources();await refreshReferenceWorkspace();
    }catch(error){
      if(identity!==activeFingerprint||root!==referenceRoot||!referenceVisible)return;
      if(/cancelled|canceled|User cancel|-128/i.test(error.message||''))return;
      referenceController.feedback.replaceChildren(Signal.snackbar({document,kind:'error',text:error.message}));
    }
  }
