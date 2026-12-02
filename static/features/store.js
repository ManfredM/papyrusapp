  // REQ-PAP-415..418 / DET-PAP-422 (issue #1697): the Store workspace, Offer in
  // the Store, the owner's review and Get. Laid out like the Library, built only
  // from Signal constructors; the projections are static/store-workspace.js.
  // State is `var`: the shell draws the header (and asks offerInStoreAction)
  // before this fragment's lines run (issue #1697).
  var storeVisible = false;
  const storeHost = el('store-workspace');
  const StoreView = window.PapyrusStoreWorkspace;
  var storeStatus = null;
  var storeData = { items: [], mine: [], review: [] };
  var storePage = null;
  var storeQuery = '';
  var storeChatDrawerBefore = false;
  var storePictureUrls = [];
  var storePictureCache = new Map();

  function storeLabels() {
    const kind = (id) => ({ title: t('store.kind.' + id), text: t('store.kindText.' + id) });
    return {
      store: t('rail.store'), newest: t('store.newest'),
      kinds: { business: kind('business'), templates: kind('templates'), interactive: kind('interactive'), teaching: kind('teaching'), papers: kind('papers') },
      yours: t('store.yours'), yoursText: t('store.yoursText'), yourDocuments: t('store.yourDocuments'), yourDocumentsText: t('store.yourDocumentsText'),
      owner: t('store.owner'), ownerText: t('store.ownerText'), review: t('store.review'), reviewText: (count) => t('store.reviewText', { count }),
      states: { in_review: t('store.state.in_review'), listed: t('store.state.listed'), declined: t('store.state.declined'), withdrawn: t('store.state.withdrawn'), taken_down: t('store.state.taken_down'), replaced: t('store.state.replaced') },
      errors: new Proxy({}, { get: (_, code) => (typeof code === 'string' && has('store.error.' + code) ? t('store.error.' + code) : undefined) }),
    };
  }
  const storeRefusal = (error) => StoreView.refusal(error, { errors: { ...Object.fromEntries(['not_publisher', 'not_owner', 'not_verified', 'signed_by_another', 'already_offered', 'older_version', 'too_large', 'not_waiting', 'too_many_requests', 'network', 'storage_unavailable', 'storage_busy', 'not_found', 'store_changed', 'not_published', 'picture_unavailable', 'not_connected', 'unavailable', 'no_summary', 'no_model', 'no_sentence', 'model_failed', 'no_comments'].map((code) => [code, t('store.error.' + code)])), unknown: t('store.error.unknown') } });
  const storeDay = (ms) => (ms ? fmtDateTime(new Date(ms)) : '');

  async function refreshStoreStatus() {
    storeStatus = await api('/store').catch(() => null);
    renderHeader();
    return storeStatus;
  }
  // Offer in the Store: only for an identity that may offer, with a published version (REQ-PAP-416).
  // The header is first drawn before the shell's document state exists, so
  // until it does the action stays hidden (startup order, issue #1697).
  function offerInStoreAction() {
    const hidden = { visible: false };
    if (!(storeStatus && storeStatus.state === 'connected' && storeStatus.publisher)) return hidden;
    let published;
    try { published = Boolean(currentPublication) && Boolean(current) && !current.immutable; } catch { return hidden; }
    return published ? { visible: true, tooltip: true, onClick: () => openOfferDialog() } : hidden;
  }

  async function loadStore() {
    const query = storeQuery ? '?q=' + encodeURIComponent(storeQuery) : '';
    const [catalogue] = await Promise.all([api('/store/catalogue' + query), refreshStoreStatus()]);
    const connected = storeStatus && storeStatus.state === 'connected';
    storeData = {
      items: catalogue.items || [],
      mine: connected && storeStatus.publisher ? ((await api('/store/mine').catch(() => ({ items: [] }))).items || []) : [],
      review: connected && storeStatus.owner ? ((await api('/store/review').catch(() => ({ items: [] }))).items || []) : [],
    };
  }

  function showStoreWorkspace(visible) {
    if (visible === storeVisible) return;
    if (visible) storeChatDrawerBefore = document.body.classList.contains('chat-open');
    storeVisible = visible;
    if (storeHost) storeHost.hidden = !visible;
    document.body.classList.toggle('store-workspace-open', visible);
    if (visible) setDrawers(false, false);
    else if (storeChatDrawerBefore) { storeChatDrawerBefore = false; setDrawers(false, true); }
    if (!visible) {
      storePage = null;
      storePictureUrls.forEach((url) => URL.revokeObjectURL(url));
      storePictureUrls = [];
      storePictureCache.forEach((url) => URL.revokeObjectURL(url));
      storePictureCache.clear();
    }
    renderHeader();
  }
  function leaveStore() { showStoreWorkspace(false); }
  headerHooks.leaveStore = () => leaveStore();
  headerHooks.store = async () => {
    if (typeof settingsVisible !== 'undefined' && settingsVisible) { await headerHooks.leaveSettings?.(); if (settingsVisible) return; }
    if (typeof peopleVisible !== 'undefined' && peopleVisible) headerHooks.leavePeople?.();
    if (typeof sharingVisible !== 'undefined' && sharingVisible) headerHooks.leaveSharing?.();
    if (typeof libraryWorkspaceVisible !== 'undefined' && libraryWorkspaceVisible && hideLibraryWorkspace() === false) return;
    storePage = null;
    storeHost.replaceChildren(Signal.progress({ document, label: t('store.loading') }));
    showStoreWorkspace(true);
    try { await loadStore(); renderStore(); } catch (error) { renderStoreFailure(error); }
  };

  function renderStoreFailure(error) {
    storeHost.replaceChildren(Signal.card({ document, framed: false, title: t('store.unreachable'), supporting: storeRefusal(error),
      actions: [Signal.button({ document, text: t('store.tryAgain'), variant: 'primary', onClick: () => headerHooks.store() })] }));
  }

  // The title row: the Store, or the opened document with its version.
  function storeHeaderIdentity() {
    const title = storePage ? (storePage.kind === 'review' ? t('store.reviewTitle', { title: storePage.item.title }) : storePage.item.title) : t('rail.store');
    const label = Signal.editableLabel({ document, tagName: 'h1', text: title, readOnly: true, typography: 'lead', attributes: { id: 'store-workspace-title' } });
    return storePage ? Signal.actionGroup({ document, actions: [label, Signal.badge({ document, text: t('store.version', { version: storePage.item.version_index }), variant: 'outline' })] }) : label;
  }
  async function searchStore() {
    const query = storeQuery ? '?q=' + encodeURIComponent(storeQuery) : '';
    try {
      const catalogue = await api('/store/catalogue' + query);
      storeData = { ...storeData, items: catalogue.items || [] };
      renderStore();
    } catch (error) {
      renderStoreFailure(error);
    }
  }
  function storeHeaderActions() {
    if (storePage) return Signal.actionGroup({ document, actions: [Signal.button({ document, text: storePage.kind === 'review' ? t('store.backToQueue') : t('store.backToStore'), variant: 'quiet', leadingSymbol: 'arrow_back', onClick: () => { storePage = null; renderStore(); } })] });
    const search = Signal.field({ document, type: 'search', placeholder: t('store.search'), label: t('store.search'), value: storeQuery, attributes: { id: 'store-search' } });
    const input = search.matches?.('input') ? search : search.querySelector('input');
    input?.addEventListener('keydown', (event) => { if (event.key === 'Enter') { storeQuery = input.value.trim(); searchStore(); } });
    return Signal.actionGroup({ document, actions: [search] });
  }

  // A card picture through the local API (listed items use ?scope=public and cache locally).
  function attachStorePicture(preview, itemId, publicPicture) {
    if (publicPicture && storePictureCache.has(itemId)) {
      preview.controller?.setPreview({ state: 'ready', imageUrl: storePictureCache.get(itemId) });
      return;
    }
    const path = '/api/store/items/' + encodeURIComponent(itemId) + '/picture' + (publicPicture ? '?scope=public' : '');
    const init = { headers: { Authorization: 'Bearer ' + token } };
    if (!publicPicture) init.cache = 'no-store';
    fetch(path, init)
      .then((response) => (response.ok ? response.blob() : Promise.reject(new Error('picture'))))
      .then((blob) => {
        const url = URL.createObjectURL(blob);
        if (publicPicture) storePictureCache.set(itemId, url);
        else storePictureUrls.push(url);
        preview.controller?.setPreview({ state: 'ready', imageUrl: url });
      })
      .catch(() => preview.controller?.setPreview({ state: 'unavailable', reason: t('store.pictureUnavailable') }));
  }
  function storeCard(item, options = {}) {
    const preview = Signal.referencePreview({
      document, id: options.id || 'store-' + item.item_id, kind: 'document', layout: 'flow',
      actionPresentation: 'overlay', summaryPresentation: 'overlay', actionPlacement: 'center', readOnly: true, archived: false,
      title: item.title, supporting: options.supporting || (item.author_name + ' · ' + item.summary), path: options.path, size: options.size,
      // The page shows the description beside its picture, so that picture has no note at all (Signal summary: false).
      summary: options.summary === false ? false : { state: 'current', label: t('store.summary'), text: item.description || item.summary },
      preview: { state: 'pending' }, activity: options.activity, onOpen: options.onOpen || (() => {}),
    });
    attachStorePicture(preview, item.item_id, Boolean(options.publicPicture));
    return preview;
  }

  function renderStore() {
    renderHeader();
    if (storePage) return renderStorePage();
    const labels = storeLabels();
    const role = storeStatus && storeStatus.state === 'connected' ? storeStatus : {};
    const { tree, entries } = StoreView.project({ ...storeData, role, labels });
    const workspace = Signal.libraryTreeWorkspace({
      document, tree, siblingRoots: true, activeRootId: 'store/folder/root',
      initial: { focusId: 'store/folder/root', expandedFolderIds: ['store/folder/root', 'store/folder/yours', 'store/folder/owner'] },
      labels: { library: labels.store, folders: t('store.kinds'), resize: t('store.resizeKinds'), summaryPending: t('store.summary'), addDocument: '', addFolder: '', empty: storeQuery ? t('store.noMatch') : t('store.empty'),
        folderDocuments: (count) => t('library.folderDocuments', { count }), move: '', rename: '', delete: '', renameHint: '', renameCommit: { label: '', saveLabel: '', cancelLabel: '', busyLabel: '', emptyError: '', tooLongError: '' } },
      createPreview: ({ id, path }) => {
        const entry = entries.get(id);
        const item = entry.item;
        if (entry.source === 'mine') {
          const supporting = item.reason ? item.reason : t('store.mineSupporting', { version: item.version_index, date: storeDay(item.offered_ms) });
          return storeCard(item, { id, path, supporting, activity: StoreView.stateBadge(item.state, labels), onOpen: () => openStorePage('mine', item) });
        }
        if (entry.source === 'review') {
          return storeCard(item, { id, path, supporting: item.author_name + ' · ' + labels.kinds[item.kind].title + ' · ' + storeDay(item.offered_ms), activity: StoreView.stateBadge('in_review', labels), onOpen: () => openStorePage('review', item) });
        }
        return storeCard(item, { id, path, publicPicture: true, onOpen: () => openStorePage('document', item) });
      },
      onChange: () => {},
    });
    storeHost.replaceChildren(workspace);
  }

  async function openStorePage(kind, item) {
    storePage = { kind, item, inLibrary: null };
    if (kind === 'document') {
      try { storePage.inLibrary = (await api('/store/items/' + encodeURIComponent(item.item_id))).in_library; } catch (error) { status(storeRefusal(error), true); }
    }
    if (kind === 'review') {
      try { storePage.html = await apiHtml('/store/review/' + encodeURIComponent(item.item_id) + '/preview'); } catch (error) { storePage.html = null; status(storeRefusal(error), true); }
      // Issue #1748: how many unsent comments the owner's copy holds.
      try { storePage.comments = await api('/store/review/' + encodeURIComponent(item.item_id) + '/comments'); } catch (error) { storePage.comments = { document_id: null, count: 0 }; status(storeRefusal(error), true); }
    }
    renderStore();
  }

  function storeFacts(item, extra = []) {
    return Signal.factsGrid({ document, density: 'compact', inset: true, facts: [
      { label: t('store.fact.author'), value: item.author_name },
      { label: t('store.fact.signedBy'), value: Signal.fingerprint({ document, value: item.author_fingerprint || item.fingerprint, label: t('store.fact.signedBy') }) },
      { label: t('store.fact.version'), value: String(item.version_index) },
      { label: t('store.fact.size'), value: StoreView.size(item.size_bytes) },
      { label: t('store.fact.kind'), value: storeLabels().kinds[item.kind].title },
      ...extra,
    ] });
  }
  const storeNote = () => Signal.card({ document, framed: false, title: t('store.signatureTitle'), supporting: t('store.signatureNote'), attributes: { role: 'note' } });

  function renderStorePage() {
    const { kind, item } = storePage;
    const labels = storeLabels();
    let stack;
    if (kind === 'document') {
      const owner = Boolean(storeStatus && storeStatus.owner);
      const actions = storePage.inLibrary
        ? [Signal.badge({ document, text: t('store.inLibrary'), variant: 'success' }), Signal.button({ document, text: t('store.open'), variant: 'primary', leadingSymbol: 'description', onClick: () => { leaveStore(); openDoc(storePage.inLibrary); } })]
        : [Signal.button({ document, text: t('store.get'), variant: 'primary', leadingSymbol: 'download', attributes: { id: 'store-get' }, onClick: () => getStoreDocument(item) })];
      // Issue #1749: Change kind before Take down, for the owner.
      if (owner) actions.push(storeChangeKindButton(item, 'document'), Signal.button({ document, text: t('store.takeDown'), variant: 'danger-secondary', onClick: () => storeReasonDialog('takeDown', item) }));
      stack = [
        Signal.card({ document, surface: 'raised', title: t('store.free'), supporting: t('store.getHelp'), content: [storeFacts(item, [{ label: t('store.fact.since'), value: storeDay(item.listed_ms) }])], actions, attributes: { id: 'store-get-card' } }),
        Signal.card({ document, framed: false, title: item.summary, supporting: item.description }),
        storeNote(),
      ];
    } else if (kind === 'mine') {
      const open = item.state === 'in_review' || item.state === 'listed';
      // Issue #1748: a decline that brought the owner's comments says so.
      const mineNote = [item.reason || t('store.mineState.' + item.state),
        item.review === 'received' ? t('store.returnedWithComments') : '',
        item.review_error ? t('store.reviewNotReceived', { reason: item.review_error }) : ''].filter(Boolean).join(' ');
      stack = [
        Signal.card({ document, surface: 'raised', title: StoreView.stateBadge(item.state, labels).text, supporting: mineNote,
          content: [storeFacts({ ...item, author_fingerprint: item.fingerprint }, [{ label: t('store.fact.offered'), value: storeDay(item.offered_ms) }])],
          actions: open ? [storeChangeKindButton(item, 'mine'), Signal.button({ document, text: t('store.withdraw'), variant: 'danger-secondary', onClick: () => withdrawOffer(item) })] : [] }),
        Signal.card({ document, framed: false, title: item.summary, supporting: item.description }),
      ];
    } else {
      const checks = [
        [t('store.check.signature'), t('store.check.signatureDetail', { name: item.author_name }), 'passed'],
        [t('store.check.unique'), t('store.check.uniqueDetail'), 'passed'],
        [t('store.check.size'), t('store.check.sizeDetail', { size: StoreView.size(item.size_bytes) }), 'passed'],
        ...(item.replaces_item_id ? [[t('store.check.replaces'), t('store.check.replacesDetail', { title: item.replaces_title, version: item.replaces_version, date: storeDay(item.replaces_listed_ms) }), 'newer']] : []),
      ];
      const reason = Signal.field({ document, label: t('store.declineReason'), placeholder: t('store.declineReasonHint'), attributes: { id: 'store-decline-reason', maxlength: String(StoreView.LIMITS.reason) } });
      const reasonInput = reason.matches?.('input') ? reason : reason.querySelector('input');
      const needReason = () => { const text = (reasonInput?.value || '').trim(); if (!text) { status(t('store.declineNeedsReason'), true); reasonInput?.focus(); } return text; };
      // Issue #1748: read it in full as a received copy, comment on it there,
      // and return it with the comments.
      const comments = storePage.comments?.count || 0;
      const openCopy = Signal.button({ document, text: t('store.reviewOpen'), variant: 'secondary', leadingSymbol: 'description', attributes: { id: 'store-review-open' }, onClick: () => openReviewCopy(item, openCopy) });
      const commentNote = Signal.node('p', { document, className: 'caption', attributes: { id: 'store-review-comments' },
        content: comments ? t('store.reviewComments', { count: comments }) : t('store.reviewNoComments') });
      stack = [
        Signal.factsGrid({ document, density: 'compact', inset: true, facts: [
          { label: t('store.fact.offeredBy'), value: item.author_name }, { label: t('store.fact.fingerprint'), value: Signal.fingerprint({ document, value: item.fingerprint, label: t('store.fact.fingerprint') }) },
          { label: t('store.fact.kind'), value: labels.kinds[item.kind].title }, { label: t('store.fact.offered'), value: storeDay(item.offered_ms) },
        ] }),
        Signal.card({ document, framed: false, title: item.summary, supporting: item.description }),
        Signal.actionGroup({ document, actions: [openCopy] }),
        commentNote,
        Signal.listSection({ document, label: t('store.checks'), appearance: 'flush', items: checks.map(([title, detail, result]) => Signal.listItem({ document, tile: Signal.listTile({ document, composite: true, setting: true, title, detail,
          status: { text: result === 'passed' ? t('store.check.passed') : t('store.check.newer'), variant: result === 'passed' ? 'success' : 'info' } }) })) }),
        Signal.fieldGroup({ document, label: t('store.declineReason'), control: reason }),
        Signal.actionGroup({ document, actions: [
          Signal.button({ document, text: t('store.approve'), variant: 'primary', leadingSymbol: 'check', attributes: { id: 'store-approve' }, onClick: () => decideOffer(item, 'approve') }),
          Signal.button({ document, text: t('store.returnWithComments'), variant: 'caution', disabled: !comments, attributes: { id: 'store-return' }, onClick: () => {
            const text = needReason();
            if (text) decideOffer(item, 'return', text);
          } }),
          Signal.button({ document, text: t('store.decline'), variant: 'danger-secondary', leadingSymbol: 'close', attributes: { id: 'store-decline' }, onClick: () => {
            const text = needReason();
            if (text) decideOffer(item, 'decline', text);
          } }),
        ] }),
      ];
    }
    const picture = storeCard(item, { id: 'store-page-' + item.item_id, size: kind === 'review' ? 440 : 520, summary: false, publicPicture: kind === 'document', supporting: kind === 'review' ? t('store.previewSafe') : t('store.pageSupporting', { version: item.version_index }) });
    if (kind === 'review' && storePage.html) picture.controller?.setPreview({ state: 'ready', html: storePage.html });
    storeHost.replaceChildren(Signal.node('section', { document, className: 'store-page', content: [Signal.node('div', { document, className: 'store-page__columns', content: [picture, Signal.node('div', { document, className: 'store-page__stack', content: stack })] })] }));
  }

  async function getStoreDocument(item) {
    const folder = await chooseImportFolder({ name: item.title });
    if (!folder) return;
    const card = el('store-get-card');
    const progress = Signal.progress({ document, label: t('store.getting', { title: item.title }) });
    card?.append(progress);
    el('store-get')?.setAttribute('disabled', '');
    try {
      const got = await api('/store/items/' + encodeURIComponent(item.item_id) + '/get', { method: 'POST', body: JSON.stringify({ folder_id: folder.folderId || null }) });
      leaveStore();
      await refreshList();
      await openDoc(got.document_id);
      status(t('store.got', { title: item.title }));
    } catch (error) {
      progress.remove();
      el('store-get')?.removeAttribute('disabled');
      status(storeRefusal(error), true);
    }
  }

  async function withdrawOffer(item) {
    if (!(await appConfirm(t('store.withdrawConfirm', { title: item.title }), t('store.withdraw'), t('action.cancel'), 'danger-primary', false, t('store.withdrawTitle')))) return;
    try { await api('/store/mine/' + encodeURIComponent(item.item_id), { method: 'DELETE' }); storePage = null; await loadStore(); renderStore(); status(t('store.withdrawn')); }
    catch (error) { status(storeRefusal(error), true); }
  }

  // Issue #1748: Open puts the offered version into the Library as a received
  // copy (a second Open returns the same one) and opens it.
  async function openReviewCopy(item, button) {
    button.disabled = true;
    try {
      const answer = await api('/store/review/' + encodeURIComponent(item.item_id) + '/open', { method: 'POST', body: '{}' });
      leaveStore(); openDoc(answer.document_id);
    } catch (error) {
      button.disabled = false;
      status(storeRefusal(error), true);
    }
  }

  async function decideOffer(item, decision, reason) {
    const buttons = ['store-approve', 'store-return', 'store-decline'];
    const enabled = buttons.filter((id) => el(id) && !el(id).disabled);
    for (const id of buttons) el(id)?.setAttribute('disabled', '');
    try {
      if (decision === 'return') await api('/store/review/' + encodeURIComponent(item.item_id) + '/return', { method: 'POST', body: JSON.stringify({ reason }) });
      else await api('/store/review/' + encodeURIComponent(item.item_id), { method: 'POST', body: JSON.stringify({ decision, reason: reason || null }) });
      storePage = null; await loadStore(); renderStore();
      status(decision === 'approve' ? t('store.approved', { title: item.title }) : decision === 'return' ? t('store.returned', { title: item.title }) : t('store.declined', { title: item.title }));
    } catch (error) {
      for (const id of enabled) el(id)?.removeAttribute('disabled');
      status(storeRefusal(error), true);
      if (error.code === 'not_waiting') { await loadStore(); renderStore(); }
    }
  }

  // Change kind (issue #1749, REQ-PAP-417): a waiting or listed document moves
  // to another kind and keeps its state. The Store decides who may.
  const storeChangeKindButton = (item, pageKind) => Signal.button({ document, text: t('store.changeKind'), variant: 'secondary', attributes: { id: 'store-change-kind' }, onClick: () => storeKindDialog(item, pageKind) });
  function storeKindDialog(item, pageKind) {
    const field = Signal.field({ document, tagName: 'select', label: t('store.offer.kind'), attributes: { id: 'store-kind-select' },
      content: StoreView.KINDS.map((kind) => Object.assign(document.createElement('option'), { value: kind, textContent: t('store.kind.' + kind), selected: kind === item.kind })) });
    const select = field.matches?.('select') ? field : field.querySelector('select');
    let dialog;
    const close = () => { if (dialog?.open) dialog.close(); dialog?.remove(); };
    const move = Signal.button({ document, text: t('store.changeKindMove'), variant: 'primary', disabled: true, attributes: { id: 'store-kind-move' }, onClick: async () => {
      const kind = select.value;
      if (kind === item.kind) return;
      move.disabled = true;
      try {
        const answer = await api('/store/items/' + encodeURIComponent(item.item_id) + '/kind', { method: 'POST', body: JSON.stringify({ kind }) });
        close(); storePage = null; await loadStore();
        const fresh = (pageKind === 'mine' ? storeData.mine : storeData.items).find((entry) => entry.item_id === item.item_id) || { ...item, ...(answer && answer.item), kind };
        await openStorePage(pageKind, fresh);
        status(t('store.kindChanged', { title: item.title, kind: t('store.kind.' + kind) }));
      } catch (error) {
        move.disabled = select.value === item.kind;
        status(storeRefusal(error), true);
      }
    } });
    select.addEventListener('change', () => { move.disabled = select.value === item.kind; });
    dialog = Signal.dialogShell({ document, titleId: 'store-kind-title', id: 'store-kind-dialog',
      titlebar: Signal.dialogTitlebar({ document, title: t('store.changeKindTitle'), titleId: 'store-kind-title', caption: item.title, onClose: close, closeLabel: t('action.close') }),
      body: [Signal.card({ document, framed: false, supporting: t('store.changeKindHelp') }), Signal.fieldGroup({ document, label: t('store.offer.kind'), control: field })],
      actions: Signal.actionGroup({ document, actions: [Signal.button({ document, text: t('action.cancel'), onClick: close }), move] }) });
    dialog.addEventListener('close', () => dialog.remove());
    document.body.append(dialog);
    if (!select._cselect && typeof PapyrusSelect !== 'undefined') PapyrusSelect.enhanceSelect(select, { underline: true });
    dialog.showModal();
  }

  // Take down (and nothing else) asks for its reason in a small dialog.
  function storeReasonDialog(action, item) {
    const field = Signal.field({ document, label: t('store.takeDownReason'), placeholder: t('store.takeDownReasonHint'), attributes: { maxlength: String(StoreView.LIMITS.reason) } });
    const input = field.matches?.('input') ? field : field.querySelector('input');
    let dialog;
    const close = () => { if (dialog?.open) dialog.close(); dialog?.remove(); };
    const confirm = Signal.button({ document, text: t('store.takeDown'), variant: 'danger-primary', onClick: async () => {
      const reason = (input?.value || '').trim();
      if (!reason) { input?.focus(); return; }
      confirm.disabled = true;
      try { await api('/store/items/' + encodeURIComponent(item.item_id) + '/take-down', { method: 'POST', body: JSON.stringify({ reason }) }); close(); storePage = null; await loadStore(); renderStore(); status(t('store.takenDown', { title: item.title })); }
      catch (error) { confirm.disabled = false; status(storeRefusal(error), true); }
    } });
    dialog = Signal.dialogShell({ document, titleId: 'store-take-down-title',
      titlebar: Signal.dialogTitlebar({ document, title: t('store.takeDownTitle'), titleId: 'store-take-down-title', caption: item.title, onClose: close, closeLabel: t('action.close') }),
      body: [Signal.card({ document, framed: false, supporting: t('store.takeDownHelp') }), field],
      actions: Signal.actionGroup({ document, actions: [Signal.button({ document, text: t('action.cancel'), onClick: close }), confirm] }), id: 'store-take-down-dialog' });
    dialog.addEventListener('close', () => dialog.remove());
    document.body.append(dialog); dialog.showModal(); input?.focus();
  }

  // ---- Offer in the Store (REQ-PAP-416) ----------------------------------------
  async function openOfferDialog() {
    if (!current) return;
    let versions;
    try { versions = (await api('/store/documents/' + encodeURIComponent(current.id) + '/versions')).versions || []; } catch (error) { status(storeRefusal(error), true); return; }
    if (!versions.length) { status(t('store.error.not_published'), true); return; }
    const select = (label, id, options) => {
      const field = Signal.field({ document, tagName: 'select', label, attributes: { id },
        content: options.map(([value, text]) => Object.assign(document.createElement('option'), { value, textContent: text })) });
      return field;
    };
    const versionField = select(t('store.offer.version'), 'store-offer-version', versions.map((v) => [String(v.index), t('store.offer.versionOption', { version: v.version, date: fmtDateTime(new Date(v.signed)), size: StoreView.size(v.size_bytes) })]));
    const kindField = select(t('store.offer.kind'), 'store-offer-kind', StoreView.KINDS.map((k) => [k, t('store.kind.' + k)]));
    const summary = Signal.field({ document, label: t('store.offer.summary'), attributes: { id: 'store-offer-summary', maxlength: String(StoreView.LIMITS.summary) } });
    const description = Signal.field({ document, tagName: 'textarea', rows: 3, label: t('store.offer.description'), placeholder: t('store.offer.descriptionHint'), attributes: { id: 'store-offer-description', maxlength: String(StoreView.LIMITS.description) } });
    const rights = Signal.switchControl({ document, label: t('store.offer.rights'), labelClassName: 'caption visually-hidden', checked: false, attributes: { id: 'store-offer-rights' } });
    const send = Signal.button({ document, text: t('store.offer.send'), variant: 'primary', leadingSymbol: 'upload_file', disabled: true, attributes: { id: 'store-offer-send' } });
    const cancel = Signal.button({ document, text: t('action.cancel'), variant: 'quiet' });
    const progressHost = Signal.node('div', { document });
    // Issue #1746 (REQ-PAP-416): both texts can be filled from the Library's own
    // AI work. Suggest a sentence asks the Library's summary model; Use the
    // Library summary takes the current summary as plain text. Neither sends.
    const suggestSentence = Signal.button({ document, text: t('store.offer.suggestSentence'), variant: 'quiet', disabled: true, attributes: { id: 'store-offer-suggest-summary' } });
    const useSummary = Signal.button({ document, text: t('store.offer.useSummary'), variant: 'quiet', disabled: true, attributes: { id: 'store-offer-use-description' } });
    const sentenceProgress = Signal.node('div', { document, attributes: { id: 'store-offer-sentence-progress', hidden: '' } });
    const textsNote = Signal.node('p', { document, className: 'caption', content: t('store.offer.textsNote'), attributes: { id: 'store-offer-texts-note', hidden: '' } });
    let librarySummary = null, writing = false;
    const textsReady = () => {
      suggestSentence.disabled = !librarySummary || writing; useSummary.disabled = !librarySummary || writing;
      textsNote.hidden = Boolean(librarySummary);
    };
    let sentenceGroup = null;
    const renderSentenceGroup = () => {
      const length = input(summary).value.trim().length;
      const next = Signal.fieldGroup({ document, label: t('store.offer.summary'), control: summary, supporting: t('store.offer.summaryHelp'),
        error: length > StoreView.LIMITS.summary ? t('store.offer.summaryTooLong', { count: length, limit: StoreView.LIMITS.summary }) : null });
      const field = input(summary), focused = document.activeElement === field, start = field.selectionStart, end = field.selectionEnd;
      if (sentenceGroup) sentenceGroup.replaceWith(next);
      sentenceGroup = next;
      if (focused) { field.focus(); field.setSelectionRange(start, end); }
    };
    const input = (node) => (node.matches?.('input, textarea, select') ? node : node.querySelector('input, textarea, select'));
    const fields = () => ({ index: Number(input(versionField).value), kind: input(kindField).value, summary: input(summary).value, description: input(description).value, rights: Boolean(input(rights)?.checked) });
    const update = () => { send.disabled = !StoreView.offerReady(fields()); };
    input(summary)?.addEventListener('input', () => { if (sentenceGroup?.querySelector('.field-group-error') || input(summary).value.trim().length > StoreView.LIMITS.summary) renderSentenceGroup(); });
    useSummary.addEventListener('click', () => {
      if (!librarySummary) return;
      const field = input(description);
      field.value = PapyrusMarkdown.summaryPlainText(document, librarySummary);
      field.dispatchEvent(new Event('input', { bubbles: true }));
    });
    suggestSentence.addEventListener('click', async () => {
      if (!librarySummary || writing) return;
      writing = true; textsReady();
      sentenceProgress.replaceChildren(Signal.progress({ document, label: t('store.offer.suggesting') })); sentenceProgress.hidden = false;
      try {
        const answer = await api('/store/documents/' + encodeURIComponent(current.id) + '/card-sentence', { method: 'POST', body: '{}' });
        const field = input(summary);
        field.value = answer.sentence;
        field.dispatchEvent(new Event('input', { bubbles: true }));
      } catch (error) {
        status(storeRefusal(error), true);
      } finally {
        writing = false; sentenceProgress.replaceChildren(); sentenceProgress.hidden = true; textsReady();
      }
    });
    renderSentenceGroup();
    for (const node of [versionField, kindField, summary, description, rights]) { input(node)?.addEventListener('input', update); input(node)?.addEventListener('change', update); }
    let dialog;
    const close = () => { if (dialog?.open) dialog.close(); dialog?.remove(); };
    cancel.addEventListener('click', close);
    send.addEventListener('click', async () => {
      const values = fields();
      if (!StoreView.offerReady(values)) return;
      send.disabled = true; cancel.disabled = true;
      const meter = Signal.progress({ document, label: t('store.offer.sending') });
      progressHost.replaceChildren(meter);
      const poll = setInterval(async () => {
        const state = await api('/store/offer/progress').catch(() => null);
        const p = state && state.progress;
        if (p && p.total) progressHost.replaceChildren(Signal.progress({ document, value: p.done, max: p.total, label: t('store.offer.sent', { done: StoreView.size(p.done), total: StoreView.size(p.total) }) }));
      }, 300);
      try {
        await api('/store/offer', { method: 'POST', body: JSON.stringify({ document_id: current.id, index: values.index, kind: values.kind, summary: values.summary.trim(), description: values.description.trim(), rights: true }) });
        clearInterval(poll); close(); status(t('store.offer.done'));
      } catch (error) {
        clearInterval(poll); progressHost.replaceChildren(); cancel.disabled = false; update();
        status(storeRefusal(error), true);
      }
    });
    const picture = Signal.referencePreview({ document, id: 'store-offer-picture', kind: 'document', layout: 'flow', actionPresentation: 'overlay', summaryPresentation: 'overlay', actionPlacement: 'center',
      readOnly: true, archived: false, title: current.title, supporting: t('store.offer.pictureNote'), preview: { state: 'pending' }, summary: { state: 'current', label: t('store.summary'), text: '' }, onOpen: () => {} });
    dialog = Signal.dialogShell({ document, className: 'dialog--wide', titleId: 'store-offer-title', id: 'store-offer-dialog',
      titlebar: Signal.dialogTitlebar({ document, title: t('store.offer.title'), titleId: 'store-offer-title', caption: current.title, onClose: close, closeLabel: t('action.close') }),
      body: [Signal.dialogBody({ document, rhythm: 'sections', content: [
        Signal.node('div', { document, className: 'store-page__columns', content: [picture, Signal.node('div', { document, className: 'store-page__stack', content: [
          Signal.fieldGroup({ document, label: t('store.offer.version'), control: versionField, supporting: t('store.offer.versionHelp') }),
          Signal.fieldGroup({ document, label: t('store.offer.kind'), control: kindField }),
          sentenceGroup,
          Signal.actionGroup({ document, actions: [suggestSentence] }),
          sentenceProgress,
          Signal.fieldGroup({ document, label: t('store.offer.description'), control: description }),
          Signal.actionGroup({ document, actions: [useSummary] }),
          textsNote,
        ] })] }),
        Signal.list({ document, embedded: true, items: [Signal.listItem({ document, tile: Signal.listTile({ document, composite: true, setting: true, title: t('store.offer.rights'), detail: t('store.offer.rightsHelp'), control: rights }) })] }),
        progressHost,
      ] })],
      actions: Signal.actionGroup({ document, actions: [cancel, send] }) });
    dialog.addEventListener('close', () => dialog.remove());
    document.body.append(dialog);
    for (const node of [versionField, kindField]) { const s = input(node); if (s && !s._cselect && typeof PapyrusSelect !== 'undefined') PapyrusSelect.enhanceSelect(s, { underline: true }); }
    dialog.showModal();
    // The current document's own card picture stands for the version until it is sent.
    api('/documents/' + encodeURIComponent(current.id) + '/library-card').then((card) => {
      // Issue #1746: only a current Library summary feeds the two text buttons.
      const record = card?.summary?.state === 'current' ? card.summary.record : null;
      librarySummary = typeof record?.summary === 'string' && record.summary.trim() ? record.summary : null;
      textsReady();
      const url = card?.thumbnail?.state === 'current' ? card.thumbnail.url : null;
      if (!url) return;
      return fetch(url, { headers: { Authorization: 'Bearer ' + token } }).then((r) => r.blob()).then((blob) => picture.controller?.setPreview({ state: 'ready', imageUrl: URL.createObjectURL(blob) }));
    }).catch(() => { textsReady(); });
    update();
  }
  headerHooks.offerInStore = () => openOfferDialog();
