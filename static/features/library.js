  function documentDetail(doc, styleLabels) {
    // REQ-PAP-187 / DET-PAP-168: labels belong to the complete catalogue,
    // not the current picker selection or the document’s persistent key.
    const label = styleLabels.get(doc.design);
    const styleName = typeof label === 'string' && label.trim()
      ? label : t('library.styleUnavailable');
    const source = doc.immutable && doc.author_label ? t('share.fromOrigin', { origin: doc.author_label })
      : doc.immutable ? t('docactions.immutableReceived') : styleName;
    const detail = [source];
    if (doc.immutable) detail.push(t('docactions.immutableNameLocked'));
    detail.push(String(doc.modified || '').slice(0, 10));
    return detail.join(' · ');
  }

  function mapLibraryDocument(doc, styleLabels) {
    const editing = libraryLive.state.editingId === doc.id;
    return {
      id: doc.id,
      title: doc.title,
      detail: documentDetail(doc, styleLabels),
      archived: Boolean(doc.archived),
      immutable: Boolean(doc.immutable),
      active: Boolean(current && current.id === doc.id && !editing),
      arrived: Boolean(doc.arrived),
    };
  }

  function mapLibraryFolder(folder, styleLabels) {
    return {
      id: folder.id,
      name: folder.name,
      count: folder.count,
      hasChildren: folder.has_children,
      page: folder.page,
      folders: (folder.folders || []).map(folder => mapLibraryFolder(folder, styleLabels)),
      documents: (folder.documents || []).map(doc => mapLibraryDocument(doc, styleLabels)),
    };
  }

  // REQ-PAP-288 / DET-PAP-283: the first production slice owns the complete
  // library-to-Dialog interaction while the storage route lands separately.
  // It addresses documents and identities only by their stable ids, keeps the
  // source workspace open, and delegates every control to the canonical Signal
  // composition already reviewed in the Dialog catalogue.
  let copyIdentityDialog = el('copy-to-identity-dialog');
  let copyIdentitySource = null;
  let copyIdentityTarget = null;
  let copyIdentityOperation = null;
  let copyIdentityVersion = null;
  let copyIdentityBusy = false;
  let copyIdentityFeedback = null;
  let copyIdentityResult = null;

  function copyIdentityProfileName(profile) {
    return profile ? identityDisplayName(profile) : t('identity.unnamed');
  }

  function copyIdentityModel() {
    const active = identityProfiles.find(profile => profile.active);
    const sourceIdentityName = copyIdentityProfileName(active);
    const copy = Object.fromEntries([
      'eyebrow', 'title', 'completeTitle', 'copied', 'stay',
      'switchAndOpen', 'selected', 'boundaryTitle',
      'destination', 'noTargets', 'noTargetsSupporting', 'sharedTitle',
      'sharedDetail', 'immutableTitle', 'immutableDetail', 'caution', 'action',
    ].map(key => [key, t('copyIdentity.' + key)]));
    copy.boundaryDetail = t('copyIdentity.boundaryDetail', {
      document: copyIdentitySource?.title || t('docactions.untitled'),
      source: sourceIdentityName,
    });
    copy.completeDetail = t('copyIdentity.completeDetail', {
      identity: copyIdentityResult?.identityName || '',
      source: sourceIdentityName,
    });
    copy.count = t('copyIdentity.count', {
      count: identityProfiles.filter(profile => !profile.active).length,
    });
    return {
      className: 'dialog--medium',
      closeLabel: t('action.close'),
      documentTitle: copyIdentitySource?.title || '',
      sourceIdentityName,
      immutable: Boolean(copyIdentitySource?.immutable),
      shared: Boolean(copyIdentitySource?.shared),
      copy,
      identities: identityProfiles.map(profile => ({
        fingerprint: profile.fingerprint,
        displayName: copyIdentityProfileName(profile),
        active: Boolean(profile.active),
      })),
      targetFingerprint: copyIdentityTarget,
      busy: copyIdentityBusy,
      feedback: copyIdentityFeedback,
      result: copyIdentityResult,
    };
  }

  function renderCopyIdentityDialog(forceOpen = false) {
    const previous = copyIdentityDialog;
    const reopen = forceOpen || Boolean(previous?.open);
    const dialog = window.PapyrusDialogControllers.transition(previous, {
      Signal,
      document,
      id: 'copy-to-identity-dialog',
      state: copyIdentityResult ? 'Copy complete' : copyIdentityTarget ? 'Destination selected' : 'Choose destination',
      mode: 'application',
      model: copyIdentityModel(),
      actions: {
        'select-identity'({ dataset }) {
          if (copyIdentityBusy || !dataset.targetFingerprint) return;
          copyIdentityTarget = dataset.targetFingerprint;
          copyIdentityFeedback = null;
          renderCopyIdentityDialog();
        },
        async 'copy-document'() {
          if (copyIdentityBusy || !copyIdentitySource || !copyIdentityTarget) return;
          copyIdentityBusy = true;
          copyIdentityFeedback = null;
          renderCopyIdentityDialog();
          try {
            const response = await api('/documents/' + encodeURIComponent(copyIdentitySource.id) + '/copy-to-identity', {
              method: 'POST',
              ...(copyIdentityVersion != null ? { ifMatchToken: copyIdentityVersion } : { ifMatch: true }),
              body: JSON.stringify({
                target_fingerprint: copyIdentityTarget,
                operation_id: copyIdentityOperation,
              }),
            });
            const identity = response.identity || {};
            const copied = response.document || {};
            copyIdentityResult = {
              title: copied.title || copyIdentitySource.title,
              identityName: copyIdentityProfileName(identityProfiles.find(profile => profile.fingerprint === identity.fingerprint) || identity),
              identityFingerprint: identity.fingerprint || copyIdentityTarget,
              documentId: copied.id,
            };
          } catch (error) {
            if (error?.name === 'StaleDocumentError' && copyIdentitySource?.id) {
              copyIdentityVersion = versionTokens.get(copyIdentitySource.id) || null;
            }
            copyIdentityFeedback = { text: t('copyIdentity.failed', { message: error.message }), kind: 'error' };
          } finally {
            copyIdentityBusy = false;
            renderCopyIdentityDialog();
          }
        },
        'stay-here'({ dialog: owner }) {
          owner.close();
        },
        async 'switch-and-open'() {
          if (!copyIdentityResult?.identityFingerprint || !copyIdentityResult?.documentId) return;
          try {
            localStorage.setItem(OPEN_DOCUMENT_KEY + copyIdentityResult.identityFingerprint, copyIdentityResult.documentId);
          } catch (error) { /* a lost cursor does not weaken explicit selection */ }
          // REQ-PAP-346: explicit navigation takes precedence over saved tabs.
          sessionStorage.setItem(SEARCH_OPEN_KEY, JSON.stringify({ identity: copyIdentityResult.identityFingerprint, document: copyIdentityResult.documentId }));
          try {
            await api('/identities/' + encodeURIComponent(copyIdentityResult.identityFingerprint) + '/select', { method: 'POST' });
            window.location.reload();
          } catch (error) {
            sessionStorage.removeItem(SEARCH_OPEN_KEY);
            throw error;
          }
        },
      },
      dismiss: ({ dialog: owner }) => {
        if (!copyIdentityBusy) owner.close();
      },
      reportError: error => console.error(error),
    });
    copyIdentityDialog = dialog;
    if (reopen && !copyIdentityDialog.open) copyIdentityDialog.showModal();
    return copyIdentityDialog;
  }

  async function openCopyIdentityDialog(id, metadata = null) {
    const hit = metadata ? {kind:'document',item:metadata} : locateInLibrary(libraryLive.state, id);
    if (!hit || hit.kind !== 'document' || hit.item.archived) return false;
    copyIdentitySource = {
      id: hit.item.id,
      title: hit.item.title,
      immutable: Boolean(hit.item.immutable),
      shared: false,
    };
    copyIdentityTarget = null;
    copyIdentityOperation = crypto.randomUUID();
    copyIdentityVersion = null;
    copyIdentityBusy = false;
    copyIdentityFeedback = null;
    copyIdentityResult = null;
    try {
      await refreshIdentities();
      if (!versionTokens.has(hit.item.id)) {
        await api('/documents/' + encodeURIComponent(hit.item.id));
      }
      copyIdentityVersion = versionTokens.get(hit.item.id) || null;
      const [shares, verification] = await Promise.all([
        api('/documents/' + encodeURIComponent(hit.item.id) + '/shares'),
        hit.item.immutable
          ? Promise.resolve({ status: 'unrecorded' })
          : api('/documents/' + encodeURIComponent(hit.item.id) + '/verify'),
      ]);
      copyIdentitySource.shared = Boolean((shares.deliveries || []).length)
        || verification.status !== 'unrecorded';
    } catch (error) {
      copyIdentityFeedback = { text: t('copyIdentity.failed', { message: error.message }), kind: 'error' };
    }
    renderCopyIdentityDialog(true);
    return true;
  }

  // DET-PAP-341: the root is a folder whose id is empty. Every folder, including
  // the root, is read from the server. A refresh asks again for the windows
  // already shown. Load more asks for one further window and appends it.
  const libraryDocuments = new Map();
  const libraryNextCursor = new Map();
  const libraryArrived = new Map();
  let libraryPageScope = null;
  let libraryRefreshGeneration = 0;
  let libraryRetryTimer = null;
  let libraryCatalogueReady = false;
  function libraryPageDescriptor(folderId) {
    return {
      id: folderId,
      labels: { more: t('library.more'), retry: t('library.retry') },
      more: null,
    };
  }
  function invalidateLoadedDocuments() {
    libraryDocuments.clear();
    libraryNextCursor.clear();
    libraryArrived.clear();
  }
  // The archive response is already the server's answer for that one document.
  // Paint it before reading any other window. null removes the row.
  function paintDocumentChange(id, next) {
    const hit = locateInLibrary(libraryLive.state, id);
    if (hit && hit.kind === 'document') {
      if (next) Object.assign(hit.item, next);
      else if (hit.collection) hit.collection.splice(hit.index, 1);
    }
    for (const [folderId, documents] of libraryDocuments) {
      const index = documents.findIndex(doc => doc && doc.id === id);
      if (index < 0) continue;
      if (next) documents[index] = { ...documents[index], ...next, id };
      else documents.splice(index, 1);
      libraryDocuments.set(folderId, documents);
    }
    preserveLibraryScroll(() => updateSidebar({
      folders: libraryLive.state.folders,
      documents: libraryLive.state.documents,
      showArchived: sidebarModel.showArchived,
    }));
  }
  // Issue #1191: no list renders this state, so there is no scroll to keep.
  function preserveLibraryScroll(apply) { apply(); }
  async function workspaceDocuments(pageDocuments) {
    const ids = new Set(workspaceState.entries.map(entry => entry.documentId));
    try {
      const key = DocumentWorkspace.storageKey(activeFingerprint);
      const saved = JSON.parse((key && preferences.get(key)) || 'null');
      for (const id of saved?.workspace?.documentIds || []) if (typeof id === 'string') ids.add(id);
      const pending = JSON.parse(sessionStorage.getItem(SEARCH_OPEN_KEY) || 'null');
      if (pending?.identity === activeFingerprint) ids.add(pending.document);
      const legacy = rememberedDocumentId(); if (legacy) ids.add(legacy);
    } catch (_) { /* Existing deserialize owns corrupt local-memory recovery. */ }
    const known = new Map(pageDocuments.map(doc => [doc.id, doc]));
    const missing = [...ids].filter(id => id && !known.has(id));
    for (let i = 0; i < missing.length; i += 100) {
      const found = await api('/documents?ids=' + missing.slice(i, i + 100).map(encodeURIComponent).join(','));
      for (const doc of found) known.set(doc.id, doc);
    }
    return [...known.values()];
  }
  function libraryRevealDocumentId() {
    if (current?.id) return current.id;
    try {
      const pending = JSON.parse(sessionStorage.getItem(SEARCH_OPEN_KEY) || 'null');
      if (pending?.identity === activeFingerprint && typeof pending.document === 'string') return pending.document;
      const key = DocumentWorkspace.storageKey(activeFingerprint);
      const saved = JSON.parse((key && preferences.get(key)) || 'null');
      if (typeof saved?.workspace?.activeDocumentId === 'string') return saved.workspace.activeDocumentId;
    } catch (_) { /* A corrupt cursor is ignored by workspace restoration too. */ }
    return rememberedDocumentId();
  }
  async function refreshList() {
    if (typeof refreshReferenceWorkspace === 'function') void refreshReferenceWorkspace();
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible)await refreshLibraryWorkspace();
    const generation = ++libraryRefreshGeneration;
    const superseded = () => generation !== libraryRefreshGeneration;
    clearTimeout(libraryRetryTimer);
    const showArchived = sidebarModel.showArchived;
    const revealDocumentId = libraryRevealDocumentId();
    let revealFolderId = null;
    const scope = activeFingerprint + ':' + showArchived;
    if (libraryPageScope !== scope) {
      libraryDocuments.clear();
      libraryNextCursor.clear();
      libraryArrived.clear();
      libraryPageScope = scope;
    }
    // Every location is a folder. '' is the root folder. An open child is the
    // same read again, not a second kind of list.
    function abandonedFolder(folderId) {
      return { documents: [], folders: [], ready: false, page: libraryPageDescriptor(folderId) };
    }
    // Reveal walks later windows locally. Publishing them here would let a
    // response that has already been superseded refill the shared maps.
    async function includeOpenDocument(folderId, documents, cursor) {
      if (revealFolderId !== folderId || !revealDocumentId) return { documents, cursor, found: false };
      if (documents.some(doc => doc && doc.id === revealDocumentId)) {
        return { documents, cursor, found: true };
      }
      // One page that starts at the open document. Do not walk the pages before it.
      const more = await api('/library?view=window&limit=50&archived=' + showArchived
        + '&folder_id=' + encodeURIComponent(folderId)
        + '&reveal_document_id=' + encodeURIComponent(revealDocumentId));
      if (superseded()) return { documents, cursor, found: false, abandoned: true };
      const revealed = (more.documents || []).filter(doc => doc);
      if (!revealed.some(doc => doc.id === revealDocumentId)) {
        return { documents, cursor, found: false };
      }
      return { documents: revealed, cursor: more.next_cursor || null, found: true };
    }
    async function loadFolder(folderId) {
      const stored = libraryDocuments.get(folderId) || [];
      const reveal = !folderId && revealDocumentId
        ? '&reveal_document_id=' + encodeURIComponent(revealDocumentId) : '';
      const windowPath = after => '/library?view=window&limit=50&archived=' + showArchived
        + '&folder_id=' + encodeURIComponent(folderId)
        + (after ? '&after=' + encodeURIComponent(after) : '')
        + reveal;
      // A refresh reads again the span of rows the map remembers.
      let documents = [];
      let arrived = [];
      let page;
      {
        page = await api(windowPath(null));
        if (superseded()) return abandonedFolder(folderId);
        documents = (page.documents || []).filter(doc => doc);
        let cursor = page.next_cursor || null;
        while (cursor && documents.length < stored.length && page.ready !== false) {
          const more = await api(windowPath(cursor));
          if (superseded()) return abandonedFolder(folderId);
          const seen = new Set(documents.map(doc => doc.id));
          const fresh = (more.documents || []).filter(doc => doc && !seen.has(doc.id));
          if (!fresh.length) break;
          documents = documents.concat(fresh);
          cursor = more.next_cursor || null;
          page = { ...page, next_cursor: cursor, ready: page.ready !== false && more.ready !== false };
          if (more.ready === false) break;
        }
      }
      const folderPage = page.folders ? page : await api('/library?view=window&limit=50&archived=' + showArchived
        + '&folder_id=' + encodeURIComponent(folderId) + reveal);
      if (superseded()) return abandonedFolder(folderId);
      for (const ancestor of folderPage.reveal_ancestors || []) {
        if (!libraryLive.state.openIds.includes(ancestor)) libraryLive.state.openIds.push(ancestor);
      }
      if (folderId === '' && folderPage.reveal_folder_id != null) revealFolderId = String(folderPage.reveal_folder_id);
      const revealed = await includeOpenDocument(folderId, documents, page.next_cursor || null);
      if (revealed.abandoned || superseded()) return abandonedFolder(folderId);
      documents = revealed.documents;
      const folders = await Promise.all((folderPage.folders || []).map(async child => {
        const closed = {
          id: child.id, name: child.name, count: child.count, has_children: child.has_children,
          folders: [], documents: [],
        };
        if (!libraryLive.state.openIds.includes(child.id)) return closed;
        return { ...closed, ...await loadFolder(child.id) };
      }));
      // The awaits above are the gap. A move or newer refresh may have cleared
      // these maps; writing now would put the old page back for the next read.
      if (superseded()) return abandonedFolder(folderId);
      libraryDocuments.set(folderId, documents);
      if (revealed.cursor) libraryNextCursor.set(folderId, revealed.cursor);
      else libraryNextCursor.delete(folderId);
      if (arrived.length) libraryArrived.set(folderId, new Set(arrived));
      else libraryArrived.delete(folderId);
      const arrivedIds = libraryArrived.get(folderId) || new Set();
      return {
        documents: documents.map(doc => arrivedIds.has(doc.id) ? { ...doc, arrived: true } : doc),
        folders,
        ready: folderPage.ready !== false && page.ready !== false,
        page: libraryPageDescriptor(folderId),
      };
    }
    const [designs, tree] = await Promise.all([
      api('/designs'),
      loadFolder(''),
    ]);
    if (generation !== libraryRefreshGeneration) return [];
    const styleLabels = new Map(designs.map(design => [design.name, design.label]));
    const folders = (tree.folders || []).map(folder => mapLibraryFolder(folder, styleLabels));
    const documents = (tree.documents || []).map(doc => mapLibraryDocument(doc, styleLabels));
    libraryCatalogueReady = tree.ready;
    libraryLive.state.folders = folders;
    libraryLive.state.documents = documents;
    libraryLive.state.showArchived = showArchived;
    preserveLibraryScroll(() => updateSidebar({ folders, documents, showArchived, page: tree.page }));
    libraryArrived.clear();
    const collect = node => [...(node.documents || []), ...(node.folders || []).flatMap(collect)];
    const docs = await workspaceDocuments(collect(tree));
    if (generation !== libraryRefreshGeneration) return [];
    for (const doc of docs) workspaceMetadata.set(doc.id, doc);
    renderDocumentTabs();
    if (!tree.ready && workspaceStartupReady) libraryRetryTimer = setTimeout(() => refreshList().catch(libraryBrowseFailure), 500);
    return docs;
  }
  async function loadInitialLibrary() {
    // REQ-PAP-346 / DET-PAP-341: never expose a partly restored workspace.
    // Failed requests reach startup recovery; preparation remains visible.
    for (;;) {
      const docs = await refreshList();
      if (libraryCatalogueReady) return docs;
      await new Promise(resolve => setTimeout(resolve, 500));
    }
  }
  function libraryBrowseFailure(error) {
    status(error.message, true);
    updateSidebar({ page: { status: t('library.failed'), labels: { retry: t('library.retry') }, retry: () => refreshList().catch(libraryBrowseFailure) } });
  }

  let searchTimer = null;
  let searchGeneration = 0;
  let searchRequest = null;
  const SEARCH_OPEN_KEY = 'papyrus-search-open';

  function searchDetail(result) {
    return [result.identity_label, result.folder_path, String(result.modified_at || '').slice(0, 10),
      result.archived ? t('search.archived') : '', result.immutable ? t('search.immutable') : '']
      .filter(Boolean).join(' · ');
  }

  let searchPollDelay = 250;
  let lastSearchProgress = '';
  let searchRepairing = false;

  function exclusionSummary(identities) {
    const totals = { unreadable: 0, too_large: 0, token_limit: 0, passage_limit: 0, projection_failed: 0 };
    for (const identity of identities) {
      const reasons = identity.exclusion_reasons || {};
      for (const key of Object.keys(totals)) totals[key] += Number(reasons[key] || 0);
    }
    const parts = [];
    for (const [key, count] of Object.entries(totals)) {
      if (count) parts.push(t('search.reason.' + key, { count }));
    }
    return parts.join(' · ');
  }

  function projectSearchState(response, results) {
    const identities = response.identities || [];
    const queryErrors = identities.filter(identity => identity.query_outcome !== 'complete');
    const failed = identities.filter(identity => identity.health === 'failed');
    const preparing = identities.filter(identity => identity.health === 'dirty' || identity.health === 'rebuilding');
    const partial = identities.filter(identity => identity.health === 'partial');
    // Pending invalidations use Partial with zero exclusions. That is unfinished
    // indexing, not a document the index permanently cannot read.
    // CONFORMANCE: REQ-PAP-305 / ST-PAP-239
    // COUNTEREXAMPLE: a body that is still pending is shown as a finished empty
    // search and the same query is never repeated after indexing completes.
    const pendingPartial = partial.filter(identity => Number(identity.excluded_documents || 0) === 0);
    const excludedPartial = partial.filter(identity => Number(identity.excluded_documents || 0) > 0);
    let state = 'ready';
    let statusText = results.length ? t('search.count', { count: results.length }) : '';
    let emptyTitle = t('search.none');
    let emptySupporting = t('search.noneHint');
    let actionLabel = null;
    let actionKind = null;
    let progress = null;
    if (queryErrors.length) {
      state = 'query_error';
      statusText = queryErrors.some(identity => identity.query_outcome === 'timed_out')
        ? t('search.queryTimeout') : t('search.queryFailed');
      emptyTitle = t('search.queryEmpty');
      emptySupporting = t('search.retryQueryHint');
      actionLabel = t('search.retryQuery');
      actionKind = 'query';
    } else if (failed.length) {
      state = 'index_error';
      statusText = t('search.failed');
      emptyTitle = t('search.unavailableEmpty');
      emptySupporting = t('search.unavailableHint');
      if (failed.some(identity => identity.retryable)) {
        actionLabel = t('search.retry');
        actionKind = 'index';
      }
    } else if (preparing.length || (pendingPartial.length && !excludedPartial.length)) {
      state = 'preparing';
      const allKnown = preparing.length > 0 && preparing.every(identity => identity.total_documents != null);
      const processed = preparing.reduce((sum, identity) => sum + Number(identity.processed_documents || 0), 0);
      const total = allKnown ? preparing.reduce((sum, identity) => sum + Number(identity.total_documents || 0), 0) : null;
      const label = total == null ? t('search.preparing') : t('search.preparingProgress', { processed, total });
      statusText = label;
      progress = { processed, total, label };
      emptyTitle = t('search.preparingEmpty');
      emptySupporting = t('search.preparingHint');
    } else if (excludedPartial.length) {
      state = 'partial';
      const excluded = excludedPartial.reduce((sum, identity) => sum + Number(identity.excluded_documents || 0), 0);
      const reasons = exclusionSummary(partial);
      statusText = [t('search.partial'), t('search.excluded', { count: excluded }), reasons].filter(Boolean).join(' · ');
      emptyTitle = t('search.partialEmpty');
      emptySupporting = t('search.partialHint');
    }
    if (response.has_more) {
      const more=t('search.more', {count:results.length});
      statusText=state==='ready' ? more : [statusText,more].filter(Boolean).join(' · ');
    }
    return { state, statusText, emptyTitle, emptySupporting, actionLabel, actionKind, progress, preparing: preparing.concat(pendingPartial) };
  }

  async function runLibrarySearch() {
    const generation = ++searchGeneration;
    searchRequest?.abort();
    const request = new AbortController();
    searchRequest = request;
    const search = sidebarModel.search;
    const query = String(search.query || '').trim();
    if (Array.from(query).length < 2) {
      clearTimeout(searchTimer);
      searchPollDelay = 250;
      lastSearchProgress = '';
      updateSidebar({ search: {
        ...search, active: false, state: 'ready', results: [], status: query ? t('search.minimum') : '',
        error: false, progress: null, actionLabel: null, actionKind: null, retryLabel: null,
      } });
      await refreshList();
      return;
    }
    updateSidebar({ search: { ...search, active: true, status: t('search.searching'), error: false, retryLabel: null } });
    try {
      const response = await api('/library/search?q=' + encodeURIComponent(query)
        + '&scope=' + (search.allIdentities ? 'all' : 'active')
        + '&archived=' + Boolean(sidebarModel.showArchived) + '&limit=50', {signal:request.signal});
      if (generation !== searchGeneration) return;
      const results = (response.results || []).map(result => ({
        documentId: result.document_id,
        identityRef: result.identity_ref,
        title: result.title,
        detail: searchDetail(result),
        snippet: (result.snippet || []).map(fragment => ({ text: fragment.text, highlighted: Boolean(fragment.highlighted) })),
        accessibleLabel: [result.title, searchDetail(result), (result.snippet || []).map(fragment => fragment.text).join('')]
          .filter(Boolean).join(' · '),
      }));
      const projected = projectSearchState(response, results);
      updateSidebar({ search: {
        ...search, active: true, results,
        state: projected.state, status: projected.statusText,
        emptyTitle: projected.emptyTitle, emptySupporting: projected.emptySupporting,
        error: projected.state === 'query_error' || projected.state === 'index_error',
        progress: projected.progress, actionLabel: projected.actionLabel, actionKind: projected.actionKind,
        retryLabel: null,
      } });
      if (projected.preparing.length) {
        const progressKey = projected.preparing.map(identity => [identity.identity_ref, identity.generation, identity.phase, identity.processed_documents, identity.total_documents].join(':')).join('|');
        searchPollDelay = progressKey === lastSearchProgress ? Math.min(2000, searchPollDelay * 2) : 250;
        lastSearchProgress = progressKey;
        clearTimeout(searchTimer);
        searchTimer = setTimeout(() => runLibrarySearch(), searchPollDelay);
      } else {
        searchPollDelay = 250;
        lastSearchProgress = '';
      }
    } catch (_) {
      if (generation !== searchGeneration) return;
      updateSidebar({ search: {
        ...search, active: true, state: 'query_error', results: [], status: t('search.queryFailed'), error: true,
        emptyTitle: t('search.queryEmpty'), emptySupporting: t('search.retryQueryHint'),
        progress: null, actionLabel: t('search.retryQuery'), actionKind: 'query', retryLabel: null,
      } });
    }
  }

  sidebarHooks.searchInput = query => {
    ++searchGeneration;
    searchRequest?.abort();
    const search = { ...sidebarModel.search, query };
    updateSidebar({ search });
    clearTimeout(searchTimer);
    if (Array.from(String(query || '').trim()).length < 2) {
      void runLibrarySearch();
      return;
    }
    searchTimer = setTimeout(() => runLibrarySearch(), 180);
  };
  sidebarHooks.searchScope = allIdentities => {
    clearTimeout(searchTimer);
    try { localStorage.setItem(SEARCH_SCOPE_KEY, String(Boolean(allIdentities))); }
    catch { /* An unavailable preference store must not prevent this search. */ }
    updateSidebar({ search: { ...sidebarModel.search, allIdentities: Boolean(allIdentities) } });
    runLibrarySearch();
  };
  sidebarHooks.searchRetry = async () => {
    if (searchRepairing) return;
    searchRepairing = true;
    updateSidebar({ search: {
      ...sidebarModel.search, state: 'preparing', status: t('search.preparing'), error: false,
      progress: { processed: 0, total: null, label: t('search.preparing') }, actionLabel: null, actionKind: null,
    } });
    try {
      await api('/library/search/rebuild?scope=' + (sidebarModel.search.allIdentities ? 'all' : 'active'), { method: 'POST' });
      await runLibrarySearch();
    } catch (_) {
      updateSidebar({ search: {
        ...sidebarModel.search, state: 'index_error', status: t('search.failed'), error: true,
        progress: null, actionLabel: t('search.retry'), actionKind: 'index',
      } });
    } finally {
      searchRepairing = false;
    }
  };
  sidebarHooks.searchAction = kind => {
    if (kind === 'query') {
      clearTimeout(searchTimer);
      void runLibrarySearch();
    } else {
      void sidebarHooks.searchRetry();
    }
  };
  sidebarHooks.searchOpen = async result => {
    if (result.identityRef && result.identityRef !== activeFingerprint) {
      // REQ-PAP-283 / UT-PAP-512: refuse before changing identity or handoff.
      if (speechOwnsActiveDocument()) { status(t('workspace.speechLocked'), true); return; }
      try {
        sessionStorage.setItem(SEARCH_OPEN_KEY, JSON.stringify({ identity: result.identityRef, document: result.documentId }));
        await api('/identities/' + encodeURIComponent(result.identityRef) + '/select', { method: 'POST' });
        window.location.reload();
      } catch (error) {
        sessionStorage.removeItem(SEARCH_OPEN_KEY);
        status(error.message, true);
      }
      return;
    }
    const opened = await openDoc(result.documentId).catch(error => {
      status(error.message, true);
      return false;
    });
    if (opened === false) return;
    // The document now lives in its folder. Search results are not that folder.
    updateSidebar({ search: {
      ...sidebarModel.search, query: '', active: false, results: [], status: '',
      error: false, progress: null, actionLabel: null, actionKind: null,
    } });
    await refreshList().catch(libraryBrowseFailure);
  };


  async function applyArchiveState(doc, archived) {
    const applyArchive = async () => {
      const meta = await api('/documents/' + doc.id + '/archive', {
        method: 'POST', ifMatch: true, body: JSON.stringify({ archived }),
      });
      if (current && current.id === doc.id) { current = { ...current, ...meta }; }
      status(t(archived ? 'docactions.archived' : 'docactions.restored', { title: doc.title }));
    };
    try {
      await applyArchive();
      return true;
    } catch (e) {
      if (e instanceof StaleDocumentError) {
        const outcome = t(archived ? 'docactions.notArchived' : 'docactions.notRestored', { title: doc.title });
        await handleStaleWrite(e, doc.id, outcome, applyArchive);
        return false;
      }
      throw e;
    }
  }

  async function deleteArchivedDocument(doc) {
    if (current && current.id === doc.id && speechOwnsActiveDocument()) {
      status(t('workspace.speechLocked'), true);
      return false;
    }
    if (!(await appConfirm(t('confirm.cannotUndo'), t('confirm.yesDelete'), t('confirm.noKeep'), 'danger-primary', true, t('docactions.deletePrompt', { title: doc.title })))) return false;
    await api('/documents/' + doc.id, { method: 'DELETE' });
    workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'close', documentId: doc.id });
    delete documentProfiles[doc.id];
    delete documentZooms[doc.id];
    if (typeof deleteDocumentFindState === 'function') deleteDocumentFindState(doc.id);
    persistWorkspace(); renderDocumentTabs();
    if (current && current.id === doc.id) {
      current = null; currentBody = ''; hideReviewPane();
      if (typeof renderReferenceNavigation === 'function') renderReferenceNavigation();
      if (typeof resetEntryFollow === 'function') resetEntryFollow();
      renderCanvas(false); refreshSelfStyled();
      currentPublication = null; showDocumentVersion();
      clearExportState();
      updateHeader({ title: '' }); chatlog.innerHTML = ''; lastMsgDay = null; lastMsgHour = null; setDocEnabled(false);
      // REQ-PAP-359 (issue #1191): with nothing left open, the Library is shown.
      if (workspaceState.activeDocumentId) await openDoc(workspaceState.activeDocumentId);
      else await showLibraryWorkspace();
    }
    status(t('docactions.deleted', { title: doc.title }));
    return true;
  }

  // Issue #1191: where a document or folder sits in the loaded library state
  // (formerly the older list's tree module). Root documents have no parent.
  function locateInLibrary(state, id) {
    let found = null;
    (state.documents || []).forEach((doc, index) => {
      if (doc.id === id) found = { kind: 'document', item: doc, collection: state.documents, index, parent: null };
    });
    const walk = (folders, parent) => {
      for (const folder of folders || []) {
        if (found) return;
        if (folder.id === id) {
          const collection = parent ? (parent.folders || (parent.folders = [])) : state.folders;
          found = { kind: 'folder', item: folder, collection, index: collection.indexOf(folder), parent };
          return;
        }
        (folder.documents || []).forEach((doc, index) => {
          if (doc.id === id) found = { kind: 'document', item: doc, collection: folder.documents, index, parent: folder };
        });
        walk(folder.folders, folder);
      }
    };
    walk(state.folders, null);
    return found;
  }

  function folderIdForDocument(id) {
    const hit = locateInLibrary(libraryLive.state, id);
    return hit && hit.parent ? hit.parent.id : null;
  }



  Object.assign(libraryLive, {
    refresh() {
      return refreshList().catch(error => status(error.message, true));
    },
    async rename(kind, id, name, options = {}) {
      try {
        if (kind === 'folder') {
          await api('/library/folders/' + id, { method: 'PATCH', body: JSON.stringify({ name }) });
          status(t('docactions.renamed', { title: name, name }));
          libraryLive.state.editingId = null;
          await refreshList();
          return true;
        }
        let acceptedMeta = null;
        const applyRename = async () => {
          const meta = await api('/documents/' + id, {
            method: 'PUT',
            ifMatch: true,
            body: JSON.stringify({ title: name }),
          });
          acceptedMeta = meta;
          if (current && current.id === meta.id) {
            current = { ...current, ...meta };
            updateHeader({ title: meta.title });
            markDocumentModified();
          }
          updateWorkspaceEntry(meta.id, { title: meta.title });
          status(t('docactions.renamed', { title: meta.title }));
          return meta;
        };
        try {
          await applyRename();
        } catch (error) {
          if (!(error instanceof StaleDocumentError)) throw error;
          const outcome = t('docactions.renameNotApplied', { title: name });
          const applied = await handleStaleWrite(error, id, outcome, applyRename);
          if (!applied || !acceptedMeta) throw new Error(outcome);
        }
        libraryLive.state.editingId = null;
        await refreshList();
        return true;
      } catch (error) {
        status(error.message, true);
        if (options.throwOnFailure) throw error;
        return false;
      }
    },
    openDocument(id) {
      return openDoc(id).catch(error => status(error.message, true));
    },
    async deleteFolder(id, metadata = null) {
      const hit = metadata ? {kind:'folder',item:metadata} : locateInLibrary(libraryLive.state, id);
      if (!hit || hit.kind !== 'folder') return false;
      try {
        // REQ-PAP-346: emptiness needs one member, not a complete library scan.
        const contents = await api('/library?view=window&limit=1&archived=true&folder_id=' + encodeURIComponent(id));
        if (!contents.ready) {
          status(t('library.preparing'), true);
          return false;
        }
        if ((contents.folders || []).length || (contents.documents || []).length) {
          status(t('folders.errorNotEmpty'), true);
          return false;
        }
        if (!(await appConfirm(t('folders.deleteDetail'), t('action.delete'), t('action.cancel'), 'danger-primary', true, t('folders.deletePrompt', { name: hit.item.name })))) {
          return false;
        }
        await api('/library/folders/' + id, { method: 'DELETE' });
        libraryLive.state.openIds = libraryLive.state.openIds.filter(openId => openId !== id);
        await refreshList();
        status(t('folders.deleted', { name: hit.item.name }));
        return true;
      } catch (error) {
        status(error.message, true);
        return false;
      }
    },
    // Issue #1191: the older list's creation, archive and drag methods are removed.
  });

  // The design CSS is injected into the canvas srcdoc (DET-PAP-009 3);
  // the frame's <body data-papyrus-body> matches the saved file's selector.
  async function loadDesignCss(name) {
    document.getElementById('design-style').textContent = await fetchDesignCss(name);
  }
  async function fetchDesignCss(name) {
    const res = await fetch('/api/designs/' + name + '/css', {
      headers: { 'Authorization': 'Bearer ' + token },
    });
    if (!res.ok) throw new Error(t('statusmsg.designCssUnavailable', { name }));
    return res.text();
  }

  // REQ-PAP-090 / DD-125 / DET-PAP-009 3l (issue #326): which document reopens.
  //
  // Switching identity reloads the whole editor, and the editor used to open
  // `docs[0]` — the most recently *modified* document. Reading a document does
  // not modify it, so that entry is a fixed point: the document the author is
  // working in can never become the one that reopens, and a user moving between
  // two identities is returned to the same wrong document in both directions.
  //
  // The memory is device-local and keyed by the complete fingerprint, so it is
  // structurally impossible to present one identity with another's document id
  // (DD-125). It reaches no document bytes, no signature, no ledger record and
  // no peer. `localStorage` can be unavailable or full; losing the cursor is
  // never worth failing a boot or an open, so both sides swallow.
  const OPEN_DOCUMENT_KEY = 'papyrus-open-document:';
  let activeFingerprint = null;
  function rememberOpenDocument(id) {
    if (!activeFingerprint || !id) return;
    try { localStorage.setItem(OPEN_DOCUMENT_KEY + activeFingerprint, id); } catch (error) { /* a lost cursor is not a failed open */ }
  }
  function rememberedDocumentId() {
    if (!activeFingerprint) return null;
    try { return localStorage.getItem(OPEN_DOCUMENT_KEY + activeFingerprint); } catch (error) { return null; }
  }
  // The remembered document *iff* it is still in this identity's library:
  // deleted, or belonging to another identity, falls through to the newest one,
  // so the failure mode is the previous behaviour rather than an empty
  // workspace.
  // REQ-PAP-282 / UT-PAP-511: explicit navigation precedes saved workspace selection.
  function consumeSearchDocument(docs) {
    let raw;
    try {
      raw = sessionStorage.getItem(SEARCH_OPEN_KEY);
      sessionStorage.removeItem(SEARCH_OPEN_KEY);
      const pending = JSON.parse(raw || 'null');
      return pending && pending.identity === activeFingerprint
        ? docs.find(doc => doc.id === pending.document) || null : null;
    } catch (error) { return null; }
  }
  function documentToOpen(docs) {
    const remembered = rememberedDocumentId();
    return (remembered && docs.find(doc => doc.id === remembered)) || docs[0];
  }

  // REQ-PAP-037 / DET-PAP-130 (issue #326): the canvas stops taking pointer
  // events while the list is open, so that the one surface no listener can see
  // still dismisses the drawer. `pointer-events: none` stops the wheel as well
  // as the click, so a drawer left behind leaves the document inert —
  // unscrollable, unclickable, uncommentable — while the page looks entirely
  // normal and nothing on screen connects the two. Closing the list is
  // therefore an obligation of every path that opens a document, which is why
  // this runs in `openDoc`'s `finally` rather than after its last `await`.
  function dismissLibrary() {
    // Issue #1191: no list drawer remains; a document view keeps only the drawers it may own.
    if (typeof backdropEl !== 'undefined') backdropEl.hidden = !(document.body.classList.contains('chat-open') || document.body.classList.contains('rail-open'));
  }

  async function openDoc(id, options = {}) {
    openDoc._depth = (openDoc._depth || 0) + 1;
    if (typeof document !== 'undefined' && document.documentElement?.toggleAttribute) {
      document.documentElement.toggleAttribute('data-papyrus-document-loading', true);
    }
    try {
    // REQ-PAP-286 / UT-PAP-514: a caller that owns its origin keeps it through
    // every awaited preflight; its own presentation then owns the handoff ticket.
    const originCurrent=()=>!options.ownsOrigin||options.ownsOrigin();
    if(!originCurrent())return false;
    if (typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return false;
    if(!originCurrent())return false;
    // REQ-PAP-368 (issue #1191): opening a document from anywhere leaves Settings.
    if(typeof settingsVisible!=='undefined'&&settingsVisible)await headerHooks.leaveSettings?.();
    if(typeof peopleVisible!=='undefined'&&peopleVisible)headerHooks.leavePeople?.();
    if(typeof sharingVisible!=='undefined'&&sharingVisible)headerHooks.leaveSharing?.();
    // Issue #1731 (REQ-PAP-418): a document opens in the Store's place.
    if(typeof storeVisible!=='undefined'&&storeVisible)headerHooks.leaveStore?.();
    // REQ-PAP-314 / DET-PAP-309: switch the content and complete chat together.
    if(typeof designWorkspaceEntering==='function' && designWorkspaceEntering())return false;
    if(typeof designWorkspaceOpen==='function' && designWorkspaceOpen()){
      await closeDesignWorkspace();
      if(!originCurrent()||designWorkspaceOpen())return false;
    }
    if(!originCurrent())return false;
    // REQ-PAP-356 / UT-PAP-654: the admitted Library exit intentionally
    // changes its binding. Complete origin preflight first, then hand off
    // synchronously to the document presentation's identity/ticket guard.
    if(typeof libraryWorkspaceVisible!=='undefined'&&libraryWorkspaceVisible&&!hideLibraryWorkspace({restore:false}))return false;
    resetComposerDropState();
    if (typeof resetVersionTimeline === 'function') resetVersionTimeline();
    const identity=activeFingerprint;
    let presentationTicket=null;
    const presentOwned=async()=>{
      const presenting=presentDocument(id,options);
      presentationTicket=documentPresentation;
      await presenting;
      return identity===activeFingerprint&&documentPresentationIsCurrent(presentationTicket)&&current?.id===id;
    };
    try {
      if (current && current.id === id) {
        // Current-document Library opens remain a refresh boundary.
        if (options.refreshCurrent !== false && !await presentOwned())return false;
        if (!current || current.id !== id) return false;
        workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'open-or-activate', documentId: id, entry: { title: current.title } });
        persistWorkspace(); renderDocumentTabs();
        return true;
      }
      if (!documentSwitchAllowed(id)) return false;
      if(!await presentOwned())return false;
      if (selectedTurnActive()) {
        setChatEnabled(false);
        updateChatComposer({ busy: true, disabled: false });
      }
      reconcileTurnComposer();
      workspaceState = DocumentWorkspace.reduce(workspaceState, { type: 'open-or-activate', documentId: id, entry: { title: current.title } });
      persistWorkspace(); renderDocumentTabs();
      return true;
    } finally {
      if(identity===activeFingerprint&&(presentationTicket===null||documentPresentationIsCurrent(presentationTicket)))dismissLibrary();
    }
    } finally {
      openDoc._depth = Math.max(0, (openDoc._depth || 1) - 1);
      if (typeof document !== 'undefined' && document.documentElement?.toggleAttribute) {
        document.documentElement.toggleAttribute(
          'data-papyrus-document-loading',
          openDoc._depth > 0 || (typeof documentPresentationPending !== 'undefined' && documentPresentationPending !== 0),
        );
      }
    }
  }

  var documentPresentationPending = 0;
  async function presentDocument(id, options = {}) {
    if (typeof designApplyTarget !== 'undefined' && designApplyTarget && designApplyTarget !== id && typeof hideDesignApplyProgress === 'function') {
      hideDesignApplyProgress();
    }
    if (typeof flushDocumentZoomPersist === 'function') flushDocumentZoomPersist();
    referenceDocumentNavigation(id);
    // DET-PAP-140: boot restore of the working draft must not hide a review
    // the author already opened. A different document still replaces it.
    if (activeReceivedReview) {
      const reviewDoc = activeReceivedReview.current_document;
      if (reviewDoc && reviewDoc.id === id) return;
    }
    captureConversationView();
    const identity=activeFingerprint;
    const ticket = beginDocumentPresentation();
    const ownsPresentation=()=>identity===activeFingerprint&&documentPresentationIsCurrent(ticket);
    documentPresentationPending = ticket;
    if (typeof document !== 'undefined' && document.documentElement?.toggleAttribute) {
      document.documentElement.toggleAttribute('data-papyrus-document-loading', true);
    }
    options.onPresentationOwner?.(activeConversationBinding());
    updateChatComposer({});
    updateHeader({designs:{enabled:false}});
    try {
      setDocEnabled(false);
      if (libraryLive.state.editingId && libraryLive.state.editingId !== id) libraryLive.state.editingId = null;
      if (versionDialog.open) closeVersionDialog();
      const doc = await api('/documents/' + id);
      if (!ownsPresentation()) return;
      // Stage required conversation/content reads before committing the destination.
      const [css, history, sources] = doc.immutable ? [null, null, null] : await Promise.all([
        fetchDesignCss(doc.design), readConversationHistory(id), api('/documents/' + id + '/sources'),
      ]);
      if (!ownsPresentation()) return;
      captureConversationView();
      resetConversationProjection();
      activeReceivedReview = null;
      current = doc;
      if (typeof renderReferenceNavigation === 'function') renderReferenceNavigation();
      if (typeof resetEntryFollow === 'function') resetEntryFollow(doc.id);
      chatlog.replaceChildren();chatSources=[];renderSources();
      reconcileTurnComposer();
      restoreConversationView();
      options.onPresentationOwner?.(activeConversationBinding());
      currentExport = null;
      showExportState();
      projectDocumentProfile(doc.id);
      updateHeader({ title: doc.title });
      updateHeader({ designSelect: { value: doc.design } });
      currentBody = doc.body_html;
      if (doc.immutable) {
        // DET-PAP-380: the reader's entries are part of what the canvas shows.
        await loadReaderEntries(doc.id);
        if (!ownsPresentation()) return;
        renderReceivedCanvas(doc.source_html);
        if (typeof renderDropStatusBanner === 'function') renderDropStatusBanner();
        currentPublication = null;
        if (typeof refreshReceivedVersionBadge === 'function') refreshReceivedVersionBadge();
        else {
          const version = doc.pedigree && doc.pedigree.root.version;
          const view = typeof readerEntryViews !== 'undefined' ? readerEntryViews.get(doc.id) : null;
          showDocumentVersionState({ kind: 'received', version, entries: Boolean(view && view.entries), actionable: false });
        }
        setDocEnabled(false);
        setChatEnabled(false);
        await showLocalReviewPane(doc);
        if (!ownsPresentation()) return;
        patchHeaderAction('clone', { label: t('docactions.createEditableClone') });
      } else {
        hideReviewPane();
        document.getElementById('design-style').textContent = css;
        if (!ownsPresentation()) return;
        renderCanvas(false);
        if (typeof renderDropStatusBanner === 'function') renderDropStatusBanner();
        refreshSelfStyled();
        chatinput.placeholder = CHAT_PLACEHOLDER;
        await loadHistory(id, null, history);
        if (!ownsPresentation()) return;
        chatSources = sources.sources || []; renderSources();
        if (typeof refreshReferenceWorkspace === 'function') refreshReferenceWorkspace();
        if (!ownsPresentation()) return;
        refreshModelSubmissionAvailability();
        await refreshDocumentVersion().catch(() => {});
        if (!ownsPresentation()) return;
        await refreshDocumentHistory().catch(() => {});
        if (!ownsPresentation()) return;
        await refreshExportState().catch(() => {});
        if (!ownsPresentation()) return;
        patchHeaderAction('clone', { label: t('header.clone') });
      }
      // REQ-PAP-346 / DET-PAP-341: opening is a scoped read. Re-fetching the
      // complete library here kept context dragging disabled after hydration.
      if (!doc.immutable && !doc.waiting_drop) setChatEnabled(!selectedTurnActive());
      reconcileTurnComposer();
      // DET-PAP-009 3l: recorded once the document is genuinely open, so a
      // document that could not be opened is never the one Papyrus tries again
      // at every boot.
      rememberOpenDocument(doc.id);
      updateWorkspaceEntry(doc.id, { title: doc.title });
      currentFolderId = folderIdForDocument(doc.id);
      status(t('docactions.opened', { title: doc.title }));
      renderReferenceNavigation();
      if (!doc.immutable) setDocEnabled(!selectedTurnActive());
      chatFollow.restore(conversationState().follow, { newMessages: Boolean(conversationState().turn) });
      prepareOpenAiInsight().catch(() => {});
      // REQ-PAP-363 (issue #1092): an unfinished conversation is offered again.
      if (!doc.immutable && typeof offerRecoveredAmbient === 'function') offerRecoveredAmbient(doc.id).catch(() => {});
      if (typeof pollEntryFollow === 'function') pollEntryFollow(doc.id).catch(() => {});
      if (typeof startDocumentEventStream === 'function') startDocumentEventStream(doc.id);
    } catch (error) {
      if (ownsPresentation() && current && !current.immutable) {
        await restoreHelperJobs();
        if (ownsPresentation() && helpersWorking) startHelperEvents(current.id).catch(() => {});
      }
      throw error;
    } finally {
      if (documentPresentationPending === ticket) {
        documentPresentationPending = 0;
        if (typeof document !== 'undefined' && document.documentElement?.toggleAttribute) {
          document.documentElement.toggleAttribute(
            'data-papyrus-document-loading',
            typeof openDoc === 'function' && openDoc._depth > 0,
          );
        }
        if (ownsPresentation()) {
          if (current && !current.immutable) { setChatEnabled(!selectedTurnActive()); setDocEnabled(!selectedTurnActive()); }
          reconcileTurnComposer();
        }
        if (ownsPresentation()) updateHeader({designs:{enabled:designWorkspaceNavigationReady()}});
      }
    }
  }

  // REQ-PAP-019: replay the document's stored dialog history on open.
  // REQ-PAP-109 / DET-PAP-078: the localized wording for a Papyrus-authored
  // condition. One helper for both the live `done` render and the history
  // render, so a reload cannot swap the user's language for the server's
  // English. `t` returns the key itself for a code no catalog knows; that is
  // the signal to keep the stored English text, which is a better fallback
  // than showing a raw key.
  // The empty-reply placeholders reuse the wording the live render already
  // uses, so the same sentence is never written twice in nine catalogs.
  const NOTICE_KEYS = {
    unapplied: 'chat.notice.unapplied',
    stopped: 'chat.notice.stopped',
    interrupted: 'chat.notice.interrupted',
    updated: 'chat.updated',
    no_reply: 'chat.noReply',
    image_unresolved: 'chat.notice.imageUnresolved',
    review_anchor_conflict: 'review.conflictNeedsDecision',
    plan_paused: 'chat.notice.planPaused',
  };
  function noticeWording(code, storedText) {
    const key = code && NOTICE_KEYS[code];
    if (!key) return storedText;
    const wording = t(key);
    return wording === key ? storedText : wording;
  }
  async function readConversationHistory(id, contentOwner = null) {
    const base = contentOwner ? contentOwner.apiBase : '/documents/' + id;
    return Promise.all([
      contentOwner ? contentOwner.history() : api(base + '/chat'),
      api(base + '/source-access'), api(base + '/model-upload-access'),
      api(base + '/helper-jobs').catch(() => ({ jobs: [] })),
    ]);
  }
  async function loadHistory(id, contentOwner = null, staged = null) {
    const owner=contentOwner || activeConversationBinding();
    if(!owner.ownsView())return;
    const [turns, accesses, uploads, helperJobs] = staged || await readConversationHistory(id, contentOwner);
    if(!owner.ownsView())return;
    const state = conversationState(owner);
    const projection = DocumentWorkspace.historyProjection(turns, state.turn);
    state.historyCount = turns.length;
    chatlog.innerHTML = ''; lastMsgDay = null; lastMsgHour = null;
    let latestMessage = null;
    const timeline = [
      ...projection.turns.map(turn => ({ kind: 'turn', timestamp: turn.timestamp, value: turn })),
      ...accesses.map(access => ({ kind: 'access', timestamp: access.timestamp, value: access })),
      ...uploads.map(upload => ({ kind: 'upload', timestamp: upload.timestamp, value: upload })),
      ...(helperJobs.jobs || []).map(job => ({
        kind: 'helper-job',
        timestamp: job.started_at || '',
        value: job,
      })),
    ].sort((a, b) => String(a.timestamp).localeCompare(String(b.timestamp)));
    const translate = t;
    for (const item of timeline) {
      if (item.kind === 'turn') {
        const t = item.value;
        if (t.role !== 'user' && t.route) routeMsg(t.route);
        // REQ-PAP-423 / DET-PAP-428 rule 4: a stored plan sits before its reply.
        if (t.role !== 'user' && t.plan && !contentOwner) {
          chatlog.appendChild(PapyrusDeliveryPlan.render(
            PapyrusDeliveryPlan.project(t.plan, { live: false, t: translate }), { document, Signal, t: translate }));
        }
        // REQ-PAP-459 / DET-PAP-482: stored clarifying-question exchanges render before their reply across all workspaces.
        if (t.role !== 'user' && Array.isArray(t.questions) && typeof PapyrusChatQuestions !== 'undefined') {
          for (const exchange of t.questions) {
            chatlog.appendChild(PapyrusChatQuestions.renderSummary(
              PapyrusChatQuestions.projectSummary(exchange, { t: translate }), { document, Signal, t: translate }));
          }
        }
        const message = chatMsg(
          t.role === 'user' ? 'user' : 'assistant',
          noticeWording(t.notice, t.text),
          false,
          t.timestamp,
          t.role === 'user'
            ? {
                comment_reference: t.comment_reference || null,
                mentions: Array.isArray(t.mentions) ? t.mentions : [],
                skills: Array.isArray(t.skills) ? t.skills : [],
              }
            : null,
        );
        if (contentOwner && t.role !== 'user' && t.library_items && typeof renderLibraryChatItems === 'function') {
          const itemsEntry = renderLibraryChatItems(t.library_items);
          if (itemsEntry) chatlog.appendChild(itemsEntry);
        }
        if (t === turns[turns.length - 1]) latestMessage = message;
        if (!contentOwner && t.role !== 'user' && t.changed === false) noChangeMsg();
        if (t.role !== 'user' && t.usage) usageMsg(t.usage);
        else if (t.role !== 'user') {
          const note = state.usageNotes.find(note => note.index === turns.indexOf(t));
          if (note) { usageMsg(note.usage); if (state.turn) state.turn.usageProjected = true; }
        }
      } else if (item.kind === 'access') {
        sourceAccessMsg(item.value, null, false);
      } else if (item.kind === 'helper-job' && typeof helperJobRow === 'function') {
        helperJobRow({
          type: item.value.status,
          job_id: item.value.job_id,
          helper: item.value.helper,
          title: item.value.title,
          anchors: item.value.anchors,
          started_at: item.value.started_at,
        });
      } else if (item.kind !== 'helper-job') {
        modelUploadMsg(item.value, null, false);
      }
    }
    renderConversationTurn(state, projection.overlay, Boolean(contentOwner));
    // REQ-PAP-402 / DET-PAP-404: the latest stored turn keeps its Try again or
    // Continue after a reload, on the message it belongs to.
    const latestTurn = projection.turns[projection.turns.length - 1];
    if (!projection.overlay && latestTurn && latestTurn === turns[turns.length - 1] && latestMessage) {
      showTurnActions(latestMessage, PapyrusTurnRecovery.actions(turns), { contentOwner });
    }
    if (!projection.overlay && state.turn?.terminal) state.turn = null;
    if (typeof restoreHelperJobs === 'function') {
      await restoreHelperJobs(contentOwner);
    }
    if (typeof startHelperEvents === 'function' && typeof helperJobsStillWorking === 'function'
        && helperJobsStillWorking()) {
      startHelperEvents(id,contentOwner);
    }
    if (!contentOwner && typeof renderBackgroundHandoffs === 'function') {
      renderBackgroundHandoffs(id);
    }
  }

  // Re-sync the canvas/title/design from the saved document WITHOUT touching
  // the chat log. Used after a failed dialog turn: a failed turn is never
  // persisted, so reloading history here would silently erase the on-screen
  // error message (bug: it used to call the full openDoc(), which does).
  async function restoreCanvasOnly(id) {
    // REQ-PAP-286 / DET-PAP-281: recovery repairs its existing presentation;
    // it must never paint over navigation that occurred during transport.
    const identity = activeFingerprint, ticket = documentPresentation;
    const ownsView = () => current && current.id === id && activeFingerprint === identity
      && documentPresentationIsCurrent(ticket);
    if (!ownsView()) return false;
    const doc = await api('/documents/' + id);
    if (!ownsView()) return false;
    const prevDesign = current ? current.design : null;
    const bodyChanged = doc.body_html !== currentBody || doc.design !== prevDesign;
    if (doc.design && doc.design !== prevDesign && typeof fetchDesignCss === 'function') {
      const css = await fetchDesignCss(doc.design).catch(() => null);
      if (!ownsView()) return false;
      if (typeof css === 'string') document.getElementById('design-style').textContent = css;
    }
    if (current) {
      current = doc && doc.id ? doc : { ...current, ...doc };
    }
    currentBody = doc.body_html;
    if (bodyChanged) {
      console.log('[papyrus] restoreCanvasOnly', id, doc);
      renderCanvas(false);
      refreshSelfStyled();
    }
    if (typeof renderDropStatusBanner === 'function') renderDropStatusBanner();
    updateHeader({ title: doc.title });
    updateWorkspaceEntry(id, { title: doc.title });
    updateHeader({ designSelect: { value: doc.design } });
    await refreshDocumentVersion();
    if (!ownsView()) return false;
    await refreshDocumentHistory({ preserveCanvas: true });
    return !!ownsView();
  }


  // REQ-PAP-049 / DD-028: import a single HTML file dropped on the header as a
  // new document. The file is read on this machine (FileReader) and only its
  // derived title/body are sent to the local server over the existing create +
  // update routes — no upload route, no third party (local-first, PP-004).
  function readFileText(file) {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result);
      reader.onerror = () => reject(reader.error || new Error(t('statusmsg.couldNotReadFile')));
      reader.readAsText(file);
    });
  }

  async function importHtmlFile(file, suppliedText = null) {
    status(t('docactions.importing', { name: file.name }));
    let text = suppliedText;
    if (text === null) {
      try {
        text = await readFileText(file);
      } catch (e) {
        status(t('docactions.readFailed', { name: file.name, message: e.message }), true);
        return false;
      }
    }
    // DOMParser does NOT execute the file's scripts — they survive as document
    // content and run only later inside the canvas sandbox, like any authored
    // document. Title: the file's <title> if present, else its name sans
    // extension. Body: the parsed <body> (a bodyless fragment still parses in).
    const parsed = new DOMParser().parseFromString(text, 'text/html');
    const titleEl = parsed.querySelector('title');
    const fromName = file.name.replace(/\.[^.]+$/, '');
    const title = (titleEl && titleEl.textContent.trim()) || fromName || t('docactions.untitled');
    // REQ-PAP-050 / DD-029: preserve the file's OWN styling. Mark every same-file
    // <style> as imported so the document is recognized as self-styled and the
    // design is layered beneath it. <head> styles would otherwise be lost, so
    // they are prepended ahead of the body; <body> styles already live in the
    // body and are marked in place (styling can live in <body>, not just <head>).
    // Everything travels with body_html to every rendering (canvas, standalone,
    // print, share). External <link> stylesheets are NOT carried: a carried
    // <link> would fetch remote CSS at render time, violating local-first
    // (PP-004) — they are counted only for the status message, then dropped.
    if (parsed.body) {
      parsed.body.querySelectorAll('style').forEach(s => s.setAttribute(SELF_STYLED_MARK, ''));
    }
    const headStyles = [...parsed.head.querySelectorAll('style')].map(s => {
      const clone = s.cloneNode(true);
      clone.setAttribute(SELF_STYLED_MARK, '');
      return clone.outerHTML;
    });
    const bodyStyleCount = parsed.body ? parsed.body.querySelectorAll('style').length : 0;
    const droppedLinks = parsed.head.querySelectorAll('link[rel="stylesheet"]').length;
    const stylePrefix = headStyles.length ? headStyles.join('\n') + '\n' : '';
    const body = stylePrefix + (parsed.body ? parsed.body.innerHTML : text);
    try {
      const meta = await api('/documents', { method: 'POST', body: JSON.stringify({ title, folder_id: currentFolderId }) });
      // Store the file's body as-is via the existing update route — no
      // sanitisation and no banner/chrome injection (banners are sharing-only).
      //
      // REQ-PAP-049 (issue #337): creating and storing are two operations, so a
      // failed store used to leave a document carrying the file's title and
      // none of its content. The author is told what happened and finds their
      // library as it was.
      try {
        await api('/documents/' + meta.id, { method: 'PUT', ifMatch: true, body: JSON.stringify({ body_html: body }) });
      } catch (storeFailed) {
        // Archive first: REQ-PAP-034's archive-before-delete gate applies to
        // every document, including one created seconds ago (`StoreError::
        // NotArchived`). Best-effort — a failure to tidy must not replace the
        // reason the import actually failed, which is what the author needs.
        try {
          await api('/documents/' + meta.id + '/archive', {
            method: 'POST', ifMatch: true, body: JSON.stringify({ archived: true }),
          });
          await api('/documents/' + meta.id, { method: 'DELETE' });
        } catch (tidyFailed) {
          console.error('[papyrus] import cleanup failed', tidyFailed);
        }
        throw storeFailed;
      }
      await openDoc(meta.id); // opens in the canvas and selects it in the list
      let msg = t('docactions.imported', { title });
      if (headStyles.length || bodyStyleCount) msg += ' ' + t('docactions.keptStyling');
      if (droppedLinks) msg += ' ' + t('docactions.externalNotFetched');
      status(msg);
      return true;
    } catch (e) {
      status(e.message, true);
      return false;
    }
  }

  async function handleDroppedHtmlFile(file) {
    status(t('docactions.reading', { name: file.name }));
    let text;
    try {
      text = await readFileText(file);
    } catch (error) {
      status(t('docactions.readFailed', { name: file.name, message: error.message }), true);
      return;
    }
    if (text.includes(PROOF_OPEN)) {
      status(t('verify.verifyingDropped', { name: file.name }));
      await verifyDroppedArtifact(file, text);
      return;
    }
    await importHtmlFile(file, text);
  }

  // The badge tells the user the imported look is in charge — the design picker
  // still applies a Papyrus design underneath (layered, so imported wins).
  function refreshSelfStyled() {
    // REQ-PAP-228 / DET-PAP-268: retain the complete projection so unrelated
    // pane/locale updates cannot erase the document's indicator or action.
    updateChat({
      selfStyled: current && isSelfStyled(currentBody) ? {
        text: t('chat.selfStyled'),
        action: { label: t('docactions.useDesign', { design: current.design }), symbol: 'palette', onClick: adoptDesign },
      } : null,
    });
  }
  browserI18n.listen(refreshSelfStyled);

  // Clicking the self-styled badge offers to adopt the applied design: it clears
  // the imported styling (after an in-app confirm) so the design in the picker
  // fully governs, and the document stops being self-styled. This is the "apply
  // a Papyrus design we have" path the self-styled model promises (REQ-PAP-051).
  async function adoptDesign() {
    if (!current || !isSelfStyled(currentBody)) return;
    const name = current.design;
    const ok = await appConfirm(
      t('docactions.adoptDetail', { design: name }),
      t('docactions.adoptYes'), t('docactions.adoptNo'), 'danger-primary', true, t('docactions.adoptTitle', { design: name }));
    if (!ok) return;
    const cleaned = stripImportedStyles(currentBody);
    const target = current.id;
    // Named so a refusal can offer to re-apply exactly this (REQ-PAP-100).
    const applyAdoption = async () => {
      await api('/documents/' + target, { method: 'PUT', ifMatch: true, body: JSON.stringify({ body_html: cleaned }) });
      currentBody = cleaned;
      markDocumentModified();
      renderCanvas(false);
      refreshSelfStyled();
      await refreshDocumentHistory();
      status(t('docactions.designNowUsing', { design: name }));
    };
    try {
      await applyAdoption();
    } catch (e) {
      if (e instanceof StaleDocumentError) {
        await handleStaleWrite(
          e, target, t('docactions.designNotAdopted', { design: designLabel(name) }), applyAdoption);
        return;
      }
      status(e.message, true);
    }
  }
  // Header drop target. React only to drags carrying files; a depth counter
  // keeps the hint stable as the pointer crosses child controls.
  const dragHasFiles = e => e.dataTransfer && [...e.dataTransfer.types].includes('Files');
  let dragDepth = 0;
  addHeaderEnhancer(header => {
    dragDepth = 0;
    header.addEventListener('dragenter', e => {
      // While a turn streams the header is not a drop target: no affordance, no
      // preventDefault — the window-level suppressors below still keep the
      // browser from navigating to the file (REQ-PAP-120 / DET-PAP-092 5).
      if (streaming) return;
      if (!dragHasFiles(e)) return;
      e.preventDefault();
      dragDepth++;
      updateHeader({ dropHint: true });
    });
    header.addEventListener('dragover', e => {
      if (streaming) return;
      if (!dragHasFiles(e)) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'copy';
    });
    header.addEventListener('dragleave', e => {
      if (!dragHasFiles(e)) return;
      dragDepth = Math.max(0, dragDepth - 1);
      if (dragDepth === 0) updateHeader({ dropHint: false });
    });
    header.addEventListener('drop', e => {
      e.preventDefault();
      dragDepth = 0;
      updateHeader({ dropHint: false });
    if (streaming) return; // defense in depth: a drop that slips through imports nothing
    const files = e.dataTransfer ? e.dataTransfer.files : null;
    if (!files || files.length !== 1) {
      status(t('docactions.dropSingle'), true);
      return;
    }
    const file = files[0];
    const isHtml = file.type === 'text/html' || /\.html?$/i.test(file.name);
    if (!isHtml) {
      status(t('docactions.dropSingle'), true);
      return;
    }
      handleDroppedHtmlFile(file);
    });
  });
  // A file dropped anywhere OTHER than the header must do nothing — not let the
  // browser navigate away to the raw file (which would discard the editor).
  window.addEventListener('dragover', e => { if (dragHasFiles(e)) e.preventDefault(); });
  window.addEventListener('drop', e => { if (dragHasFiles(e)) e.preventDefault(); });

  sidebarHooks.showArchived = checked => {
    libraryLive.state.showArchived = Boolean(checked);
    updateSidebar({ showArchived: Boolean(checked) });
    refreshList().catch(e => status(e.message, true));
    if (sidebarModel.search.active) runLibrarySearch();
  };

  // DET-PAP-268: header composition replaces #design, so bind through the
  // header lifecycle after shell.js has refreshed designEl on every render.
  let designApplying = false;
  let designApplyGeneration = 0;
  let designApplyTarget = null;
  function showDesignApplyProgress(designName) {
    const host = el('design-apply-progress');
    if (!host) return;
    const label = t('docactions.designApplying', { design: designName });
    host.replaceChildren(Signal.progress({
      document,
      label,
      attributes: { 'data-design-apply-progress': 'true' },
    }));
    host.hidden = false;
  }
  function hideDesignApplyProgress() {
    const host = el('design-apply-progress');
    if (!host) return;
    host.hidden = true;
    host.replaceChildren();
  }
  addHeaderEnhancer(() => {
    if (!designEl) return;
    designEl.onchange = async () => {
    const chosen = designEl.value;
    if (window.PapyrusDesignWorkspace && window.PapyrusDesignWorkspace.isOpen()) return;
    if (!current || designApplying) return;
    const target = current.id;
    const chosenLabel = designLabel(chosen);
    const applyDesign = async () => {
      const gen = ++designApplyGeneration;
      designApplying = true;
      designApplyTarget = target;
      showDesignApplyProgress(chosenLabel);
      updateHeader({ designSelect: { value: chosen, enabled: false } });
      setDocEnabled(false);
      try {
        if (typeof settleInlineEdits === 'function' && !await settleInlineEdits()) return;
        const meta = await api('/documents/' + target + '/design', {
          method: 'POST',
          ifMatch: true,
          body: JSON.stringify({ design: chosen }),
        });
        if (!current || current.id !== target) return;
        current = { ...current, ...meta };
        markDocumentModified();
        await openDoc(current.id);
        status(t('docactions.designApplied', { design: meta.design }));
      } finally {
        if (gen === designApplyGeneration) {
          designApplying = false;
          designApplyTarget = null;
          hideDesignApplyProgress();
          if (current && current.id === target) {
            updateHeader({ designSelect: { value: current.design } });
            if (!current.immutable && !selectedTurnActive() && !documentPresentationPending) {
              setDocEnabled(true);
            }
          }
        }
      }
    };
    try {
      await applyDesign();
    } catch (e) {
      // REQ-PAP-100: a refusal recovers through the shared handler and is
      // never followed by the "applied" message.
      if (e instanceof StaleDocumentError) {
        await handleStaleWrite(
          e, target, t('docactions.designNotApplied', { design: chosenLabel }), applyDesign);
        return;
      }
      throw e;
    }
    };
  });

  window.addEventListener('unhandledrejection', e => status(e.reason.message || String(e.reason), true));

  // ---- In-app confirmation (DET-PAP-009 3c): promise-based, Escape cancels,
  // Cancel is focused by default (destructive action must be deliberate).
  let confirmPending = 0;
  let confirmTail = Promise.resolve();
  function openAppConfirm(
    message,
    yesLabel,
    noLabel,
    yesVariant = 'danger-primary',
    showPermanentStatus = true,
    title = yesLabel
  ) {
    return new Promise(resolve => {
      let settled = false;
      // REQ-PAP-313: preserve canonical confirmation anatomy when applying copy.
      const previous = el('confirm-overlay');
      const mounted = window.PapyrusDialogControllers.mount('confirm-overlay', {
        Signal, document, mode: 'application', deferActions: true,
        model: {
          className: 'dialog--narrow', titleId: 'confirm-title',
          cardId: 'confirm-box', messageId: 'confirm-message',
          cancelId: 'confirm-cancel', confirmId: 'confirm-ok',
          closeLabel: t('action.cancel'), title, cardTitle: title,
          message, cancelLabel: noLabel, confirmLabel: yesLabel,
          confirmVariant: yesVariant, showStatus: showPermanentStatus,
        },
        actions: {},
      });
      const overlay = window.PapyrusDialogControllers.replace(previous, mounted);
      const done = ok => {
        if (settled) return;
        settled = true;
        window.PapyrusDialogControllers.configure(overlay, {});
        if (overlay.open) overlay.close();
        resolve(ok);
      };
      window.PapyrusDialogControllers.configure(overlay, {
        confirm: () => done(true),
        cancel: () => done(false),
        close: () => done(false),
      });
      // showModal puts the confirmation in the top layer, so it sits above any
      // modal dialog it is invoked from — e.g. blocking a peer from the P2P
      // dialog, which is itself a modal <dialog> (REQ-PAP-143).
      if (!overlay.open) overlay.showModal();
      (overlay.querySelector('#confirm-cancel') || el('confirm-cancel'))?.focus();
    });
  }
  function appConfirm(
    message,
    yesLabel,
    noLabel,
    yesVariant = 'danger-primary',
    showPermanentStatus = true,
    title = yesLabel
  ) {
    const run = () => openAppConfirm(message, yesLabel, noLabel, yesVariant, showPermanentStatus, title);
    const result = confirmPending === 0
      ? run()
      : confirmTail.then(run, run);
    confirmPending += 1;
    const finish = () => { confirmPending = Math.max(0, confirmPending - 1); };
    confirmTail = result.then(finish, finish);
    return result;
  }

  // ---- Light / dark mode (DD-020): one Signal design, two modes. Toggles
  // data-mode and persists client-side; no stored value follows the OS.
  const prefersDark = window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)');
  function effectiveMode() {
    return document.documentElement.dataset.mode
      || (prefersDark && prefersDark.matches ? 'dark' : 'light');
  }
  headerHooks.mode = () => {
    const next = effectiveMode() === 'dark' ? 'light' : 'dark';
    document.documentElement.dataset.mode = next;
    localStorage.setItem('papyrus-mode', next);
    window.PapyrusDesignWorkspace?.refreshAppearance();
    // Re-render the canvas: the comment helper's tokens are baked at render
    // time and must follow the mode immediately (DET-PAP-009 3g).
    if (current) renderCanvas(false);
    status(next === 'dark' ? t('statusmsg.darkMode') : t('statusmsg.lightMode'));
  };

  // ---- Responsive drawers (REQ-PAP-033): the conversation slides in below 960px.
  // Issue #1191: the library list drawer is retired; the first argument is
  // kept for its callers and opens nothing.
  const backdropEl = el('backdrop');
  function setDrawers(_retiredLibraryList, chat) {
    document.body.classList.toggle('chat-open', chat);
    backdropEl.hidden = !(chat || document.body.classList.contains('rail-open'));
  }
  headerHooks.chatToggle = () => {
    // REQ-PAP-313 / DET-PAP-308: design chat is an in-flow destination, not a drawer.
    if (document.body.classList.contains('design-workspace-open')) {
      setDrawers(false, false);el('chatpane').scrollIntoView({block:'start'});chatinput.focus();return;
    }
    // REQ-PAP-228 / DET-PAP-268: desktop Document and Library already show
    // their conversation in flow; the common Dialog action focuses that owner.
    if (window.matchMedia('(min-width: 961px)').matches) {
      setDrawers(false, false);chatinput.focus();return;
    }
    setDrawers(false, !document.body.classList.contains('chat-open'));
    if (libraryWorkspaceVisible && document.body.classList.contains('chat-open')) chatinput.focus();
  };
  backdropEl.onclick = () => setDrawers(false, false);
  // A scroll gesture outside an open drawer is a click-away (DET-PAP-130,
  // issue #377). The scrim swallows the wheel as completely as the switched-off
  // canvas does, while dimming too little to read as a cover — the document
  // simply stops scrolling and the page rubber-bands. Dismissal mirrors the two
  // pointer paths above exactly, exclusions included; both listeners are
  // passive and neither consumes the event, so the surfaces come back and the
  // reader's next gesture lands on the document. Scrolling inside a drawer is
  // unaffected by construction: the drawer sits above the scrim, and the list
  // lives inside #sidebar.
  backdropEl.addEventListener('wheel', () => setDrawers(false, false), { passive: true });
  // REQ-PAP-087 / DET-PAP-057: bounded, device-local desktop chat sizing.
  const resizeHandle = el('chat-resize-handle');
  const desktopLayout = window.matchMedia('(min-width: 961px)');
  let preferredChatWidth = PapyrusChatResize.parsePreference(
    localStorage.getItem('papyrus-chat-pane-width'), 340,
  );
  let resizingPointer = null;
  function chatWidthBounds() {
    return PapyrusChatResize.bounds(document.querySelector('main').clientWidth, 280, 480, 12);
  }
  function applyChatWidth() {
    const range = chatWidthBounds();
    const effective = PapyrusChatResize.clamp(preferredChatWidth, range.minimum, range.maximum);
    document.querySelector('main').style.setProperty('--chat-pane-width', effective + 'px');
    resizeHandle.setAttribute('aria-valuemin', String(range.minimum));
    resizeHandle.setAttribute('aria-valuemax', String(range.maximum));
    resizeHandle.setAttribute('aria-valuenow', String(Math.round(effective)));
    resizeHandle.tabIndex = desktopLayout.matches ? 0 : -1;
    return effective;
  }
  function persistChatWidth() {
    localStorage.setItem('papyrus-chat-pane-width', String(Math.round(preferredChatWidth)));
  }
  resizeHandle.addEventListener('pointerdown', event => {
    if (!desktopLayout.matches) return;
    resizingPointer = event.pointerId;
    resizeHandle.setPointerCapture(event.pointerId);
    resizeHandle.classList.add('active');
    event.preventDefault();
  });
  resizeHandle.addEventListener('pointermove', event => {
    if (resizingPointer !== event.pointerId) return;
    const right = document.querySelector('main').getBoundingClientRect().right;
    const range = chatWidthBounds();
    preferredChatWidth = PapyrusChatResize.clamp(right - event.clientX, range.minimum, range.maximum);
    applyChatWidth();
  });
  function finishResize(event) {
    if (resizingPointer === null || (event.pointerId != null && event.pointerId !== resizingPointer)) return;
    if (resizeHandle.hasPointerCapture && resizeHandle.hasPointerCapture(resizingPointer)) {
      resizeHandle.releasePointerCapture(resizingPointer);
    }
    resizingPointer = null;
    resizeHandle.classList.remove('active');
    persistChatWidth();
  }
  resizeHandle.addEventListener('pointerup', finishResize);
  resizeHandle.addEventListener('pointercancel', finishResize);
  resizeHandle.addEventListener('lostpointercapture', finishResize);
  resizeHandle.addEventListener('keydown', event => {
    const next = PapyrusChatResize.keyboardWidth(
      event.key, applyChatWidth(), chatWidthBounds(), event.shiftKey,
    );
    if (next === null) return;
    event.preventDefault();
    preferredChatWidth = next;
    applyChatWidth();
    persistChatWidth();
  });
  window.addEventListener('resize', applyChatWidth);
  if (desktopLayout.addEventListener) desktopLayout.addEventListener('change', applyChatWidth);
  applyChatWidth();

  // ---- Dialog authoring (DET-PAP-016): streaming canvas + chat pane ----
