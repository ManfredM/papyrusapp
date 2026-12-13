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
    };
  }

  function providerKeyModel(key) {
    return {
      providerKey: key.provider,
      label: PROVIDER_LABELS[key.provider] || key.provider,
      credential: key.credential_name,
      configured: Boolean(key.configured),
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

  // Issue #1143: API keys are a Settings page; this owner keeps the key state.
  function renderProviderKeys() { settingsPages.rerender('api'); }
  settingsPages.owners.api = {
    model: () => ({ providerKeys: { providers: providerKeys.map(providerKeyModel), copy: providerKeyCopy() }, feedback: providerKeysFeedback }),
    actions: {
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
      providerNotice();
      try { providerKeys = await api('/provider-keys'); }
      catch (error) { providerNotice(error.message, 'error'); }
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
  // Issue #2326 (REQ-PAP-396 / DET-PAP-396): cached default style projections
  // per live identity, refreshed whenever Identity settings opens or updates.
  const identityDefaultStyleCache = new Map();
  const identityDefaultStyleSeq = new Map();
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
      const results = await Promise.allSettled([refreshIdentities(), refreshPeers()]);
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
      people = peopleProjection.people;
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
    };
  }

  // REQ-PAP-395 / DET-PAP-395: People renders into its workspace host; it is
  // shown and hidden by showPeopleWorkspace, never opened as a modal.
  function renderPeopleDialog() {
    const identities = peopleLoading ? [] : [...identityProfiles, ...retiredIdentityProfiles].map(identityModel);
    const shown = identities.find(identity => identity.fingerprint === selectedIdentityFingerprint);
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
        people: peopleProjection.people,
        feedback: peopleFeedback,
        copy: peopleCopy(),
      },
      actions: peopleDialogActions(),
    });
    peopleDialog = dialog;
    peopleRouteTransition = null;
    // The identity switcher is the canonical themed Select (DET-PAP-395).
    for (const select of dialog.querySelectorAll('[data-people-switcher] select')) window.PapyrusSelect?.enhanceSelect?.(select, { Signal, document });
    if (identitySettingsDialog?.open) renderIdentitySettings();
    return dialog;
  }

  // REQ-PAP-396 / DET-PAP-396: Identity settings for the identity People shows.
  async function loadIdentityDefaultStyle(fingerprint) {
    if (!fingerprint) return;
    const prior = identityDefaultStyleCache.get(fingerprint);
    identityDefaultStyleCache.set(fingerprint, {
      defaultStyle: prior?.defaultStyle || '',
      explicit: Boolean(prior?.explicit),
      styles: Array.isArray(prior?.styles) ? prior.styles : [],
      loading: true,
    });
    const seq = (identityDefaultStyleSeq.get(fingerprint) || 0) + 1;
    identityDefaultStyleSeq.set(fingerprint, seq);
    try {
      const data = await api('/identities/' + encodeURIComponent(fingerprint) + '/default-style');
      if (identityDefaultStyleSeq.get(fingerprint) !== seq) return;
      identityDefaultStyleCache.set(fingerprint, {
        defaultStyle: data?.default_style || '',
        explicit: Boolean(data?.explicit),
        styles: Array.isArray(data?.styles) ? data.styles : [],
        loading: false,
      });
      if (identitySettingsDialog?.open && identitySettingsFingerprint === fingerprint) {
        renderIdentitySettings();
      }
    } catch (error) {
      if (identityDefaultStyleSeq.get(fingerprint) !== seq) return;
      identityDefaultStyleCache.set(fingerprint, prior
        ? { ...prior, loading: false }
        : { defaultStyle: '', explicit: false, styles: [], loading: false });
      if (identitySettingsDialog?.open && identitySettingsFingerprint === fingerprint) {
        identityMessage(error.message, 'error');
      }
    }
  }
  function identitySettingsActions() {
    return {
      async 'rename-identity'({ dataset, name }) {
        await api('/identities/' + encodeURIComponent(dataset.identityFingerprint), { method: 'PUT', body: JSON.stringify({ name }) });
        await Promise.all([refreshIdentities(), refreshPeers()]);
      },
      finishRename({ reason }) { if (reason !== 'saved') renderIdentitySettings(); },
      async 'set-default-style'({ value, dataset, control }) {
        const fingerprint = dataset.identityFingerprint;
        if (!fingerprint || !value) return;
        const seq = (identityDefaultStyleSeq.get(fingerprint) || 0) + 1;
        identityDefaultStyleSeq.set(fingerprint, seq);
        if (control) {
          control.disabled = true;
          control._cselect?.refresh?.();
        }
        try {
          const data = await api('/identities/' + encodeURIComponent(fingerprint) + '/default-style', {
            method: 'PUT',
            body: JSON.stringify({ style: value }),
          });
          if (identityDefaultStyleSeq.get(fingerprint) === seq) {
            identityDefaultStyleCache.set(fingerprint, {
              defaultStyle: data?.default_style || value,
              explicit: Boolean(data?.explicit),
              styles: Array.isArray(data?.styles) ? data.styles : [],
              loading: false,
            });
          }
          if (identitySettingsDialog?.open && identitySettingsFingerprint === fingerprint) {
            peopleFeedback = null;
            renderIdentitySettings();
          }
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
          identityMessage(error.message, 'error');
        }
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
    const profile = selectedIdentityProfile(identitySettingsFingerprint);
    if (!profile) { if (identitySettingsDialog?.open) identitySettingsDialog.close(); return null; }
    const identity = identityModel(profile);
    const styleState = identity.retired ? null : identityDefaultStyleCache.get(identity.fingerprint);
    const dialog = window.PapyrusDialogControllers.transition(identitySettingsDialog, {
      Signal,
      document,
      id: 'identity-settings-dialog',
      state: identity.retired ? 'Retired identity' : identity.active ? 'Identity in use' : 'Identity not in use',
      mode: 'application',
      model: {
        closeLabel: t('action.close'),
        identity,
        defaultStyle: styleState?.defaultStyle || '',
        defaultStyles: styleState?.styles || [],
        defaultStyleLoading: Boolean(!identity.retired && (!styleState || styleState.loading)),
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
    const profile = fingerprint ? selectedIdentityProfile(fingerprint) : null;
    if (!profile) return;
    identitySettingsFingerprint = fingerprint;
    peopleFeedback = null;
    if (profile.lifecycle !== 'retired') loadIdentityDefaultStyle(fingerprint);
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
    for (const key of identityDefaultStyleCache.keys()) {
      if (!liveFingerprints.has(key)) {
        identityDefaultStyleCache.delete(key);
        identityDefaultStyleSeq.delete(key);
      }
    }
    retiredIdentityProfiles = (data.retired || []).map(profile => ({ ...profile, lifecycle: 'retired', active: false }));
    const active = identityProfiles.find(profile => profile.active);
    if (!selectedIdentityFingerprint || ![...identityProfiles, ...retiredIdentityProfiles].some(profile => profile.fingerprint === selectedIdentityFingerprint)) {
      selectedIdentityFingerprint = active?.fingerprint || retiredIdentityProfiles[0]?.fingerprint || '__new__';
    }
    if (active) {
      updateHeader({ peopleName: identityDisplayName(active) });
      updateSharingIdentity(identityDisplayName(active), active.fingerprint);
    }
    if (peopleVisible && !peopleLoading) renderPeopleDialog();
    else if (identitySettingsDialog?.open) renderIdentitySettings();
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
