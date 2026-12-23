  // REQ-PAP-363 (issue #1092): set from /api/node at startup.
  let ambientListeningAdmitted = false;
  // REQ-PAP-441 (issue #1936): runtime host capabilities from /api/node.
  let hostCapabilities = null;
  // REQ-PAP-368 / DET-PAP-363 (issue #1191): Settings is a workspace. `var`, so
  // the shell's rail can read it before this fragment has run.
  var settingsVisible = false;
  // REQ-PAP-280 / DET-PAP-275 (issue #1395): the Open-source licenses page. The notices are an
  // embedded, generated file; a license text opens in place and Back returns to the same spot.
  const licensePage = { loaded: false, error: false, data: null, query: '', shown: 50, viewing: null, focusSearch: false, listScroll: null, scrollTo: null };
  // An empty message makes the dialog show its localized generic failure text.
  const licenseFailure = () => new Error('');
  const licenseFlow = () => document.querySelector('.dialog-split-view__detail-flow');
  const licenseEntry = id => id === 'papyrus' ? licensePage.data?.papyrus : licensePage.data?.components.find(entry => entry.id === id);
  // REQ-PAP-391 / DET-PAP-391 (issue #1531): What's new after an update. The
  // releases since 0.17.0 that this version knows, for the Settings entry.
  let whatsNewReleases = [];
  function whatsNewDate(published) {
    const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(published || ''));
    if (!match) return '';
    try {
      return new Intl.DateTimeFormat(localeStore.get(), { dateStyle: 'long', timeZone: 'UTC' })
        .format(new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3]))));
    } catch (_) { return ''; }
  }
  // Resolves once the dialog is closed (Close, its title bar's close or
  // Escape); every close records the running version as seen.
  function openWhatsNew(releases, caption) {
    return new Promise(resolve => {
      let finished = false;
      const model = { caption, releases: releases.map(release => ({ ...release, published: whatsNewDate(release.published) })) };
      const dialog = replaceApprovedDialog('whats-new-dialog', releases.length > 1 ? 'Skipped versions' : 'Latest release', model);
      const finish = () => {
        if (finished) return;
        finished = true;
        api('/whats-new/seen', { method: 'POST' }).catch(() => {}).finally(resolve);
      };
      window.PapyrusDialogControllers.configure(dialog, { close: () => { if (dialog.open) dialog.close(); finish(); } });
      dialog.showModal();
    });
  }
  // At startup: show what is new since the version last used, if anything.
  async function showPendingWhatsNew() {
    let state;
    try { state = await api('/whats-new'); } catch (_) { return; }
    whatsNewReleases = Array.isArray(state?.releases) ? state.releases : [];
    if (Array.isArray(state?.pending) && state.pending.length) {
      await openWhatsNew(state.pending, t('whatsNew.updated', { version: state.version }));
    }
  }
  settingsPages.owners.licenses = {
    model: () => ({ licenses: { loaded: licensePage.loaded, error: licensePage.error, ...(licensePage.data || {}),
      query: licensePage.query, shown: licensePage.shown, viewing: licensePage.viewing, focusSearch: licensePage.focusSearch } }),
    actions: {
      'search-licenses'({ value }) {
        Object.assign(licensePage, { query: String(value || ''), shown: 50, focusSearch: true });
        settingsPages.rerender('licenses');
      },
      'show-more-licenses'() {
        Object.assign(licensePage, { shown: licensePage.shown + 50, focusSearch: false });
        settingsPages.rerender('licenses');
      },
      'view-license'({ dataset }) {
        if (!licensePage.data || typeof licensePage.data.texts[dataset.licenseKey] !== 'string') throw licenseFailure();
        licensePage.listScroll = licenseFlow()?.scrollTop ?? 0;
        Object.assign(licensePage, { viewing: dataset.licenseKey, focusSearch: false, scrollTo: 0 });
        settingsPages.rerender('licenses');
      },
      'license-back'() {
        Object.assign(licensePage, { viewing: null, focusSearch: false, scrollTo: licensePage.listScroll });
        settingsPages.rerender('licenses');
      },
      'open-license-project'({ dataset }) {
        // The destination comes from the generated notices, never from the page.
        const url = new URL(licenseEntry(dataset.licenseId)?.url || 'about:blank');
        if (url.protocol !== 'https:' || url.username || url.password) throw licenseFailure();
        window.open(url.href, '_blank', 'noopener,noreferrer');
      },
    },
    afterRender() {
      if (licensePage.scrollTo == null) return;
      const flow = licenseFlow();
      if (flow) flow.scrollTop = licensePage.scrollTo;
      licensePage.scrollTo = null;
    },
    async open() {
      Object.assign(licensePage, { query: '', shown: 50, viewing: null, focusSearch: false, scrollTo: null });
      if (licensePage.loaded) return;
      try {
        const response = await fetch('/open-source-notices.json');
        if (!response.ok) throw new Error('notices unavailable');
        licensePage.data = await response.json();
        Object.assign(licensePage, { loaded: true, error: false });
      } catch (error) { Object.assign(licensePage, { loaded: false, error: true }); }
    },
  };
  // Issue #2381 / #2394 (REQ-PAP-472 / UT-PAP-1267): Settings -> Appearance studio & workspace background.
  const customThemesApi = () => (typeof customThemesStore !== 'undefined' ? customThemesStore : window.PapyrusCustomThemes) || null;
  let customThemeEditor = null;
  let customThemeFeedback = null;
  const workspaceBgState = {
    prompt: '',
    promptDirty: false,
    busyPhase: null,
    consentPrompt: null,
    previewUrl: null,
    previewLoadedKey: null,
  };
  function currentResolvedMode() {
    if (typeof effectiveMode === 'function') return effectiveMode() === 'dark' ? 'dark' : 'light';
    return document.documentElement.dataset.mode === 'dark' ? 'dark' : 'light';
  }
  function activeBuiltInPaletteId() {
    const p = localStorage.getItem('papyrus-library-palette') || document.documentElement.dataset.libraryPalette;
    return ['grey', 'classic', 'blue'].includes(p) ? p : 'grey';
  }
  function cloneTokensMap(tokens) {
    return tokens ? { ...tokens } : {};
  }
  function cloneThemeDraft(source) {
    if (!source) return null;
    return {
      name: String(source.name || ''),
      description: String(source.description || ''),
      prompt: String(source.prompt || ''),
      background_prompt: String(source.background_prompt || ''),
      light: cloneTokensMap(source.light),
      dark: cloneTokensMap(source.dark),
    };
  }
  function readCustomEditorInputs() {
    const promptEl = document.getElementById('settings-custom-theme-prompt');
    const nameEl = document.getElementById('settings-custom-theme-name');
    const bgPromptEl = document.getElementById('settings-workspace-bg-prompt');
    if (customThemeEditor) {
      if (promptEl) customThemeEditor.prompt = promptEl.value;
      if (nameEl) customThemeEditor.name = nameEl.value;
    }
    if (bgPromptEl) {
      workspaceBgState.prompt = bgPromptEl.value;
      workspaceBgState.promptDirty = true;
    }
  }
  function restoreStudioMode() {
    if (!customThemeEditor) return;
    if (customThemeEditor.originalDatasetMode === 'light' || customThemeEditor.originalDatasetMode === 'dark') {
      document.documentElement.dataset.mode = customThemeEditor.originalDatasetMode;
    } else {
      delete document.documentElement.dataset.mode;
    }
  }
  function createStudioEditor(store, theme) {
    const originalDatasetMode = document.documentElement.dataset.mode === 'light' || document.documentElement.dataset.mode === 'dark'
      ? document.documentElement.dataset.mode
      : null;
    const editMode = currentResolvedMode();
    if (!theme) {
      const starter = store && typeof store.starterDraftForPalette === 'function'
        ? store.starterDraftForPalette(activeBuiltInPaletteId())
        : null;
      return {
        editingId: null,
        editMode,
        originalDatasetMode,
        prompt: '',
        basePrompt: '',
        name: starter ? starter.name : 'Custom scheme',
        nameEdited: false,
        hasGenerated: false,
        showMoreColors: false,
        draft: starter ? cloneThemeDraft(starter) : null,
        busyPhase: null,
      };
    }
    return {
      editingId: theme.id,
      editMode,
      originalDatasetMode,
      prompt: '',
      basePrompt: theme.prompt || '',
      name: theme.name || '',
      nameEdited: true,
      hasGenerated: true,
      showMoreColors: false,
      draft: cloneThemeDraft(theme),
      busyPhase: null,
    };
  }
  async function syncWorkspaceBgPreview(store, force) {
    if (!store) return;
    const snap = store.snapshot();
    const bg = snap.workspaceBackground || null;
    if (!workspaceBgState.promptDirty && typeof snap.workspaceBackgroundPrompt === 'string') {
      workspaceBgState.prompt = snap.workspaceBackgroundPrompt;
    }
    if (!bg || !bg.filename) {
      workspaceBgState.previewUrl = null;
      workspaceBgState.previewLoadedKey = null;
      return;
    }
    const key = bg.filename;
    if (!force && workspaceBgState.previewLoadedKey === key && workspaceBgState.previewUrl) return;
    const url = await store.fetchPreviewBlobUrl(
      'workspace:' + key,
      bg.url || '/api/appearance/workspace-background',
    ).catch(() => null);
    const currentBg = store.snapshot().workspaceBackground;
    if (currentBg && currentBg.filename === key && url) {
      workspaceBgState.previewUrl = url;
      workspaceBgState.previewLoadedKey = key;
    }
  }
  async function commitWorkspaceBackgroundToken(store, bgToken, bgPrompt) {
    const payload = await api('/appearance/workspace-background', {
      method: 'PUT',
      body: JSON.stringify({ background_token: bgToken, prompt: String(bgPrompt || '') }),
    });
    workspaceBgState.promptDirty = false;
    workspaceBgState.prompt = typeof payload.workspace_background_prompt === 'string'
      ? payload.workspace_background_prompt
      : String(bgPrompt || '');
    await store.applyStatePayload(payload);
    await syncWorkspaceBgPreview(store, true);
  }
  async function runWorkspaceBgGeneration(consentApproved) {
    const store = customThemesApi();
    if (!store) return;
    readCustomEditorInputs();
    const bgPrompt = String(workspaceBgState.prompt || '').trim();
    if (!bgPrompt) {
      customThemeFeedback = { kind: 'error', text: t('customThemes.bgPromptRequired') };
      settingsPages.rerender('appearance');
      return;
    }
    customThemeFeedback = null;
    workspaceBgState.consentPrompt = null;
    workspaceBgState.busyPhase = 'generating_bg';
    settingsPages.rerender('appearance');
    try {
      const headers = { 'Content-Type': 'application/json' };
      if (typeof token === 'string' && token) headers.Authorization = 'Bearer ' + token;
      const res = await fetch('/api/appearance/custom-themes/generate-background', {
        method: 'POST',
        headers,
        body: JSON.stringify({ prompt: bgPrompt, consent_approved: Boolean(consentApproved) }),
      });
      const data = await res.json().catch(() => ({}));
      if (res.status === 409 && data.consent_required) {
        workspaceBgState.busyPhase = null;
        workspaceBgState.consentPrompt = {
          provider: data.provider || 'gemini',
          promptPreview: data.prompt_preview || bgPrompt,
        };
        settingsPages.rerender('appearance');
        return;
      }
      if (!res.ok) {
        throw new Error(data.error || t('customThemes.bgGenerateFailed'));
      }
      await commitWorkspaceBackgroundToken(store, data.background_token, bgPrompt);
      workspaceBgState.busyPhase = null;
      settingsPages.rerender('appearance');
    } catch (error) {
      workspaceBgState.busyPhase = null;
      customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.bgGenerateFailed') };
      settingsPages.rerender('appearance');
    }
  }
  async function uploadWorkspaceBackgroundFile(file) {
    const store = customThemesApi();
    if (!store || !file) return;
    readCustomEditorInputs();
    customThemeFeedback = null;
    workspaceBgState.consentPrompt = null;
    workspaceBgState.busyPhase = 'uploading_bg';
    settingsPages.rerender('appearance');
    try {
      const form = new FormData();
      form.append('file', file);
      const headers = {};
      if (typeof token === 'string' && token) headers.Authorization = 'Bearer ' + token;
      const res = await fetch('/api/appearance/custom-themes/upload-background', {
        method: 'POST',
        headers,
        body: form,
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        throw new Error(data.error || t('customThemes.uploadFailed'));
      }
      await commitWorkspaceBackgroundToken(store, data.background_token, workspaceBgState.prompt || '');
      workspaceBgState.busyPhase = null;
      settingsPages.rerender('appearance');
    } catch (error) {
      workspaceBgState.busyPhase = null;
      customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.uploadFailed') };
      settingsPages.rerender('appearance');
    }
  }
  settingsPages.owners.appearance = {
    open: async () => {
      const store = customThemesApi();
      if (!store) return;
      customThemeFeedback = null;
      await store.load().catch(() => null);
      await syncWorkspaceBgPreview(store, false);
    },
    close: async () => {
      const store = customThemesApi();
      customThemeFeedback = null;
      workspaceBgState.consentPrompt = null;
      restoreStudioMode();
      if (!store) {
        customThemeEditor = null;
        return;
      }
      if (customThemeEditor) {
        customThemeEditor = null;
        store.revokeStagedPreviews();
        await store.applyStatePayload(store.snapshot());
      }
    },
    model: () => {
      const store = customThemesApi();
      if (!store) return {};
      const snap = store.snapshot();
      let editorView = null;
      if (customThemeEditor) {
        const mode = customThemeEditor.editMode === 'dark' ? 'dark' : 'light';
        const modeTokens = customThemeEditor.draft?.[mode] || null;
        const contrast = modeTokens && typeof store.checkPaletteContrast === 'function'
          ? store.checkPaletteContrast(modeTokens, mode)
          : { ok: true, issues: [] };
        editorView = { ...customThemeEditor, contrast };
      }
      return {
        customThemes: {
          activeId: snap.activeId,
          themes: snap.themes,
          capabilities: snap.capabilities,
          editor: editorView,
          workspaceBackground: {
            hasBackground: Boolean(snap.workspaceBackground),
            previewUrl: workspaceBgState.previewUrl,
            prompt: workspaceBgState.prompt,
            busyPhase: workspaceBgState.busyPhase,
            consentPrompt: workspaceBgState.consentPrompt,
          },
        },
        feedback: customThemeFeedback,
      };
    },
    actions: {
      async 'open-custom-theme-creator'() {
        const store = customThemesApi();
        customThemeFeedback = null;
        customThemeEditor = createStudioEditor(store, null);
        settingsPages.rerender('appearance');
        if (store && customThemeEditor.draft) {
          await store.applyCustomTheme(customThemeEditor.draft, { preview: true });
        }
      },
      async 'edit-custom-theme'({ dataset }) {
        const store = customThemesApi();
        if (!store) return;
        const theme = store.snapshot().themes.find(entry => entry.id === dataset.customThemeId);
        if (!theme) return;
        customThemeFeedback = null;
        customThemeEditor = createStudioEditor(store, theme);
        settingsPages.rerender('appearance');
        await store.applyCustomTheme(customThemeEditor.draft, { preview: true });
      },
      async 'cancel-custom-theme-editor'() {
        const store = customThemesApi();
        customThemeFeedback = null;
        restoreStudioMode();
        customThemeEditor = null;
        if (store) {
          store.revokeStagedPreviews();
          await store.applyStatePayload(store.snapshot());
        }
        settingsPages.rerender('appearance');
      },
      'update-custom-theme-field'({ dataset, value }) {
        const field = dataset.customThemeField;
        if (field === 'backgroundPrompt') {
          workspaceBgState.prompt = String(value || '');
          workspaceBgState.promptDirty = true;
          return;
        }
        if (!customThemeEditor) return;
        if (field === 'prompt') {
          customThemeEditor.prompt = String(value || '');
        } else if (field === 'name') {
          customThemeEditor.name = String(value || '');
          customThemeEditor.nameEdited = true;
        }
      },
      async 'studio-set-mode'({ dataset }) {
        const store = customThemesApi();
        if (!customThemeEditor) return;
        readCustomEditorInputs();
        const nextMode = dataset.studioMode === 'dark' ? 'dark' : 'light';
        customThemeEditor.editMode = nextMode;
        document.documentElement.dataset.mode = nextMode;
        if (store && customThemeEditor.draft) {
          await store.applyCustomTheme(customThemeEditor.draft, { preview: true });
        }
        settingsPages.rerender('appearance');
      },
      'studio-toggle-more-colors'() {
        if (!customThemeEditor) return;
        readCustomEditorInputs();
        customThemeEditor.showMoreColors = !customThemeEditor.showMoreColors;
        settingsPages.rerender('appearance');
      },
      async 'generate-custom-theme'() {
        const store = customThemesApi();
        if (!store || !customThemeEditor) return;
        readCustomEditorInputs();
        const inputPrompt = String(customThemeEditor.prompt || '').trim();
        const isRefine = Boolean(customThemeEditor.editingId || customThemeEditor.hasGenerated);
        if (!inputPrompt) {
          customThemeFeedback = { kind: 'error', text: t('customThemes.promptRequired') };
          settingsPages.rerender('appearance');
          return;
        }
        customThemeFeedback = null;
        customThemeEditor.busyPhase = 'generating';
        settingsPages.rerender('appearance');
        try {
          const res = await api('/appearance/custom-themes/generate', {
            method: 'POST',
            body: JSON.stringify({
              prompt: isRefine ? (customThemeEditor.basePrompt || inputPrompt) : inputPrompt,
              base_theme_id: customThemeEditor.editingId || null,
              base_draft: isRefine && customThemeEditor.draft ? customThemeEditor.draft : null,
              refinement: isRefine ? inputPrompt : null,
            }),
          });
          if (!customThemeEditor) return;
          if (!isRefine) customThemeEditor.basePrompt = inputPrompt;
          customThemeEditor.draft = cloneThemeDraft(res.draft);
          if (!customThemeEditor.nameEdited || !String(customThemeEditor.name || '').trim()) {
            customThemeEditor.name = res.draft.name;
          }
          customThemeEditor.prompt = '';
          customThemeEditor.hasGenerated = true;
          customThemeEditor.busyPhase = null;
          await store.applyCustomTheme(customThemeEditor.draft, { preview: true });
          settingsPages.rerender('appearance');
        } catch (error) {
          if (customThemeEditor) customThemeEditor.busyPhase = null;
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.generateFailed') };
          settingsPages.rerender('appearance');
        }
      },
      async 'repair-custom-theme-contrast'() {
        const store = customThemesApi();
        if (!store || !customThemeEditor || !customThemeEditor.draft) return;
        readCustomEditorInputs();
        customThemeFeedback = null;
        customThemeEditor.busyPhase = 'generating';
        settingsPages.rerender('appearance');
        try {
          const res = await api('/appearance/custom-themes/repair', {
            method: 'POST',
            body: JSON.stringify({
              light: customThemeEditor.draft.light,
              dark: customThemeEditor.draft.dark,
            }),
          });
          if (!customThemeEditor || !customThemeEditor.draft) return;
          customThemeEditor.draft.light = res.light;
          customThemeEditor.draft.dark = res.dark;
          customThemeEditor.busyPhase = null;
          await store.applyCustomTheme(customThemeEditor.draft, { preview: true });
          settingsPages.rerender('appearance');
        } catch (error) {
          if (customThemeEditor) customThemeEditor.busyPhase = null;
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.generateFailed') };
          settingsPages.rerender('appearance');
        }
      },
      'generate-workspace-background': () => runWorkspaceBgGeneration(false),
      'approve-workspace-bg-consent': () => runWorkspaceBgGeneration(true),
      'cancel-workspace-bg-consent'() {
        workspaceBgState.consentPrompt = null;
        settingsPages.rerender('appearance');
      },
      'upload-workspace-background'() {
        const chooser = document.createElement('input');
        chooser.type = 'file';
        chooser.accept = 'image/png,image/jpeg,image/webp';
        chooser.onchange = () => {
          const file = chooser.files && chooser.files[0];
          if (file) void uploadWorkspaceBackgroundFile(file);
        };
        chooser.click();
      },
      async 'remove-workspace-background'() {
        const store = customThemesApi();
        if (!store) return;
        customThemeFeedback = null;
        workspaceBgState.busyPhase = 'uploading_bg';
        settingsPages.rerender('appearance');
        try {
          const payload = await api('/appearance/workspace-background', { method: 'DELETE' });
          workspaceBgState.previewUrl = null;
          workspaceBgState.previewLoadedKey = null;
          workspaceBgState.busyPhase = null;
          await store.applyStatePayload(payload);
          settingsPages.rerender('appearance');
        } catch (error) {
          workspaceBgState.busyPhase = null;
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.saveFailed') };
          settingsPages.rerender('appearance');
        }
      },
      async 'save-custom-theme'() {
        const store = customThemesApi();
        if (!store || !customThemeEditor || !customThemeEditor.draft) return;
        readCustomEditorInputs();
        const name = String(
          customThemeEditor.name != null ? customThemeEditor.name : customThemeEditor.draft.name,
        ).trim();
        if (!name) {
          customThemeFeedback = { kind: 'error', text: t('customThemes.nameRequired') };
          settingsPages.rerender('appearance');
          return;
        }
        customThemeFeedback = null;
        customThemeEditor.busyPhase = 'saving';
        settingsPages.rerender('appearance');
        try {
          const draft = customThemeEditor.draft;
          let payload;
          if (customThemeEditor.editingId) {
            const id = customThemeEditor.editingId;
            await api('/appearance/custom-themes/' + encodeURIComponent(id), {
              method: 'PUT',
              body: JSON.stringify({
                name,
                description: draft.description || '',
                prompt: String(customThemeEditor.basePrompt || customThemeEditor.prompt || ''),
                background_prompt: draft.background_prompt || '',
                light: draft.light,
                dark: draft.dark,
                preserve_manual_colors: true,
              }),
            });
            payload = await api('/appearance/custom-themes/active', {
              method: 'PUT',
              body: JSON.stringify({ theme_id: id }),
            });
          } else {
            payload = await api('/appearance/custom-themes', {
              method: 'POST',
              body: JSON.stringify({
                name,
                description: draft.description || '',
                prompt: String(customThemeEditor.basePrompt || customThemeEditor.prompt || ''),
                background_prompt: draft.background_prompt || '',
                light: draft.light,
                dark: draft.dark,
                preserve_manual_colors: true,
                activate: true,
              }),
            });
          }
          restoreStudioMode();
          customThemeEditor = null;
          store.revokeStagedPreviews();
          await store.applyStatePayload(payload);
          await syncWorkspaceBgPreview(store, false);
          settingsPages.rerender('appearance');
        } catch (error) {
          if (customThemeEditor) customThemeEditor.busyPhase = null;
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.saveFailed') };
          settingsPages.rerender('appearance');
        }
      },
      async 'select-custom-theme'({ dataset }) {
        const store = customThemesApi();
        if (!store || !dataset.customThemeId) return;
        customThemeFeedback = null;
        try {
          const payload = await api('/appearance/custom-themes/active', {
            method: 'PUT',
            body: JSON.stringify({ theme_id: dataset.customThemeId }),
          });
          customThemeEditor = null;
          store.revokeStagedPreviews();
          await store.applyStatePayload(payload);
          settingsPages.rerender('appearance');
        } catch (error) {
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.selectFailed') };
          settingsPages.rerender('appearance');
        }
      },
      async 'delete-custom-theme'({ dataset }) {
        const store = customThemesApi();
        if (!store || !dataset.customThemeId) return;
        customThemeFeedback = null;
        try {
          const payload = await api('/appearance/custom-themes/' + encodeURIComponent(dataset.customThemeId), {
            method: 'DELETE',
          });
          if (customThemeEditor && customThemeEditor.editingId === dataset.customThemeId) {
            restoreStudioMode();
            customThemeEditor = null;
          }
          store.revokeStagedPreviews();
          await store.applyStatePayload(payload);
          settingsPages.rerender('appearance');
        } catch (error) {
          customThemeFeedback = { kind: 'error', text: error.message || t('customThemes.deleteFailed') };
          settingsPages.rerender('appearance');
        }
      },
    },
  };
  // Issue #2305: Settings › Usage. In-place drill-down and script filter state.
  const usagePage = { query: '', inspectingRunId: null, focusFilter: false, listScroll: null, scrollTo: null };
  function usageToolLabels(usage) {
    const labels = {};
    for (const tool of (usage && Array.isArray(usage.tools) ? usage.tools : [])) {
      const name = tool && tool.name;
      if (!name) continue;
      if (typeof name === 'string' && name.startsWith('mcp__')) {
        labels[name] = `${t('tool.mcp')} · ${name}`;
      } else if (typeof window.PapyrusI18n?.has === 'function' ? window.PapyrusI18n.has(`tool.${name}`) : typeof t === 'function') {
        const key = `tool.${name}`;
        const translated = t(key);
        if (translated && translated !== key) labels[name] = translated;
      }
    }
    return labels;
  }
  settingsPages.owners.usage = {
    model: (state) => {
      const raw = (state && state.usage) || {};
      return {
        usage: {
          ...raw,
          query: usagePage.query,
          inspectingRunId: usagePage.inspectingRunId,
          focusFilter: usagePage.focusFilter,
          toolLabels: usageToolLabels(raw),
        },
      };
    },
    actions: {
      'usage-filter-scripts'({ value }) {
        Object.assign(usagePage, { query: String(value || ''), focusFilter: true });
        settingsPages.rerender('usage');
      },
      'usage-inspect-run'({ dataset }) {
        usagePage.listScroll = licenseFlow()?.scrollTop ?? 0;
        Object.assign(usagePage, { inspectingRunId: dataset.runId || null, focusFilter: false, scrollTo: 0 });
        settingsPages.rerender('usage');
      },
      'usage-back'() {
        Object.assign(usagePage, { inspectingRunId: null, focusFilter: false, scrollTo: usagePage.listScroll });
        settingsPages.rerender('usage');
      },
      async 'usage-copy-script'({ dataset, model, control }) {
        const run = (model?.usage?.code_mode_runs || []).find((entry) => entry.id === dataset.runId);
        if (run && typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(run.script || '');
          const message = control?.dataset?.copiedText || settingsPages.copy?.()?.copy?.usageCopied;
          if (typeof snackbar === 'function' && message) snackbar(message);
        }
      },
      async 'usage-copy-result'({ dataset, model, control }) {
        const run = (model?.usage?.code_mode_runs || []).find((entry) => entry.id === dataset.runId);
        const payload = run ? (run.result_json || run.error_text || '') : '';
        if (payload && typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(payload);
          const message = control?.dataset?.copiedText || settingsPages.copy?.()?.copy?.usageCopied;
          if (typeof snackbar === 'function' && message) snackbar(message);
        }
      },
    },
    afterRender() {
      if (usagePage.scrollTo == null) return;
      const flow = licenseFlow();
      if (flow) flow.scrollTop = usagePage.scrollTo;
      usagePage.scrollTo = null;
    },
    open() {
      Object.assign(usagePage, { query: '', inspectingRunId: null, focusFilter: false, listScroll: 0, scrollTo: null });
    },
    close() {
      Object.assign(usagePage, { query: '', inspectingRunId: null, focusFilter: false, listScroll: 0, scrollTo: null });
    },
  };
  // REQ-PAP-375 / DET-PAP-373 (issue #1461): Settings › Vault. The recovery
  // code lives only in this page's memory between Turn on and the
  // confirmation; no route returns it again.
  const vaultPage = { view: null, recoveryCode: null, inspect: { code: '', summary: null, busy: false }, approveInput: '', webRecoveryInput: '', desktopApproveInput: '', desktopApproveStatus: '', desktopPendingSas: null, error: null, poll: null, restoring: false, busy: false };
  const vaultRender = () => {
    if (settingsPages.isOpen('vault')) settingsPages.rerender('vault');
    else if (settingsPages.isOpen('connectivity')) settingsPages.rerender('connectivity');
  };
  function vaultRefusal(error) {
    const problem = error?.problem || {};
    return { error: problem.error || error?.code || 'failed', message: problem.message || error?.message || '' };
  }
  // Everything of the page state but the running backup's amount.
  const vaultStructure = (view) => JSON.stringify({ ...(view || {}), progress: view?.progress ? view.progress.phase : null,
    restore_progress: view?.restore_progress ? view.restore_progress.phase : null });
  function vaultSchedulePoll() {
    clearTimeout(vaultPage.poll);
    if (!vaultPage.view || !(vaultPage.view.running || vaultPage.view.state === 'removing' || vaultPage.restoring || vaultPage.view.restore_progress)) return;
    vaultPage.poll = setTimeout(async () => {
      if (!settingsPages.isOpen('vault')) return;
      const before = vaultStructure(vaultPage.view);
      try { vaultPage.view = await api('/vault'); } catch (error) { /* the next open reads again */ }
      // REQ-PAP-375 / DET-PAP-373 (issue #1563): a poll that changes only the
      // backup's progress updates the mounted indicator in place (DET-PAP-341).
      const model = { ...settingsPages.owners.vault.model(), ...(settingsPages.copy ? settingsPages.copy() : {}) };
      if (!(before === vaultStructure(vaultPage.view) && window.PapyrusSettingsVault?.update(document.getElementById('settings-dialog'), model, Signal))) vaultRender();
      vaultSchedulePoll();
    }, 2000);
  }
  async function vaultCall(path, body) {
    vaultPage.error = null;
    vaultPage.busy = true;
    vaultRender();
    try {
      const result = await api(path, { method: 'POST', body: JSON.stringify(body || {}) });
      const page = result?.page || (result && result.state ? result : null);
      if (page) vaultPage.view = page;
      return result || {};
    } catch (error) {
      vaultPage.error = vaultRefusal(error);
      try { vaultPage.view = await api('/vault'); } catch (ignored) { /* keep the last view */ }
      return null;
    } finally {
      vaultPage.busy = false;
      vaultRender();
      vaultSchedulePoll();
    }
  }
  settingsPages.owners.vault = {
    model: () => ({ vault: { ...(vaultPage.view || {}), approveInput: vaultPage.approveInput || '', webRecoveryInput: vaultPage.webRecoveryInput || '', desktopApproveInput: vaultPage.desktopApproveInput || '', desktopApproveStatus: vaultPage.desktopApproveStatus || '', desktopPendingSas: vaultPage.desktopPendingSas || null, recoveryCode: vaultPage.recoveryCode, inspect: vaultPage.inspect, error: vaultPage.error, restoring: vaultPage.restoring, busy: Boolean(vaultPage.busy) } }),
    actions: {
      'vault-web-approve-input'({ value }) { vaultPage.approveInput = String(value || ''); },
      async 'vault-web-approve-code'() {
        const code = String(document.getElementById('settings-vault-approve-input')?.value ?? vaultPage.approveInput ?? '').trim();
        await vaultCall('/vault/web/approve-code', { code });
        if (!vaultPage.error) vaultPage.approveInput = '';
        vaultRender();
      },
      'vault-web-recovery-input'({ value }) { vaultPage.webRecoveryInput = String(value || ''); },
      async 'vault-web-recovery-unlock'() {
        const code = String(document.getElementById('settings-vault-web-recovery-input')?.value ?? vaultPage.webRecoveryInput ?? '').trim();
        await vaultCall('/vault/web/unlock-recovery', { code });
        if (!vaultPage.error) {
          vaultPage.webRecoveryInput = '';
          if (typeof refreshList === 'function') await refreshList().catch(() => {});
          else if (typeof refreshLibraryWorkspace === 'function') await refreshLibraryWorkspace().catch(() => {});
        }
        vaultRender();
      },
      async 'vault-web-scan-qr'() {
        if (typeof window.BarcodeDetector !== 'function' || !navigator.mediaDevices?.getUserMedia) {
          vaultPage.error = { error: 'unsupported', message: 'Camera QR scanning is not available in this browser.' };
          vaultRender();
          return;
        }
        let stream = null;
        try {
          stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment' } });
          const video = document.createElement('video');
          video.srcObject = stream;
          video.muted = true;
          await video.play();
          const detector = new window.BarcodeDetector({ formats: ['qr_code'] });
          const deadline = Date.now() + 20000;
          let found = null;
          while (!found && Date.now() < deadline) {
            const codes = await detector.detect(video).catch(() => []);
            const hit = codes.find((entry) => entry?.rawValue);
            if (hit) found = String(hit.rawValue).trim();
            else await new Promise((resolve) => setTimeout(resolve, 200));
          }
          if (!found) {
            vaultPage.error = { error: 'timeout', message: 'No QR code detected. Try again or enter the pairing code manually.' };
          } else {
            vaultPage.approveInput = found;
            await vaultCall('/vault/web/approve-code', { code: found });
            if (!vaultPage.error) vaultPage.approveInput = '';
          }
        } catch (err) {
          vaultPage.error = { error: 'camera_failed', message: String(err?.message || 'Camera QR scan cancelled.') };
        } finally {
          if (stream) for (const track of stream.getTracks()) track.stop();
          vaultRender();
        }
      },
      async 'vault-open-browser'() { await vaultCall('/vault/pair/open-browser', {}); },
      'vault-desktop-approve-input'({ value }) { vaultPage.desktopApproveInput = String(value || ''); },
      async 'vault-desktop-approve'() {
        const code = String(document.getElementById('settings-vault-desktop-approve-input')?.value ?? vaultPage.desktopApproveInput ?? '').trim();
        vaultPage.desktopApproveStatus = '';
        vaultPage.desktopPendingSas = null;
        const res = await vaultCall('/vault/pair/approve', { code });
        if (res && !vaultPage.error) {
          if (res.status === 'sas_pending') {
            vaultPage.desktopPendingSas = { pairId: res.pair_id, label: res.requester_label, sasCode: res.sas_code };
            vaultPage.desktopApproveStatus = 'Check that this 6-digit code matches the other device before confirming.';
          } else {
            vaultPage.desktopApproveInput = '';
            vaultPage.desktopApproveStatus = 'Approved ' + (res.approved_label || 'device') + '.';
          }
        }
        vaultRender();
      },
      async 'vault-desktop-confirm-sas'({ dataset }) {
        const pairId = dataset?.pairId || vaultPage.desktopPendingSas?.pairId || '';
        if (!pairId) return;
        const res = await vaultCall('/vault/pair/confirm', { pair_id: pairId });
        if (res && !vaultPage.error) {
          vaultPage.desktopPendingSas = null;
          vaultPage.desktopApproveInput = '';
          vaultPage.desktopApproveStatus = 'Approved ' + (res.approved_label || 'device') + '.';
        }
        vaultRender();
      },
      async 'vault-desktop-cancel-sas'() {
        vaultPage.desktopPendingSas = null;
        vaultPage.desktopApproveStatus = '';
        await vaultCall('/vault/pair/cancel', {});
        vaultRender();
      },
      async 'vault-web-confirm-sas'({ dataset }) {
        const pairId = dataset?.pairId || vaultPage.view?.pending_sas_approval?.pairId || '';
        await vaultCall('/vault/web/confirm-pair', { pair_id: pairId });
        vaultRender();
      },
      async 'vault-web-cancel-sas'() {
        await vaultCall('/vault/web/cancel-pair', {});
        vaultRender();
      },
      async 'vault-desktop-revoke-device'({ dataset }) {
        const deviceId = dataset?.deviceId || '';
        if (!deviceId) return;
        await vaultCall('/vault/devices/revoke', { id: deviceId });
      },
      async 'vault-web-start-pair'() { await vaultCall('/vault/web/start-pair'); },
      async 'vault-web-sync'() {
        await vaultCall('/vault/web/sync');
        if (typeof refreshList === 'function') await refreshList().catch(() => {});
        else if (typeof refreshLibraryWorkspace === 'function') await refreshLibraryWorkspace().catch(() => {});
      },
      async 'vault-web-pk-sync'({ checked }) { await vaultCall('/vault/web/pk-sync', { enabled: Boolean(checked) }); },
      async 'vault-web-merge-keep'() {
        await vaultCall('/vault/web/merge-local');
        if (typeof refreshList === 'function') await refreshList().catch(() => {});
        else if (typeof refreshLibraryWorkspace === 'function') await refreshLibraryWorkspace().catch(() => {});
      },
      async 'vault-web-merge-discard'() {
        await vaultCall('/vault/web/discard-local');
        if (typeof refreshList === 'function') await refreshList().catch(() => {});
        else if (typeof refreshLibraryWorkspace === 'function') await refreshLibraryWorkspace().catch(() => {});
      },
      async 'vault-web-revoke-device'({ dataset }) {
        const deviceId = dataset?.deviceId || '';
        if (!deviceId) return;
        await vaultCall('/vault/web/revoke-device', { id: deviceId });
      },
      async 'vault-web-mode-persistent'() { await vaultCall('/vault/web/storage-mode', { mode: 'persistent' }); },
      async 'vault-web-mode-temporary'() { await vaultCall('/vault/web/storage-mode', { mode: 'temporary' }); },
      async 'vault-web-wipe'() { await vaultCall('/vault/web/wipe'); },
      async 'vault-web-dev-create'() { await vaultCall('/vault/web/dev-bootstrap'); },
      async 'vault-enable'() {
        const result = await vaultCall('/vault/enable');
        if (result?.recovery_code) { vaultPage.recoveryCode = result.recovery_code; vaultRender(); }
      },
      async 'vault-copy-code'() {
        if (!vaultPage.recoveryCode) return;
        await navigator.clipboard.writeText(vaultPage.recoveryCode);
        status(t('vault.copied'));
      },
      async 'vault-copy-fingerprint'() {
        const identityFingerprint = vaultPage.view?.fingerprint;
        if (!identityFingerprint) return;
        await navigator.clipboard.writeText(identityFingerprint);
        status(t('vault.fingerprintCopied'));
      },
      'vault-save-code'() {
        if (!vaultPage.recoveryCode) return;
        const blob = new Blob([t('vault.codeFile') + '\n\n' + vaultPage.recoveryCode + '\n'], { type: 'text/plain' });
        const url = URL.createObjectURL(blob);
        const link = document.createElement('a');
        link.href = url;
        link.download = 'papyrus-vault-recovery-code.txt';
        link.click();
        setTimeout(() => URL.revokeObjectURL(url), 0);
      },
      async 'vault-confirm-code'() {
        const result = await vaultCall('/vault/confirm-recovery-code');
        if (result) { vaultPage.recoveryCode = null; vaultRender(); }
      },
      async 'vault-back-up'() { await vaultCall('/vault/backup'); },
      async 'vault-disconnect'() { await vaultCall('/vault/disconnect'); },
      async 'vault-new-code'() {
        const confirmed = await appConfirm(t('vault.newCodeConfirm'), t('vault.newCodeConfirmYes'), t('action.cancel'), 'primary', false, t('vault.newCodeConfirmTitle'));
        if (!confirmed) return;
        const result = await vaultCall('/vault/recovery-code');
        if (result?.recovery_code) { vaultPage.recoveryCode = result.recovery_code; vaultRender(); }
      },
      async 'vault-toggle'({ checked }) { await vaultCall(checked ? '/vault/on' : '/vault/off'); },
      async 'vault-delete'() {
        const confirmed = await appConfirm(t('vault.deleteConfirm'), t('vault.deleteConfirmYes'), t('action.cancel'), 'danger-primary', false, t('vault.deleteConfirmTitle'));
        if (!confirmed) return;
        await vaultCall('/vault/delete');
      },
      async 'vault-keep'() { await vaultCall('/vault/writer'); },
      'vault-restore-code'({ value }) { vaultPage.inspect = { code: String(value || ''), summary: null, busy: false }; },
      async 'vault-inspect'() {
        const code = document.getElementById('settings-vault-restore-code')?.value ?? vaultPage.inspect.code;
        vaultPage.inspect = { code, summary: null, busy: true };
        vaultRender();
        const summary = await vaultCall('/vault/inspect', { code });
        vaultPage.inspect = { code, summary: summary && summary.created_ms !== undefined ? summary : null, busy: false };
        vaultRender();
      },
      async 'vault-restore'() {
        if (!vaultPage.inspect.summary) return;
        const confirmed = await appConfirm(t('vault.restoreConfirm'), t('vault.restoreConfirmYes'), t('action.cancel'), 'primary', false, t('vault.restoreConfirmTitle'));
        if (!confirmed) return;
        // Issue #1566: the page follows the restore from the confirmation on.
        vaultPage.restoring = true;
        vaultRender();
        vaultSchedulePoll();
        const result = await vaultCall('/vault/restore');
        if (result?.relaunching) { awaitLibraryRelaunch(); return; }
        vaultPage.restoring = false;
        vaultRender();
      },
    },
    async open() {
      vaultPage.error = null;
      try { vaultPage.view = await api('/vault'); } catch (error) { vaultPage.view = null; vaultPage.error = vaultRefusal(error); }
      vaultSchedulePoll();
    },
    close() { clearTimeout(vaultPage.poll); vaultPage.inspect = { code: '', summary: null, busy: false }; },
  };
  settingsPages.owners.connectivity = {
    model: () => settingsPages.owners.vault.model(),
    actions: settingsPages.owners.vault.actions,
    async open() {
      if (hostCapabilities?.web_host) return settingsPages.owners.vault.open();
      vaultPage.error = null;
      try { vaultPage.view = await api('/vault'); } catch (_error) { vaultPage.view = null; }
    },
    close() { return settingsPages.owners.vault.close(); },
  };
  // REQ-PAP-415 / DET-PAP-422 (issue #1697): Settings › Store for the current identity.
  const storePageState = { view: null, busy: false };
  const storeSettingsRender = () => { if (settingsPages.isOpen('store')) settingsPages.rerender('store'); };
  async function storeSettingsCall(path, method = 'POST') {
    storePageState.busy = true; storeSettingsRender();
    try {
      storePageState.view = await api(path, { method });
      if (typeof refreshStoreStatus === 'function') refreshStoreStatus().catch(() => {});
    } catch (error) {
      status(typeof storeRefusal === 'function' ? storeRefusal(error) : error.message, true);
    } finally { storePageState.busy = false; storeSettingsRender(); }
  }
  settingsPages.owners.tools = {
    model: () => ({ geminiConfigured: providerKeys.some(key => key.provider === 'gemini' && key.configured) }),
    async open() {
      try { providerKeys = await api('/provider-keys'); }
      catch {}
    },
  };
  settingsPages.owners.store = {
    model: () => ({ store: { view: storePageState.view, busy: storePageState.busy } }),
    actions: {
      'store-connect': () => storeSettingsCall('/store/connect'),
      'store-retry': () => storeSettingsCall('/store', 'GET'),
      async 'store-disconnect'() {
        const confirmed = await appConfirm(t('store.disconnectConfirm'), t('store.disconnect'), t('action.cancel'), 'danger-primary', false, t('store.disconnectTitle'));
        if (confirmed) await storeSettingsCall('/store/disconnect');
      },
      async 'store-copy-fingerprint'() {
        const value = storePageState.view?.fingerprint;
        if (!value) return;
        await navigator.clipboard.writeText(value);
        status(t('vault.fingerprintCopied'));
      },
    },
    async open() { storePageState.view = null; storeSettingsRender(); await storeSettingsCall('/store', 'GET'); },
    close() {},
  };
  // REQ-PAP-280 / DET-PAP-275: application behavior for the canonical Settings
  // composition. Activation is explicit; header adoption follows design approval.
  function initializeSettings() {
    const copy = {
      title: t('settings.title'),
      preparation: t('preparation.title'),
      preparationModel: t('preparation.model'),
      preparationHelp: t('preparation.help'),
      preparationEnabled: t('preparation.enabled'),
      preparationLocal: t('preparation.local'),
      preparationProblem: t('preparation.problem'),
      preparationCounts: t('preparation.counts', { completed: '{completed}', queued: '{queued}', failed: '{failed}', eligible: '{eligible}' }),
      preparationPause: t('preparation.pause'),
      preparationResume: t('preparation.resume'),
      preparationRetry: t('storage.retry'),
      preparationStates: Object.fromEntries(['not_configured','disabled','discovering','preparing','up_to_date','paused','waiting','partial','failed'].map(state => [state,t('preparation.state.'+state)])),
      scopeCurrent: t('settings.scopeCurrent'),
      scopeAll: t('settings.scopeAll'),
      models: t('settings.models'),
      providers: t('settings.providers'),
      providersHelp: t('settings.providersHelp'),
      nativeModels: t('settings.nativeModels'),
      localModelsHelp: t('settings.localModelsHelp'),
      modelCard: t('settings.modelCard'),
      cloudCatalogue: t('settings.cloudCatalogue'),
      cloudCatalogueHelp: t('settings.cloudCatalogueHelp'),
      refreshCatalogue: t('settings.refreshCatalogue'),
      providerSaveFailed: t('settings.providerSaveFailed'),
      hiddenSelection: t('settings.hiddenSelection', { value: '{value}' }),
      noProviders: t('settings.noProviders'),
      defaultHelp: t('settings.defaultHelp'),
      defaultSaveFailed: t('settings.defaultSaveFailed'),
      speechModelTitle: t('settings.speechModelTitle'),
      speechModelLabel: t('settings.speechModelLabel'),
      speechModelHelp: t('settings.speechModelHelp'),
      speechModelVoxtral: t('settings.speechModelVoxtral'),
      speechModelNemotron: t('settings.speechModelNemotron'),
      speechModelPreparing: t('settings.speechModelPreparing', { done: '{done}', total: '{total}' }),
      speechModelLoading: t('settings.speechModelLoading'),
      speechModelReady: t('settings.speechModelReady'),
      speechModelFailed: t('settings.speechModelFailed', { fact: '{fact}' }),
      speechSwitchFailed: t('settings.speechSwitchFailed'),
      speechNemotronNoticeTitle: t('settings.speechNemotronNoticeTitle'),
      speechNemotronNoticeDetail: t('settings.speechNemotronNoticeDetail'),
      speechNemotronNoticeAction: t('settings.speechNemotronNoticeAction'),
      caption: t('settings.caption'),
      api: t('settings.api'),
      plugins: t('settings.plugins'),
      connectivity: t('settings.connectivity'),
      storage: t('settings.storage'),
      usage: t('settings.usage'),
      tools: t('settings.tools'),
      ambient: t('ambient.title'),
      ambientModelTitle: t('ambient.modelTitle'),
      ambientModelHelp: t('ambient.modelHelp'),
      ambientCloudNotice: t('ambient.cloudNotice', { provider: '{provider}' }),
      ambientCloudNoticeHelp: t('ambient.cloudNoticeHelp'),
      ambientTimingTitle: t('ambient.timingTitle'),
      ambientDiarization: t('ambient.diarization'),
      ambientDiarizationHelp: t('ambient.diarizationHelp'),
      // Issue #1369: the microphone switches.
      ambientMicrophoneTitle: t('ambient.microphoneTitle'),
      ambientAutoGain: t('ambient.autoGain'),
      ambientAutoGainHelp: t('ambient.autoGainHelp'),
      ambientNoiseSuppression: t('ambient.noiseSuppression'),
      ambientNoiseSuppressionHelp: t('ambient.noiseSuppressionHelp'),
      ambientRevisionTitle: t('ambient.revisionTitle'),
      ambientRevision: t('ambient.revision'),
      ambientRevisionHelp: t('ambient.revisionHelp'),
      ambientNemotronRevisionTitle: t('ambient.nemotronRevisionTitle'),
      ambientNemotronRevisionDetail: t('ambient.nemotronRevisionDetail'),
      ambientInstructionsTitle: t('ambient.instructionsTitle'),
      ambientInstructions: t('ambient.instructions'),
      ambientInstructionsHelp: t('ambient.instructionsHelp'),
      ambientInstructionsCount: t('ambient.instructionsCount', { count: '{count}', max: '{max}' }),
      ambientTiming: t('ambient.timing'),
      ambientTimingHelp: t('ambient.timingHelp'),
      ambientSilence: t('ambient.silence'),
      ambientInterval: t('ambient.interval'),
      ambientSilenceField: t('ambient.silenceField'),
      ambientIntervalField: t('ambient.intervalField'),
      ambientSilenceHelp: t('ambient.silenceHelp', { min: '{min}', max: '{max}' }),
      ambientIntervalHelp: t('ambient.intervalHelp', { min: '{min}', max: '{max}' }),
      librarySearch: t('settings.librarySearch'),
      librarySearchHelp: t('settings.librarySearchHelp'),
      librarySearchEnabled: t('settings.librarySearchEnabled'),
      toolScope: t('settings.toolScope'),
      toolScopeHelp: t('settings.toolScopeHelp'),
      toolScopeActive: t('settings.toolScopeActive'),
      toolScopeAll: t('settings.toolScopeAll'),
      toolsLoading: t('settings.toolsLoading'),
      invalidTools: t('settings.invalidTools'),
      illustrations: t('settings.illustrations'),
      illustrationsEnabled: t('settings.illustrationsEnabled'),
      illustrationsHelp: t('settings.illustrationsHelp'),
      illustrationsProvider: t('settings.illustrationsProvider'),
      illustrationsProviderHelp: t('settings.illustrationsProviderHelp'),
      illustrationsProviderGemini: t('settings.illustrationsProviderGemini'),
      illustrationsProviderLocal: t('settings.illustrationsProviderLocal'),
      cloudUploads: t('settings.cloudUploads'),
      cloudUploadsAutoApprove: t('settings.cloudUploadsAutoApprove'),
      cloudUploadsHelp: t('settings.cloudUploadsHelp'),
      usageHelp: t('settings.usageHelp'),
      usageScope: t('settings.usageScope'),
      usageInput: t('settings.usageInput'),
      usageThinking: t('settings.usageThinking'),
      usageCache: t('settings.usageCache'),
      usageOutput: t('settings.usageOutput'),
      usageUnavailable: t('settings.usageUnavailable'),
      usagePartial: t('settings.usagePartial', { value: '{value}' }),
      usageCategoryPerCall: t('settings.usageCategoryPerCall', { total: '{total}', rate: '{rate}' }),
      usageCallSingular: t('settings.usageCallSingular', { count: '{count}' }),
      usageCallPlural: t('settings.usageCallPlural', { count: '{count}' }),
      usageOverview: t('settings.usageOverview'),
      usageModelCallsLabel: t('settings.usageModelCallsLabel'),
      usageAvgPerCallLabel: t('settings.usageAvgPerCallLabel'),
      usageToolCallsLabel: t('settings.usageToolCallsLabel'),
      usageCodeModeRunsLabel: t('settings.usageCodeModeRunsLabel'),
      usageCodeModeRunsWithFailed: t('settings.usageCodeModeRunsWithFailed', { runs: '{runs}', failed: '{failed}' }),
      usagePerCallRate: t('settings.usagePerCallRate', { rate: '{rate}' }),
      usagePerCallApprox: t('settings.usagePerCallApprox', { rate: '{rate}' }),
      usageTokenMix: t('settings.usageTokenMix'),
      usageAcrossCalls: t('settings.usageAcrossCalls', { tokens: '{tokens}', calls: '{calls}' }),
      usageModelShare: t('settings.usageModelShare'),
      usageOtherModels: t('settings.usageOtherModels'),
      usageModelsHeading: t('settings.usageModelsHeading'),
      usageModelsEmpty: t('settings.usageModelsEmpty'),
      usageModelUnattributed: t('settings.usageModelUnattributed'),
      usageModelUnattributedHelp: t('settings.usageModelUnattributedHelp'),
      usageModelTokenBreakdown: t('settings.usageModelTokenBreakdown', { model: '{model}' }),
      usageToolsHeading: t('settings.usageToolsHeading'),
      usageToolsEmpty: t('settings.usageToolsEmpty'),
      usageCodeModeTool: t('settings.usageCodeModeTool'),
      usageViaCodeMode: t('settings.usageViaCodeMode'),
      usageDirectCalls: t('settings.usageDirectCalls'),
      usageNestedCountLabel: t('settings.usageNestedCountLabel', { count: '{count}' }),
      usageFailedCountBadge: t('settings.usageFailedCountBadge', { count: '{count}' }),
      usageToolCallsBreakdown: t('settings.usageToolCallsBreakdown', { tool: '{tool}' }),
      usageCodeModeHeading: t('settings.usageCodeModeHeading'),
      usageFilterScripts: t('settings.usageFilterScripts'),
      usageOutcomeFinished: t('settings.usageOutcomeFinished'),
      usageOutcomeFailed: t('settings.usageOutcomeFailed'),
      usageEditsShort: t('settings.usageEditsShort', { count: '{count}' }),
      usageEditsUndoneShort: t('settings.usageEditsUndoneShort', { count: '{count}' }),
      usageNestedShort: t('settings.usageNestedShort', { count: '{count}' }),
      usagePrivacyShield: t('settings.usagePrivacyShield'),
      usageInspectCode: t('settings.usageInspectCode'),
      usageCodeModeEmpty: t('settings.usageCodeModeEmpty'),
      usageCodeModeFilterEmpty: t('settings.usageCodeModeFilterEmpty'),
      usageBack: t('settings.usageBack'),
      usageUntitledDoc: t('settings.usageUntitledDoc'),
      usageInspectorHeading: t('settings.usageInspectorHeading'),
      usageDocLabel: t('settings.usageDocLabel'),
      usageModelLabel: t('settings.usageModelLabel'),
      usageStatusLabel: t('settings.usageStatusLabel'),
      usageWhenLabel: t('settings.usageWhenLabel'),
      usageDurationLabel: t('settings.usageDurationLabel'),
      usageNestedLabel: t('settings.usageNestedLabel'),
      usageEditsLabel: t('settings.usageEditsLabel'),
      usageEditsReverted: t('settings.usageEditsReverted', { count: '{count}' }),
      usageShieldLabel: t('settings.usageShieldLabel'),
      usageShieldActive: t('settings.usageShieldActive'),
      usageShieldOff: t('settings.usageShieldOff'),
      usageFailedNotice: t('settings.usageFailedNotice'),
      usageShieldNotice: t('settings.usageShieldNotice'),
      usageScriptTruncated: t('settings.usageScriptTruncated'),
      usageScriptTitle: t('settings.usageScriptTitle'),
      usageCopyScript: t('settings.usageCopyScript'),
      usageCopied: t('settings.usageCopied'),
      usageNestedTitle: t('settings.usageNestedTitle'),
      usageNestedOk: t('settings.usageNestedOk'),
      usageNestedReverted: t('settings.usageNestedReverted'),
      usageNestedError: t('settings.usageNestedError'),
      usageNoNestedCalls: t('settings.usageNoNestedCalls'),
      usagePrintedTitle: t('settings.usagePrintedTitle'),
      usageResultTitle: t('settings.usageResultTitle'),
      usageErrorOutputTitle: t('settings.usageErrorOutputTitle'),
      usageCopyResult: t('settings.usageCopyResult'),
      usageCopyError: t('settings.usageCopyError'),
      appearance: t('settings.appearance'),
      libraryPalette: t('library.palette'),
      language: t('settings.language'),
      introduction: t('settings.introduction'),
      licenses: t('settings.licenses'),
      licensesLead: t('settings.licensesLead'),
      licensesBuiltOn: t('settings.licensesBuiltOn'),
      licensesLibraries: t('settings.licensesLibraries'),
      licensesLibrariesHelp: t('settings.licensesLibrariesHelp', { count: '{count}' }),
      licensesSearch: t('settings.licensesSearch'),
      licensesMore: t('settings.licensesMore'),
      licensesView: t('settings.licensesView'),
      licensesProject: t('settings.licensesProject'),
      licensesBack: t('settings.licensesBack'),
      licensesNone: t('settings.licensesNone'),
      licensesText: t('settings.licensesText'),
      licensesFailed: t('settings.licensesFailed'),
      qrAlt: t('settings.qrAlt'),
      pairTitle: t('settings.pairTitle'),
      pairHelp: t('settings.pairHelp'),
      access: t('settings.access'),
      pairAccess: t('settings.pairAccess'),
      deviceAccess: t('settings.deviceAccess'),
      expires: t('settings.expires'),
      cancelPairing: t('settings.cancelPairing'),
      showQr: t('settings.showQr'),
      devices: t('settings.devices'),
      fingerprint: t('settings.fingerprint'),
      pairedAt: t('settings.pairedAt'),
      lastUsed: t('settings.lastUsed'),
      disconnect: t('settings.disconnect'),
      noDevices: t('settings.noDevices'),
      noDevicesHelp: t('settings.noDevicesHelp'),
      trustTitle: t('settings.trustTitle'),
      trustHelp: t('settings.trustHelp'),
      apiHelp: t('settings.apiHelp'),
      apiProviders: t('settings.apiProviders'),
      pluginsHelp: t('settings.pluginsHelp'),
      pluginsInstalled: t('settings.pluginsInstalled'),
      pluginsEmpty: t('settings.pluginsEmpty'),
      pluginsEmptyHelp: t('settings.pluginsEmptyHelp'),
      installPlugin: t('settings.installPlugin'),
      pluginsBackAll: t('settings.pluginsBackAll'),
      pluginsBackTo: t('settings.pluginsBackTo', { name: '{name}' }),
      storageHelp: t('settings.storageHelp'),
      storageLibrary: t('settings.storageLibrary'),
      vault: t('settings.vault'),
      vaultBackUpNow: t('settings.vaultBackUpNow'),
      vaultBackingUp: t('settings.vaultBackingUp'),
      // Issue #1563: a running backup's phase and amount.
      vaultProgressChecking: t('settings.vaultProgressChecking', { done: '{done}', files: '{files}' }),
      vaultFileCount: (count) => t('settings.vaultFileCount', { count }),
      vaultProgressSending: t('settings.vaultProgressSending', { done: '{done}', total: '{total}' }),
      vaultProgressPreparing: t('settings.vaultProgressPreparing'),
      vaultProgressFinishing: t('settings.vaultProgressFinishing'),
      // Issue #1566: a restore's phase and amount.
      vaultRestoreRestoring: t('settings.vaultRestoreRestoring', { done: '{done}', total: '{total}' }),
      vaultRestorePreparing: t('settings.vaultRestorePreparing'),
      vaultRestoreSwitching: t('settings.vaultRestoreSwitching'),
      vaultBackup: t('settings.vaultBackup'),
      vaultCodeHelp: t('settings.vaultCodeHelp'),
      vaultCodeSaved: t('settings.vaultCodeSaved'),
      vaultCopy: t('settings.vaultCopy'),
      vaultDelete: t('settings.vaultDelete'),
      vaultFailed: t('settings.vaultFailed'),
      vaultFull: t('settings.vaultFull'),
      vaultHelp: t('settings.vaultHelp'),
      vaultKeep: t('settings.vaultKeep'),
      vaultKeepHelp: t('settings.vaultKeepHelp'),
      vaultKeepHere: t('settings.vaultKeepHere'),
      vaultKeptElsewhere: t('settings.vaultKeptElsewhere'),
      vaultLastBackup: t('settings.vaultLastBackup'),
      vaultCodeSavedOn: t('settings.vaultCodeSavedOn', { date: '{date}' }),
      vaultCodeKept: t('settings.vaultCodeKept'),
      vaultStore: t('settings.vaultStore'),
      vaultConnected: t('settings.vaultConnected'),
      vaultConnectedHelp: t('settings.vaultConnectedHelp'),
      vaultConnectedStatus: t('settings.vaultConnectedStatus'),
      vaultDisconnect: t('settings.vaultDisconnect'),
      vaultDocumentCount: (count) => t('settings.vaultDocumentCount', { count }),
      vaultIdentityCount: (count) => t('settings.vaultIdentityCount', { count }),
      vaultLastDetail: t('settings.vaultLastDetail', { when: '{when}', documents: '{documents}', identities: '{identities}' }),
      vaultMistyped: t('settings.vaultMistyped'),
      vaultNetwork: t('settings.vaultNetwork'),
      vaultNewCode: t('settings.vaultNewCode'),
      vaultNoBackupYet: t('settings.vaultNoBackupYet'),
      vaultNoVault: t('settings.vaultNoVault'),
      vaultNotBackedUp: t('settings.vaultNotBackedUp'),
      vaultNotOpen: t('settings.vaultNotOpen'),
      vaultMissing: t('settings.vaultMissing'),
      vaultUnauthorized: t('settings.vaultUnauthorized'),
      vaultPairingNotFound: t('settings.vaultPairingNotFound'),
      vaultPairingExpired: t('settings.vaultPairingExpired'),
      vaultPairingTimeout: t('settings.vaultPairingTimeout'),
      store: t('settings.store'),
      storeTitle: t('settings.storeTitle'),
      storeLoading: t('settings.storeLoading'),
      storeIntro: t('settings.storeIntro'),
      storeConnect: t('settings.storeConnect'),
      storeNotInvitedHelp: t('settings.storeNotInvitedHelp'),
      storeCopy: t('settings.storeCopy'),
      storeTryAgain: t('settings.storeTryAgain'),
      storeFingerprint: t('settings.storeFingerprint'),
      storeCanBoth: t('settings.storeCanBoth'),
      storeCanOffer: t('settings.storeCanOffer'),
      storeCanReview: t('settings.storeCanReview'),
      storeCanNothing: t('settings.storeCanNothing'),
      storeSameConnection: t('settings.storeSameConnection'),
      storeConnected: t('settings.storeConnected'),
      storeConnectedStatus: t('settings.storeConnectedStatus'),
      storeDisconnect: t('settings.storeDisconnect'),
      storeUnreachableHelp: t('settings.storeUnreachableHelp'),
      vaultOffHelp: t('settings.vaultOffHelp'),
      vaultRecoveryCode: t('settings.vaultRecoveryCode'),
      vaultRemoving: t('settings.vaultRemoving'),
      vaultRestore: t('settings.vaultRestore'),
      vaultRestoreAction: t('settings.vaultRestoreAction'),
      vaultRestoreHelp: t('settings.vaultRestoreHelp'),
      vaultRestoreKeeps: t('settings.vaultRestoreKeeps'),
      vaultRestoredHelp: t('settings.vaultRestoredHelp'),
      vaultRunning: t('settings.vaultRunning'),
      vaultSave: t('settings.vaultSave'),
      vaultSaved: t('settings.vaultSaved'),
      vaultShow: t('settings.vaultShow'),
      vaultSpace: t('settings.vaultSpace'),
      vaultSpaceHelp: t('settings.vaultSpaceHelp'),
      vaultSpaceUsed: t('settings.vaultSpaceUsed', { used: '{used}', quota: '{quota}' }),
      vaultSummary: t('settings.vaultSummary', { when: '{when}', identities: '{identities}', documents: '{documents}' }),
      vaultTryAgain: t('settings.vaultTryAgain'),
      vaultNotOpenHelp: t('settings.vaultNotOpenHelp'),
      vaultFingerprint: t('settings.vaultFingerprint'),
      vaultTurnOn: t('settings.vaultTurnOn'),
      vaultUnreadable: t('settings.vaultUnreadable'),
      vaultUpToDate: t('settings.vaultUpToDate'),
      vaultWarning: t('settings.vaultWarning'),
      providerShowInMenus: t('settings.providerShowInMenus'),
      webSearchGroup: t('settings.webSearchGroup'),
      providerWebSearchHelp: t('settings.providerWebSearchHelp'),
      endpointsRegionField: t('settings.endpointsRegionField'),
      providerEndpointHelp: t('settings.providerEndpointHelp'),
      providerEndpointLockedChatGpt: t('settings.providerEndpointLockedChatGpt'),
      sharedAi: t('settings.sharedAi'),
      defaultStyle: t('settings.defaultStyle'),
      defaultStyleHelp: t('settings.defaultStyleHelp'),
      defaultStyleGroup: t('settings.defaultStyleGroup'),
      defaultStyleField: t('settings.defaultStyleField'),
      defaultStyleLoading: t('settings.defaultStyleLoading'),
      defaultModelTitle: t('settings.defaultModelTitle'),
      preparationEnabledRow: t('preparation.enabledRow'),
      preparationStatusTitle: t('preparation.statusTitle'),
      ambientHelp: t('ambient.settingsHelp'),
      ambientTranscriptTitle: t('ambient.transcriptTitle'),
      toolsHelp: t('settings.toolsHelp'),
      appearanceHelp: t('settings.appearanceHelp'),
      appearanceMode: t('settings.appearanceMode'),
      customThemesGroup: t('settings.customThemesGroup'),
      customThemesHelp: t('settings.customThemesHelp'),
      customThemesCreate: t('settings.customThemesCreate'),
      customThemesEmpty: t('settings.customThemesEmpty'),
      customThemesPreviewing: t('settings.customThemesPreviewing'),
      customThemesEdit: t('settings.customThemesEdit'),
      customThemesDelete: t('settings.customThemesDelete'),
      customThemesStudioLeadEdit: t('settings.customThemesStudioLeadEdit'),
      customThemesStudioLeadNew: t('settings.customThemesStudioLeadNew'),
      customThemesStudioEditHeading: t('settings.customThemesStudioEditHeading', { name: '{name}' }),
      customThemesStudioNewHeading: t('settings.customThemesStudioNewHeading'),
      customThemesUntitled: t('settings.customThemesUntitled'),
      customThemesNameLabel: t('settings.customThemesNameLabel'),
      customThemesNamePlaceholder: t('settings.customThemesNamePlaceholder'),
      customThemesAiTitle: t('settings.customThemesAiTitle'),
      customThemesPromptLabel: t('settings.customThemesPromptLabel'),
      customThemesPromptPlaceholder: t('settings.customThemesPromptPlaceholder'),
      customThemesRefinePlaceholder: t('settings.customThemesRefinePlaceholder'),
      customThemesGenerateAction: t('settings.customThemesGenerateAction'),
      customThemesRefineAction: t('settings.customThemesRefineAction'),
      customThemesGeneratingProgress: t('settings.customThemesGeneratingProgress'),
      customThemesLightLabel: t('settings.customThemesLightLabel'),
      customThemesDarkLabel: t('settings.customThemesDarkLabel'),
      customThemesReadable: t('settings.customThemesReadable'),
      customThemesReadabilityIssues: t('settings.customThemesReadabilityIssues', { count: '{count}' }),
      customThemesFixReadability: t('settings.customThemesFixReadability'),
      customThemesGroupSurfaces: t('settings.customThemesGroupSurfaces'),
      customThemesGroupText: t('settings.customThemesGroupText'),
      customThemesGroupAccent: t('settings.customThemesGroupAccent'),
      customThemesMoreColors: t('settings.customThemesMoreColors'),
      customThemesRoleWorkspace: t('settings.customThemesRoleWorkspace'),
      customThemesRolePanel: t('settings.customThemesRolePanel'),
      customThemesRoleRaised: t('settings.customThemesRoleRaised'),
      customThemesRoleRecessed: t('settings.customThemesRoleRecessed'),
      customThemesRoleInk: t('settings.customThemesRoleInk'),
      customThemesRoleSecondary: t('settings.customThemesRoleSecondary'),
      customThemesRoleMuted: t('settings.customThemesRoleMuted'),
      customThemesRoleAccent: t('settings.customThemesRoleAccent'),
      customThemesRoleOnAccent: t('settings.customThemesRoleOnAccent'),
      customThemesRoleLine: t('settings.customThemesRoleLine'),
      customThemesRoleInfo: t('settings.customThemesRoleInfo'),
      customThemesRoleLive: t('settings.customThemesRoleLive'),
      customThemesRoleCaution: t('settings.customThemesRoleCaution'),
      customThemesRoleSuccess: t('settings.customThemesRoleSuccess'),
      workspaceBackgroundGroup: t('settings.workspaceBackgroundGroup'),
      workspaceBackgroundHelp: t('settings.workspaceBackgroundHelp'),
      customThemesBackgroundPromptLabel: t('settings.customThemesBackgroundPromptLabel'),
      customThemesBackgroundPromptPlaceholder: t('settings.customThemesBackgroundPromptPlaceholder'),
      customThemesGenerateBg: t('settings.customThemesGenerateBg'),
      customThemesUploadBg: t('settings.customThemesUploadBg'),
      customThemesRemoveBg: t('settings.customThemesRemoveBg'),
      customThemesGeneratingBgProgress: t('settings.customThemesGeneratingBgProgress'),
      customThemesUploadingBgProgress: t('settings.customThemesUploadingBgProgress'),
      customThemesBgPreviewAlt: t('settings.customThemesBgPreviewAlt'),
      customThemesConsentTitle: t('settings.customThemesConsentTitle'),
      customThemesConsentBody: t('settings.customThemesConsentBody'),
      customThemesConsentAllow: t('settings.customThemesConsentAllow'),
      customThemesConsentCancel: t('settings.customThemesConsentCancel'),
      customThemesSave: t('settings.customThemesSave'),
      customThemesCancel: t('settings.customThemesCancel'),
      webFontsGroup: t('settings.webFontsGroup'),
      webFontsHelp: t('settings.webFontsHelp'),
      webFontsAlways: t('settings.webFontsAlways'),
      webFontsForget: t('settings.webFontsForget'),
      languageHelp: t('settings.languageHelp'),
      languageChoice: t('settings.languageChoice'),
      modeHelp: t('settings.modeHelp'),
      toggleMode: t('settings.toggleMode'),
      introHelp: t('settings.introHelp'),
      replayIntro: t('settings.replayIntro'),
      whatsNew: t('settings.whatsNew'),
      whatsNewHelp: t('settings.whatsNewHelp'),
      whatsNewShow: t('settings.whatsNewShow'),
      invalidStatus: t('settings.invalidStatus'),
      expired: t('settings.expired'),
      consumed: t('settings.consumed'),
      closing: t('settings.closing'),
      invalidQr: t('settings.invalidQr'),
      cancelled: t('settings.cancelled'),
      unknownDevice: t('settings.unknownDevice'),
      disconnected: t('settings.disconnected'),
      actionFailed: t('settings.actionFailed'),
    };
    let dialog = el('settings-dialog');
    let closing = null;
    const settingsHost = el('settings-workspace');
    if (!dialog || !settingsHost) throw new Error('Settings mount is missing');
    settingsHost.addEventListener('papyrus-color-change', (event) => {
      const store = customThemesApi();
      const detail = event && event.detail ? event.detail : null;
      if (!store || !detail || !customThemeEditor || !customThemeEditor.draft) return;
      const mode = detail.mode === 'dark' ? 'dark' : 'light';
      const role = String(detail.role || '');
      const hex = String(detail.hex || '');
      if (!role || !hex || !customThemeEditor.draft[mode]) return;
      const nextTokens = store.deriveManualTokens({ ...customThemeEditor.draft[mode], [role]: hex }, mode === 'dark');
      customThemeEditor.draft[mode] = nextTokens;
      for (const picker of settingsHost.querySelectorAll('[data-studio-role]')) {
        const pickerRole = picker.dataset.studioRole;
        if (pickerRole && pickerRole !== role && typeof picker.setColor === 'function' && nextTokens[pickerRole]) {
          picker.setColor(nextTokens[pickerRole]);
        }
      }
      void store.applyCustomTheme(customThemeEditor.draft, { preview: true });
      const contrast = store.checkPaletteContrast(nextTokens, mode);
      const hasIssues = Boolean(contrast && contrast.issues && contrast.issues.length > 0);
      const badge = settingsHost.querySelector('[data-custom-theme-readability]');
      if (badge) {
        badge.textContent = hasIssues
          ? String(copy.customThemesReadabilityIssues || '{count} contrast issue(s)').replace('{count}', String(contrast.issues.length))
          : String(copy.customThemesReadable || 'Readable');
        badge.dataset.customThemeReadability = hasIssues ? 'warn' : 'ok';
        badge.className = hasIssues ? 'badge badge--caution' : 'badge badge--success';
      }
      const fixBtn = settingsHost.querySelector('[data-studio-contrast-fix]');
      if (fixBtn) fixBtn.hidden = !hasIssues;
    });
    // At 960px and below the workspace shows the page list or one page.
    let compactView = 'list';
    // REQ-PAP-364 / DET-PAP-358 (issue #1092): a refused duration that stays visible until the next valid change.
    let ambientError = null;
    const ambientState = () => controller.snapshot().ambient;
    async function ensurePageListings(page) {
      if (typeof loadModelListing !== 'function') return false;
      const fns = page === 'models' || page === 'providers' ? ['writing']
        : page === 'preparation' ? ['library_preparation']
        : page === 'ambient' ? ['ambient_feedback', 'ambient_revision']
        : [];
      if (!fns.length) return false;
      const before = fns.map(fn => JSON.stringify(modelListings[fn] || null));
      await Promise.all(fns.map(fn => loadModelListing(fn).catch(() => null)));
      return fns.some((fn, i) => JSON.stringify(modelListings[fn] || null) !== before[i]);
    }
    let speechPollTimer = null;
    function stopSpeechPoll() {
      if (speechPollTimer) {
        clearTimeout(speechPollTimer);
        speechPollTimer = null;
      }
    }
    async function pollSpeechStatus() {
      stopSpeechPoll();
      if (typeof dictationStatus !== 'object' || typeof renderDictationStatus !== 'function') return;
      try {
        const payload = await api('/dictation');
        if (payload && typeof payload.state === 'string') renderDictationStatus(payload);
      } catch (_) {}
      if (!settingsVisible) return;
      const page = controller.snapshot().page;
      const live = typeof dictationStatus === 'object' ? dictationStatus : null;
      if ((page === 'models' || page === 'ambient') && live && (live.state === 'preparing' || live.state === 'loading')) {
        speechPollTimer = setTimeout(() => { pollSpeechStatus(); }, 1000);
      }
    }
    let modelPickerSavesInFlight = 0;
    const runModelPickerSave = async (task) => {
      modelPickerSavesInFlight += 1;
      try { return await task; }
      finally { modelPickerSavesInFlight = Math.max(0, modelPickerSavesInFlight - 1); }
    };
    const actions = {
      'fix-model-choice': ({ row }) => typeof fixModelChoice === 'function' ? fixModelChoice(row) : undefined,
      'set-ambient-model': ({ choice }) => {
        if (!ambientState()) return;
        return runModelPickerSave(controller.setAmbient({ model: choice || null }));
      },
      // Issue #1114: background revision of the transcript, with its own model.
      'set-ambient-revision': ({ checked }) => {
        if (!ambientState()) return;
        return controller.setAmbient({ revision_enabled: Boolean(checked) });
      },
      'set-ambient-revision-model': ({ choice }) => {
        if (!ambientState()) return;
        return runModelPickerSave(controller.setAmbient({ revision_model: choice || null }));
      },
      // Issue #1369: applied the next time the workspace opens the microphone.
      'set-ambient-auto-gain': ({ checked }) => {
        if (!ambientState()) return;
        return controller.setAmbient({ auto_gain: Boolean(checked) });
      },
      'set-ambient-noise-suppression': ({ checked }) => {
        if (!ambientState()) return;
        return controller.setAmbient({ noise_suppression: Boolean(checked) });
      },
      'set-ambient-diarization': ({ checked }) => {
        if (!ambientState()) return;
        return controller.setAmbient({ diarization: Boolean(checked) });
      },
      // Issue #1106: saved when the field is left; a blank text restores the default.
      'set-ambient-instructions': ({ value }) => {
        const ambient = ambientState();
        if (!ambient || String(value) === ambient.instructions) return;
        return controller.setAmbient({ instructions: String(value) });
      },
      'set-ambient-timing-mode': ({ value }) => {
        const ambient = ambientState();
        if (!ambient || !['silence', 'interval'].includes(value)) return;
        ambientError = null;
        return controller.setAmbient({ timing: { ...ambient.timing, mode: value } });
      },
      'set-ambient-timing-seconds': ({ value }) => {
        const ambient = ambientState();
        if (!ambient) return;
        const mode = ambient.timing.mode, [min, max] = ambient.limits[mode + '_seconds'], seconds = Number(value);
        if (!/^\d+$/.test(String(value).trim()) || seconds < min || seconds > max) {
          ambientError = t('ambient.rangeError', { min, max, saved: ambient.timing[mode + '_seconds'] });
          render(controller.snapshot()); return;
        }
        ambientError = null;
        return controller.setAmbient({ timing: { ...ambient.timing, [mode + '_seconds']: seconds } });
      },
      'set-default-model': async ({ choice }) => {
        try { await setDefaultModelChoice(choice); if (!dialog.querySelector('.cselect-menu:not([hidden])')) render(controller.snapshot()); }
        catch (error) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.defaultSaveFailed } }); }
      },
      'set-speech-model': async ({ value }) => {
        if (!['voxtral', 'nemotron'].includes(value)) return;
        try {
          const result = await controller.setSpeechModel(value);
          if (result && typeof renderDictationStatus === 'function') renderDictationStatus(result);
          pollSpeechStatus();
        }
        catch (_) { /* error surfaced inline via state.speechError */ }
      },
      'open-ambient-settings': () => actions.navigate({ dataset: { settingsPage: 'ambient' } }),
      'set-provider-visible': async ({ dataset, checked }) => {
        try { await setModelProviderVisible(dataset.modelProvider, checked); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.providerSaveFailed } }); }
      },
      'set-provider-web-search': async ({ dataset, checked }) => {
        try { await setProviderWebSearch(dataset.webSearchProvider, checked); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.providerSaveFailed } }); }
      },
      'set-provider-endpoint': async ({ dataset, value }) => {
        try { await setProviderEndpoint(dataset.endpointProvider, value); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.providerSaveFailed } }); }
      },
      'open-model-card': ({ dataset }) => {
        try { openCloudModelCard(dataset.cloudModelCard); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.actionFailed } }); }
      },
      'set-cloud-model-visible': async ({ dataset, checked }) => {
        try { await setCloudModelVisible(dataset.cloudModel, checked); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: copy.providerSaveFailed } }); }
      },
      'set-local-model-enabled': async ({ dataset, checked }) => {
        try { await setLocalModelEnabled(dataset.localModel, checked); render(controller.snapshot()); }
        catch (error) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: error.message || copy.providerSaveFailed } }); }
      },
      'refresh-cloud-catalogue': async () => {
        try { const result = await api('/models/refresh', { method: 'POST' }); await loadModels(); render({ ...controller.snapshot(), feedback: result.error ? { kind: 'error', text: result.error } : null }); }
        catch (error) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: error.message || copy.actionFailed } }); }
      },
      'set-library-enabled': ({ checked }) => controller.setLibrarySearch({ enabled: checked }),
      'set-preparation-model': ({ choice }) => {
        return runModelPickerSave(controller.setPreparation(choice
          ? { model: choice, thinking: choice.thinking ?? null, language: localeStore.get() }
          : { model: null, thinking: null, enabled: false, language: localeStore.get() }));
      },
      'set-preparation-enabled': ({ checked }) => controller.setPreparation({ enabled: checked, language:localeStore.get() }),
      'set-preparation-paused': () => controller.setPreparation({ paused: !controller.snapshot().preparation.status.configuration.paused, language:localeStore.get() }),
      'retry-preparation': () => controller.retryPreparation(),
      'set-library-scope': ({ value }) => controller.setLibrarySearch({ default_scope: value }),
      'set-illustrations-enabled': ({ checked }) => controller.setIllustrations({ enabled: checked }),
      'set-illustrations-provider': ({ value }) => controller.setIllustrations({ provider: value }),
      'set-cloud-uploads-auto-approve': ({ checked }) => controller.setCloudUploads({ auto_approve: Boolean(checked) }),
      // The page renders at once; an in-place owner then loads and re-renders it.
      'settings-pages': () => { compactView = 'list'; render(controller.snapshot()); },
      navigate: async ({ dataset }) => {
        const page = dataset.settingsPage, previous = controller.snapshot().page;
        compactView = 'page';
        const leaving = page !== previous ? settingsPages.owners[previous]?.close?.() : null;
        const navigated = controller.navigate(page);
        if (page === 'models' || page === 'ambient') pollSpeechStatus();
        else stopSpeechPoll();
        // Choosing the current page from the compact list changes nothing in the
        // controller, so show that page here (issue #1191).
        if (page === previous) render(controller.snapshot());
        await leaving;
        const listingChanged = await ensurePageListings(page);
        if (settingsPages.owners[page]?.open) { await settingsPages.owners[page].open(); }
        if ((settingsPages.owners[page]?.open || listingChanged) && !dialog.querySelector('.cselect-menu:not([hidden])')) {
          settingsPages.rerender(page);
        }
        return navigated;
      },
      pair: () => controller.pair(),
      'cancel-pairing': () => controller.cancelPairing(),
      disconnect: ({ dataset }) => controller.disconnect(dataset.deviceFingerprint),
      'toggle-mode': () => { headerHooks.mode(); render(controller.snapshot()); },
      'set-appearance': ({ dataset }) => {
        const mode = dataset.appearance;
        if (!['system', 'light', 'dark'].includes(mode)) throw new Error('Unknown appearance');
        if (mode === 'system') localStorage.removeItem('papyrus-mode');
        else localStorage.setItem('papyrus-mode', mode);
        if (mode === 'system') delete document.documentElement.dataset.mode;
        else document.documentElement.dataset.mode = mode;
        if (current) renderCanvas(false);
        window.PapyrusDesignWorkspace?.refreshAppearance();
        render(controller.snapshot());
      },
      // REQ-PAP-388 / DET-PAP-385 item 6: consent to web fonts in documents.
      'set-web-fonts-always': async ({ checked }) => {
        const stored = webFonts.preference();
        try { await webFonts.setPreference({ always: Boolean(checked), sources: stored.sources }); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: t('webFonts.saveFailed') } }); }
      },
      'forget-web-font-source': async ({ dataset }) => {
        const stored = webFonts.preference();
        try { await webFonts.setPreference({ always: stored.always, sources: stored.sources.filter(source => source !== dataset.webFontSource) }); render(controller.snapshot()); }
        catch (_) { render({ ...controller.snapshot(), feedback: { kind: 'error', text: t('webFonts.saveFailed') } }); }
      },
      'set-library-palette': ({dataset}) => {
        const palette=dataset.libraryPalette;
        if(!['grey','classic','blue'].includes(palette))throw new Error('Unknown color scheme');
        // REQ-PAP-359 / UT-PAP-660: failed persistence leaves live chrome and
        // query untouched. A native query-free URL remains query-free.
        localStorage.setItem('papyrus-library-palette',palette);
        const url=new URL(location.href);
        if(url.searchParams.has('palette')){
          url.searchParams.set('palette',palette);
          history.replaceState(null,'',url.pathname+url.search+url.hash);
        }
        document.documentElement.dataset.libraryPalette=palette;
        // Issue #1764: the tab icon follows the scheme; Blue has its own colours.
        const icon=document.querySelector('link[rel="icon"]');
        if(icon)icon.href=palette==='blue'?'/favicon-blue.svg':'/favicon.svg';
        const store = customThemesApi();
        if (store) {
          customThemeEditor = null;
          const hadActive = Boolean(store.snapshot().activeId);
          store.clearCustomTheme();
          store.revokeStagedPreviews();
          if (hadActive) {
            void store.applyStatePayload({ active_theme_id: null }, { applyActive: false });
            api('/appearance/custom-themes/active', { method: 'PUT', body: JSON.stringify({ theme_id: null }) })
              .then(payload => store.applyStatePayload(payload, { applyActive: false }))
              .catch(() => {});
          }
        }
        render(controller.snapshot());
      },
      'set-language': async ({ dataset }) => {
        if (!window.PapyrusI18n.REGISTRY.some(entry => entry.tag === dataset.locale)) throw new Error('Unknown language');
        // REQ-PAP-355 / UT-PAP-653: retain the visible prior locale and Settings
        // when its identity-owned preparation configuration cannot be saved.
        await synchronizeLibrarySummaryLanguage(dataset.locale);
        await close();
        localeStore.set(dataset.locale);
        location.reload();
      },
      'open-introduction': async () => { await close(); headerHooks.firstOpen(); },
      'open-whats-new': async () => { await close(); await openWhatsNew(whatsNewReleases, t('whatsNew.reopened')); },
    };
    function render(state) {
      if (modelPickerSavesInFlight > 0 && dialog.querySelector('.cselect-menu:not([hidden])')) {
        return;
      }
      // REQ-PAP-353 / DET-PAP-346: retain the current viewport on same-page
      // updates, including asynchronous saves and their failure feedback.
      const scrollSelectors = ['.dialog-split-view__detail-flow', '.dialog-split-view__navigation-content'];
      const scrollPositions = settingsVisible && dialog.__papyrusDialogModel?.page === state.page
        ? scrollSelectors.map(selector => {
          const region = dialog.querySelector(selector);
          return region ? { selector, top: region.scrollTop, left: region.scrollLeft } : null;
        }).filter(Boolean) : [];
      // Issue #1143: an in-place page's owner supplies its model and actions.
      const owner = settingsPages.owners[state.page];
      const ownerModel = owner ? owner.model(state) : {};
      const ownerActions = owner ? (typeof owner.actions === 'function' ? owner.actions() : owner.actions) : {};
      const model = {
        ...state,
        ...ownerModel,
        feedback: state.feedback || ownerModel.feedback || null,
        providers: state.page === 'providers' ? providersWithWebSearch(modelProvidersSnapshot()) : [],
        cloudModels: state.page === 'providers' ? cloudModelsSnapshot() : [],
        localModels: state.page === 'providers' ? localModelsSnapshot() : [],
        catalogueError: modelCatalogue.find(model => model.provider === 'ollama-cloud' && model.catalogue_error)?.catalogue_error || null,
        ambientAdmitted: ambientListeningAdmitted,
        capabilities: hostCapabilities,
        whatsNewAvailable: whatsNewReleases.length > 0,
        writingListing: state.page === 'models' ? (modelListings.writing || { function: 'writing', catalogue_loading: false, providers: [] }) : null,
        defaultChoice: newDocumentDefault,
        speechSettings: (state.page === 'models' || state.page === 'ambient') ? (() => {
          const hasGlobal = typeof dictationStatus === 'object';
          const live = (hasGlobal && dictationStatus) ? dictationStatus
            : state.speech ? state.speech
            : (hasGlobal && state.page === 'models')
              ? { model: 'voxtral', state: 'loading', available_models: [{ id: 'voxtral', supported: true }, { id: 'nemotron', supported: true }] }
              : null;
          return live ? {
            ...live,
            revisionEnabled: Boolean(state.ambient && state.ambient.revision && state.ambient.revision.enabled),
            error: state.speechError || null,
          } : null;
        })() : null,
        preparationListing: state.page === 'preparation' ? (modelListings.library_preparation || { function: 'library_preparation', catalogue_loading: false, providers: [] }) : null,
        preparationChoice: state.page === 'preparation' ? (() => {
          const cfg = state.preparation?.status?.configuration;
          if (!cfg || !cfg.model) return null;
          const raw = typeof cfg.model === 'object' ? { ...cfg.model } : { model: cfg.model };
          if (cfg.thinking && !raw.thinking) raw.thinking = cfg.thinking;
          return DocumentWorkspace.cleanChoice(raw);
        })() : null,
        ambientFeedbackListing: state.page === 'ambient' ? (modelListings.ambient_feedback || { function: 'ambient_feedback', catalogue_loading: false, providers: [] }) : null,
        ambientFeedbackChoice: state.page === 'ambient' ? DocumentWorkspace.cleanChoice(state.ambient?.model) : null,
        ambientRevisionListing: state.page === 'ambient' ? (modelListings.ambient_revision || { function: 'ambient_revision', catalogue_loading: false, providers: [] }) : null,
        ambientRevisionChoice: state.page === 'ambient' ? DocumentWorkspace.cleanChoice(state.ambient?.revision?.model) : null,
        ambientError: state.page === 'ambient' ? ambientError : null,
        modelPickerLabels: typeof modelPickerLabels === 'function' ? modelPickerLabels() : {},
        copy,
        presentation: 'workspace', compactView,
        className: 'dialog--extra-wide', closeLabel: t('action.close'),
        modeLabel: t(effectiveMode() === 'dark' ? 'statusmsg.darkMode' : 'statusmsg.lightMode'),
        appearance: document.documentElement.dataset.mode || 'system',
        palette: ['classic','blue'].includes(document.documentElement.dataset.libraryPalette)?document.documentElement.dataset.libraryPalette:'grey',
        webFonts: state.page === 'appearance' ? webFonts.preference() : null,
        paletteOptions: [
          {id:'grey',title:t('library.paletteGrey'),detail:t('library.paletteGreyHelp')},
          {id:'classic',title:t('library.paletteClassic'),detail:t('library.paletteClassicHelp')},
          // Issue #1564: Blue, with its own blue accent.
          {id:'blue',title:t('library.paletteBlue'),detail:t('library.paletteBlueHelp')},
        ],
        appearanceOptions: [
          { id: 'system', title: t('appearance.system'), detail: t('appearance.systemHelp') },
          { id: 'light', title: t('appearance.light'), detail: t('appearance.lightHelp') },
          { id: 'dark', title: t('appearance.dark'), detail: t('appearance.darkHelp') },
        ],
        locale: localeStore.get(),
        languages: window.PapyrusI18n.REGISTRY.map(({ tag, name }) => ({ tag, name,
          flagSrc: 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(window.PapyrusFlags.markup(tag).replace('<svg ', '<svg xmlns="http://www.w3.org/2000/svg" ')),
        })),
        pairAccessLabel: state.pairing && state.pairing.access_key ? t(state.pairing.access_key) : copy.pairAccess,
        expiresLabel: state.pairing ? fmtDateTime(new Date(state.pairing.expires_at * 1000)) : null,
        devices: state.devices.map(device => ({
          ...device,
          accessLabel: device.access_key ? t(device.access_key) : copy.deviceAccess,
          pairedLabel: fmtDateTime(new Date(device.paired_at * 1000)),
          lastUsedLabel: fmtDateTime(new Date(device.last_used * 1000)),
        })),
      };
      dialog = window.PapyrusDialogControllers.transition(dialog, {
        Signal, document, id: 'settings-dialog', mode: 'application', model,
        actions: { ...ownerActions, ...actions }, dismiss: close,
        reportError: () => {}, // The registry owns visible action-failure feedback.
        errorMessage: owner?.errorMessage || copy.actionFailed,
      });
      // Restore after transition's focus restoration, which may itself scroll.
      for (const { selector, top, left } of scrollPositions) {
        const region = dialog.querySelector(selector);
        if (region) { region.scrollTop = top; region.scrollLeft = left; }
      }
      // An owner may place focus once the page is mounted (REQ-PAP-290: the
      // storage choice focuses Keep this Mac's library).
      owner?.afterRender?.();
    }
    const controller = window.PapyrusCompanionSettings.create({ api, render, copy });
    prefersDark?.addEventListener('change', () => {
      if (!document.documentElement.dataset.mode) {
        if (current) renderCanvas(false);
        window.PapyrusDesignWorkspace?.refreshAppearance();
      }
    });
    settingsPages.isOpen = page => Boolean(settingsVisible && controller.snapshot().page === page);
    settingsPages.rerender = page => { if (settingsPages.isOpen(page)) render(controller.snapshot()); };
    // Issue #1563: the page copy and locale for an in-place update outside a render.
    settingsPages.copy = () => ({ copy, locale: document.documentElement.lang || undefined });
    // REQ-PAP-368 / DET-PAP-363: entering hides the conversation beside it;
    // leaving restores it untouched and returns to the workspace underneath.
    // The chat drawer hides while Settings shows and returns as it was on leaving.
    let chatDrawerBeforeSettings = false;
    function showSettingsWorkspace(visible) {
      if (visible && !settingsVisible) chatDrawerBeforeSettings = document.body.classList.contains('chat-open');
      settingsVisible = visible;
      settingsHost.hidden = !visible;
      document.body.classList.toggle('settings-workspace-open', visible);
      if (visible) setDrawers(false, false);
      else if (chatDrawerBeforeSettings) { chatDrawerBeforeSettings = false; setDrawers(false, true); }
      renderHeader();
    }
    // A caller that hid its own modal to show Settings gets it back on leaving.
    let leaveCallbacks = [];
    // Leaving performs what closing the Dialog did: pairing is cancelled and the
    // page's owner closes.
    async function close() {
      stopSpeechPoll();
      if (closing) return closing;
      const page = controller.snapshot().page;
      closing = controller.close().then(async () => {
        showSettingsWorkspace(false); await settingsPages.owners[page]?.close?.();
        const callbacks = leaveCallbacks; leaveCallbacks = [];
        for (const callback of callbacks) callback();
      });
      try { await closing; } finally { closing = null; }
    }
    async function open(page, options = {}) {
      // REQ-PAP-395: People and Settings are never visible together.
      if (typeof peopleVisible !== 'undefined' && peopleVisible) headerHooks.leavePeople?.();
      if (typeof sharingVisible !== 'undefined' && sharingVisible) headerHooks.leaveSharing?.();
      // Issue #1731 (REQ-PAP-418): Settings opens in the Store's place, never over it.
      if (typeof storeVisible !== 'undefined' && storeVisible) headerHooks.leaveStore?.();
      if (typeof options.onLeave === 'function') leaveCallbacks.push(options.onLeave);
      if (closing) await closing;
      const previous = controller.snapshot().page;
      if (settingsVisible && page && page !== previous) await settingsPages.owners[previous]?.close?.();
      await ensurePageListings(page || previous);
      await settingsPages.owners[page || previous]?.open?.();
      // A deep link opens its page; the rail opens on the page list.
      compactView = page ? 'page' : 'list';
      const pending = controller.open(page);
      if (!settingsVisible) showSettingsWorkspace(true);
      const target = page || previous;
      if (target === 'models' || target === 'ambient') pollSpeechStatus();
      else stopSpeechPoll();
      await pending;
    }
    headerHooks.settings = () => open();
    // Issue #1092: the ambient workspace links straight to its own page.
    headerHooks.settingsPage = (page, options) => open(page, options);
    headerHooks.leaveSettings = () => close();
    if (typeof window.addEventListener === 'function') {
      window.addEventListener('papyrus-open-settings', (event) => {
        window.__PAPYRUS_PENDING_SETTINGS_PAGE__ = null;
        const targetPage = event?.detail?.page || 'vault';
        open(targetPage);
      });
      window.addEventListener('papyrus-web-vault-changed', async () => {
        if (settingsVisible && (controller.snapshot().page === 'vault' || controller.snapshot().page === 'connectivity')) {
          try { vaultPage.view = await api('/vault'); } catch (_) {}
          vaultRender();
        }
      });
      window.addEventListener('papyrus-web-sync-pulled', async (event) => {
        if (!hostCapabilities?.web_host && !window.PapyrusWebShell) return;
        const plan = event?.detail?.plan || {};
        const applied = event?.detail?.applied || {};
        const changedCount = (plan.immediatePull?.length || 0)
          + (plan.lazyAvailable?.length || 0)
          + (plan.localDeletes?.length || 0)
          + (applied.appliedCount || 0)
          + (applied.foldersUpdated ? 1 : 0)
          + (applied.deletedCount || 0);
        if (changedCount === 0) return;
        if (typeof refreshList === 'function') await refreshList().catch(() => {});
        else if (typeof refreshLibraryWorkspace === 'function') await refreshLibraryWorkspace().catch(() => {});
      });
    }
    if (typeof document.addEventListener === 'function') {
      document.addEventListener('papyrus:dictation', () => {
        if (!settingsVisible) return;
        const page = controller.snapshot().page;
        if ((page === 'models' || page === 'ambient') && !dialog.querySelector('.cselect-menu:not([hidden])')) {
          render(controller.snapshot());
        }
      });
    }
    return { open, close, controller, getDialog: () => dialog };
  }
