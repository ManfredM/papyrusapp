  // CONFORMANCE: REQ-PAP-229 / UT-PAP-433 — Provider Keys is the shared
  // Version 3 composition over real metadata; this feature owns only API state
  // and semantic action callbacks.
  // COUNTEREXAMPLE: a stored/masked secret or feature-built Card/Disclosure
  // survives, or a mutation bypasses the shared data-dialog-action boundary.
  const PROVIDER_KEY_FALLBACK = Object.freeze([
    { provider: 'openai', credential_name: 'PAPYRUS_OPENAI_API_KEY' },
    { provider: 'anthropic', credential_name: 'PAPYRUS_ANTHROPIC_API_KEY' },
    { provider: 'xai', credential_name: 'PAPYRUS_XAI_API_KEY' },
    { provider: 'gemini', credential_name: 'PAPYRUS_GEMINI_API_KEY' },
    { provider: 'ollama-cloud', credential_name: 'PAPYRUS_OLLAMA_API_KEY' },
    { provider: 'moonshot', credential_name: 'PAPYRUS_MOONSHOT_API_KEY' },
    { provider: 'deepseek', credential_name: 'PAPYRUS_DEEPSEEK_API_KEY' },
  ]);
  const PROVIDER_LABELS = Object.freeze({
    openai: 'OpenAI', anthropic: 'Anthropic', xai: 'xAI', gemini: 'Google Gemini', moonshot: 'Moonshot', deepseek: 'DeepSeek', 'ollama-cloud': 'Ollama Cloud',
  });
  let providerKeys = PROVIDER_KEY_FALLBACK.map(key => ({ ...key, configured: false, removable: false }));
  let editingProviderKey = null;
  let providerKeysFeedback = null;
  let sharedAiFeedback = null;

  function providerKeyCopy() {
    return {
      eyebrow: t('providerKeys.eyebrow'), title: t('providerKeys.title'), caption: t('providerKeys.caption'),
      readOnlyCaption: t('providerKeys.testEnvironmentReadOnly'),
      providers: t('providerKeys.eyebrow'), credential: t('providerKeys.credentialName'),
      configured: t('providerKeys.configured'), needsKey: t('providerKeys.needsKey'),
      credentialName: t('providerKeys.credentialName'), sourceLabel: t('providerKeys.source'),
      newApiKey: t('providerKeys.newApiKey'), storedValueHint: t('providerKeys.storedValueHint'),
      entryHint: t('providerKeys.entryHint'), remove: t('action.remove'), change: t('providerKeys.change'),
      optionalReplacement: t('providerKeys.optionalReplacement'),
      anthropicBoundary: t('providerKeys.anthropicBoundary'),
      discard: t('providerKeys.discard'), save: t('action.save'), add: t('providerKeys.add'),
      noKey: t('providerKeys.noKey'),
      signInWithChatGpt: t('providerKeys.signInWithChatGpt'),
      chatGptDisclosure: t('providerKeys.chatGptDisclosure'),
      chatGptConnected: t('providerKeys.chatGptConnected'),
      chatGptDisconnect: t('providerKeys.chatGptDisconnect'),
      chatGptDisconnected: t('providerKeys.chatGptDisconnected'),
      chatGptDisconnectedLocalOnly: t('providerKeys.chatGptDisconnectedLocalOnly'),
      chatGptWaiting: t('providerKeys.chatGptWaiting'),
      chatGptCancel: t('providerKeys.chatGptCancel'),
      activeMethod: t('providerKeys.activeMethod'),
      methodChatGpt: t('providerKeys.methodChatGpt'),
      methodApiKey: t('providerKeys.methodApiKey'),
      noSilentFallback: t('providerKeys.noSilentFallback'),
    };
  }

  function providerKeyModel(key) {
    return {
      providerKey: key.provider,
      label: PROVIDER_LABELS[key.provider] || key.provider,
      credential: key.credential_name,
      configured: Boolean(key.configured),
      hasApiKey: key.has_api_key !== undefined ? Boolean(key.has_api_key) : Boolean(key.configured),
      authMode: key.auth_mode || 'api_key',
      authModePreference: key.auth_mode_preference || null,
      chatgptOAuth: key.chatgpt_oauth || null,
      regionalLocked: Boolean(key.regional_locked),
      source: key.source === 'environment' ? t('providerKeys.configuredEnvironment') : t('providerKeys.sourceKeychain'),
      removable: Boolean(key.removable),
      mutable: key.mutable !== false,
      readOnlyDetail: `${key.configured ? t('providerKeys.configuredEnvironment') : t('providerKeys.notConfigured')}. ${t('providerKeys.testEnvironmentReadOnly')}`,
      editing: editingProviderKey === key.provider,
      gateEmpty: !key.configured || editingProviderKey === key.provider,
      fieldId: `provider-key-${key.provider}`,
    };
  }

  function providerNotice(message = '', kind = 'info') {
    if (message.includes('Grok remote cleanup remains unresolved')) message = t('grok.cleanupPending');
    providerKeysFeedback = message ? { text: message, kind } : null;
  }

  function sharedAiNotice(message = '', kind = 'info') {
    sharedAiFeedback = message ? { text: message, kind } : null;
  }

  const KEY_LEASE_CANONICAL = Object.freeze({
    openai: { host: 'api.openai.com', hosts: ['api.openai.com', 'us.api.openai.com', 'eu.api.openai.com', 'au.api.openai.com', 'in.api.openai.com', 'jp.api.openai.com'], endpoint: 'https://api.openai.com/v1/chat/completions', defaultModels: 'gpt-5.4' },
    anthropic: { host: 'api.anthropic.com', hosts: ['api.anthropic.com'], endpoint: 'https://api.anthropic.com/v1/messages', defaultModels: 'claude-sonnet-4-6' },
    gemini: { host: 'generativelanguage.googleapis.com', hosts: ['generativelanguage.googleapis.com'], endpoint: 'https://generativelanguage.googleapis.com/v1beta/openai/chat/completions', defaultModels: 'gemini-3-pro' },
    xai: { host: 'api.x.ai', hosts: ['api.x.ai', 'us.api.x.ai', 'eu-west-1.api.x.ai'], endpoint: 'https://api.x.ai/v1/chat/completions', defaultModels: 'grok-3' },
    deepseek: { host: 'api.deepseek.com', hosts: ['api.deepseek.com'], endpoint: 'https://api.deepseek.com/chat/completions', defaultModels: 'deepseek-chat' },
    moonshot: { host: 'api.moonshot.ai', hosts: ['api.moonshot.ai', 'api.moonshot.cn'], endpoint: 'https://api.moonshot.ai/v1/chat/completions', defaultModels: 'kimi-k2' },
    'ollama-cloud': { host: 'ollama.com', hosts: ['ollama.com'], endpoint: 'https://ollama.com/v1/chat/completions', defaultModels: 'gpt-oss:120b' },
    'openai-compatible': { host: '', hosts: [], endpoint: 'https://', defaultModels: '' },
  });
  function inspectKeyLeaseEndpoint(provider, endpointRaw, providers = keyLeasesState.eligibleProviders) {
    const canon = KEY_LEASE_CANONICAL[provider] || null;
    if (provider === 'openai-compatible') {
      let host = '';
      try { host = new URL(String(endpointRaw || '').trim()).hostname; } catch (_) {}
      return { isCustom: true, host: host || String(endpointRaw || '').trim(), region: 'custom', inference_geo: null };
    }
    const provEntry = (Array.isArray(providers) ? providers : []).find(p => p.id === provider);
    const options = Array.isArray(provEntry?.endpointOptions) ? provEntry.endpointOptions : [];
    const officialHosts = new Set([
      ...(canon?.hosts || (canon?.host ? [canon.host] : [])),
      ...options.map(o => String(o.host || '').trim()).filter(Boolean),
    ].map(h => h.toLowerCase()));
    const trimmed = String(endpointRaw || '').trim();
    if (!trimmed) {
      return {
        isCustom: false,
        host: canon?.host || '',
        region: provEntry?.defaultRegion || 'global',
        inference_geo: provEntry?.defaultInferenceGeo ?? null,
      };
    }
    try {
      const parsed = new URL(trimmed);
      const hostLower = parsed.hostname.toLowerCase();
      const isCustom = officialHosts.size === 0 || !officialHosts.has(hostLower);
      const matchedOpt = !isCustom
        ? options.find(o => String(o.host || '').toLowerCase() === hostLower)
        : null;
      return {
        isCustom,
        host: parsed.hostname,
        region: isCustom ? 'custom' : (matchedOpt?.id || 'global'),
        inference_geo: isCustom ? null : (matchedOpt?.inference_geo ?? null),
      };
    } catch (_) {
      return { isCustom: false, host: '', region: 'global', inference_geo: null };
    }
  }
  const keyLeasesState = {
    lent: [],
    perBorrowerTotals: [],
    borrowed: [],
    pendingBorrowed: [],
    pendingDisclosureAck: {},
    eligibleProviders: [],
    eligiblePeers: [],
    storeConnected: true,
    storeError: null,
    busy: null,
    formOpen: false,
    pendingPeerFingerprint: null,
    form: {
      borrower_fingerprint: '',
      provider: 'openai',
      region: 'global',
      inference_geo: null,
      endpoint: 'https://api.openai.com/v1/chat/completions',
      endpointHost: 'api.openai.com',
      isCustomEndpoint: false,
      custom_endpoint_confirmed: false,
      allowed_models: 'gpt-5.4',
      max_turns: 20,
      expiry_days: 7,
      allow_web_search: false,
      allow_file_uploads: false,
      local_note: '',
      api_key: '',
    },
    createdGrant: null,
    createdDeliveryStatus: null,
    showCreatedToken: false,
    importOpen: false,
    importToken: '',
    importPreview: null,
    disclosureAcknowledged: false,
  };
  function buildDefaultKeyLeaseForm(preferredPeer = null) {
    const peers = keyLeasesState.eligiblePeers || [];
    const providers = keyLeasesState.eligibleProviders || [];
    const defaultProvEntry = providers.find(p => p.configured) || providers[0] || { id: 'openai-compatible', defaultEndpoint: KEY_LEASE_CANONICAL['openai-compatible'].endpoint };
    const provider = defaultProvEntry.id || 'openai-compatible';
    const canon = KEY_LEASE_CANONICAL[provider] || KEY_LEASE_CANONICAL.openai;
    const endpoint = defaultProvEntry.defaultEndpoint ?? canon.endpoint;
    const inspected = inspectKeyLeaseEndpoint(provider, endpoint, providers);
    const region = defaultProvEntry.defaultRegion || inspected.region || 'global';
    const inference_geo = defaultProvEntry.defaultInferenceGeo ?? inspected.inference_geo ?? null;
    return {
      borrower_fingerprint: preferredPeer || peers[0]?.fingerprint || '',
      provider,
      region,
      inference_geo,
      endpoint,
      endpointHost: inspected.host,
      isCustomEndpoint: inspected.isCustom,
      custom_endpoint_confirmed: false,
      allowed_models: defaultProvEntry.defaultModel || canon.defaultModels || '',
      max_turns: 20,
      expiry_days: 7,
      allow_web_search: false,
      allow_file_uploads: false,
      local_note: '',
      api_key: '',
    };
  }
  async function refreshKeyLeases() {
    try {
      const data = await api('/key-leases');
      keyLeasesState.lent = Array.isArray(data?.lent) ? data.lent : [];
      keyLeasesState.perBorrowerTotals = Array.isArray(data?.per_borrower_totals) ? data.per_borrower_totals : [];
      keyLeasesState.borrowed = Array.isArray(data?.borrowed) ? data.borrowed : [];
      keyLeasesState.pendingBorrowed = Array.isArray(data?.pending_borrowed) ? data.pending_borrowed : [];
      keyLeasesState.eligibleProviders = (Array.isArray(data?.eligible_providers) ? data.eligible_providers : []).map(p => ({
        id: p.id || p.provider,
        label: p.label || p.provider || p.id,
        defaultEndpoint: p.defaultEndpoint ?? p.default_endpoint ?? '',
        defaultRegion: p.defaultRegion ?? p.default_region ?? 'global',
        defaultInferenceGeo: p.defaultInferenceGeo ?? p.default_inference_geo ?? null,
        endpointOptions: Array.isArray(p.endpointOptions) ? p.endpointOptions : (Array.isArray(p.endpoint_options) ? p.endpoint_options : []),
        defaultModel: p.defaultModel ?? p.default_model ?? '',
        configured: p.configured !== false,
      }));
      keyLeasesState.eligiblePeers = Array.isArray(data?.eligible_peers) ? data.eligible_peers : [];
      keyLeasesState.storeConnected = data?.store_connected !== false;
      keyLeasesState.storeError = typeof data?.store_error === 'string'
        ? data.store_error
        : (data?.store_error?.message || data?.store_error?.code || null);
      if (!keyLeasesState.form.borrower_fingerprint && keyLeasesState.eligiblePeers.length) {
        keyLeasesState.form.borrower_fingerprint = keyLeasesState.eligiblePeers[0].fingerprint;
      }
      if (keyLeasesState.pendingPeerFingerprint) {
        keyLeasesState.form.borrower_fingerprint = keyLeasesState.pendingPeerFingerprint;
        keyLeasesState.pendingPeerFingerprint = null;
      }
    } catch (error) {
      keyLeasesState.storeConnected = false;
      keyLeasesState.storeError = error?.message || String(error);
    }
  }
  function keyLeaseCopy() {
    return {
      keyLeaseLentTitle: t('keyLeases.lentTitle'),
      keyLeaseLentSupporting: t('keyLeases.lentSupporting'),
      keyLeaseBorrowedTitle: t('keyLeases.borrowedTitle'),
      keyLeaseBorrowedSupporting: t('keyLeases.borrowedSupporting'),
      keyLeaseOpenForm: t('keyLeases.openForm'),
      keyLeaseRevokeAll: t('keyLeases.revokeAll'),
      keyLeaseCustodyTitle: t('keyLeases.custodyTitle'),
      keyLeaseCustodyDetail: t('keyLeases.custodyDetail'),
      keyLeaseCustodyBadge: t('keyLeases.custodyBadge'),
      keyLeasePeerLabel: t('keyLeases.peerLabel'),
      keyLeasePeerHelp: t('keyLeases.peerHelp'),
      keyLeaseNoPeers: t('keyLeases.noPeers'),
      keyLeaseNoPeersOption: t('keyLeases.noPeersOption'),
      keyLeaseProviderLabel: t('keyLeases.providerLabel'),
      keyLeaseProviderHelp: t('keyLeases.providerHelp'),
      keyLeaseModelsLabel: t('keyLeases.modelsLabel'),
      keyLeaseModelsHelp: t('keyLeases.modelsHelp'),
      keyLeaseEndpointLabel: t('keyLeases.endpointLabel'),
      keyLeaseEndpointHelp: t('keyLeases.endpointHelp'),
      keyLeaseRegionLabel: t('keyLeases.regionLabel'),
      keyLeaseRegionHelp: t('keyLeases.regionHelp'),
      keyLeaseCustomConfirmTitle: t('keyLeases.customConfirmTitle'),
      keyLeaseCustomConfirmDetail: t('keyLeases.customConfirmDetail', { host: '{host}' }),
      keyLeaseCustomApiKeyLabel: t('keyLeases.customApiKeyLabel'),
      keyLeaseCustomApiKeyHelp: t('keyLeases.customApiKeyHelp'),
      keyLeaseTurnsLabel: t('keyLeases.turnsLabel'),
      keyLeaseTurnsHelp: t('keyLeases.turnsHelp'),
      keyLeaseExpiryLabel: t('keyLeases.expiryLabel'),
      keyLeaseExpiryHelp: t('keyLeases.expiryHelp'),
      keyLeaseWebSearchLabel: t('keyLeases.webSearchLabel'),
      keyLeaseWebSearchHelp: t('keyLeases.webSearchHelp'),
      keyLeaseFileUploadsLabel: t('keyLeases.fileUploadsLabel'),
      keyLeaseFileUploadsHelp: t('keyLeases.fileUploadsHelp'),
      keyLeaseLocalNoteLabel: t('keyLeases.localNoteLabel'),
      keyLeaseLocalNoteHelp: t('keyLeases.localNoteHelp'),
      keyLeaseCreateAction: t('keyLeases.createAction'),
      keyLeaseCreatedTitle: t('keyLeases.createdTitle'),
      keyLeaseCreatedDetail: t('keyLeases.createdDetail'),
      keyLeaseCreatedDeliveredDetail: t('keyLeases.createdDeliveredDetail'),
      keyLeaseCreatedQueuedDetail: t('keyLeases.createdQueuedDetail'),
      keyLeaseDeliveredP2pTag: t('keyLeases.deliveredP2pTag'),
      keyLeaseQueuedP2pTag: t('keyLeases.queuedP2pTag'),
      keyLeaseOfflineGrantTag: t('keyLeases.offlineGrantTag'),
      keyLeasePageLead: t('keyLeases.pageLead'),
      keyLeaseTotalTurnsLabel: t('keyLeases.totalTurnsLabel'),
      keyLeaseTotalTokensLabel: t('keyLeases.totalTokensLabel'),
      keyLeaseGrantLabel: t('keyLeases.grantLabel'),
      keyLeaseGrantHelp: t('keyLeases.grantHelp'),
      keyLeaseCopyGrant: t('keyLeases.copyGrant'),
      keyLeaseShowOfflineToken: t('keyLeases.showOfflineToken'),
      keyLeaseHideOfflineToken: t('keyLeases.hideOfflineToken'),
      keyLeaseDone: t('keyLeases.done'),
      keyLeaseTopUp: t('keyLeases.topUp'),
      keyLeaseRevoke: t('keyLeases.revoke'),
      keyLeaseStatusActive: t('keyLeases.statusActive'),
      keyLeaseStatusRevoked: t('keyLeases.statusRevoked'),
      keyLeaseStatusExhausted: t('keyLeases.statusExhausted'),
      keyLeaseStatusExpired: t('keyLeases.statusExpired'),
      keyLeaseTurnsUsedSuffix: t('keyLeases.turnsUsedSuffix'),
      keyLeaseRemainingSuffix: t('keyLeases.remainingSuffix'),
      keyLeaseCustomHostTag: t('keyLeases.customHostTag'),
      keyLeaseNotePrefix: t('keyLeases.notePrefix'),
      keyLeaseLentEmpty: t('keyLeases.lentEmpty'),
      keyLeaseLentEmptyHelp: t('keyLeases.lentEmptyHelp'),
      keyLeaseCheckOffers: t('keyLeases.checkOffers'),
      keyLeaseOpenImport: t('keyLeases.openImport'),
      keyLeaseImportTokenLabel: t('keyLeases.importTokenLabel'),
      keyLeaseImportTokenHelp: t('keyLeases.importTokenHelp'),
      keyLeaseCheckGrant: t('keyLeases.checkGrant'),
      keyLeasePreUseTitle: t('keyLeases.preUseTitle'),
      keyLeasePreUseDetail: t('keyLeases.preUseDetail', {
        lender: '{lender}',
        provider: '{provider}',
        host: '{host}',
        remaining: '{remaining}',
        max: '{max}',
        caps: '{caps}',
      }),
      keyLeaseDisclosureAckLabel: t('keyLeases.disclosureAckLabel'),
      keyLeaseDisclosureAckHelp: t('keyLeases.disclosureAckHelp'),
      keyLeaseAcceptConfirm: t('keyLeases.acceptConfirm'),
      keyLeaseDecline: t('keyLeases.decline'),
      keyLeaseBorrowedByTitle: t('keyLeases.borrowedByTitle', { name: '{name}' }),
      keyLeaseBorrowedEmpty: t('keyLeases.borrowedEmpty'),
      keyLeaseBorrowedEmptyHelp: t('keyLeases.borrowedEmptyHelp'),
      keyLeaseCapWeb: t('keyLeases.capWeb'),
      keyLeaseCapNoWeb: t('keyLeases.capNoWeb'),
      keyLeaseCapFiles: t('keyLeases.capFiles'),
      keyLeaseCapNoFiles: t('keyLeases.capNoFiles'),
      keyLeaseStoreRequiredTitle: t('keyLeases.storeRequiredTitle'),
      keyLeaseStoreRequiredStatus: t('keyLeases.storeRequiredStatus'),
    };
  }
  function updateCreateKeyLeaseButtonAvailability(dialog) {
    const btn = dialog?.querySelector?.('#settings-key-lease-create-btn');
    if (!btn) return;
    const f = keyLeasesState.form;
    const peers = keyLeasesState.eligiblePeers || [];
    const modelsVal = dialog.querySelector('[data-key-lease-field="allowed_models"]')?.value ?? f.allowed_models;
    const blocked = Boolean(keyLeasesState.busy)
      || !peers.length
      || !String(modelsVal || '').trim()
      || (Boolean(f.isCustomEndpoint) && !Boolean(f.custom_endpoint_confirmed));
    Signal.button.configure(btn, { disabled: blocked });
  }

  let openaiOAuthPollTimer = null;
  function stopOpenAiOAuthPoll() {
    if (openaiOAuthPollTimer) { clearTimeout(openaiOAuthPollTimer); openaiOAuthPollTimer = null; }
  }
  function scheduleOpenAiOAuthPoll() {
    stopOpenAiOAuthPoll();
    openaiOAuthPollTimer = setTimeout(async () => {
      openaiOAuthPollTimer = null;
      try {
        const status = await api('/openai/oauth/status');
        const entry = providerKeys.find(k => k.provider === 'openai');
        if (entry) entry.chatgpt_oauth = status;
        if (status && status.state === 'pending') {
          renderProviderKeys();
          scheduleOpenAiOAuthPoll();
          return;
        }
        providerKeys = await api('/provider-keys');
        await loadModels();
        if (status && status.state === 'connected') providerNotice(t('providerKeys.chatGptConnected'), 'success');
        else if (status && status.last_error) providerNotice(status.last_error, 'error');
        renderProviderKeys();
      } catch (error) {
        providerNotice(error.message || String(error), 'error');
        renderProviderKeys();
      }
    }, 750);
  }
  // Issue #1143: API keys are device-wide credentials; peer key lending lives on Shared AI keys.
  function renderProviderKeys() { settingsPages.rerender('api'); }
  function renderKeyLeases() { settingsPages.rerender('shared-ai'); }
  settingsPages.owners.api = {
    model: () => ({
      providerKeys: { providers: providerKeys.map(providerKeyModel), copy: providerKeyCopy() },
      feedback: providerKeysFeedback,
    }),
    actions: {
      async 'openai-oauth-start'({ control }) {
        Signal.button.configure(control, { disabled: true });
        providerNotice();
        try {
          const status = await api('/openai/oauth/start', { method: 'POST' });
          const entry = providerKeys.find(k => k.provider === 'openai');
          if (entry) entry.chatgpt_oauth = status;
          renderProviderKeys();
          if (status && status.state === 'pending') scheduleOpenAiOAuthPoll();
        } catch (error) {
          providerNotice(error.message || String(error), 'error');
          renderProviderKeys();
        }
      },
      async 'openai-oauth-cancel'({ control }) {
        Signal.button.configure(control, { disabled: true });
        stopOpenAiOAuthPoll();
        try {
          await api('/openai/oauth/cancel', { method: 'POST' });
          providerKeys = await api('/provider-keys');
          providerNotice();
          renderProviderKeys();
        } catch (error) {
          providerNotice(error.message || String(error), 'error');
          renderProviderKeys();
        }
      },
      async 'openai-oauth-disconnect'({ control }) {
        Signal.button.configure(control, { disabled: true });
        stopOpenAiOAuthPoll();
        try {
          const result = await api('/openai/oauth/disconnect', { method: 'POST' });
          providerKeys = await api('/provider-keys');
          await loadModels();
          providerNotice(result && result.remote_revoked ? t('providerKeys.chatGptDisconnected') : t('providerKeys.chatGptDisconnectedLocalOnly'), 'success');
          renderProviderKeys();
        } catch (error) {
          providerNotice(error.message || String(error), 'error');
          renderProviderKeys();
        }
      },
      async 'set-openai-auth-mode'({ value }) {
        try {
          await api('/preferences', { method: 'PUT', body: JSON.stringify({ key: 'papyrus-openai-auth-mode', value }) });
          providerKeys = await api('/provider-keys');
          await loadModels();
          providerNotice();
          renderProviderKeys();
        } catch (error) {
          providerNotice(error.message || String(error), 'error');
          renderProviderKeys();
        }
      },
      'key-edit'({ dataset }) {
        editingProviderKey = dataset.providerKey;
        providerNotice();
        renderProviderKeys();
      },
      'key-discard'() {
        editingProviderKey = null;
        providerNotice();
        renderProviderKeys();
      },
      'key-add': context => saveProviderCredential(context),
      'key-save': context => saveProviderCredential(context),
      async 'key-remove'({ dataset, control }) {
        Signal.button.configure(control, { disabled: true });
        try {
          await api('/provider-keys/' + encodeURIComponent(dataset.providerKey), { method: 'DELETE' });
          editingProviderKey = null;
          providerKeys = await api('/provider-keys');
          await refreshKeyLeases();
          providerNotice(t('providerKeys.removed'), 'success');
          renderProviderKeys();
          await loadModels();
        } catch (error) {
          providerNotice(error.message, 'error');
          renderProviderKeys();
        }
      },
    },
    async open() {
      editingProviderKey = null;
      stopOpenAiOAuthPoll();
      providerNotice();
      try { providerKeys = await api('/provider-keys'); }
      catch (error) { providerNotice(error.message || String(error), 'error'); }
      renderProviderKeys();
      const openai = providerKeys.find(k => k.provider === 'openai');
      if (openai && openai.chatgpt_oauth && openai.chatgpt_oauth.state === 'pending') scheduleOpenAiOAuthPoll();
    },
  };
  settingsPages.owners['shared-ai'] = {
    model: () => ({
      keyLeases: {
        ...keyLeasesState,
        form: { ...keyLeasesState.form },
        copy: keyLeaseCopy(),
      },
      feedback: sharedAiFeedback,
    }),
    actions: {
      'key-lease-open-form'() {
        keyLeasesState.formOpen = true;
        keyLeasesState.createdGrant = null;
        keyLeasesState.showCreatedToken = false;
        keyLeasesState.form = buildDefaultKeyLeaseForm();
        sharedAiNotice();
        renderKeyLeases();
      },
      'key-lease-cancel-form'() {
        keyLeasesState.formOpen = false;
        keyLeasesState.form.api_key = '';
        sharedAiNotice();
        renderKeyLeases();
      },
      'key-lease-form-field'({ control, dataset, value, checked }) {
        const field = dataset.keyLeaseField;
        if (!field) return;
        const f = keyLeasesState.form;
        if (field === 'provider') {
          f.provider = String(value || control?.value || 'openai');
          const provEntry = (keyLeasesState.eligibleProviders || []).find(p => p.id === f.provider);
          const canon = KEY_LEASE_CANONICAL[f.provider] || KEY_LEASE_CANONICAL.openai;
          f.endpoint = provEntry?.defaultEndpoint || canon.endpoint;
          const inspected = inspectKeyLeaseEndpoint(f.provider, f.endpoint);
          f.region = provEntry?.defaultRegion || inspected.region || 'global';
          f.inference_geo = provEntry?.defaultInferenceGeo ?? inspected.inference_geo ?? null;
          f.isCustomEndpoint = inspected.isCustom;
          f.endpointHost = inspected.host;
          f.custom_endpoint_confirmed = false;
          if (!String(f.allowed_models || '').trim() || Object.values(KEY_LEASE_CANONICAL).some(c => c.defaultModels === f.allowed_models)) {
            f.allowed_models = canon.defaultModels || '';
          }
          renderKeyLeases();
          return;
        }
        if (field === 'endpoint_region') {
          const regionId = String(value || control?.value || 'global');
          const provEntry = (keyLeasesState.eligibleProviders || []).find(p => p.id === f.provider);
          const opt = (provEntry?.endpointOptions || []).find(o => o.id === regionId);
          f.region = regionId;
          if (opt) {
            f.endpoint = opt.endpoint || f.endpoint;
            f.inference_geo = opt.inference_geo ?? null;
            f.endpointHost = opt.host || inspectKeyLeaseEndpoint(f.provider, f.endpoint).host;
            f.isCustomEndpoint = false;
            f.custom_endpoint_confirmed = false;
          } else if (f.provider === 'anthropic' && regionId === 'us') {
            f.inference_geo = 'us';
            f.isCustomEndpoint = false;
          } else if (regionId === 'global') {
            f.inference_geo = null;
          }
          renderKeyLeases();
          return;
        }
        if (['custom_endpoint_confirmed', 'allow_web_search', 'allow_file_uploads'].includes(field)) {
          f[field] = Boolean(checked);
          renderKeyLeases();
          return;
        }
        f[field] = String(value ?? control?.value ?? '');
        renderKeyLeases();
      },
      'key-lease-endpoint-input'({ control, value }) {
        const f = keyLeasesState.form;
        const prevCustom = Boolean(f.isCustomEndpoint);
        const prevHost = String(f.endpointHost || '');
        const prevRegion = String(f.region || '');
        const nextVal = String(value ?? control?.value ?? '');
        f.endpoint = nextVal;
        const inspected = inspectKeyLeaseEndpoint(f.provider, nextVal);
        f.isCustomEndpoint = inspected.isCustom;
        f.endpointHost = inspected.host;
        if (inspected.isCustom) {
          f.region = 'custom';
          f.inference_geo = null;
        } else {
          const provEntry = (keyLeasesState.eligibleProviders || []).find(p => p.id === f.provider);
          const matchedOpt = (provEntry?.endpointOptions || []).find(
            o => String(o.host || '').toLowerCase() === inspected.host.toLowerCase(),
          );
          if (f.provider !== 'anthropic' && matchedOpt) {
            f.region = matchedOpt.id;
            f.inference_geo = matchedOpt.inference_geo ?? null;
          }
        }
        if (prevCustom !== inspected.isCustom || (inspected.isCustom && prevHost !== inspected.host) || prevRegion !== f.region) {
          f.custom_endpoint_confirmed = false;
          renderKeyLeases();
          const input = document.getElementById('settings-key-lease-endpoint');
          if (input && typeof input.focus === 'function') {
            input.focus({ preventScroll: true });
            try { input.setSelectionRange(input.value.length, input.value.length); } catch (_) {}
          }
        }
      },
      'key-lease-form-input'({ control, dataset, dialog, value }) {
        if (dataset.keyLeaseImportField === 'grant_token') {
          keyLeasesState.importToken = String(value ?? control?.value ?? '');
          return;
        }
        const field = dataset.keyLeaseField;
        if (!field) return;
        keyLeasesState.form[field] = String(value ?? control?.value ?? '');
        updateCreateKeyLeaseButtonAvailability(dialog);
      },
      async 'key-lease-create'({ dialog }) {
        const readVal = (sel, fallback) => dialog?.querySelector?.(sel)?.value ?? fallback;
        const f = keyLeasesState.form;
        const borrower_fingerprint = String(readVal('[data-key-lease-field="borrower_fingerprint"]', f.borrower_fingerprint)).trim();
        const provider = String(readVal('[data-key-lease-field="provider"]', f.provider)).trim();
        const regionVal = String(readVal('[data-key-lease-field="endpoint_region"]', f.region || 'global')).trim();
        const endpoint = String(readVal('[data-key-lease-field="endpoint"]', f.endpoint)).trim();
        const modelsRaw = String(readVal('[data-key-lease-field="allowed_models"]', f.allowed_models));
        const allowed_models = modelsRaw.split(',').map(s => s.trim()).filter(Boolean);
        const max_turns = Math.max(1, parseInt(readVal('[data-key-lease-field="max_turns"]', f.max_turns), 10) || 20);
        const expiry_days = Math.max(1, parseInt(readVal('[data-key-lease-field="expiry_days"]', f.expiry_days), 10) || 7);
        const local_note = String(readVal('[data-key-lease-field="local_note"]', f.local_note)).trim();
        const api_key = String(readVal('[data-key-lease-field="api_key"]', f.api_key)).trim();
        const inspected = inspectKeyLeaseEndpoint(provider, endpoint);
        const provEntry = (keyLeasesState.eligibleProviders || []).find(p => p.id === provider);
        const regionOpt = !inspected.isCustom
          ? (provEntry?.endpointOptions || []).find(o => o.id === regionVal)
          : null;
        const inference_geo = inspected.isCustom
          ? null
          : (regionOpt ? (regionOpt.inference_geo ?? null) : (f.inference_geo ?? null));
        keyLeasesState.busy = t('keyLeases.busyCreating');
        sharedAiNotice();
        renderKeyLeases();
        try {
          const res = await api('/key-leases', {
            method: 'POST',
            body: JSON.stringify({
              borrower_fingerprint,
              provider,
              endpoint,
              custom_endpoint: inspected.isCustom,
              custom_endpoint_confirmed: !inspected.isCustom || Boolean(f.custom_endpoint_confirmed),
              inference_geo,
              allowed_models,
              max_turns,
              expiry_days,
              allow_web_search: Boolean(f.allow_web_search),
              allow_file_uploads: Boolean(f.allow_file_uploads),
              local_note: local_note || undefined,
              api_key: api_key || undefined,
            }),
          });
          keyLeasesState.form.api_key = '';
          keyLeasesState.formOpen = false;
          keyLeasesState.createdGrant = res?.grant_token || null;
          keyLeasesState.createdDeliveryStatus = res?.delivery_status || null;
          keyLeasesState.showCreatedToken = false;
          await refreshKeyLeases();
          sharedAiNotice(t('keyLeases.createdNotice'), 'success');
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      'key-lease-toggle-created-token'() {
        keyLeasesState.showCreatedToken = !Boolean(keyLeasesState.showCreatedToken);
        renderKeyLeases();
      },
      async 'key-lease-copy-grant'() {
        const token = keyLeasesState.createdGrant;
        if (!token) return;
        try {
          if (navigator?.clipboard?.writeText) await navigator.clipboard.writeText(token);
        } catch (_) {}
        sharedAiNotice(t('keyLeases.grantCopied'), 'success');
        renderKeyLeases();
      },
      'key-lease-dismiss-grant'() {
        keyLeasesState.createdGrant = null;
        keyLeasesState.createdDeliveryStatus = null;
        keyLeasesState.showCreatedToken = false;
        renderKeyLeases();
      },
      async 'key-lease-revoke'({ dataset }) {
        keyLeasesState.busy = t('keyLeases.busyRevoking');
        renderKeyLeases();
        try {
          await api('/key-leases/' + encodeURIComponent(dataset.leaseId) + '/revoke', { method: 'POST', body: '{}' });
          await refreshKeyLeases();
          sharedAiNotice(t('keyLeases.revoked'), 'success');
          await loadModels();
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-revoke-all'() {
        keyLeasesState.busy = t('keyLeases.busyRevoking');
        renderKeyLeases();
        try {
          await api('/key-leases/revoke-all', { method: 'POST', body: '{}' });
          await refreshKeyLeases();
          sharedAiNotice(t('keyLeases.revokedAll'), 'success');
          await loadModels();
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-top-up'({ dataset }) {
        keyLeasesState.busy = t('keyLeases.busyUpdating');
        renderKeyLeases();
        try {
          await api('/key-leases/' + encodeURIComponent(dataset.leaseId) + '/top-up', {
            method: 'POST',
            body: JSON.stringify({ add_turns: 10 }),
          });
          await refreshKeyLeases();
          sharedAiNotice(t('keyLeases.toppedUp'), 'success');
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-delete'({ dataset }) {
        keyLeasesState.busy = t('keyLeases.busyRemoving');
        renderKeyLeases();
        try {
          await api('/key-leases/' + encodeURIComponent(dataset.leaseId), { method: 'DELETE' });
          await refreshKeyLeases();
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      'key-lease-open-import'() {
        keyLeasesState.importOpen = true;
        keyLeasesState.importToken = '';
        keyLeasesState.importPreview = null;
        keyLeasesState.disclosureAcknowledged = false;
        sharedAiNotice();
        renderKeyLeases();
      },
      'key-lease-cancel-import'() {
        keyLeasesState.importOpen = false;
        keyLeasesState.importToken = '';
        keyLeasesState.importPreview = null;
        keyLeasesState.disclosureAcknowledged = false;
        sharedAiNotice();
        renderKeyLeases();
      },
      async 'key-lease-preview-import'({ dialog }) {
        const token = String(dialog?.querySelector?.('[data-key-lease-import-field="grant_token"]')?.value ?? keyLeasesState.importToken).trim();
        if (!token) return;
        keyLeasesState.importToken = token;
        keyLeasesState.busy = t('keyLeases.busyChecking');
        keyLeasesState.importPreview = null;
        keyLeasesState.disclosureAcknowledged = false;
        sharedAiNotice();
        renderKeyLeases();
        try {
          const res = await api('/key-leases/import', {
            method: 'POST',
            body: JSON.stringify({ grant_token: token }),
          });
          keyLeasesState.importPreview = res?.preview || null;
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      'key-lease-toggle-disclosure'({ checked }) {
        keyLeasesState.disclosureAcknowledged = Boolean(checked);
        renderKeyLeases();
      },
      'key-lease-toggle-pending-disclosure'({ dataset, checked }) {
        const leaseId = dataset?.leaseId;
        if (!leaseId) return;
        keyLeasesState.pendingDisclosureAck = {
          ...keyLeasesState.pendingDisclosureAck,
          [leaseId]: Boolean(checked),
        };
        renderKeyLeases();
      },
      async 'key-lease-confirm-pending'({ dataset }) {
        const leaseId = dataset?.leaseId;
        if (!leaseId || !keyLeasesState.pendingDisclosureAck?.[leaseId]) return;
        keyLeasesState.busy = t('keyLeases.busyAccepting');
        renderKeyLeases();
        try {
          await api('/key-leases/borrowed/' + encodeURIComponent(leaseId) + '/confirm', {
            method: 'POST',
            body: JSON.stringify({ disclosure_acknowledged: true }),
          });
          delete keyLeasesState.pendingDisclosureAck[leaseId];
          await refreshKeyLeases();
          await loadModels();
          sharedAiNotice(t('keyLeases.acceptedNotice'), 'success');
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-accept'() {
        if (!keyLeasesState.disclosureAcknowledged || !keyLeasesState.importToken) return;
        keyLeasesState.busy = t('keyLeases.busyAccepting');
        renderKeyLeases();
        try {
          await api('/key-leases/accept', {
            method: 'POST',
            body: JSON.stringify({
              grant_token: keyLeasesState.importToken,
              disclosure_acknowledged: true,
            }),
          });
          keyLeasesState.importOpen = false;
          keyLeasesState.importToken = '';
          keyLeasesState.importPreview = null;
          keyLeasesState.disclosureAcknowledged = false;
          await refreshKeyLeases();
          await loadModels();
          sharedAiNotice(t('keyLeases.acceptedNotice'), 'success');
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-sync-received'() {
        keyLeasesState.busy = t('keyLeases.busyChecking');
        renderKeyLeases();
        try {
          const res = await api('/key-leases/sync-received', { method: 'POST', body: '{}' });
          const count = Array.isArray(res?.offers) ? res.offers.length : 0;
          sharedAiNotice(t('keyLeases.offersChecked', { count: String(count) }), 'info');
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
      async 'key-lease-delete-borrowed'({ dataset }) {
        keyLeasesState.busy = t('keyLeases.busyRemoving');
        renderKeyLeases();
        try {
          await api('/key-leases/borrowed/' + encodeURIComponent(dataset.leaseId), { method: 'DELETE' });
          await refreshKeyLeases();
          await loadModels();
        } catch (error) {
          sharedAiNotice(error.message, 'error');
        } finally {
          keyLeasesState.busy = null;
          renderKeyLeases();
        }
      },
    },
    async open() {
      keyLeasesState.busy = null;
      sharedAiNotice();
      await refreshKeyLeases();
    },
  };

  // Issue #2352 (REQ-PAP-280 / DET-PAP-275): per-identity default style for new
  // documents in Settings -> Current identity -> Default style.
  let activeDefaultStyleState = { fingerprint: null, defaultStyle: '', explicit: false, styles: [], loading: false };
  let activeDefaultStyleSeq = 0;
  let defaultStyleFeedback = null;

  async function loadActiveIdentityDefaultStyle(fingerprint) {
    if (!fingerprint) return;
    const sameIdentity = activeDefaultStyleState.fingerprint === fingerprint;
    activeDefaultStyleState = {
      fingerprint,
      defaultStyle: sameIdentity ? activeDefaultStyleState.defaultStyle : '',
      explicit: sameIdentity ? activeDefaultStyleState.explicit : false,
      styles: sameIdentity ? activeDefaultStyleState.styles : [],
      loading: true,
    };
    const seq = ++activeDefaultStyleSeq;
    try {
      const data = await api('/identities/' + encodeURIComponent(fingerprint) + '/default-style');
      if (activeDefaultStyleSeq !== seq || !isActiveIdentityFingerprint(fingerprint)) return;
      activeDefaultStyleState = {
        fingerprint,
        defaultStyle: data?.default_style || '',
        explicit: Boolean(data?.explicit),
        styles: Array.isArray(data?.styles) ? data.styles : [],
        loading: false,
      };
      defaultStyleFeedback = null;
      settingsPages.rerender('default-style');
    } catch (error) {
      if (activeDefaultStyleSeq !== seq || !isActiveIdentityFingerprint(fingerprint)) return;
      activeDefaultStyleState = {
        ...activeDefaultStyleState,
        fingerprint,
        loading: false,
      };
      defaultStyleFeedback = { text: error.message || String(error), kind: 'error' };
      settingsPages.rerender('default-style');
    }
  }

  settingsPages.owners['default-style'] = {
    model: () => {
      const fingerprint = activeIdentityFingerprint();
      const matched = fingerprint && activeDefaultStyleState.fingerprint === fingerprint
        ? activeDefaultStyleState
        : { defaultStyle: '', styles: [], loading: Boolean(fingerprint) };
      return {
        defaultStyle: matched.defaultStyle || '',
        defaultStyles: Array.isArray(matched.styles) ? matched.styles : [],
        defaultStyleLoading: Boolean(matched.loading),
        feedback: defaultStyleFeedback,
      };
    },
    actions: {
      async 'set-default-style'({ value, control }) {
        const fingerprint = activeIdentityFingerprint();
        if (!fingerprint || !value) return;
        const seq = ++activeDefaultStyleSeq;
        if (control) {
          control.disabled = true;
          control._cselect?.refresh?.();
        }
        try {
          const data = await api('/identities/' + encodeURIComponent(fingerprint) + '/default-style', {
            method: 'PUT',
            body: JSON.stringify({ style: value }),
          });
          if (activeDefaultStyleSeq === seq && isActiveIdentityFingerprint(fingerprint)) {
            activeDefaultStyleState = {
              fingerprint,
              defaultStyle: data?.default_style || value,
              explicit: Boolean(data?.explicit),
              styles: Array.isArray(data?.styles) ? data.styles : [],
              loading: false,
            };
          }
          defaultStyleFeedback = null;
          settingsPages.rerender('default-style');
          if (isActiveIdentityFingerprint(fingerprint)
            && typeof updateHeader === 'function'
            && typeof designSelectOptions === 'function') {
            const retained = typeof currentDesignSelection === 'function' ? currentDesignSelection() : null;
            const catalogue = await api('/designs');
            if (isActiveIdentityFingerprint(fingerprint)) {
              updateHeader({ designSelect: { options: designSelectOptions(catalogue, retained) } });
            }
          }
        } catch (error) {
          defaultStyleFeedback = { text: error.message || String(error), kind: 'error' };
          settingsPages.rerender('default-style');
        }
      },
    },
    async open() {
      defaultStyleFeedback = null;
      let fingerprint = activeIdentityFingerprint();
      if (!fingerprint) {
        try { await refreshIdentities(); } catch (error) { defaultStyleFeedback = { text: error.message || String(error), kind: 'error' }; }
        fingerprint = activeIdentityFingerprint();
      }
      if (!fingerprint) {
        activeDefaultStyleState = { fingerprint: null, defaultStyle: '', explicit: false, styles: [], loading: false };
        return;
      }
      await loadActiveIdentityDefaultStyle(fingerprint);
    },
    close() {
      defaultStyleFeedback = null;
    },
  };

  async function saveProviderCredential({ dataset, value, control }) {
    const secret = String(value || '').trim();
    if (!secret) return;
    Signal.button.configure(control, { disabled: true });
    try {
      const request = { value: secret };
      await api('/provider-keys/' + encodeURIComponent(dataset.providerKey), { method: 'POST', body: JSON.stringify(request) });
      editingProviderKey = null;
      providerKeys = await api('/provider-keys');
      providerNotice(t('providerKeys.saved'), 'success');
      renderProviderKeys();
      await loadModels();
    } catch (error) {
      providerNotice(error.message, 'error');
      renderProviderKeys();
    }
  }

  headerHooks.providerKeys = () => headerHooks.settingsPage('api');

  // REQ-PAP-070…072 / DET-PAP-042: the browser receives the public
  // fingerprint and deliberate encrypted export only, never the signing seed.
  // REQ-PAP-158 / DET-PAP-142: the identity manager is a panel of the People
  // dialog, so the dialog it lives in is the People dialog.
  // CONFORMANCE: REQ-PAP-229 / UT-PAP-439 — People is the shared Version 4
  // composition over authenticated identities and relationship projections.
  // COUNTEREXAMPLE: a static body, raw Tabs, or feature-built peer tile survives.
  let peopleDialog = el('people-dialog');
  const identityDialog = peopleDialog;
  // REQ-PAP-395 / DET-PAP-395 (issue #1481): People is a workspace. `var`, so
  // the shell's rail can read it before this fragment has run.
  var peopleVisible = false;
  var peopleLoading = false;
  let peopleOpenGeneration = 0;
  const peopleHost = el('people-workspace');
  let peopleView = 'list';
  let chatDrawerBeforePeople = false;
  // REQ-PAP-396 / DET-PAP-396: Identity settings and New identity are Dialogs.
  let identitySettingsDialog = el('identity-settings-dialog');
  let identitySettingsFingerprint = null;
  let identitySettingsRerenderPending = false;
  function identitySettingsEditingName() {
    return Boolean(identitySettingsDialog?.open && identitySettingsDialog.querySelector('.inline-name-edit'));
  }
  let identityNewDialog = el('identity-new-dialog');
  let identityProfiles = [];
  // Issue #899: what each live identity's documents count and occupy, measured
  // by the server from package metadata. Absent or pending is never shown as 0.
  const identityDocumentFootprints = new Map();
  let identityFootprintGeneration = 0;
  // Issue #2246 (REQ-PAP-395 / DET-PAP-395): cached people projections for
  // non-active live identities, refreshed per identity list generation.
  const identityPeopleCache = new Map();
  let identityPeopleGeneration = 0;
  let identityPeopleRequestSeq = 0;
  let retiredIdentityProfiles = [];
  let selectedIdentityFingerprint = null;
  let peopleCreatingIdentity = false;
  let peopleNewIdentityName = '';
  let peopleFilter = '';
  let peopleNeedsSetupOnly = false;
  let peopleAddingPerson = false;
  let selectedPersonIdentity = null;
  let peopleHistoryLimit = 20;
  let peopleRouteTransition = null;
  let peopleHowConnecting = localStorage.getItem('papyrus.howConnectingSeen') !== '1';
  let peopleFeedback = null;
  let peopleRecoveryCode = '';
  let peopleRecoveryFingerprint = '';
  let peopleProjection = {
    people: [], requests: [], invitations: [], blocked: [], connections: new Map(),
  };

  function identityMessage(message = '', kind = 'info') {
    peopleFeedback = message ? { text: message, kind } : null;
    if (peopleVisible && !peopleLoading) renderPeopleDialog();
    else if (identitySettingsDialog?.open) renderIdentitySettings();
  }

  function identityDisplayName(profile) {
    return profile.display_name || profile.name || t('identity.unnamed');
  }

  function downloadIdentityBackup(result) {
    const blob = new Blob([result.backup], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = 'papyrus-identity-' + result.fingerprint.slice(0, 12) + '.recovery.json';
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
    peopleRecoveryCode = result.recovery_code;
    peopleRecoveryFingerprint = result.fingerprint;
  }

  // REQ-PAP-395 / DET-PAP-395: entering hides the conversation beside People
  // and the workspaces underneath; leaving restores them untouched. The chat
  // drawer hides while People shows and returns as it was on leaving.
  function showPeopleWorkspace(visible) {
    if (visible && !peopleVisible) chatDrawerBeforePeople = document.body.classList.contains('chat-open');
    peopleVisible = visible;
    if (peopleHost) peopleHost.hidden = !visible;
    document.body.classList.toggle('people-workspace-open', visible);
    if (visible) setDrawers(false, false);
    else if (chatDrawerBeforePeople) { chatDrawerBeforePeople = false; setDrawers(false, true); }
    renderHeader();
  }
  function leavePeople() {
    peopleOpenGeneration += 1;
    peopleLoading = false;
    if (!peopleVisible) return;
    if (identitySettingsDialog?.open) identitySettingsDialog.close();
    if (identityNewDialog?.open) identityNewDialog.close();
    showPeopleWorkspace(false);
  }
  async function openPeopleDialog(focusIdentity = null) {
    peopleFeedback = null;
    if (focusIdentity) selectedIdentityFingerprint = focusIdentity;
    // People, Settings and Sharing are never visible together.
    if (typeof sharingVisible !== 'undefined' && sharingVisible) headerHooks.leaveSharing?.();
    // Issue #1731 (REQ-PAP-418): nor the Store.
    if (typeof storeVisible !== 'undefined' && storeVisible) headerHooks.leaveStore?.();
    if (typeof settingsVisible !== 'undefined' && settingsVisible) {
      await headerHooks.leaveSettings?.();
      if (settingsVisible) return;
    }
    const openGeneration = ++peopleOpenGeneration;
    peopleLoading = true;
    renderPeopleDialog();
    if (!peopleVisible) showPeopleWorkspace(true);
    try {
      const results = await Promise.allSettled([refreshIdentities(), refreshPeers(), refreshKeyLeases()]);
      if (openGeneration !== peopleOpenGeneration || !peopleVisible) return;
      const failure = results.find(result => result.status === 'rejected');
      if (failure) {
        peopleFeedback = { text: failure.reason?.message || String(failure.reason), kind: 'error' };
      } else if (selectedIdentityFingerprint && !isActiveIdentityFingerprint(selectedIdentityFingerprint)
        && identityProfiles.some(profile => profile.fingerprint === selectedIdentityFingerprint)) {
        await loadIdentityPeople(selectedIdentityFingerprint, { force: true });
      }
    } catch (error) {
      if (openGeneration !== peopleOpenGeneration) return;
      peopleFeedback = { text: error.message, kind: 'error' };
    } finally {
      if (openGeneration === peopleOpenGeneration) {
        peopleLoading = false;
        if (peopleVisible) renderPeopleDialog();
      }
    }
  }
  headerHooks.people = () => openPeopleDialog();
  headerHooks.leavePeople = () => leavePeople();
  let identityRetireDialog = el('identity-retire-dialog');
  let identityRetireBackupFile = null;
  let identityRetireBackupCode = '';
  let identityRetireConfirmation = '';
  let identityRetireLoss = '';
  let identityRetireFeedback = null;
  let identityRetireBusy = false;
  let identityRetireView = {};
  let identityRetireRequest = null;
  let identityRetireTarget = null;
  let identityRetireDigest = null;
  let identityRetireOrigin = null;
  function identityRetireMessage(message = '', kind = 'info') {
    identityRetireFeedback = message ? { text: message, kind } : null;
    renderIdentityRetire(Boolean(identityRetireDialog.open));
  }
  function renderIdentityRetire(reopen = false) {
    const previous = identityRetireDialog;
    const profile = identityRetireTarget;
    let dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'identity-retire-dialog',
      state: 'Review retirement',
      mode: 'application',
      model: {
        className: 'dialog--medium',
        titlebarId: 'identity-retire-titlebar',
        titleId: 'identity-retire-title',
        closeLabel: t('action.close'),
        title: profile ? t('identity.retireTarget', { name: identityDisplayName(profile) }) : t('identity.retireAction'),
        fingerprint: profile?.fingerprint || '—',
        confirmLabel: `${t('identity.deleteTypePrefix')} UNDERSTOOD ${t('identity.retireTypeSuffix')}`,
        lossLabel: `${t('identity.retireLossPrefix')} LOSE CONTINUITY ${t('identity.retireLossSuffix')}`,
        backupStatus: identityRetireDigest ? t('identity.retireVerified') : t('identity.restoreFileLabel'),
        backupVerified: Boolean(identityRetireDigest),
        backupSelected: Boolean(identityRetireBackupFile),
        backupCode: identityRetireBackupCode,
        confirmation: identityRetireConfirmation,
        loss: identityRetireLoss,
        feedback: identityRetireFeedback,
        busy: identityRetireBusy,
        fieldIds: {
          confirm: 'identity-retire-confirm',
          backupFile: 'identity-retire-backup-file',
          backupCode: 'identity-retire-backup-code',
          backupStatus: 'identity-retire-backup-status',
          recoveryCard: 'identity-retire-recovery-card',
          loss: 'identity-retire-loss',
        },
        copy: {
          eyebrow: t('identity.retireSummary'),
          warningTitle: t('identity.retireAction'),
          warning: t('identity.retireWarning'),
          fingerprint: t('identity.fingerprintTooltip'),
          recoveryTitle: t('identity.retireEvidence'),
          recoverySupporting: t('identity.restoreExplainer'),
          noBackup: t('identity.restoreFileLabel'),
          verified: t('identity.retireVerified'),
          recoveryCode: t('identity.restoreCodeLabel'),
          chooseBackup: t('identity.restoreFileLabel'),
          checkBackup: t('identity.retireVerifyAction'),
          lossTitle: t('identity.retireLossPrefix'),
          lossSupporting: t('identity.retireLossSuffix'),
          retire: t('identity.retireAction'),
        },
      },
      actions: {
        confirmation: ({ value }) => { identityRetireConfirmation = value || ''; },
        loss: ({ value }) => { identityRetireLoss = value || ''; },
        'backup-code': ({ value }) => { identityRetireBackupCode = value || ''; },
        'backup-file': ({ files }) => {
          identityRetireBackupFile = files?.[0] || null;
          identityRetireDigest = null;
          renderIdentityRetire(Boolean(identityRetireDialog.open));
        },
        'check-backup': verifyIdentityRetireBackup,
        retire: retireIdentityTarget,
        close: () => {
          identityRetireView = {};
          const origin = identityRetireOrigin;
          identityRetireOrigin = null;
          if (origin?.isConnected) origin.focus();
        },
      },
    });
    identityRetireDialog = dialog;
    if (reopen && !identityRetireDialog.open) identityRetireDialog.showModal();
  }
  function openIdentityRetire(profile, origin) {
    identityRetireView = {};
    identityRetireTarget = profile;
    identityRetireDigest = null;
    identityRetireBackupFile = null;
    identityRetireBackupCode = '';
    identityRetireConfirmation = '';
    identityRetireLoss = '';
    identityRetireFeedback = null;
    identityRetireOrigin = origin;
    renderIdentityRetire(true);
  }
  async function verifyIdentityRetireBackup() {
    try {
      if (!identityRetireTarget) return;
      const file = identityRetireBackupFile;
      if (!file) { identityRetireMessage(t('identity.restoreNeedsFile'), 'error'); return; }
      const result = await api(
        '/identities/' + encodeURIComponent(identityRetireTarget.fingerprint) + '/backup/verify',
        { method: 'POST', body: JSON.stringify({
          backup: await file.text(), recovery_code: identityRetireBackupCode.trim(),
        }) },
      );
      identityRetireDigest = result.digest;
      identityRetireMessage(t('identity.retireVerified'), 'success');
    } catch (error) { identityRetireMessage(error.message, 'error'); }
  }
  // REQ-PAP-173 / DET-PAP-158: an outstanding request owns its captured
  // target and view, while a dismissed or newer view keeps its own fields.
  function settleIdentityRetire(operation) {
    const ownsView = identityRetireRequest === operation
      && identityRetireView === operation.view
      && identityRetireTarget?.fingerprint === operation.fingerprint
      && Boolean(identityRetireDialog.open);
    if (identityRetireRequest === operation) {
      identityRetireRequest = null;
      identityRetireBusy = false;
    }
    return ownsView;
  }
  async function retireIdentityTarget() {
    if (identityRetireRequest || !identityRetireTarget || identityRetireConfirmation !== 'UNDERSTOOD'
      || (!identityRetireDigest && identityRetireLoss !== 'LOSE CONTINUITY')) return;
    const request = { confirmation: identityRetireConfirmation };
    if (identityRetireDigest) request.verified_backup_digest = identityRetireDigest;
    else request.acknowledgement = identityRetireLoss;
    const operation = { fingerprint: identityRetireTarget.fingerprint, view: identityRetireView };
    // Reserve synchronously, including a semantic submit reentered by render.
    identityRetireRequest = operation;
    identityRetireBusy = true;
    renderIdentityRetire(true);
    try {
      await api('/identities/' + encodeURIComponent(operation.fingerprint) + '/retire', {
        method: 'POST', body: JSON.stringify(request),
      });
    } catch (error) {
      const ownsView = settleIdentityRetire(operation);
      if (ownsView) identityRetireMessage(error.message, 'error');
      else {
        renderIdentityRetire(Boolean(identityRetireDialog.open));
        identityMessage(error.message, 'error');
      }
      return;
    }
    // HTTP success committed the decision. Refresh is a separate operation:
    // it cannot retain busy, retry the retirement or close a later decision.
    const ownsView = settleIdentityRetire(operation);
    if (ownsView) {
      identityRetireTarget = null;
      identityRetireOrigin = null;
      identityRetireDialog.close();
    } else renderIdentityRetire(Boolean(identityRetireDialog.open));
    try {
      await refreshIdentities();
      if (ownsView) identityMessage(t('identity.retired'), 'success');
    } catch (error) {
      identityMessage(error.message, 'error');
    }
  }
  renderIdentityRetire();
  // REQ-PAP-173 / DET-PAP-158: destroying an identity asks for a word rather
  // than a click, and for one the reader can actually read — the shown word and
  // the required word are the same catalog value, so they cannot drift.
  let identityDeleteDialog = el('identity-delete-dialog');
  let identityDeleteTarget = null;
  let identityDeleteOrigin = null;
  let identityDeleteConfirmation = '';
  let identityDeleteFeedback = null;
  let identityDeleteBusy = false;
  function identityDeleteMessage(message = '', kind = 'info') {
    identityDeleteFeedback = message ? { text: message, kind } : null;
    renderIdentityDelete(Boolean(identityDeleteDialog.open));
  }
  function renderIdentityDelete(reopen = false) {
    const previous = identityDeleteDialog;
    const target = identityDeleteTarget;
    let dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'identity-delete-dialog',
      state: 'Confirm deletion',
      mode: 'application',
      model: {
        className: 'dialog--naming',
        titlebarId: 'identity-delete-titlebar',
        titleId: 'identity-delete-title',
        closeLabel: t('action.close'),
        title: t('identity.deleteAction'),
        name: target?.name || t('identity.retiredUnnamed'),
        fingerprint: target?.fingerprint || '—',
        confirmLabel: `${t('identity.deleteTypePrefix')} ${t('identity.deleteWord')} ${t('identity.deleteTypeSuffix')}`,
        deleteWord: t('identity.deleteWord'),
        feedback: identityDeleteFeedback,
        busy: identityDeleteBusy,
        fieldIds: { confirm: 'identity-delete-confirm' },
        copy: {
          eyebrow: t('identity.deleteEyebrow'),
          title: t('identity.deleteAction'),
          cardTitle: t('identity.deleteWarningHead'),
          cardSupporting: t('identity.deleteWarningBody'),
          identity: t('reviewShare.identity'),
          fingerprint: t('identity.fingerprintTooltip'),
          delete: t('identity.deleteAction'),
        },
      },
      actions: {
        confirmation: ({ value }) => { identityDeleteConfirmation = value || ''; },
        delete: deleteIdentityTarget,
        close: () => {
          const origin = identityDeleteOrigin;
          identityDeleteOrigin = null;
          if (origin?.isConnected) origin.focus();
        },
      },
    });
    identityDeleteDialog = dialog;
    if (reopen && !identityDeleteDialog.open) identityDeleteDialog.showModal();
  }
  function openIdentityDelete(fingerprint, name, origin) {
    identityDeleteTarget = { fingerprint, name };
    identityDeleteConfirmation = '';
    identityDeleteFeedback = null;
    identityDeleteOrigin = origin;
    renderIdentityDelete(true);
  }
  async function deleteIdentityTarget() {
    if (!identityDeleteTarget || identityDeleteConfirmation.trim() !== t('identity.deleteWord')) return;
    const { fingerprint, name } = identityDeleteTarget;
    identityDeleteBusy = true;
    renderIdentityDelete(true);
    try {
      // The reader typed their own language's word; the route takes the one
      // stable token, so the server validates without knowing nine of them.
      await api('/identities/' + encodeURIComponent(fingerprint) + '/retired', { method: 'DELETE' });
      const workspaceKey = DocumentWorkspace.storageKey(fingerprint);
      if (workspaceKey) preferences.set(workspaceKey, null);
      identityDeleteTarget = null;
      identityDeleteOrigin = null;
      identityDeleteDialog.close();
      identityMessage(t('identity.deleted', { name }), 'success');
      await refreshIdentities();
    } catch (error) {
      identityDeleteMessage(error.message, 'error');
      identityDeleteBusy = false;
      renderIdentityDelete(true);
    }
  }
  renderIdentityDelete();

  function peopleCopy() {
    return {
      eyebrow: t('people.eyebrow'), title: t('people.title'), active: t('identity.active'),
      identities: t('identity.identitiesTitle'), keepReceiving: t('identity.receptionLabel'),
      keepReceivingSupporting: t('identity.receptionActiveHint'), useIdentity: t('identity.switchAction'),
      fingerprint: t('identity.fingerprintTooltip'), documents: t('list.documents'), storage: t('people.storage'), people: t('people.eyebrow'),
      addPerson: t('people.addPerson'), addPersonSupporting: t('people.addPersonSupporting'),
      addPersonAction: t('people.addPersonAction'), createInvitation: t('people.createInvitation'),
      useInvitation: t('people.useInvitation'), rememberAuthor: t('people.rememberAuthor'),
      connectTitle: t('people.connectTitle'), connectSupporting: t('people.connectSupporting'),
      howConnecting: t('people.howConnecting'), howConnectingCaption: t('people.howConnectingCaption'),
      howStep1Title: t('people.howStep1Title'), howStep1Body: t('people.howStep1Body'),
      howStep2Title: t('people.howStep2Title'), howStep2Body: t('people.howStep2Body'),
      howStep3Title: t('people.howStep3Title'), howStep3Body: t('people.howStep3Body'),
      howStayInControl: t('people.howStayInControl'), howStayInControlBody: t('people.howStayInControlBody'),
      continueToPeople: t('people.continueToPeople'), yourPeople: t('people.yourPeople'),
      yourPeopleSupporting: t('people.yourPeopleSupporting'), thisIdentity: t('people.thisIdentity'),
      // Issue #1481: sentences with a {name} place (incomingSupporting,
      // outgoingSupporting, receiveAccessible, sendAccessible, blockTitle,
      // blockAction) come from dialogs.people-dialog.*, whose resolver keeps the
      // place for the composition to fill; translating them here renders it empty.
      incomingTitle: t('people.incomingTitle'),
      outgoingTitle: t('people.outgoingTitle'),
      receive: t('people.receive'), send: t('people.send'), changeThis: t('people.changeThis'),
      details: t('people.details'), waiting: t('people.waiting'),
      waitingForThem: t('people.waitingForThem'), waitingForThemSupporting: t('people.waitingForThemSupporting'),
      takeBackInvitation: t('people.takeBackInvitation'),
      rememberingIsNotConnecting: t('people.rememberingIsNotConnecting'),
      rememberingIsNotConnectingBody: t('people.rememberingIsNotConnectingBody'),
      connected: t('people.connected'), remembered: t('people.remembered'),
      partlyConnected: t('people.partlyConnected'),
      connectedDetail: t('people.connectedDetail'), rememberedDetail: t('people.rememberedDetail'),
      partlyConnectedDetail: t('people.partlyConnectedDetail'),
      finishSetup: t('people.finishSetup'),
      finishSetupSend: t('people.finishSetupSend'),
      finishSetupReceive: t('people.finishSetupReceive'),
      useTheirInvitation: t('people.useTheirInvitation'),
      requestPermission: t('people.requestPermission'),
      received: t('people.received'), sharedWith: t('people.sharedWith'), sent: t('people.sent'),
      untitled: t('docactions.untitled'),
      signingFingerprint: t('people.signingFingerprint'),
      connectedSince: t('people.connectedSince'), lastExchange: t('people.lastExchange'),
      noSharedDocuments: t('people.noSharedDocuments'),
      noSharedDocumentsSupporting: t('people.sharedBetweenEmpty'),
      moreSharedDocuments: t('people.moreSharedDocuments'),
      noPeopleMatch: t('people.noPeopleMatch'),
      noPeopleMatchSupporting: t('people.noPeopleMatchSupporting'),
      savingName: t('inlineName.saving'), editName: t('inlineName.edit'), saveName: t('inlineName.save'),
      cancelEditing: t('inlineName.cancel'),
      emptyError: t('inlineName.errorEmpty'), tooLongError: t('inlineName.errorTooLong'),
      blockSupporting: t('people.blockSupporting'),
      backup: t('identity.backupIdentity'), backupAction: t('identity.backupRowAction'), retire: t('identity.retireAction'),
      retireSupporting: t('identity.retireSupporting'),
      deleteIdentity: t('identity.deleteAction'), newIdentity: t('identity.createAction'),
      identityName: t('identity.createNameLabel'), identityNameSupporting: t('identity.nameCaption'),
      createIdentity: t('identity.createAction'), connectionDetails: t('people.connectionDetails'),
      requestPermission: t('people.requestPermission'), block: t('peer.block'), unblock: t('peer.unblock'),
      removePerson: t('people.removePerson'), filter: t('share.filterPeople'),
      needsSetupOnly: t('share.needsSetup'),
      acceptRequests: t('identity.acceptRequestsLabel'), waiting: t('connect.sectionWaiting'),
      sentInvitations: t('connect.sectionInvitations'), blocked: t('connect.tabBlocked'),
      invitation: t('connect.invitationRow'), invitationOpen: t('connect.invitationOpen'),
      invitationUsed: t('connect.invitationUsed'), invitationWithdrawn: t('connect.invitationWithdrawn'),
      invitationExpired: t('connect.invitationExpired'), withdraw: t('connect.withdraw'),
      approve: t('connect.approve'), decline: t('connect.decline'), noNote: t('connect.noNote'),
      sharedDocuments: t('people.sharedBetween'),
      recoveryHead: t('identity.recoveryHead'), recoveryBody: t('identity.recoveryBody'),
      recoveryCode: t('identity.restoreCodeLabel'),
      editableHint: t('inlineName.editableHint'),
    };
  }

  function formatStorage(bytes) {
    const units = [['byte', 1], ['kilobyte', 1e3], ['megabyte', 1e6], ['gigabyte', 1e9], ['terabyte', 1e12]];
    const [unit, size] = units.reduce((chosen, candidate) => (bytes >= candidate[1] ? candidate : chosen), units[0]);
    try {
      return new Intl.NumberFormat(localeStore.get(), { style: 'unit', unit, unitDisplay: 'short', maximumFractionDigits: unit === 'byte' ? 0 : 1 }).format(bytes / size);
    } catch (_) {
      return String(bytes);
    }
  }

  // A fresh identity list measures again; the last known values stay on
  // screen until the new ones arrive, so a refresh never flickers to zero.
  function measureIdentityDocuments(fingerprint) {
    const generation = identityFootprintGeneration;
    const known = identityDocumentFootprints.get(fingerprint);
    if (known && known.generation === generation) return;
    identityDocumentFootprints.set(fingerprint, { ...(known?.state === 'ready' ? known : { state: 'pending' }), generation });
    api('/identities/' + encodeURIComponent(fingerprint) + '/documents')
      .then(footprint => {
        const valid = Number.isInteger(footprint?.documents) && footprint.documents >= 0
          && Number.isInteger(footprint?.bytes) && footprint.bytes >= 0;
        return valid ? { state: 'ready', documents: footprint.documents, bytes: footprint.bytes } : { state: 'failed' };
      }, () => ({ state: 'failed' }))
      .then(result => {
        if (identityDocumentFootprints.get(fingerprint)?.generation !== generation) return; // superseded
        identityDocumentFootprints.set(fingerprint, { ...result, generation });
        if (peopleVisible) renderPeopleDialog();
      });
  }

  function identityDocumentFacts(profile) {
    if (profile.lifecycle === 'retired') return { documentsText: t('people.countUnavailable'), storageText: null };
    measureIdentityDocuments(profile.fingerprint);
    const footprint = identityDocumentFootprints.get(profile.fingerprint);
    if (footprint?.state === 'ready') return { documentsText: String(footprint.documents), storageText: formatStorage(footprint.bytes) };
    const text = footprint?.state === 'failed' ? t('people.countUnavailable') : t('people.counting');
    return { documentsText: text, storageText: text };
  }

  function activeIdentityFingerprint() {
    return identityProfiles.find(profile => profile.active)?.fingerprint || null;
  }

  function isActiveIdentityFingerprint(fingerprint) {
    return Boolean(fingerprint && fingerprint === activeIdentityFingerprint());
  }

  function peopleSignature(people) {
    return JSON.stringify((people || []).map(person => [
      person.identity,
      person.name,
      person.relationship,
      person.receive,
      person.send,
      person.sharedDocuments?.length || 0,
      person.lastExchangeAt || '',
    ]));
  }

  function shownPeopleFor(fingerprint = selectedIdentityFingerprint) {
    const profile = selectedIdentityProfile(fingerprint);
    if (!profile || profile.lifecycle === 'retired') return [];
    if (profile.active) return peopleProjection.people;
    return identityPeopleCache.get(fingerprint)?.people || [];
  }

  async function loadIdentityPeople(fingerprint, { force = false } = {}) {
    const profile = identityProfiles.find(item => item.fingerprint === fingerprint);
    if (!profile) return [];
    if (profile.active) return peopleProjection.people;
    const generation = identityPeopleGeneration;
    const known = identityPeopleCache.get(fingerprint);
    if (!force && known && known.generation === generation) {
      return known.people || [];
    }
    const requestId = ++identityPeopleRequestSeq;
    const priorPeople = known?.people || [];
    const priorSignature = known?.signature ?? '';
    identityPeopleCache.set(fingerprint, {
      generation,
      requestId,
      state: 'pending',
      people: priorPeople,
      signature: priorSignature,
    });
    try {
      const data = await api('/identities/' + encodeURIComponent(fingerprint) + '/people');
      const currentEntry = identityPeopleCache.get(fingerprint);
      if (!currentEntry || currentEntry.requestId !== requestId) return currentEntry?.people || priorPeople;
      const people = projectPeopleRows({
        peers: data?.peers || [],
        connections: data?.connections || [],
        inboxGroups: data?.inbox_grouped || [],
        sharedPeers: data?.shares?.peers || [],
      });
      const signature = peopleSignature(people);
      identityPeopleCache.set(fingerprint, {
        generation,
        requestId,
        state: 'ready',
        people,
        signature,
      });
      if (peopleVisible && selectedIdentityFingerprint === fingerprint
        && !peopleDialog?.querySelector('.inline-name-edit')
        && (known?.state !== 'ready' || signature !== priorSignature)) {
        renderPeopleDialog();
      }
      return people;
    } catch (error) {
      const currentEntry = identityPeopleCache.get(fingerprint);
      if (currentEntry && currentEntry.requestId === requestId) {
        identityPeopleCache.set(fingerprint, { ...currentEntry, state: 'failed' });
        if (peopleVisible && selectedIdentityFingerprint === fingerprint) {
          identityMessage(error.message, 'error');
        }
      }
      return priorPeople;
    }
  }

  async function refreshShownPeople(fingerprint = selectedIdentityFingerprint) {
    if (!fingerprint || isActiveIdentityFingerprint(fingerprint)) {
      await refreshPeers();
      if (peopleVisible) renderPeopleDialog();
      return;
    }
    await loadIdentityPeople(fingerprint, { force: true });
    if (peopleVisible) renderPeopleDialog();
  }

  function identityModel(profile) {
    const view = identityPresentation(profile);
    const facts = identityDocumentFacts(profile);
    let people = [];
    if (view.state === 'active') {
      people = (peopleProjection.people || []).map(person => ({
        ...person,
        lentKeyLeases: (keyLeasesState.lent || []).filter(
          loan => loan.status === 'active'
            && String(loan.borrower_fingerprint || '').toLowerCase() === String(person.identity || '').toLowerCase(),
        ),
        lentKeyTotals: (keyLeasesState.perBorrowerTotals || []).find(
          row => String(row.borrower_fingerprint || '').toLowerCase() === String(person.identity || '').toLowerCase(),
        ) || null,
      }));
    } else if (view.state === 'inactive') {
      loadIdentityPeople(profile.fingerprint);
      people = identityPeopleCache.get(profile.fingerprint)?.people || [];
    }
    return {
      fingerprint: profile.fingerprint,
      name: identityDisplayName(profile),
      active: view.state === 'active',
      retired: view.state === 'retired',
      // REQ-PAP-141 / DET-PAP-203: this Switch edits the persisted preference
      // for the next inactive interval. Effective reachability is always true
      // while active and must not overwrite what the control truthfully shows.
      receives: profile.background_reception === true,
      acceptRequests: Boolean(profile.accept_requests),
      documentsText: facts.documentsText,
      storageText: facts.storageText,
      people,
      peopleCount: people.length,
      canBackup: view.canBackup,
      canRetire: view.canRetire,
      canDelete: view.canDelete,
    };
  }

  async function activateIdentity(profile, control) {
    if (typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return false;
    if (speechOwnsActiveDocument()) {
      status(t('workspace.speechLocked'), true);
      return false;
    }
    if (control) control.disabled = true;
    try {
      await api('/identities/' + encodeURIComponent(profile.fingerprint) + '/select', { method: 'POST' });
      window.location.reload();
    } catch (error) {
      if (control) control.disabled = false;
      identityMessage(error.message, 'error');
    }
  }

  async function createPeopleIdentity(control) {
    const name = peopleNewIdentityName.trim();
    if (!name) return;
    if (control) control.disabled = true;
    try {
      const created = await api('/identities', { method: 'POST', body: JSON.stringify({ name }) });
      peopleNewIdentityName = '';
      peopleCreatingIdentity = false;
      selectedIdentityFingerprint = created.fingerprint || null;
      selectedPersonIdentity = null;
      peopleView = 'list';
      if (identityNewDialog?.open) identityNewDialog.close();
      await refreshIdentities();
      identityMessage(t('identity.created'), 'success');
    } catch (error) {
      if (control) control.disabled = false;
      identityMessage(error.message, 'error');
    }
  }

  function selectedIdentityProfile(fingerprint) {
    return [...identityProfiles, ...retiredIdentityProfiles].find(profile => profile.fingerprint === fingerprint);
  }

  function peopleDialogActions() {
    const showIdentity = (fingerprint) => {
      if (!fingerprint || fingerprint === selectedIdentityFingerprint) return;
      selectedIdentityFingerprint = fingerprint;
      selectedPersonIdentity = null;
      peopleView = 'list';
      peopleHistoryLimit = 20;
      peopleRouteTransition = null;
      renderPeopleDialog();
      if (!isActiveIdentityFingerprint(fingerprint)
        && identityProfiles.some(profile => profile.fingerprint === fingerprint)) {
        loadIdentityPeople(fingerprint, { force: true });
      }
    };
    const scopedPath = (targetFingerprint, activePath, scopedSuffix) => (
      !targetFingerprint || isActiveIdentityFingerprint(targetFingerprint)
        ? activePath
        : '/identities/' + encodeURIComponent(targetFingerprint) + scopedSuffix
    );
    return {
      // REQ-PAP-395: choosing an identity shows it; only Use switches to it.
      'select-identity'({ dataset }) { showIdentity(dataset.identityFingerprint); },
      'switch-identity'({ value }) { showIdentity(value); },
      'new-identity'() { openIdentityNew(); },
      'identity-settings'({ dataset }) { openIdentitySettings(dataset.identityFingerprint || selectedIdentityFingerprint); },
      async 'rename-person'({ dataset, name }) {
        // REQ-PAP-189 / IT-PAP-114: the public peer route owns the field name
        // `label`; the inline editor's semantic value is deliberately named
        // `name` only inside the generic controller contract.
        const targetFingerprint = selectedIdentityFingerprint;
        await api(
          scopedPath(targetFingerprint, '/peers/' + encodeURIComponent(dataset.personIdentity), '/peers/' + encodeURIComponent(dataset.personIdentity)),
          { method: 'PUT', body: JSON.stringify({ label: name }) },
        );
        await refreshIdentities();
        await refreshShownPeople(targetFingerprint);
      },
      finishRename({ reason }) { if (reason !== 'saved') renderPeopleDialog(); },
      'select-person'({ dataset }) {
        selectedPersonIdentity = dataset.personIdentity || null;
        peopleView = selectedPersonIdentity ? 'person' : 'list';
        peopleHistoryLimit = 20;
        peopleRouteTransition = selectedPersonIdentity ? 'forward' : null;
        renderPeopleDialog();
      },
      'show-more-person-history'() {
        peopleHistoryLimit += 20;
        renderPeopleDialog();
      },
      'back-to-people'() {
        peopleView = 'list';
        peopleHistoryLimit = 20;
        peopleRouteTransition = 'back';
        renderPeopleDialog();
      },
      'toggle-add-person'() { peopleAddingPerson = !peopleAddingPerson; renderPeopleDialog(); },
      'show-how-connecting'() {
        peopleHowConnecting = true;
        renderPeopleDialog();
      },
      'continue-people'() {
        peopleHowConnecting = false;
        localStorage.setItem('papyrus.howConnectingSeen', '1');
        renderPeopleDialog();
      },
      'activate-identity'({ dataset, control }) { const profile = selectedIdentityProfile(dataset.identityFingerprint); if (profile) return activateIdentity(profile, control); },
      'request-permission'({ dataset }) { const person = shownPeopleFor(selectedIdentityFingerprint).find(item => item.identity === dataset.personIdentity); openAskDialog(dataset.personIdentity, person?.name || ''); },
      'create-invitation'({ dataset }) {
        peopleHowConnecting = false;
        localStorage.setItem('papyrus.howConnectingSeen', '1');
        openInviteDialog(dataset.personIdentity);
      },
      'use-invitation'() {
        peopleHowConnecting = false;
        localStorage.setItem('papyrus.howConnectingSeen', '1');
        openRedeemDialog();
      },
      'remember-author'() { chooseRememberAuthorDocument(); },
      'remove-person'({ dataset }) { return forgetPerson(dataset.personIdentity); },
      async 'approve-request'({ dataset, control }) {
        control.disabled = true;
        try {
          await api('/requests/' + encodeURIComponent(dataset.personIdentity) + '/approve', { method: 'POST' });
          await refreshPeers();
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'decline-request'({ dataset, control }) {
        control.disabled = true;
        try {
          await api('/requests/' + encodeURIComponent(dataset.personIdentity) + '/decline', { method: 'POST' });
          await refreshPeers();
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'withdraw-invitation'({ dataset, control }) {
        const targetFingerprint = selectedIdentityFingerprint;
        control.disabled = true;
        try {
          await api(
            scopedPath(targetFingerprint, '/invitations/' + encodeURIComponent(dataset.invitationId), '/invitations/' + encodeURIComponent(dataset.invitationId)),
            { method: 'DELETE' },
          );
          await refreshShownPeople(targetFingerprint);
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'toggle-person-receive'({ checked, dataset, control }) {
        const targetFingerprint = selectedIdentityFingerprint;
        control.disabled = true;
        try {
          await api(
            scopedPath(targetFingerprint, '/connections/' + encodeURIComponent(dataset.personIdentity) + '/reception', '/connections/' + encodeURIComponent(dataset.personIdentity) + '/reception'),
            { method: 'PUT', body: JSON.stringify({ enabled: checked }) },
          );
          await refreshShownPeople(targetFingerprint);
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'toggle-person-send'({ checked, dataset, control }) {
        const targetFingerprint = selectedIdentityFingerprint;
        control.disabled = true;
        try {
          await api(
            scopedPath(targetFingerprint, '/peers/' + encodeURIComponent(dataset.personIdentity), '/peers/' + encodeURIComponent(dataset.personIdentity)),
            { method: 'PUT', body: JSON.stringify({ send_suspended: !checked }) },
          );
          await refreshShownPeople(targetFingerprint);
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      'block-person'({ dataset }) { const person = shownPeopleFor(selectedIdentityFingerprint).find(item => item.identity === dataset.personIdentity); return blockIdentity(dataset.personIdentity, person?.name || '', selectedIdentityFingerprint); },
      'unblock-person'({ dataset }) { const person = shownPeopleFor(selectedIdentityFingerprint).find(item => item.identity === dataset.personIdentity); return unblockIdentity(dataset.personIdentity, person?.name || '', selectedIdentityFingerprint); },
      'lend-key-to-person'({ dataset }) {
        keyLeasesState.pendingPeerFingerprint = dataset.personIdentity;
        keyLeasesState.formOpen = true;
        keyLeasesState.createdGrant = null;
        keyLeasesState.showCreatedToken = false;
        keyLeasesState.form = buildDefaultKeyLeaseForm(dataset.personIdentity);
        leavePeople();
        headerHooks.settingsPage?.('shared-ai');
      },
      async 'revoke-person-key-lease'({ dataset, control }) {
        if (control) control.disabled = true;
        try {
          await api('/key-leases/' + encodeURIComponent(dataset.leaseId) + '/revoke', { method: 'POST', body: '{}' });
          await refreshKeyLeases();
          await loadModels();
          identityMessage(t('keyLeases.revoked'), 'success');
        } catch (error) {
          identityMessage(error.message, 'error');
        }
      },
    };
  }

  // REQ-PAP-395 / DET-PAP-395: People renders into its workspace host; it is
  // shown and hidden by showPeopleWorkspace, never opened as a modal.
  function renderPeopleDialog() {
    const identities = peopleLoading ? [] : [...identityProfiles, ...retiredIdentityProfiles].map(identityModel);
    const shown = identities.find(identity => identity.fingerprint === selectedIdentityFingerprint);
    const peopleWithLeases = (peopleProjection.people || []).map(person => ({
      ...person,
      lentKeyLeases: (keyLeasesState.lent || []).filter(
        loan => loan.status === 'active'
          && String(loan.borrower_fingerprint || '').toLowerCase() === String(person.identity || '').toLowerCase(),
      ),
      lentKeyTotals: (keyLeasesState.perBorrowerTotals || []).find(
        row => String(row.borrower_fingerprint || '').toLowerCase() === String(person.identity || '').toLowerCase(),
      ) || null,
    }));
    const dialog = window.PapyrusDialogControllers.transition(peopleDialog, {
      Signal,
      document,
      id: 'people-dialog',
      state: peopleHowConnecting ? 'How connecting works'
        : peopleLoading ? 'Loading identities'
        : shown?.retired ? 'Retired identity'
        : shown?.active ? 'Active identity' : 'Inactive identity',
      mode: 'application',
      model: {
        presentation: 'workspace',
        loading: peopleLoading,
        identities,
        howConnecting: peopleHowConnecting,
        selectedFingerprint: selectedIdentityFingerprint,
        selectedPersonIdentity,
        peopleView,
        personRouteTransition: peopleRouteTransition,
        personHistoryLimit: peopleHistoryLimit,
        people: peopleWithLeases,
        keyLendingEnabled: true,
        feedback: peopleFeedback,
        copy: {
          ...peopleCopy(),
          lentKeysTitle: t('keyLeases.lentTitle'),
          noLentKeysSupporting: t('keyLeases.personNoLentKeys'),
          revokeKey: t('keyLeases.revoke'),
          lendKeyAction: t('keyLeases.personLendAction'),
          totalTurnsUnit: t('keyLeases.totalTurnsLabel'),
          totalTokensUnit: t('keyLeases.totalTokensLabel'),
        },
      },
      actions: peopleDialogActions(),
    });
    peopleDialog = dialog;
    peopleRouteTransition = null;
    // The identity switcher is the canonical themed Select (DET-PAP-395).
    for (const select of dialog.querySelectorAll('[data-people-switcher] select')) window.PapyrusSelect?.enhanceSelect?.(select, { Signal, document });
    if (identitySettingsDialog?.open) {
      if (identitySettingsEditingName()) identitySettingsRerenderPending = true;
      else renderIdentitySettings();
    }
    return dialog;
  }

  // REQ-PAP-396 / DET-PAP-396: Identity settings for the identity People shows.
  function identitySettingsActions() {
    return {
      async 'rename-identity'({ dataset, name }) {
        await api('/identities/' + encodeURIComponent(dataset.identityFingerprint), { method: 'PUT', body: JSON.stringify({ name }) });
        await Promise.all([refreshIdentities(), refreshPeers()]);
      },
      finishRename({ reason }) {
        const pending = identitySettingsRerenderPending;
        identitySettingsRerenderPending = false;
        if (reason !== 'saved' || pending) renderIdentitySettings();
      },
      async 'toggle-reception'({ checked, dataset, control }) {
        control.disabled = true;
        try {
          await api('/identities/' + encodeURIComponent(dataset.identityFingerprint) + '/reception', { method: 'PUT', body: JSON.stringify({ enabled: checked }) });
          await refreshIdentities();
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'toggle-accept-requests'({ checked, dataset, control }) {
        control.disabled = true;
        try {
          await api('/identities/' + encodeURIComponent(dataset.identityFingerprint) + '/requests', { method: 'PUT', body: JSON.stringify({ enabled: checked }) });
          await refreshIdentities();
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      async 'backup-identity'({ dataset, control }) {
        const profile = selectedIdentityProfile(dataset.identityFingerprint); if (!profile) return;
        control.disabled = true;
        try {
          downloadIdentityBackup(await api('/identities/' + encodeURIComponent(profile.fingerprint) + '/backup', { method: 'POST' }));
          identityMessage(t('identity.backupCreated'), 'success');
        } catch (error) { identityMessage(error.message, 'error'); }
      },
      'retire-identity'({ dataset, control }) { const profile = selectedIdentityProfile(dataset.identityFingerprint); if (profile) openIdentityRetire(profile, control); },
      'delete-identity'({ dataset, control }) { const profile = selectedIdentityProfile(dataset.identityFingerprint); if (profile) openIdentityDelete(profile.fingerprint, identityDisplayName(profile), control); },
      close() { identitySettingsDialog?.close(); },
    };
  }
  function renderIdentitySettings(open = false) {
    identitySettingsRerenderPending = false;
    const profile = selectedIdentityProfile(identitySettingsFingerprint);
    if (!profile) { if (identitySettingsDialog?.open) identitySettingsDialog.close(); return null; }
    const identity = identityModel(profile);
    const dialog = window.PapyrusDialogControllers.transition(identitySettingsDialog, {
      Signal,
      document,
      id: 'identity-settings-dialog',
      state: identity.retired ? 'Retired identity' : identity.active ? 'Identity in use' : 'Identity not in use',
      mode: 'application',
      model: {
        closeLabel: t('action.close'),
        identity,
        recoveryCode: peopleRecoveryFingerprint === identity.fingerprint ? peopleRecoveryCode : '',
        feedback: peopleFeedback,
        copy: { editName: t('inlineName.edit'), saveName: t('inlineName.save'), savingName: t('inlineName.saving'), cancelEditing: t('inlineName.cancel'), emptyError: t('inlineName.errorEmpty'), tooLongError: t('inlineName.errorTooLong') },
      },
      actions: identitySettingsActions(),
    });
    identitySettingsDialog = dialog;
    if (open && !dialog.open) {
      dialog.showModal();
      // The editable name is not the first thing to act on; landing on it shows its hint over the eyebrow.
      dialog.querySelector('.dialog-close')?.focus();
    }
    return dialog;
  }
  function openIdentitySettings(fingerprint) {
    if (!fingerprint || !selectedIdentityProfile(fingerprint)) return;
    identitySettingsFingerprint = fingerprint;
    peopleFeedback = null;
    renderIdentitySettings(true);
  }

  // REQ-PAP-396 / DET-PAP-396: New identity asks only for the name.
  function renderIdentityNew(open = false) {
    const dialog = window.PapyrusDialogControllers.transition(identityNewDialog, {
      Signal,
      document,
      id: 'identity-new-dialog',
      state: peopleNewIdentityName.trim() ? 'Named' : 'Empty name',
      mode: 'application',
      model: { closeLabel: t('action.close'), name: peopleNewIdentityName, feedback: peopleFeedback },
      actions: {
        'new-identity-name'({ value, dialog: current }) {
          peopleNewIdentityName = value;
          const create = current.querySelector('[data-dialog-action="create-identity"]');
          if (create) Signal.button.configure(create, { disabled: !peopleNewIdentityName.trim() });
        },
        'create-identity'({ control }) { return createPeopleIdentity(control); },
        cancel() { identityNewDialog?.close(); },
        close() { identityNewDialog?.close(); },
      },
    });
    identityNewDialog = dialog;
    if (open && !dialog.open) dialog.showModal();
    return dialog;
  }
  function openIdentityNew() {
    peopleNewIdentityName = '';
    peopleFeedback = null;
    renderIdentityNew(true);
    identityNewDialog.querySelector('[data-dialog-action="new-identity-name"]')?.focus();
  }

  async function refreshIdentities() {
    const data = await api('/identities');
    identityProfiles = data.identities || [];
    identityFootprintGeneration += 1; // a fresh list measures afresh
    identityPeopleGeneration += 1;
    const liveFingerprints = new Set(identityProfiles.map(profile => profile.fingerprint));
    for (const key of identityPeopleCache.keys()) {
      if (!liveFingerprints.has(key)) identityPeopleCache.delete(key);
    }
    retiredIdentityProfiles = (data.retired || []).map(profile => ({ ...profile, lifecycle: 'retired', active: false }));
    const active = identityProfiles.find(profile => profile.active);
    if (active?.fingerprint !== activeDefaultStyleState.fingerprint) {
      activeDefaultStyleSeq += 1;
      activeDefaultStyleState = { fingerprint: active?.fingerprint || null, defaultStyle: '', explicit: false, styles: [], loading: false };
      if (active?.fingerprint && settingsPages.isOpen('default-style')) {
        loadActiveIdentityDefaultStyle(active.fingerprint);
      }
    }
    if (!selectedIdentityFingerprint || ![...identityProfiles, ...retiredIdentityProfiles].some(profile => profile.fingerprint === selectedIdentityFingerprint)) {
      selectedIdentityFingerprint = active?.fingerprint || retiredIdentityProfiles[0]?.fingerprint || '__new__';
    }
    if (active) {
      updateHeader({ peopleName: identityDisplayName(active) });
      updateSharingIdentity(identityDisplayName(active), active.fingerprint);
    }
    if (peopleVisible && !peopleLoading) renderPeopleDialog();
    else if (identitySettingsDialog?.open) {
      if (identitySettingsEditingName()) identitySettingsRerenderPending = true;
      else renderIdentitySettings();
    }
    return identityProfiles;
  }
  // CONFORMANCE: REQ-PAP-229 / UT-PAP-434 — signed HTML uses the shared latest
  // Version 3 composition; this feature retains only memory-bound bytes, API
  // sequencing, real verification state, and semantic action callbacks.
  // COUNTEREXAMPLE: a Remember Switch or feature-built verification Card
  // survives, failed bytes can import, or Close persists an author/peer.
  const PROOF_OPEN = '<script type="application/papyrus-ledger+json" data-papyrus-proof>';
  let authorVerificationDialog = el('author-verification-dialog');
  let pendingAuthorArtifact = null;
  let authorVerificationFeedback = null;
  function formatObservedTime(value) {
    if (!value) return '';
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? value : fmtDateTime(date);
  }
  function authorArtifactTitle(file, text) {
    try {
      const title = new DOMParser().parseFromString(text, 'text/html').querySelector('title')?.textContent.trim();
      if (title) return title;
    } catch (_) { /* filename fallback is deterministic */ }
    return String(file?.name || '').replace(/\.html?$/i, '') || t('verify.document');
  }
  function authorVerificationCopy() {
    return {
      eyebrow: t('verify.eyebrow'), checkingTitle: t('verify.checking'),
      failedTitle: t('verify.failedDocumentQuestion', { title: pendingAuthorArtifact?.title || '' }),
      importTitle: t('verify.importDocumentQuestion', { title: pendingAuthorArtifact?.title || '' }),
      checkingFeedback: t('verify.verifyingBytes'), failedFeedback: t('verify.verificationFailed'),
      documentLabel: t('verify.document'), authorLabel: t('verify.author'), signedLabel: t('verify.signed'),
      unknownAuthor: t('verify.unknownAuthor'), checkingCard: t('verify.checkingCard'),
      blockedCard: t('verify.importBlocked'), verifiedAuthor: t('verify.verifiedAuthor'),
      verifiedNewAuthor: t('verify.verifiedNewAuthor'), checkingBadge: t('verify.checkingBadge'),
      unverified: t('verify.unverified'), verified: t('verify.verified'),
      checkingSupporting: t('verify.checkingSupporting'), failedSupporting: t('verify.failedSupporting'),
      verifiedSupporting: t('verify.importNote'), technical: t('verify.technicalVerification'),
      fileLabel: t('verify.file'), rememberSupporting: t('verify.rememberSupporting'),
      checkingCaption: t('verify.checkingSupporting'), failedCaption: t('verify.cannotImport'),
      knownCaption: t('verify.completeChoose'), newCaption: t('verify.newAuthorDetail'),
      import: t('verify.importDocument'), importPeer: t('verify.importRememberAuthor'),
      chooseAnother: t('verify.chooseAnother'), unsupportedIntroduction: t('verify.unsupportedIntroduction'),
    };
  }
  function clearPendingAuthorArtifact() {
    pendingAuthorArtifact = null;
    authorVerificationFeedback = null;
  }
  function supportedPeerIntroduction(result) {
    const peer = result?.peer;
    return peer?.version === 1
      && peer?.protocol === 'papyrus/artifact/1'
      && peer?.endpoint === result.author;
  }
  function authorTechnicalFacts(result) {
    if (!result?.author) return [];
    const facts = [[t('verify.signingKey'), identityFingerprintNode(result.author, { full: true })]];
    if (result.timestamp) facts.push([t('verify.signed'), formatObservedTime(result.timestamp)]);
    if (result.author_known) {
      facts.push(
        [t('verify.firstSeen'), formatObservedTime(result.author_first_seen)],
        [t('verify.lastVerified'), formatObservedTime(result.author_last_seen)],
        [t('verify.documents'), t('author.verifiedCount', { count: Number(result.author_verified_count || 0) })],
        [t('verify.introducedBy'), (result.author_provenance || []).includes('authenticated_p2p') ? t('verify.provenanceP2p') : t('verify.provenanceRemembered')],
      );
    }
    return facts;
  }
  function renderAuthorVerification({ forceOpen = false, busy = false } = {}) {
    const previous = authorVerificationDialog;
    const reopen = forceOpen || Boolean(previous.open);
    const result = pendingAuthorArtifact?.result || {};
    const phase = pendingAuthorArtifact?.phase || 'checking';
    const verified = phase === 'verified';
    const known = verified && result.author_known === true;
    const rememberedName = String(result.author_label || '').trim();
    const authorName = known ? (rememberedName || t('verify.rememberedAuthor'))
      : verified ? t('verify.newAuthor') : phase === 'failed' ? t('verify.unknownAuthor') : t('verify.checkingBadge');
    let dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'author-verification-dialog',
      state: phase === 'failed' || phase === 'unsupported' ? 'Verification failed' : known ? 'Known author' : 'New verified author',
      mode: 'application',
      model: {
        className: 'dialog--wide', titleId: 'author-verification-title', closeLabel: t('action.close'),
        phase, known, peerAvailable: verified && !known, busy,
        fileName: pendingAuthorArtifact?.file?.name || '', documentTitle: pendingAuthorArtifact?.title || '',
        authorName, author: result.author || '', signed: formatObservedTime(result.timestamp),
        technicalFacts: authorTechnicalFacts(result), feedback: authorVerificationFeedback,
        error: result.detail || t('verify.verificationFailed'), copy: authorVerificationCopy(),
      },
      actions: {
        'choose-another'({ dialog: currentDialog }) { currentDialog.close(); status(t('verify.dropAnother')); },
        import() { return importVerifiedArtifact(false); },
        'import-peer'() { return importVerifiedArtifact(true); },
        close: clearPendingAuthorArtifact,
      },
    });
    authorVerificationDialog = dialog;
    if (reopen && !authorVerificationDialog.open) authorVerificationDialog.showModal();
    return dialog;
  }
  async function importVerifiedArtifact(persist) {
    if (!pendingAuthorArtifact) return;
    const artifact = pendingAuthorArtifact;
    const rememberAuthor = persist && supportedPeerIntroduction(artifact.result);
    const label = String(artifact.result?.author_label || '').trim() || t('verify.newAuthor');
    if (persist && !rememberAuthor) return;
    authorVerificationFeedback = persist
      ? { text: t('verify.savingPeer'), kind: 'live' }
      : null;
    renderAuthorVerification({ busy: true });
    try {
      if (persist) await apiRaw('/authors/remember?label=' + encodeURIComponent(label), artifact.text);
      const imported = await apiRaw('/documents/import-received', artifact.text);
      if (rememberAuthor) await refreshPeers();
      authorVerificationDialog.close();
      await refreshList();
      await openDoc(imported.id);
    } catch (error) {
      authorVerificationFeedback = { text: error.message, kind: 'error' };
      renderAuthorVerification();
    }
  }
  // REQ-PAP-384 (issue #1484): a copy changed after signing is named as
  // such, in plain words, and never presented as its author's document.
  function changedCopyText(result) {
    if (!result || (result.verdict !== 'tampered' && result.verdict !== 'bad_signature')) return '';
    const name = String(result.author_label || '').trim();
    return name ? t('verify.changedAfterSigningBy', { name }) : t('verify.changedAfterSigning');
  }
  async function verifyDroppedArtifact(file, text) {
    pendingAuthorArtifact = { file, text, title: authorArtifactTitle(file, text), result: null, phase: 'checking' };
    authorVerificationFeedback = null;
    renderAuthorVerification({ forceOpen: true });
    try {
      const result = await apiRaw('/verify', text);
      if (!pendingAuthorArtifact) return;
      const supportedIntroduction = supportedPeerIntroduction(result);
      pendingAuthorArtifact.result = result;
      pendingAuthorArtifact.phase = result.verdict === 'verified' && supportedIntroduction
        ? 'verified'
        : result.verdict === 'verified' ? 'unsupported' : 'failed';
      authorVerificationFeedback = pendingAuthorArtifact.phase === 'verified'
        ? null
        : { text: pendingAuthorArtifact.phase === 'unsupported' ? t('verify.unsupportedIntroduction') : changedCopyText(result) || result.detail || t('verify.cannotImport'), kind: 'error' };
      renderAuthorVerification();
      if (pendingAuthorArtifact.phase === 'verified') {
        authorVerificationDialog.querySelector('[data-dialog-action="import"]')?.focus();
        status(t('verify.completeChoose'));
      } else status(t('verify.cannotImport'), true);
    } catch (error) {
      if (!pendingAuthorArtifact) return;
      pendingAuthorArtifact.result = { verdict: 'verification_failed', detail: error.message };
      pendingAuthorArtifact.phase = 'failed';
      authorVerificationFeedback = { text: error.message, kind: 'error' };
      renderAuthorVerification();
      status(t('verify.cannotImport'), true);
    }
  }
  renderAuthorVerification();

  // REQ-PAP-068 / DET-PAP-040: the first signed document is the invitation.
  // Names and metadata use textContent; received HTML enters only the existing
  // opaque-origin sandboxed iframe. The document is selected before the naming
  // step and is retained in memory only until save or cancel.
